//! The closed set of operations the root agent performs.

use crate::ops::{
    AiRequest, AiResponse, BackupRequest, BackupResponse, CertRequest, CertResponse, CloudflareRequest, CloudflareResponse, CronRequest,
    CronResponse, DbRequest, DbResponse, DeployRequest, DeployResponse, DnsRequest, DnsResponse, DockerRequest, DockerResponse,
    FirewallRequest, FirewallResponse, FsRequest, FsResponse, LogRequest, LogResponse, ResticRequest, ResticResponse, Runtime,
    SecurityRequest, SecurityResponse, StackRequest, StackResponse, UpdateRequest, UpdateResponse, WpRequest, WpResponse,
};
use serde::{Deserialize, Serialize};
use xp_core::{ErrorBody, site::Site, validate, webserver::WebServerKind};

/// Bumped on any incompatible change; checked by `Ping`.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "snake_case")]
pub enum Request {
    Ping,
    HostInfo,
    Service(ServiceRequest),
    WebServer(WebServerRequest),
    Site(SiteRequest),
    Stack(StackRequest),
    Cert(CertRequest),
    Database(DbRequest),
    Files(FsRequest),
    Cron(CronRequest),
    Logs(LogRequest),
    Firewall(FirewallRequest),
    Backup(BackupRequest),
    Deploy(DeployRequest),
    Security(SecurityRequest),
    Docker(DockerRequest),
    Wordpress(WpRequest),
    Dns(DnsRequest),
    Cloudflare(CloudflareRequest),
    Restic(ResticRequest),
    Update(UpdateRequest),
    Ai(AiRequest),
}

impl Request {
    /// Short stable name used in the agent's audit log.
    pub fn name(&self) -> &'static str {
        match self {
            Request::Ping => "ping",
            Request::HostInfo => "host_info",
            Request::Service(_) => "service",
            Request::Site(SiteRequest::Provision { .. }) => "site.provision",
            Request::Site(SiteRequest::InstallCert { .. }) => "site.install_cert",
            Request::Site(SiteRequest::Deprovision { .. }) => "site.deprovision",
            Request::Site(SiteRequest::SetupRuntime { .. }) => "site.setup_runtime",
            Request::Site(SiteRequest::RemoveRuntime { .. }) => "site.remove_runtime",
            Request::Stack(StackRequest::Status { .. }) => "stack.status",
            Request::Stack(StackRequest::Install { .. }) => "stack.install",
            Request::Stack(StackRequest::Plan { .. }) => "stack.plan",
            Request::Stack(StackRequest::Remove { .. }) => "stack.remove",
            Request::Cert(CertRequest::Issue { .. }) => "cert.issue",
            Request::Cert(CertRequest::Renew { .. }) => "cert.renew",
            Request::Database(_) => "database",
            Request::Files(_) => "files",
            Request::Cron(_) => "cron",
            Request::Logs(_) => "logs",
            Request::Firewall(_) => "firewall",
            Request::Backup(_) => "backup",
            Request::Deploy(_) => "deploy",
            Request::Security(_) => "security",
            Request::Docker(_) => "docker",
            Request::Wordpress(_) => "wordpress",
            Request::Dns(_) => "dns",
            Request::Cloudflare(_) => "cloudflare",
            Request::Restic(_) => "restic",
            Request::Update(_) => "update",
            Request::Ai(_) => "ai",
            Request::WebServer(WebServerRequest::ApplySite { .. }) => "webserver.apply_site",
            Request::WebServer(WebServerRequest::RemoveSite { .. }) => "webserver.remove_site",
            Request::WebServer(WebServerRequest::ReadSite { .. }) => "webserver.read_site",
            Request::WebServer(WebServerRequest::Validate { .. }) => "webserver.validate",
            Request::WebServer(WebServerRequest::Reload { .. }) => "webserver.reload",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", content = "data", rename_all = "snake_case")]
pub enum Response {
    Pong { protocol: u32, version: String },
    HostInfo(HostInfo),
    Service(ServiceStatus),
    WebServer(WebServerResponse),
    Site(SiteResponse),
    Stack(StackResponse),
    Cert(CertResponse),
    Database(DbResponse),
    Files(FsResponse),
    Cron(CronResponse),
    Logs(LogResponse),
    Firewall(FirewallResponse),
    Backup(BackupResponse),
    Deploy(DeployResponse),
    Security(SecurityResponse),
    Docker(DockerResponse),
    Wordpress(WpResponse),
    Dns(DnsResponse),
    Cloudflare(CloudflareResponse),
    Restic(ResticResponse),
    Update(UpdateResponse),
    Ai(AiResponse),
    Error(ErrorBody),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostInfo {
    pub hostname: String,
    pub os: String,
    pub kernel: String,
    pub arch: String,
    pub uptime_secs: u64,
    pub agent_version: String,
    /// True when the agent only logs what it would do (development mode).
    pub dry_run: bool,
}

// ---- services -------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceRequest {
    pub unit: ServiceUnit,
    pub action: ServiceAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceAction {
    Status,
    Start,
    Stop,
    Restart,
    Reload,
    Enable,
    Disable,
}

impl ServiceAction {
    pub fn systemctl_verb(self) -> &'static str {
        match self {
            Self::Status => "is-active",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Reload => "reload",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceStatus {
    pub unit: ServiceUnit,
    pub active: bool,
    /// systemd's ActiveState (`active`, `inactive`, `failed`, ...).
    pub state: String,
    pub enabled: bool,
}

/// A systemd unit the panel may manage. Only well-known stack services are
/// accepted, so the panel (or whoever hijacks it) cannot stop `sshd` or
/// restart an arbitrary unit through the agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServiceUnit(String);

const FIXED_UNITS: &[&str] = &[
    "nginx",
    "apache2",
    "caddy",
    "lshttpd",
    "mysql",
    "mariadb",
    "postgresql",
    "redis-server",
    "valkey",
    "docker",
    "fail2ban",
    "pdns",
    "named",
    "extrapanel",
];

impl ServiceUnit {
    pub fn parse(name: &str) -> Result<Self, String> {
        let fixed = FIXED_UNITS.contains(&name);
        // a site's own process unit: xp-<slug>
        let site_unit = name.strip_prefix("xp-").is_some_and(|slug| validate::slug(slug).is_ok());
        let php = name.strip_prefix("php").and_then(|r| r.strip_suffix("-fpm")).is_some_and(|ver| validate::php_version(ver).is_ok());
        if fixed || php || site_unit { Ok(Self(name.to_string())) } else { Err(format!("service '{name}' is not manageable")) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Unit name as passed to systemctl.
    pub fn systemd_name(&self) -> String {
        format!("{}.service", self.0)
    }
}

impl TryFrom<String> for ServiceUnit {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Self::parse(&s)
    }
}

impl From<ServiceUnit> for String {
    fn from(u: ServiceUnit) -> String {
        u.0
    }
}

// ---- site host resources --------------------------------------------------

/// Things a site needs on the host besides web server config.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SiteRequest {
    /// Ensure the Linux account and the directory chain down to `docroot`
    /// exist and belong to `owner`. Idempotent.
    Provision { owner: String, docroot: String },
    /// Store TLS material for a site (`<ssl_root>/<slug>/`).
    InstallCert { slug: String, fullchain_pem: String, private_key_pem: String },
    /// Remove a site's TLS material and, when `delete_account_and_files` is
    /// set, the owner's account **and home directory**.
    Deprovision { slug: String, owner: String, delete_account_and_files: bool },
    /// Create the PHP-FPM pool or the systemd unit that runs the site's code. Idempotent.
    SetupRuntime { slug: String, owner: String, runtime: Runtime },
    /// Remove what SetupRuntime created (the pool of php_version, and the process unit).
    RemoveRuntime { slug: String, php_version: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SiteResponse {
    Provisioned { account_created: bool },
    CertInstalled,
    Deprovisioned,
    RuntimeReady,
    RuntimeRemoved,
}

// ---- web server -----------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WebServerRequest {
    /// Render the site with the driver, validate, replace atomically, reload.
    /// Rolls back automatically if validation or reload fails.
    ApplySite {
        driver: WebServerKind,
        site: Box<Site>,
    },
    RemoveSite {
        driver: WebServerKind,
        slug: String,
    },
    /// Current on-disk files of a site (drift detection).
    ReadSite {
        driver: WebServerKind,
        slug: String,
    },
    Validate {
        driver: WebServerKind,
    },
    Reload {
        driver: WebServerKind,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigFileInfo {
    /// Path relative to the web server's panel-managed config root.
    pub path: String,
    pub sha256: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebServerResponse {
    Applied { files: Vec<ConfigFileInfo>, checksum: String },
    Removed,
    Files { files: Vec<ConfigFileInfo> },
    Valid { output: String },
    Reloaded,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_units_deserialize() {
        for ok in ["nginx", "php8.3-fpm", "php7.4-fpm", "mariadb"] {
            assert!(ServiceUnit::parse(ok).is_ok(), "{ok}");
        }
        for bad in ["ssh", "sshd", "php-fpm", "php8-fpm", "nginx; reboot", "../x", "", "systemd-logind"] {
            assert!(ServiceUnit::parse(bad).is_err(), "{bad}");
        }
        let req = r#"{"op":"service","args":{"unit":"sshd","action":"stop"}}"#;
        assert!(serde_json::from_str::<Request>(req).is_err());
        let req = r#"{"op":"service","args":{"unit":"nginx","action":"reload"}}"#;
        assert!(serde_json::from_str::<Request>(req).is_ok());
    }

    #[test]
    fn unknown_ops_are_rejected() {
        assert!(serde_json::from_str::<Request>(r#"{"op":"exec","args":{"cmd":"id"}}"#).is_err());
    }
}
