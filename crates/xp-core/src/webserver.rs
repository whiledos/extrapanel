//! Which web servers ExtraPanel supports and what each of them can do.
//! The capability matrix lives here (not in the UI) so the API can tell the
//! frontend which site features to hide for the selected server.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebServerKind {
    Nginx,
    Apache,
    Caddy,
    // must stay in sync with `as_str` (database and CLI use that spelling)
    #[serde(rename = "openlitespeed")]
    OpenLiteSpeed,
    /// nginx in front, Apache as backend (for `.htaccess`).
    NginxApache,
}

impl WebServerKind {
    pub const ALL: [WebServerKind; 5] = [Self::Nginx, Self::Apache, Self::Caddy, Self::OpenLiteSpeed, Self::NginxApache];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nginx => "nginx",
            Self::Apache => "apache",
            Self::Caddy => "caddy",
            Self::OpenLiteSpeed => "openlitespeed",
            Self::NginxApache => "nginx_apache",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Htaccess,
    BasicAuth,
    FastcgiCache,
    ProxyCache,
    Http3,
    OcspStapling,
    WebsocketProxy,
    AuthenticatedOriginPulls,
    RateLimit,
    Waf,
}

/// Capability matrix. A capability missing here is hidden in the UI for sites
/// on that server instead of being silently ignored.
pub fn capabilities(kind: WebServerKind) -> BTreeSet<Capability> {
    use Capability::*;
    let list: &[Capability] = match kind {
        WebServerKind::Nginx => {
            &[BasicAuth, FastcgiCache, ProxyCache, Http3, OcspStapling, WebsocketProxy, AuthenticatedOriginPulls, RateLimit, Waf]
        }
        WebServerKind::Apache => &[Htaccess, BasicAuth, ProxyCache, OcspStapling, WebsocketProxy, AuthenticatedOriginPulls, Waf],
        WebServerKind::Caddy => &[BasicAuth, Http3, OcspStapling, WebsocketProxy, AuthenticatedOriginPulls],
        WebServerKind::OpenLiteSpeed => &[Htaccess, BasicAuth, Http3, OcspStapling, WebsocketProxy, AuthenticatedOriginPulls],
        WebServerKind::NginxApache => {
            &[Htaccess, BasicAuth, FastcgiCache, ProxyCache, Http3, OcspStapling, WebsocketProxy, AuthenticatedOriginPulls, RateLimit, Waf]
        }
    };
    list.iter().copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_round_trips() {
        for k in WebServerKind::ALL {
            assert_eq!(WebServerKind::parse(k.as_str()), Some(k));
            // JSON (RPC, API) and the database/CLI spelling must be identical
            assert_eq!(serde_json::to_value(k).unwrap(), serde_json::json!(k.as_str()));
        }
        assert_eq!(WebServerKind::parse("iis"), None);
    }

    #[test]
    fn htaccess_only_where_apache_semantics_exist() {
        use Capability::Htaccess;
        let with: Vec<_> = WebServerKind::ALL.into_iter().filter(|k| capabilities(*k).contains(&Htaccess)).collect();
        assert_eq!(with, [WebServerKind::Apache, WebServerKind::OpenLiteSpeed, WebServerKind::NginxApache]);
    }
}
