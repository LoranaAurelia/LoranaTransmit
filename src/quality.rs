use crate::transport::{Dial, PathKind, Wire};
use PathKind::{Hy2, Tcp};
use anyhow::Result;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

pub const UNKNOWN: u16 = u16::MAX;
pub const PROBE: u8 = 3;
pub fn ms(d: Duration) -> u16 {
    d.as_millis().min(65534) as u16
}
pub fn get(b: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([b[i], b[i + 1]])
}
pub fn put(b: &mut [u8], i: usize, n: u16) {
    b[i..i + 2].copy_from_slice(&n.to_be_bytes())
}
#[derive(Default)]
struct Samples {
    times: VecDeque<u16>,
    last: Option<Instant>,
    failures: u8,
    remote: [u8; 24],
}
impl Samples {
    fn fresh(&self) -> bool {
        self.last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(45))
            && self.failures < 2
    }
    fn metrics(&self) -> (u16, u16) {
        if !self.fresh() {
            return (UNKNOWN, UNKNOWN);
        }
        let n = self.times.len().max(1) as u32;
        let avg = self.times.iter().map(|v| *v as u32).sum::<u32>() / n;
        let jitter = self
            .times
            .iter()
            .zip(self.times.iter().skip(1))
            .map(|(a, b)| a.abs_diff(*b) as u32)
            .sum::<u32>()
            / (n - 1).max(1);
        (avg as u16, jitter as u16)
    }
    fn score(&self) -> u32 {
        if !self.fresh() {
            return u32::MAX;
        }
        let (rtt, jitter) = self.metrics();
        let tail = self.times.iter().max().copied().unwrap_or(rtt);
        rtt as u32 + 2 * jitter as u32 + tail as u32 + 500 * self.failures as u32
    }
}
pub struct Quality {
    samples: [Samples; 2],
    preferred: Option<PathKind>,
    active: PathKind,
    wins: u8,
    changed: Instant,
    pub switches: u64,
    pub failures: u64,
    pub migrations: u64,
    pub handoffs: u64,
}
impl Quality {
    pub fn new(preferred: Option<PathKind>, default: PathKind) -> Self {
        Self {
            samples: Default::default(),
            preferred,
            active: preferred.unwrap_or(default),
            wins: 0,
            changed: Instant::now(),
            switches: 0,
            failures: 0,
            migrations: 0,
            handoffs: 0,
        }
    }
    fn select(&mut self, kind: PathKind) {
        if self.active != kind {
            self.active = kind;
            self.changed = Instant::now();
            self.switches += 1;
        }
        self.wins = 0;
    }
    fn observe(&mut self, kind: PathKind, result: Option<(u16, [u8; 24])>) {
        let s = &mut self.samples[kind.index()];
        if let Some((rtt, remote)) = result {
            if !s.fresh() {
                s.times.clear()
            }
            if s.times.len() == 12 {
                s.times.pop_front();
            }
            s.times.push_back(rtt);
            s.remote = remote;
            s.last = Some(Instant::now());
            s.failures = 0;
        } else {
            s.failures = s.failures.saturating_add(1);
            self.failures += 1;
        }
        let other = self.active.other();
        let a = &self.samples[self.active.index()];
        let b = &self.samples[other.index()];
        if !b.fresh() {
            self.wins = 0;
            return;
        }
        if !a.fresh() {
            if a.failures > 0 || a.last.is_some() {
                self.select(other)
            }
            return;
        }
        // The first pair of comparable samples is available before most logins.
        // Favor HY2 for the initial world download while respecting a better TCP path.
        if self.preferred.is_none()
            && self.switches == 0
            && self.changed.elapsed() < Duration::from_secs(5)
        {
            let tcp = self.samples[Tcp.index()].score();
            let hy = self.samples[Hy2.index()].score();
            let choice = if self.allow_bulk_hy2() && hy <= tcp + tcp / 10 + 10 {
                Hy2
            } else {
                Tcp
            };
            self.select(choice);
            return;
        }
        if self.changed.elapsed() < Duration::from_secs(60) || kind != other {
            return;
        }
        let better = self.preferred.map_or_else(
            || b.score().saturating_add(16) * 100 < a.score() * 85,
            |p| p == other,
        );
        self.wins = if better { self.wins + 1 } else { 0 };
        if self.wins >= 3 {
            self.select(other)
        }
    }
    pub fn allow_bulk_hy2(&self) -> bool {
        let tcp = &self.samples[Tcp.index()];
        let hy = &self.samples[Hy2.index()];
        if self.preferred.is_some() || !tcp.fresh() || !hy.fresh() || hy.failures > 0 {
            return false;
        }
        let (t, tj) = tcp.metrics();
        let (h, hj) = hy.metrics();
        h <= t.saturating_add(35.max(t / 4)) && hj <= tj.saturating_add(15)
    }
    // A completed lobby download is not a reason by itself to switch back.
    // Keep a healthy session on HY2 until TCP has a meaningful advantage.
    pub fn follow_preference(&self, current: PathKind, hold: bool) -> bool {
        if current == self.active || !self.samples[self.active.index()].fresh() {
            return false;
        }
        if self.preferred.is_some() || current == Tcp {
            return true;
        }
        if hold && self.allow_bulk_hy2() {
            return false;
        }
        let hy = &self.samples[Hy2.index()];
        let tcp = &self.samples[Tcp.index()];
        !hy.fresh() || (tcp.score() + 16) * 100 < hy.score() * 85
    }
    pub fn migrated(&mut self, from: PathKind, to: PathKind, session_only: bool) {
        self.migrations += 1;
        if session_only {
            self.handoffs += 1;
        }
        if !session_only && from == self.active && to != from {
            self.select(to)
        }
    }
    pub fn active(&self) -> PathKind {
        self.active
    }
    pub fn rtt(&self, kind: PathKind) -> u16 {
        self.samples[kind.index()].metrics().0
    }
    pub(crate) fn exit_features(&self) -> Option<u8> {
        self.samples
            .iter()
            .filter(|s| s.fresh() && s.remote[0] == 2)
            .max_by_key(|s| s.last)
            .map(|s| s.remote[3])
    }
    pub fn remote(&self) -> Option<[u8; 24]> {
        let s = &self.samples[self.active.index()];
        if !s.fresh() {
            return None;
        }
        let mut b = s.remote;
        let age = get(&b, 12).saturating_add(s.last?.elapsed().as_secs().min(65535) as u16);
        put(&mut b, 12, age);
        if age > 45 {
            b[1] = 4;
            put(&mut b, 22, UNKNOWN)
        }
        Some(b)
    }
    pub fn fill(&self, b: &mut [u8; 24]) {
        let mut flags = if self.active == Hy2 { 4 } else { 0 };
        for (kind, index) in [(Hy2, 14), (Tcp, 18)] {
            let (r, j) = self.samples[kind.index()].metrics();
            if r != UNKNOWN {
                flags |= 1 << kind.index()
            }
            put(b, index, r);
            put(b, index + 2, j);
        }
        b[2] = flags;
        if let Some(remote) = self.remote() {
            b[1] = if remote[1] == 1 && flags & 3 != 3 {
                2
            } else {
                remote[1]
            };
            put(b, 12, get(&remote, 12));
            put(b, 22, get(&remote, 22));
        } else {
            // An expired sample is inconclusive. Repeated failures on both
            // paths are a measured outage and count towards availability.
            b[1] = if self.samples.iter().all(|s| s.failures >= 2) {
                3
            } else {
                4
            };
            put(b, 12, UNKNOWN);
            put(b, 22, UNKNOWN)
        }
    }
}
type Request = oneshot::Sender<bool>;

pub type Generation = Arc<Mutex<std::sync::Weak<Link>>>;
pub struct Link {
    pub(crate) generation: Generation,
    stop: CancellationToken,
    sampled: Arc<tokio::sync::Notify>,
    pub dial: Arc<Dial>,
    pub quality: Arc<Mutex<Quality>>,
    probes: [mpsc::Sender<Request>; 2],
}
impl Link {
    pub fn start(dial: Dial, preferred: Option<PathKind>, default: PathKind) -> Arc<Self> {
        Self::with_generation(dial, preferred, default, Generation::default())
    }
    pub fn activate(self: &Arc<Self>) {
        let mut generation = self.generation.lock().unwrap();
        if let Some(previous) = generation.upgrade() {
            if Arc::ptr_eq(&previous, self) {
                return;
            }
            previous.stop.cancel();
            let old = previous.quality.lock().unwrap();
            let mut next = self.quality.lock().unwrap();
            next.switches += old.switches;
            next.failures += old.failures;
            next.migrations += old.migrations;
            next.handoffs += old.handoffs;
        }
        *generation = Arc::downgrade(self);
    }
    pub fn latest(self: &Arc<Self>) -> Arc<Self> {
        self.generation
            .lock()
            .unwrap()
            .upgrade()
            .unwrap_or_else(|| self.clone())
    }
    pub fn with_generation(
        dial: Dial,
        preferred: Option<PathKind>,
        default: PathKind,
        generation: Generation,
    ) -> Arc<Self> {
        let dial = Arc::new(dial);
        let quality = Arc::new(Mutex::new(Quality::new(preferred, default)));
        let stop = CancellationToken::new();
        let sampled = Arc::new(tokio::sync::Notify::new());
        let probes = [Tcp, Hy2].map(|kind| {
            let (tx, rx) = mpsc::channel(64);
            let task = monitor(dial.clone(), quality.clone(), kind, rx, sampled.clone());
            let retired = stop.clone();
            tokio::spawn(async move { retired.run_until_cancelled(task).await });
            tx
        });
        Arc::new(Self {
            generation,
            stop,
            sampled,
            dial,
            quality,
            probes,
        })
    }
    pub fn active(&self) -> PathKind {
        self.quality.lock().unwrap().active()
    }
    pub async fn initial(&self) -> PathKind {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(150);
        loop {
            let notified = self.sampled.notified();
            {
                let q = self.quality.lock().unwrap();
                if q.preferred.is_some()
                    || q.changed.elapsed() >= Duration::from_secs(1)
                    || q.samples.iter().all(|s| s.last.is_some() || s.failures > 0)
                {
                    return q.active();
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let q = self.quality.lock().unwrap();
                return if q.samples[q.active().other().index()].fresh() {
                    q.active().other()
                } else {
                    q.active()
                };
            }
        }
    }
    pub async fn ping(self: &Arc<Self>) -> Result<()> {
        let link = self.latest();
        let first = link.active();
        timeout(Duration::from_secs(4), async {
            for kind in [first, first.other()] {
                let (tx, rx) = oneshot::channel();
                if link.probes[kind.index()].try_send(tx).is_ok() && rx.await.unwrap_or(false) {
                    return Ok(());
                }
            }
            anyhow::bail!("exit unavailable")
        })
        .await?
    }
}
async fn sample(wire: &mut Option<Wire>, dial: &Dial, kind: PathKind) -> Result<(u16, [u8; 24])> {
    if wire.is_none() {
        let mut w = dial.open(kind).await?;
        w.write_u8(PROBE).await?;
        w.flush().await?;
        *wire = Some(w);
    }
    let w = wire.as_mut().unwrap();
    let start = Instant::now();
    w.write_u8(1).await?;
    w.flush().await?;
    let mut b = [0; 24];
    w.read_exact(&mut b).await?;
    Ok((ms(start.elapsed()), b))
}
async fn monitor(
    dial: Arc<Dial>,
    quality: Arc<Mutex<Quality>>,
    kind: PathKind,
    mut rx: mpsc::Receiver<Request>,
    sampled: Arc<tokio::sync::Notify>,
) {
    let mut wire = None;
    let mut observed = Instant::now();
    let mut delay = Duration::ZERO;
    loop {
        let request = tokio::select! {
            r=rx.recv()=>match r{Some(v)=>Some(v),None=>return},
            _=tokio::time::sleep(delay)=>None,
        };
        // Only requests already waiting when this round trip starts may
        // share it. Later arrivals must observe their own trip to the exit.
        let mut replies: Vec<_> = request.into_iter().collect();
        for _ in 0..rx.len() {
            if let Ok(reply) = rx.try_recv() {
                replies.push(reply)
            }
        }
        let opening = wire.is_none();
        if opening {
            observed = Instant::now();
        }
        let result = timeout(Duration::from_secs(3), sample(&mut wire, &dial, kind))
            .await
            .ok()
            .and_then(Result::ok);
        if result.is_none() {
            wire = None;
            if kind == Hy2 {
                dial.invalidate_udp(observed);
            }
        }
        if opening && result.is_some() {
            observed = Instant::now();
        }
        let mut q = quality.lock().unwrap();
        q.observe(kind, result);
        sampled.notify_waiters();
        let failed = q.samples[kind.index()].failures;
        delay = Duration::from_secs(if failed > 0 {
            (1u64 << failed.min(5)).min(30)
        } else if q.active() == kind {
            5
        } else {
            20
        });
        for reply in replies {
            let _ = reply.send(result.is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replacement_stops_retired_probes_and_preserves_counters() {
        let generation = Generation::default();
        let make_link = || {
            let dial = Dial::new(
                "127.0.0.1:1".parse().unwrap(),
                "localhost".into(),
                None,
                String::new(),
                Default::default(),
            )
            .unwrap();
            let (tcp, _) = mpsc::channel(1);
            let (hy2, _) = mpsc::channel(1);
            Arc::new(Link {
                generation: generation.clone(),
                stop: CancellationToken::new(),
                sampled: Default::default(),
                dial: Arc::new(dial),
                quality: Arc::new(Mutex::new(Quality::new(None, Tcp))),
                probes: [tcp, hy2],
            })
        };
        let old = make_link();
        old.activate();
        old.quality.lock().unwrap().migrated(Tcp, Hy2, false);
        let new = make_link();
        new.activate();
        new.activate();
        assert!(old.stop.is_cancelled());
        assert!(!new.stop.is_cancelled());
        assert!(Arc::ptr_eq(&old.latest(), &new));
        assert_eq!(new.quality.lock().unwrap().migrations, 1);
    }

    #[test]
    fn cold_login_prefers_hy2_only_for_comparable_paths() {
        for (hy_ms, expected) in [(84, Hy2), (170, Tcp)] {
            let mut q = Quality::new(None, Tcp);
            q.observe(Tcp, Some((80, [0; 24])));
            q.observe(Hy2, Some((hy_ms, [0; 24])));
            assert_eq!(q.active(), expected);
        }
    }
    #[test]
    fn bulk_requires_healthy_hy2_and_keeps_the_node_preference() {
        for preferred in [None, Some(Tcp)] {
            let mut q = Quality::new(preferred, Tcp);
            q.changed -= Duration::from_secs(10);
            q.observe(Tcp, Some((80, [0; 24])));
            assert!(!q.allow_bulk_hy2());
            q.observe(Hy2, Some((90, [0; 24])));
            assert_eq!(q.allow_bulk_hy2(), preferred.is_none());
            assert_eq!(q.follow_preference(Hy2, false), preferred.is_some());
            q.migrated(Tcp, Hy2, true);
            assert_eq!(q.active(), Tcp);
            q.observe(Hy2, Some((300, [0; 24])));
            assert!(!q.allow_bulk_hy2());
            assert!(q.follow_preference(Hy2, true));
        }
    }
    #[test]
    fn confirmed_dual_outage_is_distinct_from_missing_samples() {
        let mut q = Quality::new(None, Tcp);
        let mut status = [0; 24];
        q.fill(&mut status);
        assert_eq!(status[1], 4);
        for kind in [Tcp, Hy2, Tcp, Hy2] {
            q.observe(kind, None)
        }
        q.fill(&mut status);
        assert_eq!(status[1], 3);
        assert_eq!(status[2] & 3, 0);
        let mut target = [0; 24];
        target[1] = 1;
        q.observe(Hy2, Some((42, target)));
        q.fill(&mut status);
        assert_eq!(status[1], 2);
        assert_eq!(status[2] & 3, 2);
    }
    #[test]
    fn stable_path_wins_after_hysteresis_even_with_higher_typical_rtt() {
        let mut q = Quality::new(None, Tcp);
        for n in [80, 80, 400, 80, 80, 80] {
            q.observe(Tcp, Some((n, [0; 24])));
        }
        q.changed -= Duration::from_secs(61);
        for _ in 0..2 {
            q.observe(Hy2, Some((135, [0; 24])));
        }
        assert_eq!(q.active(), Tcp);
        q.observe(Hy2, Some((135, [0; 24])));
        assert_eq!(q.active(), Hy2);
        assert_eq!(q.switches, 1);
    }

    #[test]
    fn manual_preference_yields_on_failure_and_stale_samples_expire() {
        let mut q = Quality::new(Some(Hy2), Tcp);
        q.observe(Hy2, Some((10, [0; 24])));
        q.observe(Tcp, Some((80, [0; 24])));
        q.observe(Hy2, None);
        q.observe(Hy2, None);
        assert_eq!(q.active(), Tcp);
        q.samples[0].last = Some(Instant::now() - Duration::from_secs(46));
        assert_eq!(q.rtt(Tcp), UNKNOWN);
        assert!(q.remote().is_none());
    }
}
