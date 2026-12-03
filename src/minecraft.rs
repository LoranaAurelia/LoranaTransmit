use crate::{
    node::Node,
    quality::{UNKNOWN, get},
    session,
    transport::Wire,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

fn encode(mut n: u32, b: &mut Vec<u8>) {
    while n >= 128 {
        b.push(n as u8 | 128);
        n >>= 7;
    }
    b.push(n as u8)
}
fn consume(b: &mut &[u8]) -> Result<u32> {
    let mut n = 0;
    for shift in (0..35).step_by(7) {
        let (&v, rest) = b.split_first().context("short VarInt")?;
        *b = rest;
        ensure!(shift < 28 || v < 16, "VarInt overflow");
        n |= ((v & 127) as u32) << shift;
        if v < 128 {
            return Ok(n);
        }
    }
    bail!("invalid VarInt")
}
fn string<'a>(b: &mut &'a [u8], max: usize) -> Result<&'a str> {
    let n = consume(b)? as usize;
    ensure!(n <= max && n <= b.len(), "invalid string");
    let (s, rest) = b.split_at(n);
    *b = rest;
    Ok(std::str::from_utf8(s)?)
}
fn frame(body: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(body.len() + 5);
    encode(body.len() as u32, &mut b);
    b.extend_from_slice(body);
    b
}
async fn packet(w: &mut Wire, max: usize) -> Result<Vec<u8>> {
    let mut len = 0usize;
    for shift in (0..21).step_by(7) {
        let v = w.read_u8().await?;
        len |= ((v & 127) as usize) << shift;
        ensure!(len <= max, "packet too large");
        if v < 128 {
            let mut b = vec![0; len];
            w.read_exact(&mut b).await?;
            return Ok(b);
        }
    }
    bail!("invalid packet length")
}
struct Handshake {
    version: u32,
    host: String,
    port: u16,
    intent: u32,
}
impl Handshake {
    fn parse(mut b: &[u8]) -> Result<Self> {
        ensure!(consume(&mut b)? == 0);
        let version = consume(&mut b)?;
        let host = string(&mut b, 1020)?.to_owned();
        ensure!(b.len() >= 3);
        let port = u16::from_be_bytes([b[0], b[1]]);
        b = &b[2..];
        let intent = consume(&mut b)?;
        ensure!(b.is_empty() && (1..=3).contains(&intent));
        Ok(Self {
            version,
            host,
            port,
            intent,
        })
    }
    fn encode(&self) -> Vec<u8> {
        let mut b = vec![0];
        encode(self.version, &mut b);
        encode(self.host.len() as u32, &mut b);
        b.extend_from_slice(self.host.as_bytes());
        b.extend_from_slice(&self.port.to_be_bytes());
        encode(self.intent, &mut b);
        frame(&b)
    }
}
fn display(n: u16) -> String {
    if n == UNKNOWN {
        "?".into()
    } else {
        format!("{n} ms")
    }
}
fn render(node: &Node, config: &crate::node::Motd, snapshot: &[u8; 24], count: usize) -> Value {
    let kind = node.link.as_ref().unwrap().active();
    let mut description = if !matches!(snapshot[1], 1 | 2) {
        config
            .offline
            .clone()
            .unwrap_or_else(|| config.description.clone())
    } else {
        config.description.clone()
    };
    crate::markup::expand(
        &mut description,
        &[
            ("{node}", node.config.name.clone()),
            ("{online}", count.to_string()),
            ("{max}", node.config.max_players.to_string()),
            ("{route}", kind.label().into()),
            (
                "{exit}",
                display(get(snapshot, if kind.index() == 1 { 14 } else { 18 })),
            ),
            ("{target}", display(get(snapshot, 22))),
            (
                "{state}",
                match snapshot[1] {
                    1 => "online",
                    2 => "degraded",
                    3 => "offline",
                    _ => "unknown",
                }
                .into(),
            ),
        ],
    );
    description
}

pub fn metadata(node: &Node) -> Result<Value> {
    let config = &node.config.motd;
    let snapshot = node.snapshot();
    let count = node.players.lock().unwrap().len();
    let motd = node
        .link
        .as_ref()
        .map(|_| render(node, config, &snapshot, count));
    Ok(
        json!({"name":node.config.name,"summary":config.summary,"environments":config.environments,
        "maxPlayers":node.config.max_players,"version":config.version,"motd":motd,"icon":config.icon_data}),
    )
}
fn status(node: &Node, version: u32) -> Result<Arc<Vec<u8>>> {
    let mut cache = node.cache.lock().unwrap();
    if let Some((t, v, data)) = &*cache
        && *v == version
        && t.elapsed() < Duration::from_secs(1)
    {
        return Ok(data.clone());
    }
    let snapshot = node.snapshot();
    let config = &node.config.motd;
    let players = node.players.lock().unwrap();
    let entry = |name: &str| json!({"id":"00000000-0000-0000-0000-000000000000","name":name});
    let mut sample: Vec<_> = config.sample_header.iter().map(|s| entry(s)).collect();
    let limit = config
        .sample_limit
        .min(64 - sample.len() - config.sample_footer.len());
    for (name, rtt) in players.values().take(limit) {
        let label = if config.show_names && !name.contains('§') {
            name.as_str()
        } else {
            "Player"
        };
        if !config.show_player_latency {
            sample.push(entry(label));
            continue;
        }
        sample.push(entry(&format!(
            "{} · {}",
            label,
            display(rtt.load(Ordering::Relaxed))
        )));
    }
    sample.extend(config.sample_footer.iter().map(|s| entry(s)));
    let count = players.len();
    drop(players);
    let description = render(node, config, &snapshot, count);
    let mut value = json!({"version":{"name":format!("{} [hyp:{}]",config.version,get(&snapshot,22)),"protocol":config.protocol.unwrap_or(version as i32)},
        "players":{"max":node.config.max_players,"online":count,"sample":sample},
        "description":description,"hyp":{"version":1,"target_ms":get(&snapshot,22)}});
    if let Some(icon) = &config.icon_data {
        value["favicon"] = json!(icon)
    }
    let mut json = serde_json::to_vec(&value)?;
    if json.len() > 32767 {
        let entries = value["players"]["sample"].as_array_mut().unwrap();
        let mut size = json.len();
        while size > 32767 && !entries.is_empty() {
            let notes = config.sample_header.len() + config.sample_footer.len();
            let index = if entries.len() > notes {
                entries.len() - config.sample_footer.len() - 1
            } else {
                entries.len() - 1
            };
            let removed = entries.remove(index);
            size -= serde_json::to_vec(&removed)?.len() + usize::from(!entries.is_empty());
        }
        json = serde_json::to_vec(&value)?;
    }
    ensure!(json.len() <= 32767, "MOTD too large");
    let mut body = vec![0];
    encode(json.len() as u32, &mut body);
    body.extend(json);
    let data = Arc::new(frame(&body));
    *cache = Some((std::time::Instant::now(), version, data.clone()));
    Ok(data)
}
struct Player(Arc<Node>, u64);
impl Drop for Player {
    fn drop(&mut self) {
        self.0.players.lock().unwrap().remove(&self.1);
    }
}
pub(crate) const PLAYER_ADDRESS: u8 = 1;
const ADDRESS_TAG: &[u8] = b"\xffLT\x01";

fn address_frame(ip: IpAddr) -> Vec<u8> {
    let mut bytes = ADDRESS_TAG.to_vec();
    match ip.to_canonical() {
        IpAddr::V4(v) => bytes.extend(v.octets()),
        IpAddr::V6(v) => bytes.extend(v.octets()),
    }
    frame(&bytes)
}

fn parse_address(bytes: &[u8]) -> Result<IpAddr> {
    match bytes.len() {
        4 => Ok(IpAddr::from(<[u8; 4]>::try_from(bytes)?)),
        16 => Ok(IpAddr::from(<[u8; 16]>::try_from(bytes)?).to_canonical()),
        _ => bail!("invalid relay address metadata"),
    }
}

pub async fn relay(
    node: Arc<Node>,
    mut client: Wire,
    rtt: Arc<AtomicU16>,
    incoming: Option<session::Route>,
    player_ip: IpAddr,
) -> Result<()> {
    let first = timeout(Duration::from_secs(6), packet(&mut client, 2048)).await??;
    let handshake = Handshake::parse(&first)?;
    let link = node.link.as_ref().context("missing exit")?;
    if handshake.intent == 1 {
        ensure!(timeout(Duration::from_secs(5), packet(&mut client, 1)).await?? == [0]);
        client.write_all(&status(&node, handshake.version)?).await?;
        client.flush().await?;
        let ping = timeout(Duration::from_secs(8), packet(&mut client, 9)).await??;
        ensure!(ping.len() == 9 && ping[0] == 1);
        link.ping().await?;
        client.write_all(&frame(&ping)).await?;
        client.shutdown().await?;
        return Ok(());
    }
    let login = timeout(Duration::from_secs(8), packet(&mut client, 4096)).await??;
    let mut b = login.as_slice();
    ensure!(consume(&mut b)? == 0);
    let name = string(&mut b, 64)?;
    ensure!(!name.is_empty() && name.chars().count() <= 16 && !name.chars().any(char::is_control));
    let Some(_slot) = node.admit() else {
        let message = br#"{"text":"Relay full"}"#;
        let mut body = vec![0];
        encode(message.len() as u32, &mut body);
        body.extend(message);
        client.write_all(&frame(&body)).await?;
        client.shutdown().await?;
        return Ok(());
    };
    let outgoing = session::route();
    let mut upstream = session::open(link.clone(), outgoing.clone()).await?;
    if let Some(incoming) = incoming {
        *incoming.downstream.lock().unwrap() = Some(outgoing);
    }
    // Only the authenticated exit can advertise this extension. Old exits see
    // the original handshake. Never accept a player-supplied metadata frame.
    if link.quality.lock().unwrap().exit_features().is_none() {
        let _ = timeout(Duration::from_millis(900), link.ping()).await;
    }
    let features = link.quality.lock().unwrap().exit_features().unwrap_or(0);
    if features & PLAYER_ADDRESS != 0 {
        upstream.write_all(&address_frame(player_ip)).await?;
    }
    upstream.write_all(&frame(&first)).await?;
    upstream.write_all(&frame(&login)).await?;
    ensure!(
        timeout(Duration::from_secs(12), upstream.read_u8()).await?? == 1,
        "target unavailable"
    );
    let id = node.next.fetch_add(1, Ordering::Relaxed);
    node.players
        .lock()
        .unwrap()
        .insert(id, (name.to_owned(), rtt));
    let _player = Player(node, id);
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}
pub async fn exit(node: Arc<Node>, mut inbound: Wire, relay: &str, relay_ip: IpAddr) -> Result<()> {
    let (player_ip, first) = timeout(Duration::from_secs(10), async {
        let first = packet(&mut inbound, 2048).await?;
        if let Some(bytes) = first.strip_prefix(ADDRESS_TAG) {
            let ip = parse_address(bytes)?;
            Ok::<_, anyhow::Error>((Some(ip), packet(&mut inbound, 2048).await?))
        } else {
            Ok((None, first))
        }
    })
    .await??;
    let mut handshake = Handshake::parse(&first)?;
    ensure!(matches!(handshake.intent, 2 | 3));
    let target = node.config.target.as_ref().context("missing target")?;
    let record = |result| {
        if let Some(log) = &node.access {
            log.record(relay, relay_ip, player_ip, result);
        }
    };
    let mut socket = timeout(Duration::from_secs(8), node.dial_target())
        .await
        .context("target timeout")
        .and_then(|r| r)
        .inspect_err(|_| record("target_unavailable"))?;
    if let Some(host) = &target.virtual_host {
        handshake.host = host.clone();
        handshake.port = target.port;
    }
    socket
        .write_all(&handshake.encode())
        .await
        .inspect_err(|_| record("handshake_failed"))?;
    record("forwarded");
    inbound.write_u8(1).await?;
    tokio::io::copy_bidirectional(&mut inbound, &mut socket).await?;
    Ok(())
}
