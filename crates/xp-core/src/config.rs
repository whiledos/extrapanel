use std::net::SocketAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// `/etc/extrapanel/config.toml`. Every field has a default so a missing or
/// partial file still yields a working panel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PanelConfig {
    /// Address the panel listens on.
    pub listen: SocketAddr,
    /// Serve HTTPS with the panel's own certificate. Plain HTTP exists only for
    /// development and for running behind a trusted reverse proxy.
    pub tls: bool,
    /// Hostname or IP put into the self-signed certificate and printed in the
    /// setup URL. Detected by the installer.
    pub public_host: Option<String>,
    /// Agent endpoint: `unix:/run/extrapanel/agent.sock` or (development
    /// builds only) `tcp:127.0.0.1:18444`. `None` selects the default socket.
    pub agent: Option<String>,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self { listen: ([0, 0, 0, 0], 8443).into(), tls: true, public_host: None, agent: None }
    }
}

impl PanelConfig {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| Error::invalid(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(Error::internal)
    }

    /// Base URL used in links printed for the administrator.
    pub fn public_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let host = self.public_host.clone().unwrap_or_else(|| {
            let ip = self.listen.ip();
            if ip.is_unspecified() { "localhost".into() } else { ip.to_string() }
        });
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host };
        format!("{scheme}://{host}:{}", self.listen.port())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_when_file_missing() {
        let cfg = PanelConfig::load(Path::new("/definitely/not/here.toml")).unwrap();
        assert_eq!(cfg, PanelConfig::default());
        assert_eq!(cfg.public_url(), "https://localhost:8443");
    }

    #[test]
    fn partial_file_and_unknown_keys() {
        let cfg: PanelConfig = toml::from_str("public_host = \"203.0.113.10\"").unwrap();
        assert_eq!(cfg.public_url(), "https://203.0.113.10:8443");
        assert!(toml::from_str::<PanelConfig>("bogus = 1").is_err());
    }

    #[test]
    fn ipv6_host_is_bracketed() {
        let cfg = PanelConfig { public_host: Some("2001:db8::1".into()), ..Default::default() };
        assert_eq!(cfg.public_url(), "https://[2001:db8::1]:8443");
    }
}
