//! The panel's own HTTPS certificate. Until a real domain and certificate are
//! configured it uses a self-signed one generated on first start.

use std::path::PathBuf;

use anyhow::{Context, Result};
use xp_core::Paths;
use xp_core::config::PanelConfig;

/// Returns `(cert.pem, key.pem)` paths, generating a self-signed pair if absent.
pub fn ensure_cert(paths: &Paths, config: &PanelConfig) -> Result<(PathBuf, PathBuf)> {
    let dir = paths.tls_dir();
    let (cert_path, key_path) = (dir.join("panel.crt"), dir.join("panel.key"));
    if cert_path.exists() && key_path.exists() {
        return Ok((cert_path, key_path));
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;

    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string(), "::1".to_string()];
    if let Some(host) = &config.public_host {
        names.push(host.clone());
    }
    names.dedup();

    let mut params = rcgen::CertificateParams::new(names).context("invalid certificate names")?;
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2055, 1, 1);
    params.distinguished_name.push(rcgen::DnType::CommonName, "ExtraPanel (self-signed)");
    let key = rcgen::KeyPair::generate().context("generating key")?;
    let cert = params.self_signed(&key).context("signing certificate")?;

    write_private(&key_path, key.serialize_pem().as_bytes())?;
    std::fs::write(&cert_path, cert.pem()).with_context(|| format!("writing {}", cert_path.display()))?;
    tracing::info!(cert = %cert_path.display(), "generated a self-signed certificate for the panel");
    Ok((cert_path, key_path))
}

fn write_private(path: &PathBuf, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(data).with_context(|| format!("writing {}", path.display()))
}
