//! TLS/TCP and the reliable-stream subset of Hysteria 2.
//! Only one virtual destination is accepted. No arbitrary dialing.
use crate::budget::{Budget, Inbound, Limiter, Paced};
use crate::rate::Rate;
use anyhow::{Context, Result, bail, ensure};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, ServerName},
};
use std::{fs::File, io::BufReader, net::SocketAddr, path::Path, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::Mutex,
};

/// Keep interactive writes prompt and let the kernel tune the full TCP window.
pub fn game_socket(socket: &TcpStream) -> std::io::Result<()> {
    socket.set_nodelay(true)?;
    #[cfg(target_os = "linux")]
    {
        // Older kernels may lack this optional readiness hint.
        let _ = socket2::SockRef::from(socket).set_tcp_notsent_lowat(16 * 1024);
    }
    Ok(())
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
pub type Wire = Box<dyn Stream>;
pub const GAME: &[u8] = b"hyp-game/1";
pub const HEALTH: &[u8] = b"hyp-health/1";
const SERVICE: &[u8] = b"game.invalid:25565";
pub const PUBLIC: &str = "hyp-public-v1";

pub fn matches(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}
pub(crate) fn certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    Ok(
        rustls_pemfile::certs(&mut BufReader::new(File::open(path)?))
            .collect::<std::io::Result<_>>()?,
    )
}
pub fn server(cert: &Path, key: &Path) -> Result<(tokio_rustls::TlsAcceptor, quinn::ServerConfig)> {
    let key = rustls_pemfile::private_key(&mut BufReader::new(File::open(key)?))?
        .context("missing key")?;
    let mut tls = ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_no_client_auth()
        .with_single_cert(certs(cert)?, key)?;
    tls.alpn_protocols = vec![GAME.to_vec(), HEALTH.to_vec()];
    let tcp = tokio_rustls::TlsAcceptor::from(Arc::new(tls.clone()));
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let mut quic = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)?,
    ));
    quic.transport_config(Arc::new(transport(None, Budget::default())));
    Ok((tcp, quic))
}
fn transport(rate: Option<Arc<Rate>>, budget: Budget) -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    if let Some(rate) = rate {
        t.congestion_controller_factory(rate);
    }
    t.max_concurrent_bidi_streams(256u32.into())
        .max_concurrent_uni_streams(8u32.into())
        .stream_receive_window(((budget.window() * 2) as u32).into())
        .receive_window(((budget.window() * 2).max(8388608) as u32).into())
        .send_window(8388608)
        .max_idle_timeout(Some(Duration::from_secs(45).try_into().unwrap()));
    t
}
pub async fn send_key(w: &mut Wire, key: &str) -> Result<()> {
    ensure!(key.len() <= 255);
    let mut message = Vec::with_capacity(1 + key.len());
    message.push(key.len() as u8);
    message.extend_from_slice(key.as_bytes());
    w.write_all(&message).await?;
    w.flush().await?;
    Ok(())
}
pub async fn read_key(w: &mut Wire) -> Result<Vec<u8>> {
    let mut value = vec![0; w.read_u8().await? as usize];
    w.read_exact(&mut value).await?;
    Ok(value)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathKind {
    Tcp,
    Hy2,
}
impl PathKind {
    pub fn other(self) -> Self {
        match self {
            Self::Tcp => Self::Hy2,
            Self::Hy2 => Self::Tcp,
        }
    }
    pub fn index(self) -> usize {
        match self {
            Self::Tcp => 0,
            Self::Hy2 => 1,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Hy2 => "HY2",
        }
    }
}
pub struct Dial {
    pub address: SocketAddr,
    name: String,
    key: String,
    tls: ClientConfig,
    udp: Option<quinn::Endpoint>,
    pub budget: Budget,
    inbound: Limiter,
    inbound_peer: Limiter,
    total: Limiter,
    pool: Mutex<Option<(quinn::Connection, Limiter, std::time::Instant)>>,
}
impl Dial {
    pub fn new(
        address: SocketAddr,
        name: String,
        cert: Option<&Path>,
        key: String,
        budget: Budget,
    ) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        if let Some(path) = cert {
            for cert in certs(path)? {
                roots.add(cert)?;
            }
        } else {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        let tls = ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_root_certificates(roots)
            .with_no_client_auth();
        let bind = if address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let udp = quinn::Endpoint::client(bind.parse()?).ok();
        Ok(Self {
            address,
            name,
            key,
            tls,
            udp,
            budget,
            inbound: budget.inbound(),
            inbound_peer: budget.inbound_peer(),
            total: budget.aggregate(),
            pool: Mutex::new(None),
        })
    }
    /// Used only by the paired client build, before opening either transport.
    pub fn with_paired_leaf(mut self, path: &Path) -> Result<Self> {
        let mut chain = certs(path)?;
        ensure!(chain.len() == 1, "expected one paired relay certificate");
        let verifier = crate::paired::Paired::new(chain.remove(0))?;
        self.tls
            .dangerous()
            .set_certificate_verifier(Arc::new(verifier));
        Ok(self)
    }

    pub(crate) fn share_totals(&mut self, previous: &Self) {
        self.total = previous.total.clone();
        self.inbound = previous.inbound.clone();
    }
    pub(crate) fn apply_budget(&self) {
        self.total
            .configure(self.budget.send_kbps, self.budget.burst_kib);
        self.inbound
            .configure(self.budget.receive_kbps, self.budget.burst_kib);
    }
    pub async fn tcp(&self, alpn: &[u8]) -> Result<Wire> {
        let socket = TcpStream::connect(self.address).await?;
        game_socket(&socket)?;
        let mut config = self.tls.clone();
        config.alpn_protocols = vec![alpn.to_vec()];
        let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from(self.name.clone())?, socket)
            .await?;
        ensure!(
            stream.get_ref().1.alpn_protocol() == Some(alpn),
            "wrong service"
        );
        let mut w: Wire = Box::new(stream);
        send_key(&mut w, &self.key).await?;
        Ok(w)
    }
    async fn authenticate(&self) -> Result<(quinn::Connection, Limiter)> {
        let mut tls = self.tls.clone();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let mut config = quinn::ClientConfig::new(Arc::new(
            quinn::crypto::rustls::QuicClientConfig::try_from(tls)?,
        ));
        let rate = Arc::new(Rate::default());
        config.transport_config(Arc::new(transport(
            self.budget.rate_guided.then(|| rate.clone()),
            self.budget,
        )));
        let conn = self
            .udp
            .as_ref()
            .context("UDP unavailable")?
            .connect_with(config, self.address, &self.name)?
            .await?;
        let (mut driver, mut requests) =
            h3::client::new(h3_quinn::Connection::new(conn.clone())).await?;
        let request = http::Request::post("https://hysteria/auth")
            .header("hysteria-auth", &self.key)
            .header("hysteria-cc-rx", self.budget.advertised().to_string())
            .body(())?;
        let mut stream = requests.send_request(request).await?;
        stream.finish().await?;
        let reply = stream.recv_response().await?;
        let remote = reply
            .headers()
            .get("hysteria-cc-rx")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        ensure!(reply.status().as_u16() == 233, "HY2 authentication failed");
        rate.0.store(
            self.budget.negotiated(remote),
            std::sync::atomic::Ordering::Relaxed,
        );
        let live = conn.clone();
        tokio::spawn(async move {
            tokio::select! { _=driver.wait_idle()=>(),_=live.closed()=>() }
            drop(requests);
        });
        Ok((conn, self.budget.peer(remote)))
    }
    pub async fn open(&self, kind: PathKind) -> Result<Wire> {
        if kind == PathKind::Tcp {
            return self.tcp(GAME).await;
        }
        let (conn, peer, _) = {
            let mut pool = self.pool.lock().await;
            if pool.as_ref().is_none_or(|c| c.0.close_reason().is_some()) {
                let (connection, limit) = self.authenticate().await?;
                *pool = Some((connection, limit, std::time::Instant::now()));
            }
            pool.as_ref().unwrap().clone()
        };
        let (send, recv) = conn.open_bi().await?;
        let mut w: Wire = Box::new(tokio::io::join(
            Inbound::new(recv, self.inbound.clone(), self.inbound_peer.clone()),
            Paced::new(send, self.total.clone(), peer),
        ));
        w.write_all(&[0x44, 0x01, SERVICE.len() as u8]).await?;
        w.write_all(SERVICE).await?;
        w.write_u8(0).await?;
        w.flush().await?;
        ensure!(w.read_u8().await? == 0, "HY2 stream rejected");
        field(&mut w).await?;
        field(&mut w).await?;
        Ok(w)
    }
    pub fn invalidate_udp(&self, observed: std::time::Instant) {
        // A simultaneous reconnect may already be negotiating a replacement.
        // Never delay the TCP fallback behind that handshake or evict a newer pool.
        if let Ok(mut pool) = self.pool.try_lock()
            && pool
                .as_ref()
                .is_some_and(|(_, _, created)| *created <= observed)
        {
            pool.take();
        }
    }
}
async fn varint(w: &mut Wire) -> Result<u64> {
    let first = w.read_u8().await?;
    let mut value = (first & 63) as u64;
    for _ in 1..(1 << (first >> 6)) {
        value = (value << 8) | w.read_u8().await? as u64;
    }
    Ok(value)
}
async fn field(w: &mut Wire) -> Result<Vec<u8>> {
    let n = varint(w).await?;
    ensure!(n <= 4096, "oversized HY2 field");
    let mut b = vec![0; n as usize];
    w.read_exact(&mut b).await?;
    Ok(b)
}
pub async fn accept_stream(
    pair: (quinn::SendStream, quinn::RecvStream),
    total: Limiter,
    peer: Limiter,
    inbound: Limiter,
    inbound_peer: Limiter,
) -> Result<Wire> {
    let mut w: Wire = Box::new(tokio::io::join(
        Inbound::new(pair.1, inbound, inbound_peer),
        Paced::new(pair.0, total, peer),
    ));
    ensure!(
        varint(&mut w).await? == 0x401 && field(&mut w).await? == SERVICE,
        "unknown service"
    );
    field(&mut w).await?;
    w.write_all(&[0, 0, 0]).await?;
    w.flush().await?;
    Ok(w)
}
pub async fn accept_auth(
    incoming: quinn::Incoming,
    mut config: quinn::ServerConfig,
    authorize: impl Fn(&[u8]) -> bool,
    budget: Budget,
) -> Result<(
    quinn::Connection,
    h3::server::Connection<h3_quinn::Connection, bytes::Bytes>,
    Limiter,
    Vec<u8>,
)> {
    let rate = Arc::new(Rate::default());
    config.transport_config(Arc::new(transport(
        budget.rate_guided.then(|| rate.clone()),
        budget,
    )));
    let conn = incoming.accept_with(Arc::new(config))?.await?;
    let mut http = h3::server::Connection::new(h3_quinn::Connection::new(conn.clone())).await?;
    let (req, mut stream) = http
        .accept()
        .await?
        .context("missing auth")?
        .resolve_request()
        .await?;
    let key = req
        .headers()
        .get("hysteria-auth")
        .context("missing authentication")?
        .as_bytes()
        .to_vec();
    let ok = req.method() == http::Method::POST && req.uri().path() == "/auth" && authorize(&key);
    let remote = req
        .headers()
        .get("hysteria-cc-rx")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let response = if ok {
        http::Response::builder()
            .status(233)
            .header("hysteria-udp", "false")
            .header("hysteria-cc-rx", budget.advertised().to_string())
    } else {
        http::Response::builder().status(404)
    };
    stream.send_response(response.body(())?).await?;
    stream.finish().await?;
    if !ok {
        bail!("authentication failed")
    }
    rate.0.store(
        budget.negotiated(remote),
        std::sync::atomic::Ordering::Relaxed,
    );
    Ok((conn, http, budget.peer(remote), key))
}
