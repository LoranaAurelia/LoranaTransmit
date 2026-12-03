//! A session owns its local byte stream across transport replacements.
//! Only the dialing side initiates a replacement. An accepted higher epoch
//! fences the previous reader before the peer learns the resume offset.
use crate::{
    Ack, Frame, Receiver, Sender,
    quality::Link,
    transport::{PathKind, Wire},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU16, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::mpsc,
    task::JoinSet,
    time::{Instant, timeout, timeout_at},
};
use tokio_util::codec::LengthDelimitedCodec;

const OPEN: u8 = 1;
const RESUME: u8 = 2;
const PREPARE: u8 = 4;
const FENCE: u8 = 5;
const BLOCK: usize = 16384;
const RECOVERY: Duration = Duration::from_secs(20);
type Id = [u8; 32];
type SessionKey = (String, Id);
pub struct RouteState {
    kind: AtomicU8,
    pub downstream: Mutex<Option<Route>>,
    pub remote_kind: AtomicU8,
    pub rtt: Arc<AtomicU16>,
}
pub type Route = Arc<RouteState>;
pub fn route() -> Route {
    Arc::new(RouteState {
        kind: AtomicU8::new(255),
        downstream: Mutex::new(None),
        remote_kind: AtomicU8::new(255),
        rtt: Arc::new(AtomicU16::new(u16::MAX)),
    })
}
pub fn current(route: &Route) -> Option<PathKind> {
    match route.kind.load(Ordering::Relaxed) {
        0 => Some(PathKind::Tcp),
        1 => Some(PathKind::Hy2),
        _ => None,
    }
}
struct Path {
    wire: Wire,
    epoch: u64,
    peer: Ack,
    kind: PathKind,
}
// The candidate is registered before READY is sent. The live reader consumes
// it only after all preceding bytes on the old ordered stream have arrived.
struct Prepared {
    epoch: u64,
    nonce: u64,
    kind: PathKind,
    expires: Instant,
    wire: tokio::sync::oneshot::Receiver<Wire>,
}
type Standby = Arc<Mutex<Option<Prepared>>>;
#[derive(Clone)]
struct Entry {
    resume: mpsc::Sender<Path>,
    standby: Standby,
}
#[derive(Default, Clone)]
pub struct Registry(Arc<Mutex<HashMap<SessionKey, Entry>>>);
struct Registration(Registry, SessionKey);
impl Drop for Registration {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(&self.1);
    }
}
async fn read_ack(w: &mut Wire) -> Result<Ack> {
    let offset = w.read_u64().await?;
    let flag = w.read_u8().await?;
    ensure!(flag <= 1, "bad EOF");
    Ok(Ack {
        offset,
        finished: flag == 1,
    })
}
async fn write_ack(w: &mut Wire, ack: Ack) -> Result<()> {
    let mut bytes = [0; 9];
    bytes[..8].copy_from_slice(&ack.offset.to_be_bytes());
    bytes[8] = ack.finished as u8;
    w.write_all(&bytes).await?;
    w.flush().await?;
    Ok(())
}
struct State {
    tx: Sender,
    rx: Receiver,
    epoch: u64,
    local: DuplexStream,
    pending: BytesMut,
    eof: bool,
    shutdown: bool,
    route: Route,
    traffic: crate::traffic::Traffic,
    standby: Standby,
}
impl State {
    fn new(route: Route, window: usize) -> (Self, DuplexStream) {
        let (local, app) = tokio::io::duplex(BLOCK * 2);
        (
            Self {
                tx: Sender::new(NonZeroUsize::new(window).unwrap()),
                rx: Receiver::default(),
                epoch: 0,
                local,
                pending: BytesMut::new(),
                eof: false,
                shutdown: false,
                route,
                traffic: Default::default(),
                standby: Default::default(),
            },
            app,
        )
    }
    fn attach(&mut self, p: &Path) -> Result<()> {
        self.standby.lock().unwrap().take();
        self.tx.resume(p.epoch, p.peer)?;
        self.rx.switch_path(p.epoch)?;
        self.epoch = p.epoch;
        self.route
            .kind
            .store(p.kind.index() as u8, Ordering::Relaxed);
        Ok(())
    }
}
impl Registry {
    pub async fn accept(
        &self,
        mut wire: Wire,
        op: u8,
        principal: String,
        kind: PathKind,
        max: usize,
        window: usize,
    ) -> Result<Option<(DuplexStream, Route)>> {
        ensure!(matches!(op, OPEN | RESUME | PREPARE), "unknown operation");
        let mut id = [0; 32];
        wire.read_exact(&mut id).await?;
        let id = (principal, id);
        let epoch = wire.read_u64().await?;
        if op == PREPARE {
            let nonce = wire.read_u64().await?;
            let entry = self
                .0
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .context("expired session")?;
            let (send, receive) = tokio::sync::oneshot::channel();
            *entry.standby.lock().unwrap() = Some(Prepared {
                epoch,
                nonce,
                kind,
                expires: Instant::now() + Duration::from_secs(8),
                wire: receive,
            });
            wire.write_u64(nonce).await?;
            wire.flush().await?;
            let _ = send.send(wire);
            return Ok(None);
        }
        let peer = read_ack(&mut wire).await?;
        let path = Path {
            wire,
            epoch,
            peer,
            kind,
        };
        if op == RESUME {
            let sender = self
                .0
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .context("expired session")?;
            sender
                .resume
                .try_send(path)
                .map_err(|_| anyhow::anyhow!("resume busy"))?;
            return Ok(None);
        }
        ensure!(
            epoch == 1 && peer == Ack::default(),
            "invalid initial position"
        );
        let (sender, rx) = mpsc::channel(2);
        let route = route();
        let (state, app) = State::new(route.clone(), window);
        {
            let mut map = self.0.lock().unwrap();
            ensure!(
                map.len() < max && !map.contains_key(&id),
                "session unavailable"
            );
            map.insert(
                id.clone(),
                Entry {
                    resume: sender,
                    standby: state.standby.clone(),
                },
            );
        }
        let guard = Registration(self.clone(), id);
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(e) = serve(state, path, rx).await {
                eprintln!("incoming stream ended: {e}")
            }
        });
        Ok(Some((app, route)))
    }
}
async fn newer(incoming: &mut mpsc::Receiver<Path>, epoch: u64) -> Result<Path> {
    while let Some(path) = incoming.recv().await {
        if path.epoch > epoch {
            return Ok(path);
        }
    }
    bail!("session closed")
}
async fn serve(mut state: State, mut path: Path, mut incoming: mpsc::Receiver<Path>) -> Result<()> {
    loop {
        state.attach(&path)?;
        let ready = timeout(
            Duration::from_secs(3),
            write_ack(&mut path.wire, state.rx.ack()),
        )
        .await
        .is_ok_and(|r| r.is_ok());
        if ready {
            let epoch = state.epoch;
            tokio::select! {
                next=newer(&mut incoming,epoch)=>{path=next?;continue}
                status=pump(&mut state,path.wire,None)=>if matches!(status?,End::Complete){return Ok(())},
            }
        }
        path = timeout(RECOVERY, newer(&mut incoming, state.epoch)).await??;
    }
}
async fn connect(link: &Link, kind: PathKind, id: Id, epoch: u64, ack: Ack) -> Result<Path> {
    let wire = link.dial.open(kind).await?;
    negotiate(wire, kind, id, epoch, ack).await
}
async fn negotiate(mut wire: Wire, kind: PathKind, id: Id, epoch: u64, ack: Ack) -> Result<Path> {
    let mut hello = BytesMut::with_capacity(50);
    hello.put_u8(if epoch == 1 { OPEN } else { RESUME });
    hello.extend_from_slice(&id);
    hello.put_u64(epoch);
    hello.put_u64(ack.offset);
    hello.put_u8(ack.finished as u8);
    wire.write_all(&hello).await?;
    wire.flush().await?;
    let peer = read_ack(&mut wire).await?;
    Ok(Path {
        wire,
        epoch,
        peer,
        kind,
    })
}
pub async fn open(link: Arc<Link>, route: Route) -> Result<DuplexStream> {
    let (mut state, app) = State::new(route, link.dial.budget.window());
    let first = link.initial().await;
    // Only retry opening before handing the application any bytes. A distinct
    // identifier prevents an ambiguous first response from creating two writers.
    for kind in [first, first.other()] {
        let id = rand::random();
        if let Ok(Ok(path)) = timeout(
            Duration::from_secs(4),
            connect(&link, kind, id, 1, Ack::default()),
        )
        .await
        {
            state.attach(&path)?;
            tokio::spawn(async move {
                if let Err(e) = drive(state, path, link, id).await {
                    eprintln!("outgoing stream ended: {e}")
                }
            });
            return Ok(app);
        }
    }
    bail!("neither authenticated transport is available")
}
async fn drive(mut state: State, mut path: Path, link: Arc<Link>, id: Id) -> Result<()> {
    let mut epoch = 1u64;
    loop {
        let observed = std::time::Instant::now();
        let end = pump(&mut state, path.wire, Some((&link, id))).await?;
        let previous = current(&state.route).context("missing route")?;
        if previous == PathKind::Hy2 {
            state.traffic.back_off(Instant::now());
        }
        let mut prepared = match end {
            End::Complete => return Ok(()),
            End::Switch(w) => Some(w),
            End::Failed => None,
        };
        let deadline = Instant::now() + RECOVERY;
        let mut next = previous.other();
        if previous == PathKind::Hy2 && prepared.is_none() {
            link.latest().dial.invalidate_udp(observed);
        }
        loop {
            epoch = epoch.checked_add(1).context("epoch exhausted")?;
            let attempt = timeout(Duration::from_secs(3), async {
                let current_link = link.latest();
                let wire = match prepared.take() {
                    Some(w) => w,
                    None => current_link.dial.open(next).await?,
                };
                negotiate(wire, next, id, epoch, state.rx.ack()).await
            });
            if let Ok(Ok(new_path)) = timeout_at(deadline, attempt).await? {
                state.attach(&new_path)?;
                link.latest()
                    .quality
                    .lock()
                    .unwrap()
                    .migrated(previous, new_path.kind, false);
                path = new_path;
                break;
            }
            next = next.other();
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }
}
enum End {
    Complete,
    Failed,
    Switch(Wire),
}
fn codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .length_field_length(2)
        .max_frame_length(BLOCK + 16)
        .new_codec()
}
// Prefix each frame independently. Several ready frames can share one TLS
// record without changing the wire format or delaying application data.
const ACK_BYTES: usize = 12;
const DATA_HEADER: usize = 11;
const TCP_PAYLOAD: usize = 16384 - ACK_BYTES - DATA_HEADER - 4;
fn batch(ack: Option<Ack>, control: Option<(u8, u8)>, data: Option<Frame<'_>>) -> Bytes {
    let payload = match &data {
        Some(Frame::Data { bytes, .. }) => bytes.len(),
        _ => 0,
    };
    let mut b = BytesMut::with_capacity(ACK_BYTES + 4 + DATA_HEADER + payload);
    if let Some(ack) = ack {
        b.put_u16(10);
        b.put_u8(2);
        b.put_u64(ack.offset);
        b.put_u8(ack.finished as u8);
    }
    if let Some((tag, kind)) = control {
        if tag == 4 {
            b.put_u16(2);
            b.put_u8(4);
            b.put_u8(kind);
        } else {
            b.put_u16(1);
            b.put_u8(3);
        }
    }
    match data {
        Some(Frame::Data { offset, bytes }) => {
            b.put_u16((9 + bytes.len()) as u16);
            b.put_u8(0);
            b.put_u64(offset);
            b.extend_from_slice(bytes);
        }
        Some(Frame::Finish { offset }) => {
            b.put_u16(9);
            b.put_u8(1);
            b.put_u64(offset);
        }
        None => (),
    }
    b.freeze()
}

enum Outgoing {
    Data(Bytes),
    Fence(u64, tokio::io::WriteHalf<Wire>),
}
struct Crossing {
    nonce: u64,
    kind: PathKind,
    reader: tokio::io::ReadHalf<Wire>,
    deadline: Instant,
}
enum Candidate {
    Recovery(Wire),
    Planned(u64, PathKind, Wire),
}
async fn prepare_switch(
    link: Arc<Link>,
    id: Id,
    epoch: u64,
    kind: PathKind,
    recover: bool,
) -> Result<Candidate> {
    let mut wire = link.dial.open(kind).await?;
    if recover {
        return Ok(Candidate::Recovery(wire));
    }
    let nonce = rand::random::<u64>();
    let mut hello = BytesMut::with_capacity(49);
    hello.put_u8(PREPARE);
    hello.extend_from_slice(&id);
    hello.put_u64(epoch);
    hello.put_u64(nonce);
    wire.write_all(&hello).await?;
    wire.flush().await?;
    ensure!(
        wire.read_u64().await? == nonce,
        "candidate was not confirmed"
    );
    Ok(Candidate::Planned(nonce, kind, wire))
}
async fn queue_fence(
    out: &mpsc::Sender<Outgoing>,
    nonce: u64,
    wire: Wire,
) -> Result<tokio::io::ReadHalf<Wire>> {
    let (reader, writer) = tokio::io::split(wire);
    timeout(
        Duration::from_secs(2),
        out.send(Outgoing::Fence(nonce, writer)),
    )
    .await?
    .map_err(|_| anyhow::anyhow!("writer closed"))?;
    Ok(reader)
}
async fn pump(s: &mut State, wire: Wire, dialer: Option<(&Arc<Link>, Id)>) -> Result<End> {
    let link = dialer.map(|(link, _)| link);
    let (reader, writer) = tokio::io::split(wire);
    let mut input = tokio_util::codec::FramedRead::new(reader, codec());
    let mut tcp = current(&s.route) == Some(PathKind::Tcp);
    let block = NonZeroUsize::new(TCP_PAYLOAD).unwrap();
    let (out, mut queue) = mpsc::channel::<Outgoing>(2);
    let mut writers = JoinSet::new();
    writers.spawn(async move {
        let mut writer = writer;
        while let Some(item) = queue.recv().await {
            match item {
                Outgoing::Data(bytes) => {
                    writer.write_all(&bytes).await?;
                    writer.flush().await?;
                }
                Outgoing::Fence(nonce, next) => {
                    let mut marker = [0u8; 11];
                    marker[1] = 9;
                    marker[2] = FENCE;
                    marker[3..].copy_from_slice(&nonce.to_be_bytes());
                    writer.write_all(&marker).await?;
                    writer.flush().await?;
                    writer = next;
                }
            }
        }
        writer.shutdown().await
    });
    let (mut local_read, mut local_write) = tokio::io::split(&mut s.local);
    let mut buf = vec![0; block.get()];
    let mut ack_deadline = None::<Instant>;
    let mut confirmed = s.rx.ack().offset;
    let mut pong = false;
    let mut last_in = Instant::now();
    let mut probe = None::<Instant>;
    let mut measured = last_in - Duration::from_secs(5);
    let mut started = last_in;
    let mut candidates = JoinSet::new();
    let mut retry = started;
    let mut bulk_kib = link.map_or(0, |l| l.latest().dial.budget.bulk_kib.unwrap_or(16));
    let mut crossing = None::<Crossing>;
    let mut outstanding = None::<Instant>;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        if s.pending.is_empty() && s.rx.ack().finished && !s.shutdown {
            local_write.shutdown().await?;
            s.shutdown = true;
        }
        if s.shutdown && s.tx.finished() && ack_deadline.is_none() {
            drop(out);
            let _ = timeout(Duration::from_secs(2), writers.join_next()).await;
            return Ok(End::Complete);
        }
        let now = Instant::now();
        if let Some((link, id)) = dialer
            && tcp
            && bulk_kib > 0
            && !s.eof
            && now >= retry
            && crossing.is_none()
            && candidates.is_empty()
            && s.traffic.triggered(now)
        {
            let link = link.latest();
            if link.quality.lock().unwrap().allow_bulk_hy2() {
                let epoch = s.epoch;
                candidates.spawn(async move {
                    timeout(
                        Duration::from_secs(3),
                        prepare_switch(link, id, epoch, PathKind::Hy2, false),
                    )
                    .await
                });
            } else {
                retry = now + Duration::from_millis(250);
            }
        }
        let room = s.tx.space().min(block.get());
        let ack_due = ack_deadline.is_some_and(|at| Instant::now() >= at);
        let heartbeat = probe.is_none() && measured.elapsed() >= Duration::from_secs(5);
        tokio::select! {
            _ = writers.join_next() => return Ok(End::Failed),

            _ = tokio::time::sleep_until(ack_deadline.unwrap_or(started)), if ack_deadline.is_some() && !ack_due => {},
            read = local_read.read(&mut buf[..room]), if room > 0 && !s.eof => {
                let n = read?;
                if n == 0 {
                    s.eof = true;
                    s.tx.finish();
                } else {
                    ensure!(s.tx.enqueue(&buf[..n])? == n);
                    if link.is_some() { s.traffic.record(Instant::now(), true, n, bulk_kib); }
                }
            }
            written = local_write.write(&s.pending), if !s.pending.is_empty() => {
                let n = written?;
                ensure!(n > 0, "local writer closed");
                s.pending.advance(n);
                // While local delivery is blocked the network reader is paused.
                // Give queued input a chance before evaluating path timeouts.
                last_in = Instant::now();
            }
            frame = input.next(), if s.pending.is_empty() => {
                let Some(Ok(mut body)) = frame else { return Ok(End::Failed) };
                last_in = Instant::now();
                ensure!(!body.is_empty(), "empty frame");
                match body.get_u8() {
                    tag @ (0 | 1) => {
                        s.pending = accept_payload(&mut s.rx, s.epoch, tag, body)?;
                        if link.is_some() { s.traffic.record(Instant::now(), false, s.pending.len(), bulk_kib); }
                        // Delay only the recovery ACK. Game bytes and FIN always
                        // go immediately. Never extend an existing deadline.
                        let ack = s.rx.ack();
                        let now = Instant::now();
                        if !tcp || ack.finished || ack.offset - confirmed >= 8192 {
                            ack_deadline = Some(now);
                        } else {
                            ack_deadline.get_or_insert(now + Duration::from_millis(6));
                        }
                    }
                    2 => {
                        ensure!(body.len() == 9);
                        let offset = body.get_u64();
                        let flag = body.get_u8();
                        ensure!(flag <= 1);
                        s.tx.acknowledge(s.epoch, Ack { offset, finished: flag == 1 })?;
                        outstanding = s.tx.in_flight().then(Instant::now);
                    }
                    3 => pong = true,
                    4 => {
                        ensure!(body.len() == 1);
                        if let Some(at) = probe.take() {
                            s.route.remote_kind.store(body.get_u8(), Ordering::Relaxed);
                            s.route.rtt.store(crate::quality::ms(at.elapsed()), Ordering::Relaxed);
                            measured = Instant::now();
                        }
                    }
                    FENCE => {
                        ensure!(body.len() == 8, "invalid handoff marker");
                        let nonce = body.get_u64();
                        let old = current(&s.route).context("missing path")?;
                        let (kind, reader) = if let Some(link) = link {
                            let Some(next) = crossing.take() else { return Ok(End::Failed) };
                            if next.nonce != nonce { return Ok(End::Failed) }
                            link.latest().quality.lock().unwrap().migrated(old, next.kind, true);
                            (next.kind, next.reader)
                        } else {
                            let Some(next) = s.standby.lock().unwrap().take() else { return Ok(End::Failed) };
                            if next.nonce != nonce || next.epoch != s.epoch { return Ok(End::Failed) }
                            let Ok(Ok(wire)) = timeout(Duration::from_secs(1), next.wire).await else {
                                return Ok(End::Failed)
                            };
                            let Ok(reader) = queue_fence(&out, nonce, wire).await else { return Ok(End::Failed) };
                            (next.kind, reader)
                        };
                        // The marker is the last ordered frame on this half.
                        // Both offsets, the pending delivery and ACK state survive.
                        input = tokio_util::codec::FramedRead::new(reader, codec());
                        tcp = kind == PathKind::Tcp;
                        s.route.kind.store(kind.index() as u8, Ordering::Relaxed);
                        s.route.rtt.store(u16::MAX, Ordering::Relaxed);
                        if old == PathKind::Hy2 { s.traffic.back_off(Instant::now()); }
                        started = Instant::now();
                        measured = started - Duration::from_secs(5);
                    }
                    _ => bail!("unknown frame"),
                }
            }
            permit = out.reserve(), if ack_due || pong || s.tx.ready() || heartbeat => {
                let Ok(permit) = permit else { return Ok(End::Failed) };
                let ack = ack_deadline.take().map(|_| s.rx.ack());
                if let Some(position) = ack {
                    confirmed = position.offset;
                }
                let control = if pong {
                    pong = false;
                    let downstream = s.route.downstream.lock().unwrap();
                    let kind = downstream.as_ref().and_then(current).map_or(255, |k| k.index() as u8);
                    Some((4, kind))
                } else if heartbeat {
                    probe = Some(Instant::now());
                    Some((3, 0))
                } else {
                    None
                };
                let bytes = batch(ack, control, s.tx.next_frame(block));
                if s.tx.in_flight() {
                    outstanding.get_or_insert_with(Instant::now);
                }
                permit.send(Outgoing::Data(bytes));
            }
            candidate = candidates.join_next(), if !candidates.is_empty() => {
                match candidate {
                    Some(Ok(Ok(Ok(Candidate::Recovery(wire))))) => return Ok(End::Switch(wire)),
                    Some(Ok(Ok(Ok(Candidate::Planned(nonce, kind, wire))))) if !s.eof => {
                        let Ok(reader) = queue_fence(&out, nonce, wire).await else { return Ok(End::Failed) };
                        crossing = Some(Crossing {
                            nonce, kind, reader, deadline: Instant::now() + Duration::from_secs(4)
                        });
                    }
                    _ => retry = Instant::now() + Duration::from_secs(30),
                }
            }
            _ = tick.tick() => {
                if crossing.as_ref().is_some_and(|p| Instant::now() > p.deadline) {
                    return Ok(End::Failed)
                }
                if dialer.is_none() {
                    let mut standby = s.standby.lock().unwrap();
                    if standby.as_ref().is_some_and(|p| Instant::now() > p.expires) {
                        standby.take();
                    }
                }
                if !s.pending.is_empty() { continue }
                if last_in.elapsed() > Duration::from_secs(10) { return Ok(End::Failed) }
                let Some((link, id)) = dialer else { continue };
                let link = link.latest();
                bulk_kib = link.dial.budget.bulk_kib.unwrap_or(16);
                if crossing.is_some() || !candidates.is_empty() || Instant::now() < retry { continue }
                let active = current(&s.route).context("missing active route")?;
                let other = active.other();
                let stalled = outstanding.is_some_and(|t| t.elapsed() > Duration::from_secs(2))
                    && last_in.elapsed() > Duration::from_secs(2);
                let hold = bulk_kib > 0 && s.traffic.hold(Instant::now());
                let preferred = started.elapsed() > Duration::from_secs(60)
                    && link.quality.lock().unwrap().follow_preference(active, hold);
                if (stalled || preferred) && link.quality.lock().unwrap().rtt(other) != u16::MAX {
                    let epoch = s.epoch;
                    candidates.spawn(async move {
                        timeout(Duration::from_secs(3), prepare_switch(link, id, epoch, other, stalled)).await
                    });
                }
            }
        }
    }
}

// Transfer ownership to the logical session before advertising the ACK.
// The retained suffix survives cancellation of the path and partial local writes.
fn accept_payload(rx: &mut Receiver, epoch: u64, tag: u8, mut body: BytesMut) -> Result<BytesMut> {
    ensure!(body.len() >= 8, "short data frame");
    let offset = body.get_u64();
    let frame = if tag == 0 {
        ensure!(!body.is_empty());
        Frame::Data {
            offset,
            bytes: &body,
        }
    } else {
        ensure!(body.is_empty());
        Frame::Finish { offset }
    };
    let mut accepted = 0;
    rx.deliver(
        epoch,
        frame,
        |data| {
            accepted = data.len();
            Ok(accepted)
        },
        || Ok(()),
    )?;
    body.advance(body.len() - accepted);
    Ok(body)
}
