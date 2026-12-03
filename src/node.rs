use crate::{
    access,
    budget::{Budget, Limiter},
    minecraft,
    quality::{Link, PROBE, UNKNOWN, ms, put},
    session,
    transport::{self, Dial, PathKind, Wire},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU16, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tcp_info_analogs::TcpInfoExt;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub address: String,
    pub name: String,
    pub cert: Option<PathBuf>,
    pub key: String,
    pub prefer: Option<PathKind>,
    #[serde(default)]
    pub budget: Budget,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    host: String,
    pub port: u16,
    #[serde(default)]
    srv: bool,
    pub virtual_host: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub name: String,
    listen: SocketAddr,
    cert: PathBuf,
    key: PathBuf,
    monitor_key: String,
    node_key: Option<String>,
    #[serde(default)]
    access_log: access::Settings,
    #[serde(default)]
    node_keys: BTreeMap<String, String>,
    exit: Option<Peer>,
    pub target: Option<Target>,
    pub max_players: usize,
    #[serde(default)]
    listen_budget: Budget,
    #[serde(default)]
    pub motd: Motd,
    pub(crate) report: Option<crate::report::Report>,
}
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Motd {
    pub summary: String,
    pub environments: Vec<String>,
    pub markup: Option<String>,
    pub offline_markup: Option<String>,
    pub version: String,
    pub protocol: Option<i32>,
    pub description: Value,
    pub offline: Option<Value>,
    pub show_names: bool,
    pub show_player_latency: bool,
    pub sample_limit: usize,
    pub sample_header: Vec<String>,
    pub sample_footer: Vec<String>,
    icon: Option<PathBuf>,
    #[serde(skip)]
    pub icon_data: Option<String>,
}
impl Default for Motd {
    fn default() -> Self {
        Self {
            summary: String::new(),
            environments: Vec::new(),
            markup: None,
            offline_markup: None,
            version: "LoranaTransmit".into(),
            protocol: None,
            description: json!({"text":"","extra":[{"text":"{node}","gradient":["#43dfab","#55aaff"]},{"text":"\n{route} · {state} · {online}/{max}","color":"gray"}]}),
            offline: None,
            show_names: false,
            show_player_latency: true,
            sample_limit: 12,
            sample_header: Vec::new(),
            sample_footer: Vec::new(),
            icon: None,
            icon_data: None,
        }
    }
}
fn config(path: &Path) -> Result<Config> {
    let source = std::fs::read_to_string(path)?;
    let source = source.trim_start_matches('\u{feff}');
    let mut c: Config = if path.extension().is_some_and(|ext| ext == "json") {
        serde_json::from_str(source)
            .map_err(|err| anyhow::anyhow!("invalid JSON at line {}", err.line()))?
    } else {
        toml::from_str(source).map_err(|_| anyhow::anyhow!("invalid TOML configuration"))?
    };
    let base = path.parent().unwrap_or(Path::new("."));
    c.cert = base.join(c.cert);
    c.key = base.join(c.key);
    ensure!((1..=10000).contains(&c.max_players));
    ensure!(
        c.monitor_key.len() >= 24 && c.monitor_key.len() <= 255,
        "monitor_key needs 24–255 bytes"
    );
    ensure!(
        c.exit.is_some() != c.target.is_some(),
        "configure exactly one exit or target"
    );
    let valid_key = |key: &str| {
        (24..=255).contains(&key.len())
            && key.bytes().all(|b| b.is_ascii_graphic())
            && key != c.monitor_key
    };
    if let Some(p) = &mut c.exit {
        p.cert = p.cert.as_ref().map(|v| base.join(v));
        ensure!(
            valid_key(&p.key),
            "use a separate printable node key (24–255 bytes)"
        );
    } else {
        c.access_log.validate()?;
        if let Some(key) = c.node_key.take() {
            ensure!(
                c.node_keys.insert("default".into(), key).is_none(),
                "duplicate default node identity"
            );
        }
        ensure!(!c.node_keys.is_empty(), "at least one node key is required");
        let mut unique = std::collections::HashSet::new();
        for (name, key) in &c.node_keys {
            ensure!(
                !name.trim().is_empty()
                    && name.len() <= 128
                    && !name.chars().any(char::is_control)
                    && valid_key(key)
                    && unique.insert(key),
                "invalid or duplicate node key"
            );
        }
        let target = c.target.as_ref().context("missing target")?;
        ensure!(
            !target.host.trim().is_empty() && target.port != 0,
            "invalid target"
        );
    }
    if let Some(report) = &mut c.report {
        let exit = c.exit.as_ref().context("only relays publish status")?;
        ensure!(
            report.key != c.monitor_key && report.key != exit.key,
            "use an independent reporting credential"
        );
        report.prepare(base)?;
    }
    ensure!(
        c.motd.sample_header.len() + c.motd.sample_footer.len() <= 12
            && c.motd
                .sample_header
                .iter()
                .chain(&c.motd.sample_footer)
                .all(|s| s.chars().count() <= 96 && !s.chars().any(char::is_control)),
        "invalid player list notes"
    );
    if let Some(icon) = &c.motd.icon {
        let bytes = std::fs::read(base.join(icon))?;
        ensure!(
            bytes.len() <= 18000
                && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                && bytes.get(16..24) == Some(&[0, 0, 0, 64, 0, 0, 0, 64]),
            "expected 64x64 PNG up to 18000 bytes"
        );
        c.motd.icon_data = Some(format!("data:image/png;base64,{}", STANDARD.encode(bytes)));
    }
    ensure!(
        c.motd.summary.len() <= 1024
            && c.motd.environments.len() <= 16
            && c.motd
                .environments
                .iter()
                .all(|s| !s.trim().is_empty() && s.len() <= 80),
        "invalid node metadata"
    );
    if let Some(text) = &c.motd.markup {
        c.motd.description = crate::markup::parse(text)?;
    }
    if let Some(text) = &c.motd.offline_markup {
        c.motd.offline = Some(crate::markup::parse(text)?);
    }
    for template in std::iter::once(&c.motd.description).chain(c.motd.offline.iter()) {
        let mut sample = template.clone();
        crate::markup::expand(
            &mut sample,
            &[
                ("{node}", c.name.clone()),
                ("{state}", "degraded".into()),
                ("{exit}", "65534 ms".into()),
                ("{target}", "65534 ms".into()),
            ],
        );
        let icon = c.motd.icon_data.as_ref().map_or(0, String::len);
        ensure!(
            serde_json::to_vec(&sample)?.len() + icon + c.motd.version.len() + 512 < 32767,
            "rendered MOTD exceeds Minecraft limit"
        );
    }
    Ok(c)
}
type Players = Arc<Mutex<BTreeMap<u64, (String, Arc<AtomicU16>)>>>;
type Cache = Option<(Instant, u32, Arc<Vec<u8>>)>;
pub struct Node {
    pub config: Config,
    live: Arc<RwLock<std::sync::Weak<Node>>>,
    pub cache: Mutex<Cache>,
    pub link: Option<Arc<Link>>,
    pub players: Players,
    pub next: Arc<AtomicU64>,
    admitted: Arc<std::sync::atomic::AtomicUsize>,
    started: Instant,
    target_sample: Mutex<Option<(Instant, u16)>>,
    pub(crate) access: Option<access::Log>,
    registry: session::Registry,
    quic_config: quinn::ServerConfig,
    tls: tokio_rustls::TlsAcceptor,
    total: Limiter,
    inbound: Limiter,
    connections: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    dns: Option<hickory_resolver::TokioResolver>,
}
pub struct Slot(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
impl Node {
    pub fn admit(&self) -> Option<Slot> {
        self.admitted
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < self.config.max_players).then_some(n + 1)
            })
            .ok()?;
        Some(Slot(self.admitted.clone()))
    }
    fn current(&self) -> Result<Arc<Self>> {
        self.live
            .read()
            .unwrap()
            .upgrade()
            .context("listener stopped")
    }
    fn principal(&self, key: &[u8]) -> Option<&str> {
        if self.link.is_some() {
            return transport::matches(key, transport::PUBLIC.as_bytes()).then_some("player");
        }
        self.config
            .node_keys
            .iter()
            .find(|(_, expected)| transport::matches(key, expected.as_bytes()))
            .map(|(name, _)| name.as_str())
    }
    pub fn snapshot(&self) -> [u8; 24] {
        let mut b = [0; 24];
        b[0] = if self.link.is_some() { 1 } else { 2 };
        b[4..8].copy_from_slice(&(self.players.lock().unwrap().len() as u32).to_be_bytes());
        b[8..12].copy_from_slice(&(self.started.elapsed().as_secs() as u32).to_be_bytes());
        b[12..].fill(255);
        if let Some(link) = &self.link {
            link.quality.lock().unwrap().fill(&mut b)
        } else if let Some((at, rtt)) = *self.target_sample.lock().unwrap() {
            b[1] = if at.elapsed().as_secs() > 45 {
                4
            } else if rtt == UNKNOWN {
                3
            } else {
                1
            };
            put(&mut b, 12, at.elapsed().as_secs().min(65535) as u16);
            if b[1] == 1 {
                put(&mut b, 22, rtt)
            }
        }
        b
    }
    pub async fn dial_target(&self) -> Result<TcpStream> {
        let t = self.config.target.as_ref().context("no target")?;
        let mut destinations = Vec::new();
        if let Some(dns) = &self.dns {
            let name = format!("_minecraft._tcp.{}.", t.host.trim_end_matches('.'));
            match dns.srv_lookup(name).await {
                Ok(records) => {
                    let mut records: Vec<_> = records.iter().collect();
                    while let Some(priority) = records.iter().map(|r| r.priority()).min() {
                        let total: u64 = records
                            .iter()
                            .filter(|r| r.priority() == priority)
                            .map(|r| r.weight() as u64)
                            .sum();
                        let mut pick = rand::random_range(0..total.max(1));
                        let i = records
                            .iter()
                            .position(|r| {
                                if r.priority() != priority {
                                    return false;
                                }
                                if total == 0 || pick < r.weight() as u64 {
                                    return true;
                                }
                                pick -= r.weight() as u64;
                                false
                            })
                            .unwrap();
                        let r = records.remove(i);
                        ensure!(!r.target().is_root(), "service unavailable");
                        destinations.push((r.target().to_utf8(), r.port()));
                    }
                }
                Err(e) if e.is_no_records_found() => (),
                Err(e) => return Err(e.into()),
            }
        }
        if destinations.is_empty() {
            destinations.push((t.host.clone(), t.port))
        }
        for (host, port) in destinations {
            if let Ok(addresses) = tokio::net::lookup_host((host.as_str(), port)).await {
                for address in addresses.take(8) {
                    let start = Instant::now();
                    if let Ok(Ok(socket)) =
                        timeout(Duration::from_secs(3), TcpStream::connect(address)).await
                    {
                        transport::game_socket(&socket)?;
                        let rtt = socket
                            .tcp_metrics()
                            .map(|v| ms(v.rtt))
                            .unwrap_or_else(|_| ms(start.elapsed()));
                        *self.target_sample.lock().unwrap() = Some((Instant::now(), rtt));
                        return Ok(socket);
                    }
                }
            }
        }
        bail!("configured target unavailable")
    }
    async fn monitor(&self, mut w: Wire, public_probe: bool, key: &[u8]) -> Result<()> {
        let mut previous = None::<Value>;
        loop {
            let op = timeout(Duration::from_secs(65), w.read_u8()).await??;
            let node = self.current()?;
            if public_probe {
                ensure!(op == 1 && node.principal(key).is_some());
                let mut snapshot = node.snapshot();
                if node.link.is_some() {
                    // The game companion needs only path RTTs and sample age.
                    snapshot[..12].fill(0);
                    for offset in [16, 20] {
                        put(&mut snapshot, offset, UNKNOWN);
                    }
                } else if node.config.access_log.enabled() {
                    // Private exit probe only. Legacy peers leave this reserved byte zero.
                    snapshot[3] |= minecraft::PLAYER_ADDRESS;
                }
                w.write_all(&snapshot).await?;
            } else {
                ensure!(
                    transport::matches(key, node.config.monitor_key.as_bytes()),
                    "monitor authorization expired"
                );
                match op {
                    1 => w.write_u8(0x81).await?,
                    2 => w.write_all(&node.snapshot()).await?,
                    3 => {
                        let mut detail = Vec::new();
                        if let Some(link) = &node.link {
                            let q = link.quality.lock().unwrap();
                            for (tag, n) in [
                                (1u8, q.switches),
                                (2, q.failures),
                                (3, q.migrations),
                                (4, q.handoffs),
                            ] {
                                detail.extend([tag, 8]);
                                detail.extend(n.to_be_bytes());
                            }
                        }
                        w.write_u16(detail.len() as u16).await?;
                        w.write_all(&detail).await?;
                    }
                    4 => {
                        let current = minecraft::metadata(&node)?;
                        if previous.as_ref() == Some(&current) {
                            w.write_u32(0).await?;
                        } else {
                            let mut update = current.clone();
                            if previous
                                .as_ref()
                                .is_some_and(|old| old["icon"] == current["icon"])
                            {
                                update.as_object_mut().unwrap().remove("icon");
                            }
                            let bytes = serde_json::to_vec(&update)?;
                            ensure!(bytes.len() <= 65536, "metadata too large");
                            w.write_u32(bytes.len() as u32).await?;
                            w.write_all(&bytes).await?;
                            previous = Some(current);
                        }
                    }
                    _ => bail!("unknown query"),
                }
            }
            w.flush().await?;
        }
    }
    async fn tunnel(
        self: Arc<Self>,
        mut w: Wire,
        kind: PathKind,
        key: &[u8],
        peer: IpAddr,
    ) -> Result<()> {
        let op = timeout(Duration::from_secs(5), w.read_u8()).await??;
        let node = self.current()?;
        let principal = node
            .principal(key)
            .context("node authorization failed")?
            .to_owned();
        if op == PROBE {
            return node.monitor(w, true, key).await;
        }
        let Some((app, route)) = timeout(
            Duration::from_secs(5),
            node.registry.accept(
                w,
                op,
                principal.clone(),
                kind,
                node.config.max_players + 16,
                node.config.listen_budget.window(),
            ),
        )
        .await??
        else {
            return Ok(());
        };
        if node.link.is_some() {
            minecraft::relay(node, Box::new(app), route.rtt.clone(), Some(route), peer).await
        } else {
            minecraft::exit(node, Box::new(app), &principal, peer).await
        }
    }
    async fn tcp(self: Arc<Self>, socket: TcpStream) -> Result<()> {
        transport::game_socket(&socket)?;
        let peer = socket.peer_addr()?.ip();
        let mut first = [0; 2];
        timeout(Duration::from_secs(4), async {
            loop {
                match socket.peek(&mut first).await? {
                    0 => bail!("empty connection"),
                    1 => tokio::time::sleep(Duration::from_millis(2)).await,
                    _ => return Ok(()),
                }
            }
        })
        .await??;
        if first == [22, 3] {
            let tls = timeout(Duration::from_secs(5), self.tls.accept(socket)).await??;
            let health = match tls.get_ref().1.alpn_protocol() {
                Some(transport::HEALTH) => true,
                Some(transport::GAME) => false,
                _ => bail!("unknown service"),
            };
            let mut wire: Wire = Box::new(tls);
            let key = timeout(Duration::from_secs(4), transport::read_key(&mut wire)).await??;
            let node = self.current()?;
            if health {
                ensure!(
                    transport::matches(&key, node.config.monitor_key.as_bytes()),
                    "monitor authorization failed"
                );
                node.monitor(wire, false, &key).await
            } else {
                ensure!(node.principal(&key).is_some(), "node authorization failed");
                node.tunnel(wire, PathKind::Tcp, &key, peer).await
            }
        } else {
            ensure!(self.link.is_some(), "exit requires authenticated transport");
            let socket = socket.into_std()?;
            let sampler = socket.try_clone()?;
            let rtt = Arc::new(AtomicU16::new(UNKNOWN));
            let game = minecraft::relay(
                self,
                Box::new(TcpStream::from_std(socket)?),
                rtt.clone(),
                None,
                peer,
            );
            tokio::pin!(game);
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            loop {
                tokio::select! {
                    result=&mut game=>return result,
                    _=tick.tick()=>rtt.store(sampler.tcp_metrics().map(|v|ms(v.rtt)).unwrap_or(UNKNOWN),Ordering::Relaxed)
                }
            }
        }
    }
    async fn quic(self: Arc<Self>, incoming: quinn::Incoming) -> Result<()> {
        let (conn, _http, peer, key) = timeout(
            Duration::from_secs(8),
            transport::accept_auth(
                incoming,
                self.quic_config.clone(),
                |key| self.principal(key).is_some(),
                self.config.listen_budget,
            ),
        )
        .await??;
        let inbound_peer = self.config.listen_budget.inbound_peer();
        loop {
            let pair = conn.accept_bi().await?;
            let Ok(permit) = self.streams.clone().try_acquire_owned() else {
                continue;
            };
            let node = self.current()?;
            if node.principal(&key).is_none() {
                conn.close(0u32.into(), b"authorization expired");
                break;
            }
            let key = key.clone();
            let address = conn.remote_address().ip();
            let limit = peer.clone();
            let receive = inbound_peer.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(Ok(w)) = timeout(
                    Duration::from_secs(5),
                    transport::accept_stream(
                        pair,
                        node.total.clone(),
                        limit,
                        node.inbound.clone(),
                        receive,
                    ),
                )
                .await
                {
                    let _ = node.tunnel(w, PathKind::Hy2, &key, address).await;
                }
            });
        }
        Ok(())
    }
}
type Stamp = Option<(std::time::SystemTime, u64)>;
fn stamp(path: &Path) -> Stamp {
    let info = std::fs::metadata(path).ok()?;
    Some((info.modified().ok()?, info.len()))
}
fn inputs(path: &Path, c: &Config) -> Vec<Stamp> {
    let mut files = vec![stamp(path), stamp(&c.cert), stamp(&c.key)];
    files.push(
        c.exit
            .as_ref()
            .and_then(|p| p.cert.as_deref())
            .and_then(stamp),
    );
    if let Some(icon) = &c.motd.icon {
        files.push(stamp(&path.parent().unwrap_or(Path::new(".")).join(icon)));
    }
    if let Some(ca) = c.report.as_ref().and_then(|r| r.ca.as_ref()) {
        files.push(stamp(ca));
    }
    files
}

struct Candidate {
    node: Arc<Node>,
    stamps: Vec<Stamp>,
    sockets: Option<(TcpListener, quinn::Endpoint)>,
}
async fn prepare(
    path: &Path,
    relay: bool,
    previous: Option<(&Arc<Node>, &[Stamp])>,
) -> Result<Candidate> {
    let before = stamp(path);
    let c = config(path)?;
    ensure!(relay == c.exit.is_some(), "wrong role for config");
    let stamps = inputs(path, &c);
    ensure!(before == stamps[0], "configuration changed during read");
    let old = previous.map(|(node, _)| node);
    let (tls, quic) = transport::server(&c.cert, &c.key)?;
    let sockets = if old.is_some_and(|n| n.config.listen == c.listen) {
        None
    } else {
        let listener = TcpListener::bind(c.listen).await?;
        let udp = quinn::Endpoint::server(quic.clone(), listener.local_addr()?)?;
        Some((listener, udp))
    };
    let link = if let Some(p) = &c.exit {
        if let Some((n, old_stamps)) = previous
            && n.config.exit.as_ref() == Some(p)
            && old_stamps[3] == stamps[3]
        {
            n.link.clone()
        } else {
            let addr = tokio::net::lookup_host(&p.address)
                .await?
                .next()
                .context("exit address")?;
            let mut dial = Dial::new(
                addr,
                p.name.clone(),
                p.cert.as_deref(),
                p.key.clone(),
                p.budget,
            )?;
            if let Some(previous) = old.and_then(|n| n.link.as_ref()) {
                dial.share_totals(&previous.dial);
            }
            let generation = old
                .filter(|n| {
                    n.config.exit.as_ref().is_some_and(|old_peer| {
                        old_peer.name == p.name && old_peer.address == p.address
                    })
                })
                .and_then(|n| n.link.as_ref())
                .map(|l| l.generation.clone())
                .unwrap_or_default();
            Some(Link::with_generation(
                dial,
                p.prefer,
                PathKind::Hy2,
                generation,
            ))
        }
    } else {
        None
    };
    let dns = if c.target.as_ref().is_some_and(|t| t.srv) {
        Some(hickory_resolver::TokioResolver::builder_tokio()?.build())
    } else {
        None
    };
    ensure!(inputs(path, &c) == stamps, "inputs changed during reload");
    let n = c.max_players;
    let access = if relay {
        None
    } else if let Some(old) = old {
        old.access.clone()
    } else {
        Some(access::Log::start(path.parent().unwrap_or(Path::new(".")))?)
    };
    let node = Arc::new(Node {
        access,
        live: old.map(|n| n.live.clone()).unwrap_or_default(),
        cache: Mutex::new(None),
        link,
        players: old.map(|n| n.players.clone()).unwrap_or_default(),
        next: old
            .map(|n| n.next.clone())
            .unwrap_or_else(|| Arc::new(AtomicU64::new(1))),
        admitted: old.map(|n| n.admitted.clone()).unwrap_or_default(),
        started: old.map_or_else(Instant::now, |n| n.started),
        target_sample: Mutex::new(None),
        registry: old.map(|n| n.registry.clone()).unwrap_or_default(),
        quic_config: quic,
        tls,
        total: old
            .map(|n| n.total.clone())
            .unwrap_or_else(|| c.listen_budget.aggregate()),
        inbound: old
            .map(|n| n.inbound.clone())
            .unwrap_or_else(|| c.listen_budget.inbound()),
        connections: Arc::new(Semaphore::new(n * 3 + 64)),
        streams: Arc::new(Semaphore::new(n * 3 + 64)),
        dns,
        config: c,
    });
    Ok(Candidate {
        node,
        stamps,
        sockets,
    })
}
fn activate(node: &Arc<Node>, probes: &mut tokio::task::JoinSet<()>) {
    if let Some(log) = &node.access {
        log.configure(node.config.access_log);
    }
    let budget = node.config.listen_budget;
    node.total.configure(budget.send_kbps, budget.burst_kib);
    node.inbound
        .configure(budget.receive_kbps, budget.burst_kib);
    *node.live.write().unwrap() = Arc::downgrade(node);
    probes.abort_all();
    if let Some(link) = &node.link {
        link.dial.apply_budget();
        link.activate();
        if node.config.report.is_some() {
            probes.spawn(crate::report::run(node.clone()));
        }
    } else {
        let worker = node.clone();
        probes.spawn(async move {
            loop {
                if !matches!(
                    timeout(Duration::from_secs(8), worker.dial_target()).await,
                    Ok(Ok(_))
                ) {
                    *worker.target_sample.lock().unwrap() = Some((Instant::now(), UNKNOWN));
                }
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        });
    }
}
pub async fn run(path: PathBuf, relay: bool) -> Result<()> {
    let Candidate {
        mut node,
        mut stamps,
        sockets,
    } = prepare(&path, relay, None).await?;
    let (mut listener, mut udp) = sockets.context("missing listeners")?;
    let mut probes = tokio::task::JoinSet::new();
    activate(&node, &mut probes);
    println!("listening on {} TCP + UDP", listener.local_addr()?);
    let mut reload = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut reported = false;
    let stop = tokio::signal::ctrl_c();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = tick.tick(), if reload.is_empty() => {
                if inputs(&path,&node.config)!=stamps {
                    let path=path.clone();
                    let old=node.clone();
                    let prior=stamps.clone();
                    reload.spawn(async move {
                        timeout(Duration::from_secs(12),prepare(&path,relay,Some((&old,&prior)))).await?
                    });
                }
            }
            result = reload.join_next(), if !reload.is_empty() => {
                match result.context("reload task disappeared")?? {
                    Ok(candidate)=>{
                        if let Some(pair)=candidate.sockets {
                            (listener,udp)=pair;
                        }else{
                            udp.set_server_config(Some(candidate.node.quic_config.clone()));
                        }
                        // Keep the previous generation alive until its counters are transferred.
                        activate(&candidate.node,&mut probes);
                        node=candidate.node;
                        stamps=candidate.stamps;
                        reported=false;
                        eprintln!("configuration reloaded on {}",listener.local_addr()?);
                    }
                    Err(err) if !reported=>{
                        eprintln!("reload rejected, keeping previous configuration: {err}");
                        reported=true;
                    }
                    Err(_)=>()
                }
            }
            _ = probes.join_next(), if !probes.is_empty()=>{}
            incoming = udp.accept() => {
                let Some(incoming) = incoming else { break };
                let Ok(permit) = node.connections.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                let node = node.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = node.quic(incoming).await;
                });
            }
            accepted = listener.accept() => {
                let (socket, _) = accepted?;
                let Ok(permit) = node.connections.clone().try_acquire_owned() else { continue };
                let node = node.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = node.tcp(socket).await;
                });
            }
            _ = &mut stop => break,
        }
    }
    if let Some(log) = node.access.clone() {
        tokio::task::spawn_blocking(move || log.flush()).await?;
    }
    Ok(())
}
