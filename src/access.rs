//! One bounded writer per exit, shared across configuration generations.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    enabled: bool,
    max_bytes: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_bytes: 16 * 1024 * 1024,
        }
    }
}
impl Settings {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (4096..=1u64 << 40).contains(&self.max_bytes),
            "access_log.max_bytes must be 4096..1099511627776"
        );
        Ok(())
    }
    pub fn enabled(self) -> bool {
        self.enabled
    }
}

#[derive(Serialize)]
struct Event {
    format: &'static str,
    unix_ms: u64,
    relay: String,
    relay_ip: IpAddr,
    player_ip: Option<IpAddr>,
    result: &'static str,
}
enum Message {
    Update,
    Write(Event),
    Flush(mpsc::Sender<()>),
}

#[derive(Clone)]
pub struct Log {
    tx: mpsc::SyncSender<Message>,
    limit: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}
impl Log {
    pub fn start(dir: &Path) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1024);
        let limit = Arc::new(AtomicU64::new(0));
        let current = limit.clone();
        let files = Files::new(dir);
        std::thread::Builder::new()
            .name("access-log".into())
            .spawn(move || {
                let mut previous = 0;
                let mut failed = false;
                while let Ok(msg) = rx.recv() {
                    let cap = current.load(Ordering::Acquire) / 2;
                    if let Message::Flush(done) = msg {
                        let _ = done.send(());
                        continue;
                    }
                    if cap == 0 {
                        previous = 0;
                        continue;
                    }
                    let result = (|| -> Result<()> {
                        if previous != cap {
                            files.resize(cap)?;
                            previous = cap;
                        }
                        if let Message::Write(event) = msg {
                            files.append(&event, cap)?;
                        }
                        Ok(())
                    })();
                    if let Err(e) = &result
                        && !failed
                    {
                        eprintln!("access log write failed: {e}");
                    }
                    failed = result.is_err();
                }
            })?;
        Ok(Self {
            tx,
            limit,
            dropped: Arc::new(AtomicU64::new(0)),
        })
    }
    pub fn configure(&self, settings: Settings) {
        self.limit.store(
            if settings.enabled {
                settings.max_bytes
            } else {
                0
            },
            Ordering::Release,
        );
        let _ = self.tx.try_send(Message::Update);
    }
    pub fn record(
        &self,
        relay: &str,
        relay_ip: IpAddr,
        player_ip: Option<IpAddr>,
        result: &'static str,
    ) {
        if self.limit.load(Ordering::Acquire) == 0 {
            return;
        }
        let event = Event {
            format: "LT1",
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            relay: relay.to_owned(),
            relay_ip: relay_ip.to_canonical(),
            player_ip: player_ip.map(|ip| ip.to_canonical()),
            result,
        };
        if self.tx.try_send(Message::Write(event)).is_err() {
            let count = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!("access log queue full, dropped {count} records");
            }
        }
    }
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Message::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}

struct Files {
    active: PathBuf,
    backup: PathBuf,
}
impl Files {
    fn new(dir: &Path) -> Self {
        Self {
            active: dir.join("loranatransmit-access.jsonl"),
            backup: dir.join("loranatransmit-access.jsonl.1"),
        }
    }
    // Refuse unrelated files and links, including at the rotation destination.
    fn size(path: &Path) -> Result<u64> {
        let meta = match fs::symlink_metadata(path) {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        ensure!(meta.is_file(), "expected a regular access log");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.nlink() == 1, "unexpected hard link");
        }
        if meta.len() > 0 {
            let prefix = br#"{"format":"LT1","#;
            let mut header = [0; 16];
            File::open(path)?.read_exact(&mut header[..prefix.len()])?;
            ensure!(
                &header[..prefix.len()] == prefix,
                "unexpected access log format"
            );
        }
        Ok(meta.len())
    }
    fn resize(&self, cap: u64) -> Result<()> {
        for path in [&self.active, &self.backup] {
            let size = Self::size(path)?;
            if size <= cap {
                continue;
            }
            // Compact in small blocks when the operator reduces the limit.
            let mut file = OpenOptions::new().read(true).write(true).open(path)?;
            let mut read = size - cap;
            let mut written = 0;
            let mut skip = true;
            let mut block = [0u8; 8192];
            while read < size {
                file.seek(SeekFrom::Start(read))?;
                let n = file.read(&mut block)?;
                ensure!(n > 0, "short access log");
                read += n as u64;
                let start = if skip {
                    let Some(i) = block[..n].iter().position(|&v| v == b'\n') else {
                        continue;
                    };
                    skip = false;
                    i + 1
                } else {
                    0
                };
                file.seek(SeekFrom::Start(written))?;
                file.write_all(&block[start..n])?;
                written += (n - start) as u64;
            }
            file.set_len(written)?;
        }
        Ok(())
    }
    fn append(&self, event: &Event, cap: u64) -> Result<()> {
        let mut line = serde_json::to_vec(event)?;
        line.push(b'\n');
        ensure!(
            line.len() as u64 <= cap,
            "access record exceeds segment size"
        );
        if Self::size(&self.active)? + line.len() as u64 > cap {
            Self::size(&self.backup)?;
            fs::rename(&self.active, &self.backup)?;
        }
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&self.active)?.write_all(&line)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotate_shrink_disable_and_preserve_identity() {
        let dir = std::env::temp_dir().join(format!("lt-access-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let log = Log::start(&dir).unwrap();
        let files = Files::new(&dir);
        let ip = "::ffff:192.0.2.7".parse().unwrap();
        log.configure(Settings {
            enabled: true,
            max_bytes: 32768,
        });
        for _ in 0..240 {
            log.record(
                "LoranaTransmit_广州",
                ip,
                Some("2001:db8::7".parse().unwrap()),
                "forwarded",
            );
        }
        log.flush();
        assert!(Files::size(&files.backup).unwrap() > 2048);
        log.configure(Settings {
            enabled: true,
            max_bytes: 4096,
        });
        log.flush();
        for path in [&files.active, &files.backup] {
            assert!((1..=2048).contains(&Files::size(path).unwrap()));
            for line in fs::read_to_string(path).unwrap().lines() {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(v["relay"], "LoranaTransmit_广州");
                assert_eq!(v["relay_ip"], "192.0.2.7");
                assert_eq!(v["player_ip"], "2001:db8::7");
            }
        }
        let size = Files::size(&files.active).unwrap();
        log.configure(Settings {
            enabled: false,
            max_bytes: 4096,
        });
        log.record("disabled", ip, None, "forwarded");
        log.flush();
        assert_eq!(Files::size(&files.active).unwrap(), size);
        assert!(
            Settings {
                enabled: true,
                max_bytes: 4095
            }
            .validate()
            .is_err()
        );
        fs::remove_file(files.active).unwrap();
        fs::remove_file(files.backup).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
