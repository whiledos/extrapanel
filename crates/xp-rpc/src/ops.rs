//! Host operations beyond sites and web servers: software stack, certificates,
//! databases, files, cron, logs, firewall, backups and site runtimes.
//!
//! Like the rest of the protocol these are closed enums. The agent validates
//! every field before it builds a fixed argument vector.

use serde::{Deserialize, Serialize};
use xp_core::validate;

// ---- software stack ---------------------------------------------------------

/// A piece of software the panel can install. Only these map to packages.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "component", content = "version", rename_all = "snake_case")]
pub enum Component {
    Nginx,
    Apache,
    Caddy,
    /// From LiteSpeed's own apt repository (Debian and Ubuntu do not ship it).
    #[serde(rename = "openlitespeed")]
    OpenLiteSpeed,
    /// nginx in front, Apache on 127.0.0.1:8080 behind it (for `.htaccess`).
    NginxApache,
    /// The authoritative name server behind the DNS section.
    #[serde(rename = "powerdns")]
    PowerDns,
    /// The classic authoritative name server. Only one of PowerDNS and BIND can own port 53.
    #[serde(rename = "bind")]
    Bind,
    /// certbot's Cloudflare plugin (DNS-01, wildcard certificates).
    CertbotCloudflare,
    /// Encrypted, deduplicated offsite backups.
    Restic,
    /// ModSecurity with the OWASP Core Rule Set for nginx.
    WafNginx,
    /// ModSecurity with the OWASP Core Rule Set for Apache.
    WafApache,
    /// `8.3`
    Php(String),
    Mariadb,
    Postgresql,
    Redis,
    Certbot,
    Ufw,
    Fail2ban,
    Nodejs,
    Python,
    Docker,
    WpCli,
}

impl Component {
    pub fn validate(&self) -> xp_core::Result<()> {
        match self {
            Component::Php(v) => validate::php_version(v),
            _ => Ok(()),
        }
    }

    /// Debian/Ubuntu packages that make the component usable.
    pub fn packages(&self) -> Vec<String> {
        let one = |p: &str| vec![p.to_string()];
        match self {
            Component::Nginx => one("nginx"),
            Component::Apache => one("apache2"),
            Component::Caddy => one("caddy"),
            Component::OpenLiteSpeed => one("openlitespeed"),
            Component::NginxApache => vec!["nginx".into(), "apache2".into()],
            Component::PowerDns => vec!["pdns-server".into(), "pdns-backend-sqlite3".into(), "sqlite3".into()],
            Component::Bind => vec!["bind9".into(), "bind9-utils".into()],
            Component::CertbotCloudflare => one("python3-certbot-dns-cloudflare"),
            Component::Restic => one("restic"),
            Component::WafNginx => vec!["libnginx-mod-http-modsecurity".into(), "modsecurity-crs".into()],
            Component::WafApache => vec!["libapache2-mod-security2".into(), "modsecurity-crs".into()],
            Component::Php(v) => ["fpm", "cli", "mysql", "pgsql", "xml", "mbstring", "curl", "zip", "gd", "intl", "bcmath", "opcache"]
                .iter()
                .map(|ext| format!("php{v}-{ext}"))
                .collect(),
            Component::Mariadb => vec!["mariadb-server".into(), "mariadb-client".into()],
            Component::Postgresql => vec!["postgresql".into(), "postgresql-client".into()],
            Component::Redis => one("redis-server"),
            Component::Certbot => one("certbot"),
            Component::Ufw => one("ufw"),
            Component::Fail2ban => one("fail2ban"),
            Component::Nodejs => vec!["nodejs".into(), "npm".into()],
            Component::Python => vec!["python3".into(), "python3-venv".into(), "python3-pip".into(), "gunicorn".into()],
            Component::Docker => one("docker.io"),
            // downloaded and checked by the agent, not an apt package
            Component::WpCli => Vec::new(),
        }
    }

    /// Package whose presence means the component is installed.
    pub fn probe_package(&self) -> String {
        match self {
            Component::Php(v) => format!("php{v}-fpm"),
            // both halves must be present
            Component::NginxApache => "apache2".into(),
            Component::Mariadb => "mariadb-server".into(),
            Component::Postgresql => "postgresql".into(),
            Component::Nodejs => "nodejs".into(),
            Component::Python => "python3".into(),
            Component::WpCli => "wp-cli".into(),
            other => other.packages().remove(0),
        }
    }

    /// systemd unit that should be running afterwards, if any.
    pub fn unit(&self) -> Option<String> {
        match self {
            Component::Nginx => Some("nginx".into()),
            Component::Apache => Some("apache2".into()),
            Component::Caddy => Some("caddy".into()),
            Component::OpenLiteSpeed => Some("lshttpd".into()),
            Component::PowerDns => Some("pdns".into()),
            Component::Bind => Some("named".into()),
            Component::Php(v) => Some(format!("php{v}-fpm")),
            Component::Mariadb => Some("mariadb".into()),
            Component::Postgresql => Some("postgresql".into()),
            Component::Redis => Some("redis-server".into()),
            Component::Fail2ban => Some("fail2ban".into()),
            Component::Docker => Some("docker".into()),
            Component::WpCli => None,
            // starts its two services itself
            Component::NginxApache => None,
            Component::Certbot
            | Component::CertbotCloudflare
            | Component::Restic
            | Component::WafNginx
            | Component::WafApache
            | Component::Ufw
            | Component::Nodejs
            | Component::Python => None,
        }
    }

    pub fn id(&self) -> String {
        match self {
            Component::Php(v) => format!("php{v}"),
            other => serde_json::to_value(other)
                .ok()
                .and_then(|v| v.get("component").and_then(|c| c.as_str().map(String::from)))
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StackRequest {
    /// Which components are installed, with their package versions.
    Status { components: Vec<Component> },
    /// Install the packages, wire the panel's config include into the web server, start the service.
    Install { component: Component },
    /// What installing would add, without changing anything: package names and versions.
    Plan { component: Component },
    /// Uninstall a DNS server (the only components that can be removed from the panel).
    Remove { component: Component },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComponentState {
    pub component: Component,
    pub installed: bool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StackResponse {
    Status { components: Vec<ComponentState> },
    Installed { component: Component, output: String },
    Plan { packages: Vec<PlannedPackage>, note: Option<String> },
    Removed { output: String },
}

/// One package an installation would bring, with the version apt would pick.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlannedPackage {
    pub name: String,
    pub version: String,
    /// True for the packages the component is made of; false for what they depend on.
    pub main: bool,
}

// ---- certificates (Let's Encrypt) --------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CertRequest {
    /// HTTP-01 through the shared ACME webroot, then copy the result next to the site's other TLS files.
    ///
    /// With `dns_cloudflare_token` the names are proven through DNS-01 at Cloudflare instead, which is
    /// the only way to get wildcard names.
    Issue {
        slug: String,
        domains: Vec<String>,
        email: String,
        staging: bool,
        #[serde(default)]
        dns_cloudflare_token: Option<String>,
    },
    /// Force a renewal of one certificate now.
    Renew { slug: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CertResponse {
    /// The public chain, so the panel can read expiry and issuer.
    Issued {
        fullchain_pem: String,
    },
    Renewed {
        fullchain_pem: String,
    },
}

// ---- databases ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbEngine {
    Mysql,
    Postgres,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DbRequest {
    Create {
        engine: DbEngine,
        name: String,
        user: String,
        password: String,
    },
    Drop {
        engine: DbEngine,
        name: String,
        user: String,
    },
    SetPassword {
        engine: DbEngine,
        user: String,
        password: String,
    },
    /// Names of databases that exist on the server (system schemas hidden).
    List {
        engine: DbEngine,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DbResponse {
    Done,
    Names { names: Vec<String> },
}

// ---- files (always performed as the site's own account) -----------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FsRequest {
    List { owner: String, path: String },
    Read { owner: String, path: String, max_bytes: u64 },
    Write { owner: String, path: String, data_b64: String },
    Mkdir { owner: String, path: String },
    Delete { owner: String, path: String },
    Rename { owner: String, from: String, to: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsKind {
    File,
    Dir,
    Link,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub kind: FsKind,
    pub size: u64,
    /// Unix seconds.
    pub mtime: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FsResponse {
    Entries { entries: Vec<FsEntry> },
    File { data_b64: String, truncated: bool },
    Done,
}

// ---- cron -----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronEntry {
    pub schedule: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CronRequest {
    Get {
        owner: String,
    },
    /// Replaces the account's whole crontab.
    Set {
        owner: String,
        entries: Vec<CronEntry>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CronResponse {
    Entries { entries: Vec<CronEntry> },
    Done,
}

// ---- logs -----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogKind {
    Access,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum LogRequest {
    Site { slug: String, kind: LogKind, lines: u32 },
    Service { unit: crate::proto::ServiceUnit, lines: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LogResponse {
    pub text: String,
}

// ---- firewall ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proto {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FirewallRequest {
    Status,
    Allow {
        port: u16,
        proto: Proto,
        from: Option<String>,
    },
    Deny {
        port: u16,
        proto: Proto,
        from: Option<String>,
    },
    /// Delete by the number `Status` showed.
    Delete {
        number: u32,
    },
    /// Allows SSH, HTTP, HTTPS and the panel port first, so enabling cannot lock the operator out.
    Enable {
        panel_port: u16,
    },
    Disable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FirewallResponse {
    pub active: bool,
    /// Raw `ufw status numbered` rule lines.
    pub rules: Vec<String>,
}

// ---- backups ----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BackupRequest {
    /// Archive `/home/<owner>` as `<slug>-<timestamp>.tar.gz`.
    Create {
        slug: String,
        owner: String,
    },
    List,
    Delete {
        file: String,
    },
    /// Unpack over the owner's home and hand the files back to them.
    Restore {
        file: String,
        owner: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupInfo {
    pub file: String,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackupResponse {
    Created { info: BackupInfo },
    List { backups: Vec<BackupInfo> },
    Done,
}

// ---- site runtimes ------------------------------------------------------------------

/// What runs a site's code besides the web server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "runtime", rename_all = "snake_case")]
pub enum Runtime {
    /// A dedicated PHP-FPM pool running as the site's account.
    Php { version: String, max_children: u32, memory_limit_mb: u32, max_execution_time: u32, upload_max_mb: u32, display_errors: bool },
    /// A long-running process (Node.js, Python) as a hardened systemd unit.
    Process { workdir: String, exec: Vec<String>, port: u16, env: Vec<(String, String)> },
}

// ---- deployments ----------------------------------------------------------------------

/// Everything runs as the site's own account.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DeployRequest {
    /// Make sure the account has an SSH key for private repositories; returns the public half.
    DeployKey { owner: String },
    /// Bring `dir` to the tip of `branch` (clone on first use). Returns the commits before and after.
    Sync { owner: String, dir: String, repo_url: String, branch: String },
    /// Go back to an earlier commit.
    Reset { owner: String, dir: String, sha: String },
    /// One build or restart command, no shell: a program and its arguments.
    Run { owner: String, dir: String, argv: Vec<String> },
    /// Copy one site's files over another's (staging clones).
    CloneFiles { from_owner: String, from_dir: String, to_owner: String, to_dir: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeployResponse {
    Key { public_key: String },
    Synced { before: Option<String>, after: String },
    Done { output: String },
}
// ---- security ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SecurityRequest {
    /// Read-only checks of the host's hardening.
    Audit,
    Fail2banStatus,
    /// Lift a ban everywhere.
    Unban {
        ip: String,
    },
    /// Post a message to a chat webhook (Slack, Discord, Mattermost compatible JSON).
    Notify {
        url: String,
        text: String,
    },
    /// Look through a site's files for malware: ClamAV when installed, plus checks for the code patterns web shells share.
    Scan {
        owner: String,
    },
    /// Lock a file away: it is renamed with a `.xp-quarantine` suffix and loses all permissions. Done as the
    /// site's own account, so it can only ever touch that account's files.
    Quarantine {
        owner: String,
        path: String,
    },
    /// Undo [`SecurityRequest::Quarantine`].
    Unquarantine {
        owner: String,
        path: String,
    },
}

/// A file a scan flagged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScanFinding {
    pub path: String,
    pub signature: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityCheck {
    pub id: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Jail {
    pub name: String,
    pub currently_banned: u32,
    pub total_banned: u32,
    pub banned_ips: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SecurityResponse {
    Audit { checks: Vec<SecurityCheck> },
    Fail2ban { running: bool, jails: Vec<Jail> },
    Scan { engine: String, findings: Vec<ScanFinding>, truncated: bool },
    Done,
}
// ---- docker apps ------------------------------------------------------------------------

/// An application the panel can run in a container. The list is fixed: the agent starts nothing else.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct DockerApp {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub image: &'static str,
    pub container_port: u16,
    /// Directory inside the container that keeps its data (a named volume is mounted there).
    pub data_path: Option<&'static str>,
}

pub const DOCKER_APPS: &[DockerApp] = &[
    DockerApp {
        id: "uptime-kuma",
        name: "Uptime Kuma",
        description: "Watches your sites and sends alerts when they go down.",
        image: "louislam/uptime-kuma:1",
        container_port: 3001,
        data_path: Some("/app/data"),
    },
    DockerApp {
        id: "n8n",
        name: "n8n",
        description: "Workflow automation with a visual editor.",
        image: "docker.n8n.io/n8nio/n8n:1.76.1",
        container_port: 5678,
        data_path: Some("/home/node/.n8n"),
    },
    DockerApp {
        id: "gitea",
        name: "Gitea",
        description: "A small self-hosted git service.",
        image: "gitea/gitea:1.22",
        container_port: 3000,
        data_path: Some("/data"),
    },
    DockerApp {
        id: "vaultwarden",
        name: "Vaultwarden",
        description: "A Bitwarden-compatible password manager.",
        image: "vaultwarden/server:1.32.7",
        container_port: 80,
        data_path: Some("/data"),
    },
    DockerApp {
        id: "ghost",
        name: "Ghost",
        description: "A publishing platform for blogs and newsletters.",
        image: "ghost:5",
        container_port: 2368,
        data_path: Some("/var/lib/ghost/content"),
    },
    DockerApp {
        id: "memos",
        name: "Memos",
        description: "A lightweight note-taking service.",
        image: "neosmemo/memos:0.23.0",
        container_port: 5230,
        data_path: Some("/var/opt/memos"),
    },
    DockerApp {
        id: "grafana",
        name: "Grafana",
        description: "Dashboards for metrics and logs.",
        image: "grafana/grafana:11.4.0",
        container_port: 3000,
        data_path: Some("/var/lib/grafana"),
    },
    DockerApp {
        id: "adminer",
        name: "Adminer",
        description: "A single-file database manager.",
        image: "adminer:4",
        container_port: 8080,
        data_path: None,
    },
    DockerApp {
        id: "it-tools",
        name: "IT Tools",
        description: "Handy tools for developers, in the browser.",
        image: "corentinth/it-tools:latest",
        container_port: 80,
        data_path: None,
    },
];

pub fn docker_app(id: &str) -> Option<&'static DockerApp> {
    DOCKER_APPS.iter().find(|a| a.id == id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockerAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DockerRequest {
    Status,
    /// Pull the image and start the container, published on `127.0.0.1:<host_port>` only.
    Run {
        app: String,
        host_port: u16,
    },
    Control {
        app: String,
        action: DockerAction,
    },
    /// Remove the container; the volume with its data only goes when `purge` is set.
    Remove {
        app: String,
        purge: bool,
    },
    Logs {
        app: String,
        lines: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DockerContainer {
    pub app: String,
    /// `running`, `exited`, ...
    pub state: String,
    pub status: String,
    pub host_port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DockerResponse {
    Status { available: bool, containers: Vec<DockerContainer> },
    Done,
    Logs { text: String },
}
// ---- offsite backups (restic) ---------------------------------------------------------------------

/// Where a restic repository lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResticRepo {
    /// A directory on this server (or a mounted disk).
    Local { path: String },
    /// Over SSH with the key the agent keeps for this purpose.
    Sftp { user: String, host: String, port: u16, path: String },
    /// S3-compatible storage (AWS, Cloudflare R2, Backblaze B2, MinIO...).
    S3 { endpoint: String, bucket: String, prefix: String },
}

impl ResticRepo {
    pub fn validate(&self) -> xp_core::Result<()> {
        let path_ok = |p: &str| {
            p.starts_with('/')
                && p.len() <= 200
                && !p.split('/').any(|s| s == "..")
                && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'.' | b'-'))
        };
        match self {
            ResticRepo::Local { path } => {
                if !path_ok(path)
                    || path == "/"
                    || ["/home", "/etc", "/proc", "/sys", "/dev", "/boot", "/usr", "/bin", "/sbin", "/lib", "/var/lib/extrapanel"]
                        .iter()
                        .any(|p| path == p || path.starts_with(&format!("{p}/")))
                {
                    return Err(xp_core::Error::invalid(
                        "choose a directory outside the system and home directories, such as /var/backups/restic",
                    ));
                }
            }
            ResticRepo::Sftp { user, host, port, path } => {
                validate::unix_user(user).map_err(|_| xp_core::Error::invalid("the SSH user name is not valid"))?;
                validate::host(host)?;
                validate::port(*port)?;
                if !path_ok(path) {
                    return Err(xp_core::Error::invalid("the remote path must be absolute and plain"));
                }
            }
            ResticRepo::S3 { endpoint, bucket, prefix } => {
                validate::webhook_url(endpoint)
                    .map_err(|_| xp_core::Error::invalid("the endpoint must be an https:// address of a public host"))?;
                let name_ok = |s: &str, max: usize| {
                    s.len() <= max && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
                };
                if bucket.is_empty() || !name_ok(bucket, 63) || bucket.contains('/') || !name_ok(prefix, 100) || prefix.contains("..") {
                    return Err(xp_core::Error::invalid("the bucket and prefix may use letters, digits, - _ . only"));
                }
                if endpoint.contains('?') || endpoint.contains('@') || endpoint.trim_end_matches('/').matches('/').count() > 2 {
                    return Err(xp_core::Error::invalid("the endpoint is just the host, such as https://s3.example.com"));
                }
            }
        }
        Ok(())
    }

    /// The `-r` argument.
    pub fn url(&self) -> String {
        match self {
            ResticRepo::Local { path } => path.clone(),
            ResticRepo::Sftp { user, host, path, .. } => format!("sftp:{user}@{host}:{path}"),
            ResticRepo::S3 { endpoint, bucket, prefix } => {
                let prefix = prefix.trim_matches('/');
                format!(
                    "s3:{}/{bucket}{}",
                    endpoint.trim_end_matches('/'),
                    if prefix.is_empty() { String::new() } else { format!("/{prefix}") }
                )
            }
        }
    }
}

/// A repository and the secrets that open it.
#[derive(Clone, Serialize, Deserialize)]
pub struct ResticAccess {
    pub repo: ResticRepo,
    pub password: String,
    #[serde(default)]
    pub s3_key_id: Option<String>,
    #[serde(default)]
    pub s3_secret: Option<String>,
}

// Secrets stay out of debug output (and so out of audit lines and logs).
impl std::fmt::Debug for ResticAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResticAccess").field("repo", &self.repo).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ResticRequest {
    /// Create the repository (a repository that already exists is fine).
    Init {
        access: ResticAccess,
    },
    /// The public half of the SSH key used for SFTP repositories (created on first use).
    PublicKey,
    /// Snapshot the home directories of `owners` and a dump of each listed database.
    Backup {
        access: ResticAccess,
        owners: Vec<String>,
        databases: Vec<(DbEngine, String)>,
    },
    Snapshots {
        access: ResticAccess,
    },
    /// Drop snapshots outside the retention policy and free their space.
    Forget {
        access: ResticAccess,
        keep_daily: u32,
        keep_weekly: u32,
        keep_monthly: u32,
    },
    /// Verify the repository, reading a sample of the stored data back.
    Check {
        access: ResticAccess,
    },
    /// Put the files of `owner` back from `snapshot`.
    Restore {
        access: ResticAccess,
        snapshot: String,
        owner: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResticSnapshot {
    pub id: String,
    pub time: String,
    pub hostname: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResticResponse {
    Done { output: String },
    Snapshots { snapshots: Vec<ResticSnapshot> },
    Key { public_key: String },
}

// ---- AI helper -----------------------------------------------------------------------------------

/// Models the helper may use.
pub const AI_MODELS: &[&str] = &["claude-sonnet-5-5", "claude-haiku-5-5", "claude-opus-5-5", "claude-fable-5-2"];

/// One question to the Anthropic Messages API, made with the administrator's own API key. The agent makes
/// the call (the key travels on standard input) and only api.anthropic.com can be reached.
#[derive(Clone, Serialize, Deserialize)]
pub struct AiRequest {
    pub api_key: String,
    pub model: String,
    pub system: String,
    pub prompt: String,
    pub max_tokens: u32,
}

impl std::fmt::Debug for AiRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiRequest").field("model", &self.model).finish_non_exhaustive()
    }
}

impl AiRequest {
    pub fn validate(&self) -> xp_core::Result<()> {
        if !(20..=300).contains(&self.api_key.len()) || !self.api_key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(xp_core::Error::invalid("that does not look like an Anthropic API key"));
        }
        if !AI_MODELS.contains(&self.model.as_str()) {
            return Err(xp_core::Error::invalid("unknown model"));
        }
        if self.prompt.is_empty() || self.prompt.len() > 30_000 || self.system.len() > 4_000 || !(1..=2_000).contains(&self.max_tokens) {
            return Err(xp_core::Error::invalid("the question is empty or too long"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiResponse {
    pub text: String,
}

// ---- self-update ------------------------------------------------------------------------------

/// Where releases come from: the project site, laid out as `releases/<channel>/latest` and
/// `releases/<version>/<file>`. The installer uses the same place, and a private mirror with the
/// same layout works too.
pub const DEFAULT_UPDATE_URL: &str = "https://extrapanel.whiledo.xyz";

/// The release source of versions before 1.2: the project's Forgejo releases. Still understood, and a
/// stored setting with this value is read as the current default.
pub const LEGACY_UPDATE_URL: &str = "https://git.whiledo.xyz/whileAI/extrapanel";

/// The update server to use for a stored setting: the default when nothing (or the old default) is stored.
pub fn update_url(stored: Option<String>) -> String {
    match stored.map(|s| s.trim().trim_end_matches('/').to_string()) {
        Some(s) if !s.is_empty() && s != LEGACY_UPDATE_URL => s,
        _ => DEFAULT_UPDATE_URL.to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UpdateRequest {
    /// Ask the release server which version is current on the channel.
    Check { channel: String, base_url: String },
    /// Download, verify (signature, then checksum) and switch to `version`; the services restart a moment later.
    Apply { channel: String, base_url: String, version: String },
    /// Switch back to the release that was running before the last update.
    Rollback,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateResponse {
    Check { current: String, latest: String, newer: bool },
    Scheduled { from: String, to: String },
    RolledBack { to: String },
}

impl UpdateRequest {
    pub fn validate(&self) -> xp_core::Result<()> {
        let channel_ok = |c: &str| matches!(c, "stable" | "beta");
        let url_ok = |u: &str| validate::webhook_url(u).is_ok() && !u.contains('?') && !u.contains('#');
        match self {
            UpdateRequest::Check { channel, base_url } | UpdateRequest::Apply { channel, base_url, .. } => {
                if !channel_ok(channel) {
                    return Err(xp_core::Error::invalid("the channel is stable or beta"));
                }
                if !url_ok(base_url) {
                    return Err(xp_core::Error::invalid("the update server must be an https:// address of a public host"));
                }
            }
            UpdateRequest::Rollback => {}
        }
        if let UpdateRequest::Apply { version, .. } = self {
            if parse_version(version).is_none() {
                return Err(xp_core::Error::invalid("not a version number"));
            }
        }
        Ok(())
    }
}

/// `1.2.3` or `1.2.3-beta.1` as comparable parts. A pre-release sorts before its release.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (s, None),
    };
    if pre.as_deref().is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')) {
        return None;
    }
    let mut it = core.split('.').map(|n| n.parse::<u64>().ok());
    let (a, b, c) = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some((a, b, c, pre))
}

/// Is `candidate` a higher version than `current`?
pub fn is_newer(candidate: &str, current: &str) -> bool {
    use std::cmp::Ordering;
    let (Some(a), Some(b)) = (parse_version(candidate), parse_version(current)) else { return false };
    match (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (&a.3, &b.3) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => x > y,
            _ => false,
        },
    }
}

// ---- Cloudflare API ---------------------------------------------------------------------------

/// One call to `api.cloudflare.com/client/v4`. The agent makes it (it is the only process that
/// reaches the internet), with the token on standard input, never in the argument list. Only that one
/// host and path shape is possible.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum CloudflareRequest {
    Api {
        /// GET, POST, PUT, PATCH or DELETE
        method: String,
        /// Starts with `/`, for example `/zones?per_page=50`.
        path: String,
        token: String,
        /// JSON text.
        body: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CloudflareResponse {
    Api { status: u16, body: String },
}

impl CloudflareRequest {
    pub fn validate(&self) -> xp_core::Result<()> {
        let CloudflareRequest::Api { method, path, token, body } = self;
        if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
            return Err(xp_core::Error::invalid("unsupported HTTP method"));
        }
        let path_ok = path.starts_with('/')
            && path.len() <= 400
            && !path.contains("..")
            && !path.starts_with("//")
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.' | b'?' | b'&' | b'=' | b'%' | b',' | b':'));
        if !path_ok {
            return Err(xp_core::Error::invalid("invalid API path"));
        }
        if !(20..=200).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
            return Err(xp_core::Error::invalid("that does not look like a Cloudflare API token"));
        }
        if body.as_ref().is_some_and(|b| b.len() > 64 * 1024) {
            return Err(xp_core::Error::invalid("the request body is too large"));
        }
        Ok(())
    }
}

// ---- DNS (PowerDNS) -------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DnsRequest {
    Status,
    /// Replace the whole zone (created if it is new). The panel keeps the records; the name server
    /// only ever receives a complete, validated zone.
    SetZone {
        zone: String,
        serial: u32,
        primary_ns: String,
        records: Vec<xp_core::dns::Record>,
    },
    DeleteZone {
        zone: String,
    },
    /// The addresses this host uses to reach the internet (for the records a new site needs).
    DetectAddresses,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DnsResponse {
    Status {
        installed: bool,
        running: bool,
        zones: Vec<String>,
        /// `powerdns` or `bind`: whichever is installed.
        #[serde(default)]
        server: Option<String>,
    },
    Done,
    Addresses {
        ipv4: Option<String>,
        ipv6: Option<String>,
    },
}

// ---- WordPress (wp-cli, run as the site's own account) --------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum WpRequest {
    /// Download WordPress into `dir`, write wp-config.php and run the installer.
    Install {
        owner: String,
        dir: String,
        url: String,
        title: String,
        admin_user: String,
        admin_email: String,
        admin_password: String,
        db_name: String,
        db_user: String,
        db_password: String,
        locale: String,
    },
    Status {
        owner: String,
        dir: String,
    },
    /// Core, plugins and themes.
    Update {
        owner: String,
        dir: String,
    },
    ResetPassword {
        owner: String,
        dir: String,
        user: String,
        password: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WpPlugin {
    pub name: String,
    pub status: String,
    pub version: String,
    pub update: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WpResponse {
    Done { output: String },
    Status { installed: bool, version: Option<String>, core_update: Option<String>, plugins: Vec<WpPlugin> },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_the_way_releases_do() {
        assert!(is_newer("1.2.4", "1.2.3") && is_newer("1.10.0", "1.9.9") && is_newer("2.0.0", "1.99.99"));
        assert!(!is_newer("1.2.3", "1.2.3") && !is_newer("1.2.2", "1.2.3"));
        // a release is newer than its own pre-release, and never older than it
        assert!(is_newer("1.3.0", "1.3.0-beta.2") && !is_newer("1.3.0-beta.2", "1.3.0"));
        assert!(is_newer("1.3.0-beta.2", "1.3.0-beta.1"));
        for bad in ["", "1.2", "1.2.3.4", "a.b.c", "1.2.3-", "1.2.3-x y", "../1.2.3", "1.2.3; id"] {
            assert_eq!(parse_version(bad), None, "{bad}");
            assert!(!is_newer(bad, "1.0.0") && !is_newer("1.0.0", bad));
        }
    }

    #[test]
    fn update_requests_accept_only_known_channels_and_public_https_servers() {
        let check = |channel: &str, url: &str| UpdateRequest::Check { channel: channel.into(), base_url: url.into() }.validate();
        assert!(check("stable", DEFAULT_UPDATE_URL).is_ok() && check("beta", "https://mirror.example.org/xp").is_ok());
        for (c, u) in [
            ("nightly", DEFAULT_UPDATE_URL),
            ("stable", "http://get.extrapanel.com"),
            ("stable", "https://127.0.0.1"),
            ("stable", "https://x.example.com/?a=b"),
            ("stable", "file:///etc"),
        ] {
            assert!(check(c, u).is_err(), "{c} {u}");
        }
        let apply =
            |v: &str| UpdateRequest::Apply { channel: "stable".into(), base_url: DEFAULT_UPDATE_URL.into(), version: v.into() }.validate();
        assert!(apply("1.2.3").is_ok() && apply("../../etc").is_err() && apply("1.2.3/../x").is_err());
    }
}
