use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use xp_core::site::Site;
use xp_core::webserver::{Capability, WebServerKind, capabilities};
use xp_core::{Paths, Result};

/// Where a driver's files live. Production uses the real system locations;
/// tests and the Windows dev mode mirror them under a temporary root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Panel-owned directory inside the web server's config tree
    /// (`/etc/nginx/extrapanel`). Everything the driver writes is under it.
    pub conf_root: PathBuf,
    /// Per-site TLS material: `<ssl_root>/<slug>/{fullchain,privkey}.pem`.
    pub ssl_root: PathBuf,
    /// Cloudflare Authenticated Origin Pulls CA bundle.
    pub cloudflare_pull_ca: PathBuf,
    /// Per-site log directories: `<log_root>/<slug>/`.
    pub log_root: PathBuf,
    /// php-fpm sockets: `<php_run>/php<ver>-fpm-<slug>.sock`.
    pub php_run: PathBuf,
    /// FastCGI/proxy cache storage.
    pub cache_root: PathBuf,
    /// Webroot for ACME HTTP-01 challenges.
    pub acme_root: PathBuf,
    /// The address nginx binds to, when the server already has other sites bound to one specific address
    /// (`/etc/extrapanel/listen-ip`). None: every address.
    pub listen_ip: Option<String>,
}

impl Layout {
    pub fn system() -> Self {
        Self::under(Path::new("/"))
    }

    /// The system layout mirrored beneath `root` (development and tests).
    pub fn under(root: &Path) -> Self {
        let p = |rel: &str| root.join(rel.trim_start_matches('/'));
        Self {
            conf_root: p("etc/nginx/extrapanel"),
            ssl_root: p("etc/extrapanel/ssl"),
            cloudflare_pull_ca: p("etc/extrapanel/ssl/cloudflare-origin-pull-ca.pem"),
            log_root: p("var/log/extrapanel/sites"),
            php_run: p("run/php"),
            cache_root: p("var/cache/extrapanel"),
            acme_root: p("var/lib/extrapanel/acme"),
            listen_ip: std::fs::read_to_string(p("etc/extrapanel/listen-ip"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| s.parse::<std::net::IpAddr>().is_ok()),
        }
    }

    /// Layout matching `paths`: the system layout, or the dev tree when
    /// `EXTRAPANEL_DEV_ROOT` is in use.
    pub fn from_paths(paths: &Paths) -> Self {
        if *paths == Paths::system() {
            Self::system()
        } else {
            // dev root: `Paths::dev` puts config under <root>/etc
            let root = paths.config_dir.parent().unwrap_or(Path::new("."));
            Self::under(&root.join("sys"))
        }
    }

    pub fn site_ssl_dir(&self, slug: &str) -> PathBuf {
        self.ssl_root.join(slug)
    }
    pub fn site_log_dir(&self, slug: &str) -> PathBuf {
        self.log_root.join(slug)
    }
}

/// A file a driver wants on disk, relative to `Layout::conf_root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    pub path: PathBuf,
    pub content: String,
    /// Unix permission bits (ignored on non-unix).
    pub mode: u32,
}

/// A program invocation: fixed program, argument vector, never a shell string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    /// Fed to the program's standard input (SQL, crontabs, file content). Never shown in logs.
    pub stdin: Option<Vec<u8>>,
    pub env: Vec<(String, String)>,
    /// Overrides the runner's default timeout (package installs take minutes).
    pub timeout_secs: Option<u64>,
    /// Working directory of the program.
    pub cwd: Option<String>,
}

impl Command {
    pub fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            stdin: None,
            env: Vec::new(),
            timeout_secs: None,
            cwd: None,
        }
    }

    pub fn with_args(program: &str, args: Vec<String>) -> Self {
        Self { program: program.into(), args, stdin: None, env: Vec::new(), timeout_secs: None, cwd: None }
    }

    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn workdir(mut self, dir: &str) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }
}

impl std::fmt::Display for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.program, self.args.join(" "))
    }
}

pub trait WebServerDriver: Send + Sync {
    fn kind(&self) -> WebServerKind;

    fn layout(&self) -> &Layout;

    fn capabilities(&self) -> BTreeSet<Capability> {
        capabilities(self.kind())
    }

    /// Shared files every site depends on (http-level maps, snippets...).
    /// Written in the same transaction as the site so a fresh server works.
    fn global_files(&self) -> Result<Vec<ConfigFile>>;

    /// The site's files, rendered from the model. Pure: touches nothing on disk.
    fn render(&self, site: &Site) -> Result<Vec<ConfigFile>>;

    /// Paths (relative to `conf_root`) the driver may have written for `slug`.
    /// Used to remove a site and to clean up files that are no longer needed.
    fn site_files(&self, slug: &str) -> Vec<PathBuf>;

    /// Files outside `conf_root` that must exist for the config to be valid
    /// (certificates), so the user gets a clear message instead of a
    /// web-server error.
    fn required_files(&self, site: &Site) -> Vec<PathBuf>;

    /// Directories to create before applying (log directories...).
    fn required_dirs(&self, site: &Site) -> Vec<PathBuf>;

    fn validate_command(&self) -> Command;
    fn reload_command(&self) -> Command;

    /// Every check that must pass before a reload. Drivers that drive two servers (nginx in
    /// front of Apache) list both; the first failing one aborts and rolls the files back.
    fn validate_commands(&self) -> Vec<Command> {
        vec![self.validate_command()]
    }

    /// Every reload to run, in order (a backend before its front).
    fn reload_commands(&self) -> Vec<Command> {
        vec![self.reload_command()]
    }
}
