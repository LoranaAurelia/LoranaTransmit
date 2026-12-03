//! Outbound status publishing. Only public relay metadata and the existing
//! 24-byte status snapshot cross this connection. No game forwarding commands.
use crate::{minecraft, node::Node, transport};
use anyhow::{Context, Result, ensure};
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};
use tokio_rustls::TlsConnector;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub id: String,
    pub address: String,
    pub server_name: String,
    pub ca: Option<PathBuf>,
    pub key: String,
    pub join: String,
    pub region: String,
    #[serde(default)]
    pub category: Option<String>,
    pub route: String,
    #[serde(skip)]
    tls: Option<Arc<ClientConfig>>,
}

impl Report {
    pub fn prepare(&mut self, base: &Path) -> Result<()> {
        ensure!(
            (1..=48).contains(&self.id.len())
                && self
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "invalid report.id"
        );
        ensure!(
            (32..=128).contains(&self.key.len()) && self.key.bytes().all(|b| b.is_ascii_graphic()),
            "invalid report.key"
        );
        ensure!(
            self.join.len() <= 255
                && !self.join.is_empty()
                && self
                    .join
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b)),
            "invalid report.join"
        );
        ensure!(
            !self.region.trim().is_empty() && self.region.len() <= 96 && self.route.len() <= 128,
            "invalid report labels"
        );
        let (host, port) = self
            .address
            .rsplit_once(':')
            .context("report.address needs host and port")?;
        ensure!(
            !host.is_empty() && port.parse::<u16>()? != 0,
            "invalid report.address"
        );
        ServerName::try_from(self.server_name.clone())?;
        ensure!(
            self.category
                .as_ref()
                .is_none_or(|s| !s.trim().is_empty() && s.len() <= 48),
            "invalid report.category"
        );
        let mut roots = RootCertStore::empty();
        if let Some(ca) = &mut self.ca {
            *ca = base.join(&*ca);
            for cert in transport::certs(ca)? {
                roots.add(cert)?;
            }
            ensure!(!roots.is_empty(), "empty report.ca");
        } else {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        let mut tls = ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"lt-report/1".to_vec()];
        self.tls = Some(Arc::new(tls));
        Ok(())
    }

    async fn publish(&self, node: &Node, connected: &mut bool) -> Result<()> {
        let connector = TlsConnector::from(self.tls.clone().context("missing report TLS")?);
        let mut socket = timeout(Duration::from_secs(8), async {
            let tcp = TcpStream::connect(&self.address).await?;
            tcp.set_nodelay(true)?;
            let name = ServerName::try_from(self.server_name.clone())?;
            let tls = connector.connect(name, tcp).await?;
            ensure!(
                tls.get_ref().1.alpn_protocol() == Some(b"lt-report/1"),
                "wrong report service"
            );
            Ok::<_, anyhow::Error>(tls)
        })
        .await??;
        async fn send(
            s: &mut tokio_rustls::client::TlsStream<TcpStream>,
            data: &[u8],
        ) -> Result<()> {
            ensure!(data.len() <= 65536, "oversized report");
            timeout(Duration::from_secs(6), async {
                s.write_u32(data.len() as u32).await?;
                s.write_all(data).await?;
                s.flush().await?;
                ensure!(s.read_u8().await? == 1, "report rejected");
                Ok::<_, anyhow::Error>(())
            })
            .await?
        }
        let auth = serde_json::to_vec(
            &json!({"id":self.id,"key":self.key,"address":self.join,"region":self.region,"route":self.route,"category":self.category}),
        )?;
        send(&mut socket, &auth).await?;
        let mut previous = Vec::new();
        loop {
            let mut data = node.snapshot().to_vec();
            let mut meta = minecraft::metadata(node)?;
            // A change of icon/config restarts this task. Send the image only at registration.
            let icon = meta.as_object_mut().unwrap().remove("icon");
            let encoded = serde_json::to_vec(&meta)?;
            if encoded != previous {
                if previous.is_empty() {
                    meta["icon"] = icon.unwrap_or_default();
                    data.extend(serde_json::to_vec(&meta)?);
                } else {
                    data.extend_from_slice(&encoded);
                }
                previous = encoded;
            }
            send(&mut socket, &data).await?;
            if !*connected {
                eprintln!("status reporting active for {}", self.id);
            }
            *connected = true;
            sleep(Duration::from_secs(15)).await;
        }
    }
}

pub async fn run(node: Arc<Node>) {
    let Some(report) = &node.config.report else {
        return;
    };
    let mut delay = 2u64;
    let mut warned = false;
    loop {
        let mut connected = false;
        let result = report.publish(&node, &mut connected).await;
        if connected {
            delay = 2;
            warned = false;
        }
        if !warned {
            if let Err(e) = result {
                eprintln!("status reporting paused for {}: {e}", report.id);
            }
            warned = true;
        }
        sleep(Duration::from_millis(
            delay * 1000 + rand::random::<u64>() % 900,
        ))
        .await;
        delay = (delay * 2).min(60);
    }
}
