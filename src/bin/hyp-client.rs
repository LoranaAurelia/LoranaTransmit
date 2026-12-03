//! Single-game local companion. Its one-use loopback key travels over the
//! parent process pipe and is consumed before any Minecraft bytes.
use anyhow::{Result, ensure};
use hyp_stream::{
    budget::Budget,
    quality::{Link, UNKNOWN, get},
    session,
    transport::{Dial, PUBLIC, PathKind, matches},
};
use std::{io::Write, path::Path, time::Duration};
use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let a: Vec<_> = std::env::args().collect();
    ensure!(
        (8..=11).contains(&a.len()),
        "hyp-client IP:PORT NAME CERT_OR_DASH auto|tcp|hy2 SEND_KBPS RECEIVE_KBPS BURST_KIB [RATE_GUIDED] [WINDOW_KIB] [BULK_KIB]"
    );
    let mode = match a[4].as_str() {
        "auto" => None,
        "tcp" => Some(PathKind::Tcp),
        "hy2" => Some(PathKind::Hy2),
        _ => anyhow::bail!("unknown preference"),
    };
    let budget = Budget {
        bulk_kib: a.get(10).map(|v| v.parse()).transpose()?,
        window_kib: a.get(9).map(|v| v.parse()).transpose()?.unwrap_or(256),
        rate_guided: a.get(8).map(|v| v.parse()).transpose()?.unwrap_or(false),
        send_kbps: a[5].parse()?,
        receive_kbps: a[6].parse()?,
        burst_kib: a[7].parse()?,
        ..Default::default()
    };
    let dial = Dial::new(
        a[1].parse()?,
        a[2].clone(),
        (a[3] != "-").then(|| Path::new(&a[3])),
        PUBLIC.into(),
        budget,
    )?;
    let dial = match std::env::var_os("LORANA_PAIRED_LEAF") {
        Some(path) if a[3] == "-" => dial.with_paired_leaf(Path::new(&path))?,
        _ => dial,
    };
    let link = Link::start(dial, mode, PathKind::Tcp);
    let route = session::route();
    let mut remote = session::open(link.clone(), route.clone()).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let key = rand::random::<[u8; 32]>();
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    println!("READY {} {hex}", listener.local_addr()?.port());
    std::io::stdout().flush()?;
    let mut local = timeout(Duration::from_secs(8), async {
        loop {
            let (mut s, _) = listener.accept().await?;
            let mut supplied = [0; 32];
            if matches!(
                timeout(Duration::from_millis(500), s.read_exact(&mut supplied)).await,
                Ok(Ok(_))
            ) && matches(&supplied, &key)
            {
                return Ok::<_, std::io::Error>(s);
            }
        }
    })
    .await??;
    drop(listener);
    hyp_stream::transport::game_socket(&local)?;
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let game = tokio::io::copy_bidirectional(&mut local, &mut remote);
    tokio::pin!(game);
    loop {
        tokio::select! {
            result=&mut game=>{result?;return Ok(())}
            _=tick.tick()=>{
                let q=link.quality.lock().unwrap();
                let a=session::current(&route).unwrap_or(q.active());
                let mut label=a.label().to_owned();
                let downstream=route.remote_kind.load(std::sync::atomic::Ordering::Relaxed);
                if let Some(b)=q.remote() && downstream<=1 {
                    let hy=downstream==1;
                    let parts=[q.rtt(a),get(&b,if hy{14}else{18}),get(&b,22)];
                    label.push_str(if hy{" -> HY2"}else{" -> TCP"});
                    if !parts.contains(&UNKNOWN){label.push_str(&format!(" ~{} ms",parts.into_iter().map(u32::from).sum::<u32>()));}
                }
                println!("PATH {label}");
                std::io::stdout().flush()?;
            }
        }
    }
}
