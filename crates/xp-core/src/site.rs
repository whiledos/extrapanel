//! Web-server-neutral description of a site. The panel stores and edits this
//! model; each web-server driver turns it into native configuration.
//!
//! Values in the model never carry file-system paths for secrets (certificates,
//! htpasswd files, sockets): drivers derive those from the site `slug` so a
//! caller cannot point generated config at arbitrary files.

use std::collections::BTreeSet;

use ipnet::IpNet;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteKind {
    Static,
    Php,
    Node,
    Python,
    Proxy,
    Redirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WwwMode {
    /// Do nothing special about `www.`.
    #[default]
    Off,
    /// Serve `www.` the same as the apex name.
    Serve,
    /// `www.example.com` -> `example.com`
    ToApex,
    /// `example.com` -> `www.example.com`
    ToWww,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Domains {
    /// Canonical domain (`example.com`). Wildcards are allowed in aliases only.
    pub primary: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub www: WwwMode,
}

impl Domains {
    /// All names the server must answer for, primary first, deduplicated.
    pub fn server_names(&self) -> Vec<String> {
        let mut out = vec![self.primary.clone()];
        out.extend(self.aliases.iter().cloned());
        if matches!(self.www, WwwMode::Serve | WwwMode::ToApex | WwwMode::ToWww) {
            let (apex, www) = match self.primary.strip_prefix("www.") {
                Some(apex) => (apex.to_string(), self.primary.clone()),
                None => (self.primary.clone(), format!("www.{}", self.primary)),
            };
            out.push(apex);
            out.push(www);
        }
        let mut seen = BTreeSet::new();
        out.retain(|d| seen.insert(d.clone()));
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    #[default]
    Http,
    Https,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Backend {
    Static {
        /// Unknown paths fall back to `/index.html` (single-page apps).
        #[serde(default)]
        spa_fallback: bool,
        #[serde(default)]
        autoindex: bool,
    },
    Php {
        /// `8.3`; the FPM socket is derived from version + site slug.
        version: String,
        /// Route unknown paths to `index.php` (Laravel, WordPress pretty links...).
        #[serde(default = "yes")]
        front_controller: bool,
    },
    Proxy {
        #[serde(default)]
        scheme: Scheme,
        host: String,
        port: u16,
        #[serde(default = "yes")]
        websocket: bool,
        #[serde(default)]
        preserve_host: bool,
    },
    Redirect {
        to: String,
        #[serde(default = "default_redirect_code")]
        code: u16,
    },
}

fn yes() -> bool {
    true
}
fn default_redirect_code() -> u16 {
    301
}

impl Backend {
    pub fn matches_kind(&self, kind: SiteKind) -> bool {
        matches!(
            (self, kind),
            (Backend::Static { .. }, SiteKind::Static)
                | (Backend::Php { .. }, SiteKind::Php)
                | (Backend::Proxy { .. }, SiteKind::Node | SiteKind::Python | SiteKind::Proxy)
                | (Backend::Redirect { .. }, SiteKind::Redirect)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SslMode {
    #[default]
    None,
    LetsEncrypt,
    Custom,
    Cloudflare,
    SelfSigned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TlsProfile {
    Modern,
    #[default]
    Intermediate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hsts {
    pub max_age: u64,
    #[serde(default)]
    pub include_subdomains: bool,
    #[serde(default)]
    pub preload: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SslConfig {
    #[serde(default)]
    pub mode: SslMode,
    /// Redirect plain HTTP to HTTPS.
    #[serde(default = "yes")]
    pub redirect_http: bool,
    #[serde(default)]
    pub hsts: Option<Hsts>,
    #[serde(default)]
    pub ocsp_stapling: bool,
    #[serde(default)]
    pub profile: TlsProfile,
    #[serde(default)]
    pub http3: bool,
}

impl Default for SslConfig {
    fn default() -> Self {
        Self { mode: SslMode::None, redirect_http: true, hsts: None, ocsp_stapling: false, profile: TlsProfile::Intermediate, http3: false }
    }
}

impl SslConfig {
    pub fn enabled(&self) -> bool {
        self.mode != SslMode::None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CloudflareOptions {
    /// Accept traffic only from Cloudflare IP ranges.
    #[serde(default)]
    pub only_cloudflare_ips: bool,
    /// Restore the visitor's real IP from `CF-Connecting-IP`.
    #[serde(default)]
    pub restore_real_ip: bool,
    /// Authenticated Origin Pulls (mTLS): require Cloudflare's client cert.
    #[serde(default)]
    pub authenticated_origin_pulls: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RedirectMatch {
    #[default]
    Exact,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redirect {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub r#match: RedirectMatch,
    #[serde(default = "default_redirect_code")]
    pub code: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    #[default]
    Off,
    /// FastCGI cache (PHP sites).
    Fastcgi,
    /// Proxy cache (proxy/Node/Python sites).
    Proxy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheConfig {
    #[serde(default)]
    pub mode: CacheMode,
    #[serde(default = "default_cache_ttl")]
    pub ttl_secs: u32,
    /// `Cache-Control` max-age (days) for static assets; 0 disables.
    #[serde(default)]
    pub static_assets_days: u16,
}

fn default_cache_ttl() -> u32 {
    600
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self { mode: CacheMode::Off, ttl_secs: default_cache_ttl(), static_assets_days: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasicAuthUser {
    pub name: String,
    /// Pre-hashed credential in htpasswd format (`$2y$...`, `$apr1$...`, `$5$`/`$6$`).
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasicAuth {
    pub realm: String,
    pub users: Vec<BasicAuthUser>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AccessRules {
    /// If non-empty, only these networks may connect.
    #[serde(default)]
    pub allow: Vec<IpNet>,
    #[serde(default)]
    pub deny: Vec<IpNet>,
    #[serde(default)]
    pub basic_auth: Option<BasicAuth>,
    /// Reject well-known abusive crawlers by User-Agent.
    #[serde(default)]
    pub block_bots: bool,
}

/// What the web application firewall does with a request that matches an attack rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WafMode {
    #[default]
    Off,
    /// Rules run and log, nothing is blocked: the safe way to see what a rule set would catch.
    Detect,
    /// Matching requests are rejected.
    Block,
}

/// Protection against attacks and floods, on top of the access rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Protection {
    #[serde(default)]
    pub waf: WafMode,
    /// Requests per minute one visitor (IP address) may make; the rest get `429 Too Many Requests`.
    #[serde(default)]
    pub rate_limit_per_minute: Option<u32>,
}

impl Protection {
    pub fn validate(&self) -> Result<()> {
        if self.rate_limit_per_minute.is_some_and(|r| !(10..=60_000).contains(&r)) {
            return Err(Error::invalid("rate limit: must be 10..=60000 requests per minute"));
        }
        Ok(())
    }
}

/// Raw nginx directives for what the neutral model cannot express (extra locations, header maps, custom limits).
/// Written by administrators only; the web server's own check still validates the result before it goes live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Advanced {
    /// Added inside the site's `server` blocks.
    #[serde(default)]
    pub server: String,
    /// Added inside `location /` of proxy sites, after the proxy settings.
    #[serde(default)]
    pub location: String,
}

impl Advanced {
    pub fn is_empty(&self) -> bool {
        self.server.trim().is_empty() && self.location.trim().is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        for (what, text) in [("server", &self.server), ("location", &self.location)] {
            if text.len() > 8000 {
                return Err(Error::invalid(format!("advanced {what} directives are limited to 8000 characters")));
            }
            if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t')) {
                return Err(Error::invalid(format!("advanced {what} directives contain control characters")));
            }
            // braces must balance outside quotes, so a snippet cannot close the block it sits in
            let (mut depth, mut quote) = (0i32, None::<char>);
            for c in text.chars() {
                match (quote, c) {
                    (None, '\'' | '"') => quote = Some(c),
                    (Some(q), c) if c == q => quote = None,
                    (None, '{') => depth += 1,
                    (None, '}') => {
                        depth -= 1;
                        if depth < 0 {
                            return Err(Error::invalid(format!("advanced {what} directives close a block they did not open")));
                        }
                    }
                    _ => {}
                }
            }
            if depth != 0 || quote.is_some() {
                return Err(Error::invalid(format!("advanced {what} directives have unbalanced braces or quotes")));
            }
            // directives that load code or reach outside the site
            // (looked at per statement, so `a; load_module x;` on one line is caught too)
            for statement in text.split([';', '{', '}', '\n']) {
                let name = statement.split_whitespace().next().unwrap_or("");
                let banned = name.starts_with("perl_")
                    || name.starts_with("lua_")
                    || name.contains("_by_lua")
                    || name.starts_with("js_")
                    || matches!(
                        name,
                        "load_module"
                            | "include"
                            | "ssl_engine"
                            | "daemon"
                            | "user"
                            | "env"
                            | "pid"
                            | "ssl_certificate_key"
                            | "ssl_certificate"
                    );
                if banned {
                    return Err(Error::invalid(format!("the directive '{name}' is not allowed in advanced settings")));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPage {
    pub code: u16,
    /// URL path of a page inside the document root, e.g. `/404.html`.
    pub page: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub id: String,
    /// Immutable identifier for file, pool and unit names.
    pub slug: String,
    /// Linux user that owns the site.
    pub owner: String,
    pub kind: SiteKind,
    pub domains: Domains,
    /// Document root, absolute, inside `/home/<owner>/`.
    pub docroot: String,
    pub backend: Backend,
    #[serde(default)]
    pub ssl: SslConfig,
    #[serde(default)]
    pub cloudflare: CloudflareOptions,
    #[serde(default)]
    pub redirects: Vec<Redirect>,
    #[serde(default)]
    pub cache: CacheConfig,
    #[serde(default)]
    pub access: AccessRules,
    #[serde(default)]
    pub error_pages: Vec<ErrorPage>,
    /// Serve a 503 maintenance page for every request.
    #[serde(default)]
    pub maintenance: bool,
    #[serde(default = "default_max_body")]
    pub max_body_mb: u32,
    /// PHP-FPM pool tuning (PHP sites only).
    #[serde(default)]
    pub php: PhpSettings,
    #[serde(default)]
    pub protection: Protection,
    #[serde(default)]
    pub advanced: Advanced,
}

fn default_max_body() -> u32 {
    64
}

/// Per-site PHP limits, written into the site's own FPM pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhpSettings {
    pub memory_limit_mb: u32,
    pub max_execution_time: u32,
    /// Upper bound of simultaneous PHP workers for this site.
    pub max_children: u32,
    pub display_errors: bool,
}

impl Default for PhpSettings {
    fn default() -> Self {
        Self { memory_limit_mb: 256, max_execution_time: 60, max_children: 10, display_errors: false }
    }
}

impl PhpSettings {
    pub fn validate(&self) -> Result<()> {
        if !(16..=8192).contains(&self.memory_limit_mb) {
            return Err(Error::invalid("php memory limit: must be 16..=8192 MB"));
        }
        if !(1..=3600).contains(&self.max_execution_time) {
            return Err(Error::invalid("php max execution time: must be 1..=3600 seconds"));
        }
        if !(1..=200).contains(&self.max_children) {
            return Err(Error::invalid("php max children: must be 1..=200"));
        }
        Ok(())
    }
}

impl Site {
    /// The directory a deployment works in: the document root without a trailing `public` or `web`.
    pub fn app_dir(&self) -> String {
        let root = self.docroot.trim_end_matches('/');
        for tail in ["/public", "/web"] {
            if let Some(dir) = root.strip_suffix(tail) {
                return dir.to_string();
            }
        }
        root.to_string()
    }

    /// Full validation. Drivers and the agent call this before rendering;
    /// nothing that fails here may reach a config file.
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty() || self.id.len() > 64 || !self.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(Error::invalid("site id: expected up to 64 characters of [A-Za-z0-9-]"));
        }
        validate::slug(&self.slug)?;
        validate::unix_user(&self.owner)?;

        if validate::domain(&self.domains.primary, false)? != self.domains.primary {
            return Err(Error::invalid("domain: primary domain must be lower-case"));
        }
        let mut names = BTreeSet::new();
        names.insert(self.domains.primary.clone());
        for alias in &self.domains.aliases {
            if validate::domain(alias, true)? != *alias {
                return Err(Error::invalid(format!("domain {alias}: must be lower-case")));
            }
            if !names.insert(alias.clone()) {
                return Err(Error::invalid(format!("domain {alias}: listed twice")));
            }
        }
        if self.domains.www != WwwMode::Off && self.domains.primary.starts_with("*.") {
            return Err(Error::invalid("www handling cannot be combined with a wildcard primary domain"));
        }

        validate::path_within(&self.docroot, &format!("/home/{}", self.owner))?;

        if !self.backend.matches_kind(self.kind) {
            return Err(Error::invalid(format!("backend does not match site kind {:?}", self.kind)));
        }
        match &self.backend {
            Backend::Static { .. } => {}
            Backend::Php { version, .. } => validate::php_version(version)?,
            Backend::Proxy { host, port, .. } => {
                validate::host(host)?;
                validate::port(*port)?;
            }
            Backend::Redirect { to, code } => {
                validate::redirect_target(to)?;
                redirect_code(*code)?;
            }
        }

        for r in &self.redirects {
            validate::url_path(&r.from)?;
            validate::redirect_target(&r.to)?;
            redirect_code(r.code)?;
        }
        for p in &self.error_pages {
            if !(400..=599).contains(&p.code) {
                return Err(Error::invalid(format!("error page: status {} is not an error code", p.code)));
            }
            validate::url_path(&p.page)?;
        }
        if let Some(ba) = &self.access.basic_auth {
            validate::quoted_text(&ba.realm, 64)?;
            if ba.users.is_empty() {
                return Err(Error::invalid("basic auth: at least one user is required"));
            }
            for u in &ba.users {
                basic_auth_user(u)?;
            }
        }
        self.php.validate()?;
        self.protection.validate()?;
        self.advanced.validate()?;
        if self.max_body_mb == 0 || self.max_body_mb > 102_400 {
            return Err(Error::invalid("max_body_mb: must be 1..=102400"));
        }
        if self.cache.ttl_secs == 0 || self.cache.ttl_secs > 31_536_000 {
            return Err(Error::invalid("cache ttl: must be 1..=31536000 seconds"));
        }
        match (self.cache.mode, &self.backend) {
            (CacheMode::Fastcgi, Backend::Php { .. }) | (CacheMode::Proxy, Backend::Proxy { .. }) | (CacheMode::Off, _) => {}
            (mode, _) => return Err(Error::invalid(format!("cache mode {mode:?} does not apply to this site type"))),
        }
        if !self.ssl.enabled()
            && (self.ssl.http3 || self.ssl.hsts.is_some() || self.ssl.ocsp_stapling || self.cloudflare.authenticated_origin_pulls)
        {
            return Err(Error::invalid("http3, hsts, ocsp stapling and origin pulls require ssl to be enabled"));
        }
        if let Some(h) = &self.ssl.hsts {
            if h.max_age > 63_072_000 {
                return Err(Error::invalid("hsts: max_age is capped at two years"));
            }
        }
        Ok(())
    }
}

fn redirect_code(code: u16) -> Result<()> {
    if matches!(code, 301 | 302 | 307 | 308) { Ok(()) } else { Err(Error::invalid("redirect: status must be 301, 302, 307 or 308")) }
}

fn basic_auth_user(u: &BasicAuthUser) -> Result<()> {
    let name_ok = !u.name.is_empty()
        && u.name.len() <= 64
        && u.name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@'));
    if !name_ok {
        return Err(Error::invalid("basic auth: user name must be 1..=64 characters of [A-Za-z0-9_.@-]"));
    }
    let known = ["$2y$", "$2b$", "$2a$", "$apr1$", "$5$", "$6$"];
    let hash_ok = known.iter().any(|p| u.hash.starts_with(p))
        && u.hash.len() <= 256
        && u.hash.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'$' | b'.' | b'/' | b'+' | b'=' | b','));
    if !hash_ok {
        return Err(Error::invalid("basic auth: password must be supplied as a bcrypt/apr1/sha-crypt hash"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::fixtures::static_site as sample;

    #[test]
    fn sample_is_valid() {
        sample().validate().unwrap();
    }

    #[test]
    fn server_names_expand_www() {
        let mut d = Domains { primary: "example.com".into(), aliases: vec!["example.org".into()], www: WwwMode::ToApex };
        assert_eq!(d.server_names(), ["example.com", "example.org", "www.example.com"]);
        d.primary = "www.example.com".into();
        d.www = WwwMode::ToWww;
        assert_eq!(d.server_names(), ["www.example.com", "example.org", "example.com"]);
    }

    #[test]
    fn rejects_injection_and_escapes() {
        let mut s = sample();
        s.docroot = "/home/example/htdocs/x; } server { listen 1".into();
        assert!(s.validate().is_err());

        let mut s = sample();
        s.docroot = "/home/other/htdocs/x".into();
        assert!(s.validate().is_err(), "docroot of another user");

        let mut s = sample();
        s.docroot = "/home/example/../root".into();
        assert!(s.validate().is_err());

        let mut s = sample();
        s.owner = "root".into();
        assert!(s.validate().is_err());

        let mut s = sample();
        s.redirects.push(Redirect { from: "/a".into(), to: "/b;return 200".into(), r#match: RedirectMatch::Exact, code: 301 });
        assert!(s.validate().is_err());
    }

    #[test]
    fn rejects_inconsistent_models() {
        let mut s = sample();
        s.kind = SiteKind::Php;
        assert!(s.validate().is_err(), "kind/backend mismatch");

        let mut s = sample();
        s.cache.mode = CacheMode::Fastcgi;
        assert!(s.validate().is_err(), "fastcgi cache on a static site");

        let mut s = sample();
        s.ssl.http3 = true;
        assert!(s.validate().is_err(), "http3 without ssl");
    }

    #[test]
    fn basic_auth_requires_a_hash() {
        let mut s = sample();
        s.access.basic_auth =
            Some(BasicAuth { realm: "Private".into(), users: vec![BasicAuthUser { name: "bob".into(), hash: "plaintext".into() }] });
        assert!(s.validate().is_err());
        s.access.basic_auth.as_mut().unwrap().users[0].hash = "$2y$10$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ01234".into();
        s.validate().unwrap();
    }

    #[test]
    fn json_round_trip() {
        let s = sample();
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Site>(&json).unwrap(), s);
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod fixtures {
    use super::*;

    /// A valid static site, handy for tests in other crates.
    pub fn static_site() -> Site {
        Site {
            id: "0191a1de-0000-7000-8000-000000000001".into(),
            slug: "example-com".into(),
            owner: "example".into(),
            kind: SiteKind::Static,
            domains: Domains { primary: "example.com".into(), aliases: vec![], www: WwwMode::Off },
            docroot: "/home/example/htdocs/example.com".into(),
            backend: Backend::Static { spa_fallback: false, autoindex: false },
            ssl: SslConfig::default(),
            cloudflare: CloudflareOptions::default(),
            redirects: vec![],
            cache: CacheConfig::default(),
            access: AccessRules::default(),
            error_pages: vec![],
            maintenance: false,
            max_body_mb: 64,
            php: PhpSettings::default(),
            protection: Protection::default(),
            advanced: Advanced::default(),
        }
    }
}
