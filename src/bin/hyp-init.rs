//! Generate a dedicated certificate and independent node/monitor secrets.
use anyhow::Result;
use std::{fs::OpenOptions, io::Write, path::Path};
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(bytes)?;
    Ok(())
}
fn secret() -> String {
    rand::random::<[u8; 32]>()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    anyhow::ensure!(
        args.len() == 3,
        "hyp-init NEW_DIRECTORY CERTIFICATE_DNS_NAME"
    );
    let dir = Path::new(&args[1]);
    let pair = rcgen::generate_simple_self_signed(vec![args[2].clone()])?;
    std::fs::create_dir(dir)?;
    write(&dir.join("server.pem"), pair.cert.pem().as_bytes())?;
    write(
        &dir.join("server.key"),
        pair.signing_key.serialize_pem().as_bytes(),
    )?;
    write(
        &dir.join("keys.toml"),
        format!(
            "node_key = \"{}\"\nmonitor_key = \"{}\"\n",
            secret(),
            secret()
        )
        .as_bytes(),
    )?;
    Ok(())
}
