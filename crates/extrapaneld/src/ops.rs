//! Host operations: software stack, certificates, databases, files, cron,
//! logs, firewall, backups and site runtimes.
//!
//! Everything here validates its input first and runs fixed argument
//! vectors. Secrets (database passwords) travel on stdin, never in arguments,
//! so they appear neither in the process list nor in the audit log.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use xp_core::webserver::WebServerKind;
use xp_core::{Error, Result, validate};
use xp_rpc::{
    BackupInfo, BackupRequest, BackupResponse, CertRequest, CertResponse, Component, ComponentState, CronEntry, CronRequest, CronResponse,
    DbEngine, DbRequest, DbResponse, DeployRequest, DeployResponse, FirewallRequest, FirewallResponse, FsEntry, FsKind, FsRequest,
    FsResponse, LogKind, LogRequest, LogResponse, PlannedPackage, Proto, Request, Runtime, SecurityRequest, StackRequest, StackResponse,
};
use xp_webserver::pipeline::write_atomic;
use xp_webserver::{Command, driver_for};

use crate::handler::AgentHandler;

const MAX_UPLOAD: usize = 8 * 1024 * 1024;
const MAX_READ: u64 = 2 * 1024 * 1024;

/// Secret-free description of a request for the audit log.
pub fn describe(request: &Request) -> String {
    match request {
        Request::Stack(StackRequest::Install { component }) => component.id(),
        Request::Stack(StackRequest::Status { .. }) => String::new(),
        Request::Cert(CertRequest::Issue { slug, .. } | CertRequest::Renew { slug }) => slug.clone(),
        Request::Database(d) => match d {
            DbRequest::Create { name, user, .. } | DbRequest::Drop { name, user, .. } => format!("{name} {user}"),
            DbRequest::SetPassword { user, .. } => user.clone(),
            DbRequest::List { .. } => String::new(),
        },
        Request::Files(f) => match f {
            FsRequest::List { owner, path } | FsRequest::Read { owner, path, .. } => format!("{owner} read {path}"),
            FsRequest::Write { owner, path, .. } => format!("{owner} write {path}"),
            FsRequest::Mkdir { owner, path } => format!("{owner} mkdir {path}"),
            FsRequest::Delete { owner, path } => format!("{owner} delete {path}"),
            FsRequest::Rename { owner, from, to } => format!("{owner} rename {from} {to}"),
        },
        Request::Cron(CronRequest::Get { owner } | CronRequest::Set { owner, .. }) => owner.clone(),
        Request::Logs(LogRequest::Site { slug, .. }) => slug.clone(),
        Request::Logs(LogRequest::Service { unit, .. }) => unit.as_str().to_string(),
        Request::Firewall(f) => format!("{f:?}"),
        Request::Backup(b) => format!("{b:?}"),
        Request::Deploy(DeployRequest::Run { owner, argv, .. }) => {
            format!("{owner} {}", argv.first().map(String::as_str).unwrap_or_default())
        }
        Request::Deploy(DeployRequest::Sync { owner, repo_url, branch, .. }) => format!("{owner} {repo_url} {branch}"),
        Request::Deploy(DeployRequest::Reset { owner, sha, .. }) => format!("{owner} reset {sha}"),
        Request::Deploy(DeployRequest::DeployKey { owner }) => owner.clone(),
        Request::Security(SecurityRequest::Unban { ip }) => ip.clone(),
        Request::Security(SecurityRequest::Notify { .. }) => "webhook".into(),
        Request::Security(SecurityRequest::Scan { owner }) => format!("scan {owner}"),
        Request::Security(SecurityRequest::Quarantine { owner, path }) => format!("{owner} quarantine {path}"),
        Request::Security(SecurityRequest::Unquarantine { owner, path }) => format!("{owner} restore {path}"),
        Request::Docker(d) => format!("{d:?}"),
        Request::Dns(xp_rpc::DnsRequest::SetZone { zone, records, .. }) => format!("set {zone} ({} records)", records.len()),
        Request::Dns(xp_rpc::DnsRequest::DeleteZone { zone }) => format!("delete {zone}"),
        Request::Cloudflare(xp_rpc::CloudflareRequest::Api { method, path, .. }) => format!("{method} {path}"),
        Request::Ai(a) => format!("{} ({} characters)", a.model, a.prompt.len()),
        Request::Update(u) => match u {
            xp_rpc::UpdateRequest::Apply { version, .. } => format!("apply {version}"),
            xp_rpc::UpdateRequest::Check { channel, .. } => format!("check {channel}"),
            xp_rpc::UpdateRequest::Rollback => "rollback".into(),
        },
        Request::Restic(r) => match r {
            xp_rpc::ResticRequest::Backup { owners, databases, .. } => {
                format!("backup {} sites, {} databases", owners.len(), databases.len())
            }
            xp_rpc::ResticRequest::Restore { snapshot, owner, .. } => format!("restore {snapshot} for {owner}"),
            other => format!("{other:?}"),
        },
        Request::Wordpress(w) => match w {
            xp_rpc::WpRequest::Install { owner, dir, url, .. } => format!("{owner} install {url} in {dir}"),
            xp_rpc::WpRequest::Status { owner, dir } | xp_rpc::WpRequest::Update { owner, dir } => format!("{owner} {dir}"),
            xp_rpc::WpRequest::ResetPassword { owner, user, .. } => format!("{owner} reset password of {user}"),
        },
        Request::Deploy(DeployRequest::CloneFiles { from_owner, to_owner, .. }) => format!("{from_owner} -> {to_owner}"),
        _ => String::new(),
    }
}

/// Package management runs in a transient systemd unit of its own, as an ordinary root command.
/// Inside the agent's own sandbox (seccomp filters, no-new-privileges) apt's download methods die
/// with "signal 31" and its `_apt` privilege drop fails, so nothing would ever install.
pub(crate) fn apt(args: &[&str]) -> Command {
    let mut full = vec![
        "--quiet",
        "--wait",
        "--collect",
        "--pipe",
        "--setenv=DEBIAN_FRONTEND=noninteractive",
        "--setenv=NEEDRESTART_MODE=a",
        "apt-get",
    ];
    full.extend_from_slice(args);
    Command::new("systemd-run", &full)
}

/// `Inst nginx (1.26.3-3 Debian:13/stable [amd64])` lines of `apt-get -s install`, main packages first.
pub(crate) fn parse_plan(output: &str, main: &[String]) -> Vec<PlannedPackage> {
    let mut packages: Vec<PlannedPackage> = output
        .lines()
        .filter_map(|l| l.strip_prefix("Inst "))
        .filter_map(|rest| {
            let name = rest.split_whitespace().next()?.to_string();
            let version = rest.split_once(" (")?.1.split_whitespace().next()?.to_string();
            Some(PlannedPackage { main: main.contains(&name), name, version })
        })
        .collect();
    packages.sort_by_key(|p| (!p.main, p.name.clone()));
    packages
}

pub(crate) fn system_root(h: &AgentHandler) -> PathBuf {
    // ssl_root is <root>/etc/extrapanel/ssl
    h.layout.ssl_root.ancestors().nth(3).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"))
}

fn home_of(owner: &str) -> Result<String> {
    validate::unix_user(owner)?;
    Ok(format!("/home/{owner}"))
}

fn email_ok(s: &str) -> bool {
    s.len() <= 254 && s.contains('@') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'+' | b'-'))
}

/// Seconds since the epoch as `YYYYMMDD-HHMMSS` (UTC).
fn timestamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

impl AgentHandler {
    // ---- stack -------------------------------------------------------------------

    pub(crate) async fn stack(&self, req: StackRequest) -> Result<StackResponse> {
        match req {
            StackRequest::Status { components } => {
                if components.len() > 32 {
                    return Err(Error::invalid("too many components"));
                }
                let mut out = Vec::new();
                for component in components {
                    component.validate()?;
                    if component == Component::WpCli {
                        let present = self.runner.run(&Command::new("test", &["-x", "/usr/local/bin/wp"])).await?.success;
                        out.push(ComponentState {
                            component,
                            installed: present || self.dry_run,
                            version: self.dry_run.then(|| "dry-run".into()),
                        });
                        continue;
                    }
                    let probe = self
                        .runner
                        .run(&Command::new("dpkg-query", &["-W", "-f=${Status}|${Version}", &component.probe_package()]))
                        .await?;
                    let mut installed = probe.success && probe.stdout.contains("install ok installed");
                    if component == Component::NginxApache && installed {
                        // plain nginx and plain Apache side by side are not this setup: Apache must have been moved off port 80
                        let ports = std::fs::read_to_string(system_root(self).join("etc/apache2/ports.conf")).unwrap_or_default();
                        let nginx = self.runner.run(&Command::new("dpkg-query", &["-W", "-f=${Status}", "nginx"])).await?;
                        installed = ports.contains("Managed by ExtraPanel") && nginx.stdout.contains("install ok installed");
                    }
                    let version = probe.stdout.split('|').nth(1).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
                    out.push(ComponentState {
                        component,
                        installed: installed || self.dry_run,
                        version: version.or(self.dry_run.then(|| "dry-run".into())),
                    });
                }
                Ok(StackResponse::Status { components: out })
            }
            StackRequest::Remove { component } => {
                let output = self.remove_dns_server(&component).await?;
                Ok(StackResponse::Removed { output })
            }
            StackRequest::Plan { component } => {
                component.validate()?;
                self.plan_component(&component).await
            }
            StackRequest::Install { component } => {
                component.validate()?;
                let output = self.install_component(&component).await?;
                Ok(StackResponse::Installed { component, output })
            }
        }
    }

    /// Asks apt what it would do (`-s` changes nothing) and reports the packages and their versions.
    async fn plan_component(&self, component: &Component) -> Result<StackResponse> {
        // the two DNS servers exclude each other: say so now, not after a failed install
        if matches!(component, Component::PowerDns | Component::Bind) {
            self.ensure_one_dns_server(if *component == Component::Bind { crate::dns::Server::Bind } else { crate::dns::Server::PowerDns })
                .await?;
        }
        let main = component.packages();
        if main.is_empty() {
            return Ok(StackResponse::Plan {
                packages: Vec::new(),
                note: Some("downloaded and checked by the panel; no system packages".into()),
            });
        }
        let mut args: Vec<&str> = vec!["-s", "-q", "install", "-y", "--no-install-recommends"];
        args.extend(main.iter().map(String::as_str));
        let out = self.runner.run(&apt(&args).timeout(120)).await?;
        let packages = parse_plan(&out.stdout, &main);
        let note = (!out.success && packages.is_empty())
            .then(|| "apt could not plan this one yet (for example its repository is added during the install)".to_string());
        Ok(StackResponse::Plan { packages, note })
    }

    async fn install_component(&self, component: &Component) -> Result<String> {
        if *component == Component::WpCli {
            return self.install_wp_cli().await;
        }
        let mut log = String::new();
        if *component == Component::OpenLiteSpeed {
            self.add_litespeed_repo(&mut log).await?;
        }
        if *component == Component::NginxApache {
            self.ensure_no_standalone_apache_sites()?;
        }
        if matches!(component, Component::PowerDns | Component::Bind) {
            self.ensure_one_dns_server(if *component == Component::Bind { crate::dns::Server::Bind } else { crate::dns::Server::PowerDns })
                .await?;
            self.free_dns_port().await?;
        }
        let update = apt(&["update", "-q"]).timeout(300);
        let out = self.runner.run(&update).await?;
        log.push_str(&out.combined());

        let mut args: Vec<&str> = vec!["install", "-y", "-q", "--no-install-recommends"];
        let packages = component.packages();
        args.extend(packages.iter().map(String::as_str));
        let install = apt(&args).timeout(1200);
        let out = self.runner.run(&install).await?;
        if !out.success {
            return Err(Error::Internal(format!("apt-get install failed: {}", tail(&out.combined(), 1500))));
        }
        log.push_str(&format!("\ninstalled: {}", component.packages().join(" ")));

        let root = system_root(self);
        match component {
            Component::Nginx => {
                std::fs::create_dir_all(&self.layout.conf_root)?;
                // the glob keeps nginx happy before the first site has written main.conf
                let include = format!("# Managed by ExtraPanel\ninclude {}/main.con[f];\n", self.layout.conf_root.display());
                write_atomic(&root.join("etc/nginx/conf.d/extrapanel.conf"), include.as_bytes(), 0o644)?;
            }
            Component::Apache => {
                for module in ["proxy", "proxy_fcgi", "proxy_http", "proxy_wstunnel", "rewrite", "headers", "ssl", "http2", "expires"] {
                    self.run_ok(Command::new("a2enmod", &[module])).await?;
                }
                let conf = root.join("etc/apache2/extrapanel");
                std::fs::create_dir_all(&conf)?;
                let include = format!("# Managed by ExtraPanel\nIncludeOptional {}/main.conf\n", conf.display());
                write_atomic(&root.join("etc/apache2/conf-available/extrapanel.conf"), include.as_bytes(), 0o644)?;
                self.run_ok(Command::new("a2enconf", &["extrapanel"])).await?;
            }
            Component::PowerDns => self.configure_powerdns().await?,
            Component::Bind => self.configure_bind().await?,
            Component::WafNginx | Component::WafApache => {
                // the package ships the recommended engine settings under another name
                let conf = root.join("etc/modsecurity");
                let (live, recommended) = (conf.join("modsecurity.conf"), conf.join("modsecurity.conf-recommended"));
                if !live.exists() && recommended.exists() {
                    std::fs::copy(&recommended, &live)?;
                }
                if *component == Component::WafApache {
                    self.run_ok(Command::new("a2enmod", &["security2"])).await?;
                }
            }
            Component::Caddy => {
                let conf = self.web_conf_root(WebServerKind::Caddy)?;
                self.write_global_files(WebServerKind::Caddy)?;
                let caddyfile = root.join("etc/caddy/Caddyfile");
                let ours = std::fs::read_to_string(&caddyfile).is_ok_and(|c| c.contains("Managed by ExtraPanel"));
                if !ours {
                    // keep the package's welcome-page Caddyfile around, but stop serving it
                    if caddyfile.exists() {
                        std::fs::copy(&caddyfile, caddyfile.with_extension("dist"))?;
                    }
                    let main = format!("# Managed by ExtraPanel\nimport {}/main.conf\n", conf.display());
                    write_atomic(&caddyfile, main.as_bytes(), 0o644)?;
                }
            }
            Component::OpenLiteSpeed => {
                self.write_global_files(WebServerKind::OpenLiteSpeed)?;
                let conf = self.web_conf_root(WebServerKind::OpenLiteSpeed)?;
                // the HTTPS listener starts with a certificate of its own; sites bring theirs through SNI
                let dir = self.layout.ssl_root.join("default");
                if !dir.join("fullchain.pem").exists() {
                    std::fs::create_dir_all(&dir)?;
                    self.run_ok(Command::with_args(
                        "openssl",
                        [
                            "req",
                            "-x509",
                            "-nodes",
                            "-newkey",
                            "rsa:2048",
                            "-days",
                            "3650",
                            "-subj",
                            "/CN=extrapanel-default",
                            "-keyout",
                            &dir.join("privkey.pem").display().to_string(),
                            "-out",
                            &dir.join("fullchain.pem").display().to_string(),
                        ]
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                    ))
                    .await?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(dir.join("privkey.pem"), std::fs::Permissions::from_mode(0o600))?;
                    }
                }
                let config = root.join("usr/local/lsws/conf/httpd_config.conf");
                let line = format!("include {}/main.conf", conf.display());
                let current = std::fs::read_to_string(&config).unwrap_or_default();
                if !current.contains(&line) {
                    if config.exists() {
                        std::fs::copy(&config, config.with_extension("conf.xp-orig"))?;
                    }
                    write_atomic(&config, format!("{current}\n# Managed by ExtraPanel\n{line}\n").as_bytes(), 0o644)?;
                }
            }
            Component::NginxApache => {
                // nginx half: the same include as a plain nginx install
                std::fs::create_dir_all(&self.layout.conf_root)?;
                self.write_global_files(WebServerKind::NginxApache)?;
                let include = format!("# Managed by ExtraPanel\ninclude {}/main.con[f];\n", self.layout.conf_root.display());
                write_atomic(&root.join("etc/nginx/conf.d/extrapanel.conf"), include.as_bytes(), 0o644)?;
                // Apache half: loopback only, so it can never compete with nginx for ports 80/443
                for module in ["proxy", "proxy_fcgi", "rewrite", "headers", "expires", "remoteip"] {
                    self.run_ok(Command::new("a2enmod", &[module])).await?;
                }
                let ports =
                    "# Managed by ExtraPanel: Apache is the backend of nginx and listens on loopback only.\nListen 127.0.0.1:8080\n";
                write_atomic(&root.join("etc/apache2/ports.conf"), ports.as_bytes(), 0o644)?;
                let include = format!("# Managed by ExtraPanel\nIncludeOptional {}/apache/main.conf\n", self.layout.conf_root.display());
                write_atomic(&root.join("etc/apache2/conf-available/extrapanel.conf"), include.as_bytes(), 0o644)?;
                self.run_ok(Command::new("a2enconf", &["extrapanel"])).await?;
                // the stock site is bound to *:80, which no longer exists
                let _ = self.runner.run(&Command::new("a2dissite", &["000-default"])).await;
                for unit in ["nginx", "apache2"] {
                    self.run_ok(Command::new("systemctl", &["enable", "--now", &format!("{unit}.service")])).await?;
                    log.push_str(&format!("\nstarted: {unit}"));
                }
            }
            Component::Certbot => {
                self.write_renewal_hook()?;
                self.run_ok(Command::new("systemctl", &["enable", "--now", "certbot.timer"])).await.ok();
            }
            Component::Php(v) => {
                std::fs::create_dir_all(&self.layout.php_run).ok();
                let _ = v;
            }
            _ => {}
        }
        if let Some(unit) = component.unit() {
            self.run_ok(Command::new("systemctl", &["enable", "--now", &format!("{unit}.service")])).await?;
            log.push_str(&format!("\nstarted: {unit}"));
        }
        Ok(log)
    }

    /// Panel config tree of `kind` (`/etc/caddy/extrapanel`, ...).
    fn web_conf_root(&self, kind: WebServerKind) -> Result<PathBuf> {
        Ok(driver_for(kind, self.layout.clone())?.layout().conf_root.clone())
    }

    /// Writes the driver's shared files if they are not there yet, so the include that points at
    /// them is valid before the first site exists. Existing files are never overwritten.
    fn write_global_files(&self, kind: WebServerKind) -> Result<()> {
        let driver = driver_for(kind, self.layout.clone())?;
        for f in driver.global_files()? {
            let path = driver.layout().conf_root.join(&f.path);
            if !path.exists() {
                write_atomic(&path, f.content.as_bytes(), f.mode)?;
            }
        }
        Ok(())
    }

    /// nginx + Apache moves Apache to a loopback port; sites already served by plain Apache would break.
    fn ensure_no_standalone_apache_sites(&self) -> Result<()> {
        let sites = system_root(self).join("etc/apache2/extrapanel/sites");
        let busy =
            std::fs::read_dir(sites).map(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "conf"))).unwrap_or(false);
        if busy {
            return Err(Error::Conflict(
                "sites are served by Apache directly; move them to another web server before switching to nginx + Apache".into(),
            ));
        }
        Ok(())
    }

    /// LiteSpeed publishes OpenLiteSpeed in its own apt repository.
    async fn add_litespeed_repo(&self, log: &mut String) -> Result<()> {
        let root = system_root(self);
        let release = std::fs::read_to_string(root.join("etc/os-release")).unwrap_or_default();
        let codename = release
            .lines()
            .find_map(|l| l.strip_prefix("VERSION_CODENAME="))
            .map(|v| v.trim().trim_matches('"').to_string())
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric()))
            .ok_or_else(|| Error::Unavailable("cannot tell which release this is (VERSION_CODENAME)".into()))?;
        for key in ["lst_debian_repo.gpg", "lst_repo.gpg"] {
            let dest = root.join("etc/apt/trusted.gpg.d").join(key);
            if !dest.exists() {
                let url = format!("https://rpms.litespeedtech.com/debian/{key}");
                self.run_ok(Command::new("curl", &["-fsSL", "--max-time", "60", "-o", &dest.display().to_string(), &url])).await?;
            }
        }
        let list = format!("deb https://rpms.litespeedtech.com/debian/ {codename} main\n");
        write_atomic(&root.join("etc/apt/sources.list.d/lst_debian_repo.list"), list.as_bytes(), 0o644)?;
        log.push_str("added the LiteSpeed apt repository\n");
        Ok(())
    }

    // ---- certificates ---------------------------------------------------------------

    /// certbot renews on its own timer; this hook copies each renewed certificate next to the site's TLS
    /// files and reloads the web server. It is written whenever a certificate is requested, not only when
    /// the panel installs certbot, so a certbot that was already on the server renews just as well.
    fn write_renewal_hook(&self) -> Result<()> {
        let hook = format!(
            "#!/bin/sh\n# Managed by ExtraPanel: copy renewed certificates next to the site's TLS files and reload the web server.\n\
             set -e\nslug=$(basename \"$RENEWED_LINEAGE\")\ndest=\"{ssl}/$slug\"\n[ -d \"$dest\" ] || exit 0\n\
             install -m 0644 \"$RENEWED_LINEAGE/fullchain.pem\" \"$dest/fullchain.pem\"\n\
             install -m 0600 \"$RENEWED_LINEAGE/privkey.pem\" \"$dest/privkey.pem\"\n\
             systemctl reload nginx 2>/dev/null || true\nsystemctl reload apache2 2>/dev/null || true\n\
             systemctl reload caddy 2>/dev/null || true\nsystemctl restart lshttpd 2>/dev/null || true\n",
            ssl = self.layout.ssl_root.display()
        );
        write_atomic(&system_root(self).join("etc/letsencrypt/renewal-hooks/deploy/extrapanel.sh"), hook.as_bytes(), 0o755)
    }

    pub(crate) async fn cert(&self, req: CertRequest) -> Result<CertResponse> {
        let slug = match &req {
            CertRequest::Issue { slug, .. } | CertRequest::Renew { slug } => slug.clone(),
        };
        validate::slug(&slug)?;
        let live = system_root(self).join("etc/letsencrypt/live").join(&slug);
        let renewing = matches!(req, CertRequest::Renew { .. });

        let mut args: Vec<String> = Vec::new();
        let mut credentials: Option<PathBuf> = None;
        match req {
            CertRequest::Issue { domains, email, staging, dns_cloudflare_token, .. } => {
                if domains.is_empty() || domains.len() > 20 {
                    return Err(Error::invalid("1 to 20 domains are required"));
                }
                if !email_ok(&email) {
                    return Err(Error::invalid("a valid contact email is required"));
                }
                std::fs::create_dir_all(self.layout.acme_root.join(".well-known/acme-challenge"))?;
                self.write_renewal_hook()?;
                // the web server runs as another user and must be able to walk down to the challenge
                // directory; the state directory is 0750, so it gets execute (not read) for others
                #[cfg(unix)]
                if let Some(parent) = self.layout.acme_root.parent() {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(meta) = std::fs::metadata(parent) {
                        let mode = meta.permissions().mode();
                        if mode & 0o001 == 0 {
                            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(mode | 0o001));
                        }
                    }
                }
                let wildcards = dns_cloudflare_token.is_some();
                match &dns_cloudflare_token {
                    Some(token) => {
                        if !(20..=200).contains(&token.len())
                            || !token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                        {
                            return Err(Error::invalid("that does not look like a Cloudflare API token"));
                        }
                        // certbot reads the token from a file; it exists for the length of this one run
                        let path = self.layout.ssl_root.join(format!(".cloudflare-{slug}.ini"));
                        write_atomic(&path, format!("dns_cloudflare_api_token = {token}\n").as_bytes(), 0o600)?;
                        args.extend(["certonly", "--dns-cloudflare", "--dns-cloudflare-credentials"].map(String::from));
                        args.push(path.display().to_string());
                        args.extend(["--dns-cloudflare-propagation-seconds", "30"].map(String::from));
                        credentials = Some(path);
                    }
                    None => {
                        args.extend(["certonly", "--webroot", "-w"].map(String::from));
                        args.push(self.layout.acme_root.display().to_string());
                    }
                }
                args.extend(["--cert-name".to_string(), slug.clone()]);
                for d in &domains {
                    args.extend(["-d".to_string(), validate::domain(d, wildcards)?]);
                }
                args.extend(["--non-interactive", "--agree-tos", "--no-eff-email", "--keep-until-expiring", "--email"].map(String::from));
                args.push(email);
                if staging {
                    args.push("--staging".into());
                }
            }
            CertRequest::Renew { .. } => {
                args.extend(["renew", "--cert-name"].map(String::from));
                args.push(slug.clone());
                args.extend(["--force-renewal", "--non-interactive"].map(String::from));
            }
        }
        let out = self.runner.run(&Command::with_args("certbot", args).timeout(300)).await;
        if let Some(path) = credentials {
            let _ = std::fs::remove_file(path);
        }
        let out = out?;
        if !out.success {
            return Err(Error::Internal(format!("certbot failed: {}", tail(&out.combined(), 1500))));
        }
        let fullchain = std::fs::read_to_string(live.join("fullchain.pem"))
            .map_err(|e| Error::Unavailable(format!("certbot finished but the certificate cannot be read: {e}")))?;
        let key = std::fs::read(live.join("privkey.pem"))?;
        let dir = self.layout.site_ssl_dir(&slug);
        write_atomic(&dir.join("fullchain.pem"), fullchain.as_bytes(), 0o644)?;
        write_atomic(&dir.join("privkey.pem"), &key, 0o600)?;
        Ok(if renewing { CertResponse::Renewed { fullchain_pem: fullchain } } else { CertResponse::Issued { fullchain_pem: fullchain } })
    }

    // ---- databases ---------------------------------------------------------------------

    pub(crate) async fn database(&self, req: DbRequest) -> Result<DbResponse> {
        const RESERVED_NAMES: &[&str] = &["mysql", "sys", "information_schema", "performance_schema", "postgres", "template0", "template1"];
        const RESERVED_USERS: &[&str] = &["root", "postgres", "mysql", "mariadb", "admin"];
        let (engine, sql) = match &req {
            DbRequest::Create { engine, name, user, password } => {
                validate::db_ident(name)?;
                validate::db_ident(user)?;
                validate::db_password(password)?;
                if RESERVED_NAMES.contains(&name.as_str()) || RESERVED_USERS.contains(&user.as_str()) {
                    return Err(Error::invalid("that name is reserved"));
                }
                let sql = match engine {
                    DbEngine::Mysql => format!(
                        "CREATE DATABASE `{name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;\n\
                         CREATE USER '{user}'@'localhost' IDENTIFIED BY '{password}';\n\
                         GRANT ALL PRIVILEGES ON `{name}`.* TO '{user}'@'localhost';\nFLUSH PRIVILEGES;\n"
                    ),
                    DbEngine::Postgres => format!(
                        "CREATE ROLE \"{user}\" LOGIN PASSWORD '{password}';\n\
                         CREATE DATABASE \"{name}\" OWNER \"{user}\" ENCODING 'UTF8' TEMPLATE template0;\n"
                    ),
                };
                (*engine, sql)
            }
            DbRequest::Drop { engine, name, user } => {
                validate::db_ident(name)?;
                validate::db_ident(user)?;
                if RESERVED_NAMES.contains(&name.as_str()) || RESERVED_USERS.contains(&user.as_str()) {
                    return Err(Error::Forbidden("system databases and accounts cannot be removed".into()));
                }
                let sql = match engine {
                    DbEngine::Mysql => {
                        format!("DROP DATABASE IF EXISTS `{name}`;\nDROP USER IF EXISTS '{user}'@'localhost';\nFLUSH PRIVILEGES;\n")
                    }
                    DbEngine::Postgres => format!("DROP DATABASE IF EXISTS \"{name}\";\nDROP ROLE IF EXISTS \"{user}\";\n"),
                };
                (*engine, sql)
            }
            DbRequest::SetPassword { engine, user, password } => {
                validate::db_ident(user)?;
                validate::db_password(password)?;
                if RESERVED_USERS.contains(&user.as_str()) {
                    return Err(Error::Forbidden("system accounts cannot be changed here".into()));
                }
                let sql = match engine {
                    DbEngine::Mysql => format!("ALTER USER '{user}'@'localhost' IDENTIFIED BY '{password}';\nFLUSH PRIVILEGES;\n"),
                    DbEngine::Postgres => format!("ALTER ROLE \"{user}\" PASSWORD '{password}';\n"),
                };
                (*engine, sql)
            }
            DbRequest::List { engine } => {
                let sql = match engine {
                    DbEngine::Mysql => "SHOW DATABASES;\n".to_string(),
                    DbEngine::Postgres => "SELECT datname FROM pg_database WHERE datistemplate = false ORDER BY 1;\n".to_string(),
                };
                (*engine, sql)
            }
        };
        let cmd = match engine {
            DbEngine::Mysql => Command::new("mysql", &["--batch", "--skip-column-names"]),
            DbEngine::Postgres => Command::new("runuser", &["-u", "postgres", "--", "psql", "-v", "ON_ERROR_STOP=1", "-qAt"]),
        }
        .stdin(sql);
        let out = self.runner.run(&cmd).await?;
        if !out.success {
            // the SQL can contain the password: report only what the server said
            return Err(Error::Internal(format!("database command failed: {}", tail(&out.stderr, 600))));
        }
        match req {
            DbRequest::List { .. } => {
                let names =
                    out.stdout.lines().map(str::trim).filter(|n| !n.is_empty() && !RESERVED_NAMES.contains(n)).map(String::from).collect();
                Ok(DbResponse::Names { names })
            }
            _ => Ok(DbResponse::Done),
        }
    }

    // ---- files ---------------------------------------------------------------------------

    /// A command that runs with the site account's privileges, never root's.
    fn as_user(owner: &str, program: &str, args: &[&str]) -> Command {
        let mut full = vec!["-u", owner, "--", program];
        full.extend_from_slice(args);
        Command::new("runuser", &full)
    }

    fn checked_path(owner: &str, path: &str) -> Result<()> {
        let home = home_of(owner)?;
        validate::path_within(path, &home)
    }

    pub(crate) async fn files(&self, req: FsRequest) -> Result<FsResponse> {
        match req {
            FsRequest::List { owner, path } => {
                Self::checked_path(&owner, &path)?;
                let out = self
                    .runner
                    .run(&Self::as_user(&owner, "find", &[&path, "-mindepth", "1", "-maxdepth", "1", "-printf", "%y\t%s\t%T@\t%f\n"]))
                    .await?;
                if !out.success {
                    return Err(Error::not_found(format!("directory {path}: {}", tail(&out.stderr, 200))));
                }
                let mut entries: Vec<FsEntry> = out
                    .stdout
                    .lines()
                    .filter_map(|line| {
                        let mut p = line.splitn(4, '\t');
                        let kind = match p.next()? {
                            "f" => FsKind::File,
                            "d" => FsKind::Dir,
                            "l" => FsKind::Link,
                            _ => FsKind::Other,
                        };
                        let size = p.next()?.parse().ok()?;
                        let mtime = p.next()?.parse::<f64>().ok()? as i64;
                        Some(FsEntry { kind, size, mtime, name: p.next()?.to_string() })
                    })
                    .collect();
                entries.sort_by_key(|a| (a.kind != FsKind::Dir, a.name.to_lowercase()));
                Ok(FsResponse::Entries { entries })
            }
            FsRequest::Read { owner, path, max_bytes } => {
                Self::checked_path(&owner, &path)?;
                let max = max_bytes.clamp(1, MAX_READ);
                let size = self.runner.run(&Self::as_user(&owner, "stat", &["-c", "%s", "--", &path])).await?;
                if !size.success {
                    return Err(Error::not_found(format!("file {path}")));
                }
                if size.stdout.trim().parse::<u64>().unwrap_or(0) > max {
                    return Err(Error::invalid(format!("the file is larger than {max} bytes")));
                }
                let out = self.runner.run(&Self::as_user(&owner, "base64", &["-w0", "--", &path])).await?;
                if !out.success {
                    return Err(Error::Forbidden(format!("cannot read {path}")));
                }
                Ok(FsResponse::File { data_b64: out.stdout.trim().to_string(), truncated: false })
            }
            FsRequest::Write { owner, path, data_b64 } => {
                Self::checked_path(&owner, &path)?;
                let data = B64.decode(data_b64.trim()).map_err(|_| Error::invalid("content is not valid base64"))?;
                if data.len() > MAX_UPLOAD {
                    return Err(Error::invalid("the file is larger than 8 MiB"));
                }
                self.run_ok(Self::as_user(&owner, "dd", &[&format!("of={path}"), "status=none"]).stdin(data)).await?;
                Ok(FsResponse::Done)
            }
            FsRequest::Mkdir { owner, path } => {
                Self::checked_path(&owner, &path)?;
                self.run_ok(Self::as_user(&owner, "mkdir", &["-p", "--", &path])).await?;
                Ok(FsResponse::Done)
            }
            FsRequest::Delete { owner, path } => {
                Self::checked_path(&owner, &path)?;
                if path.trim_end_matches('/') == home_of(&owner)? {
                    return Err(Error::Forbidden("the home directory itself cannot be deleted".into()));
                }
                self.run_ok(Self::as_user(&owner, "rm", &["-rf", "--", &path])).await?;
                Ok(FsResponse::Done)
            }
            FsRequest::Rename { owner, from, to } => {
                Self::checked_path(&owner, &from)?;
                Self::checked_path(&owner, &to)?;
                self.run_ok(Self::as_user(&owner, "mv", &["-n", "--", &from, &to])).await?;
                Ok(FsResponse::Done)
            }
        }
    }

    // ---- cron ------------------------------------------------------------------------------

    pub(crate) async fn cron(&self, req: CronRequest) -> Result<CronResponse> {
        match req {
            CronRequest::Get { owner } => {
                validate::unix_user(&owner)?;
                let out = self.runner.run(&Command::new("crontab", &["-u", &owner, "-l"])).await?;
                // "no crontab for user" exits 1: that is an empty list, not a failure
                Ok(CronResponse::Entries { entries: if out.success { parse_crontab(&out.stdout) } else { Vec::new() } })
            }
            CronRequest::Set { owner, entries } => {
                validate::unix_user(&owner)?;
                if entries.len() > 100 {
                    return Err(Error::invalid("at most 100 cron entries"));
                }
                let mut text = String::from(
                    "# Managed by ExtraPanel: edit this list in the panel.\nSHELL=/bin/sh\nPATH=/usr/local/bin:/usr/bin:/bin\n",
                );
                for e in &entries {
                    validate::cron_schedule(&e.schedule)?;
                    validate::cron_command(&e.command)?;
                    text.push_str(&format!("{} {}\n", e.schedule, e.command));
                }
                self.run_ok(Command::new("crontab", &["-u", &owner, "-"]).stdin(text)).await?;
                Ok(CronResponse::Done)
            }
        }
    }

    // ---- logs ---------------------------------------------------------------------------------

    pub(crate) async fn logs(&self, req: LogRequest) -> Result<LogResponse> {
        match req {
            LogRequest::Site { slug, kind, lines } => {
                validate::slug(&slug)?;
                let file = self.layout.site_log_dir(&slug).join(match kind {
                    LogKind::Access => "access.log",
                    LogKind::Error => "error.log",
                });
                let n = lines.clamp(1, 2000).to_string();
                let out = self.runner.run(&Command::new("tail", &["-n", &n, "--", &file.display().to_string()])).await?;
                Ok(LogResponse { text: if out.success { out.stdout } else { String::new() } })
            }
            LogRequest::Service { unit, lines } => {
                let n = lines.clamp(1, 2000).to_string();
                let out = self
                    .runner
                    .run(&Command::new("journalctl", &["-u", &unit.systemd_name(), "-n", &n, "--no-pager", "-o", "short-iso"]))
                    .await?;
                Ok(LogResponse { text: out.stdout })
            }
        }
    }

    // ---- firewall --------------------------------------------------------------------------------

    pub(crate) async fn firewall(&self, req: FirewallRequest) -> Result<FirewallResponse> {
        let rule = |verb: &str, port: u16, proto: Proto, from: &Option<String>| -> Result<Command> {
            validate::port(port)?;
            let proto = if proto == Proto::Tcp { "tcp" } else { "udp" };
            Ok(match from {
                Some(addr) => {
                    validate::ip_or_cidr(addr)?;
                    Command::new("ufw", &[verb, "from", addr, "to", "any", "port", &port.to_string(), "proto", proto])
                }
                None => Command::new("ufw", &[verb, &format!("{port}/{proto}")]),
            })
        };
        match &req {
            FirewallRequest::Status => {}
            FirewallRequest::Allow { port, proto, from } => self.run_ok(rule("allow", *port, *proto, from)?).await?,
            FirewallRequest::Deny { port, proto, from } => self.run_ok(rule("deny", *port, *proto, from)?).await?,
            FirewallRequest::Delete { number } => self.run_ok(Command::new("ufw", &["--force", "delete", &number.to_string()])).await?,
            FirewallRequest::Enable { panel_port } => {
                // never enable a firewall that would cut the operator off
                let mut ports = ssh_ports();
                ports.extend([80, 443, *panel_port]);
                ports.sort_unstable();
                ports.dedup();
                for p in ports {
                    self.run_ok(Command::new("ufw", &["allow", &format!("{p}/tcp")])).await?;
                }
                self.run_ok(Command::new("ufw", &["--force", "enable"])).await?;
            }
            FirewallRequest::Disable => self.run_ok(Command::new("ufw", &["disable"])).await?,
        }
        let out = self.runner.run(&Command::new("ufw", &["status", "numbered"])).await?;
        let active = out.stdout.lines().next().is_some_and(|l| l.contains("Status: active"));
        let rules = out.stdout.lines().filter(|l| l.trim_start().starts_with('[')).map(|l| l.trim().to_string()).collect();
        Ok(FirewallResponse { active, rules })
    }

    // ---- backups --------------------------------------------------------------------------------------

    fn backup_dir(&self) -> PathBuf {
        system_root(self).join("var/backups/extrapanel")
    }

    pub(crate) async fn backup(&self, req: BackupRequest) -> Result<BackupResponse> {
        let dir = self.backup_dir();
        match req {
            BackupRequest::Create { slug, owner } => {
                validate::slug(&slug)?;
                let home = home_of(&owner)?;
                std::fs::create_dir_all(&dir)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
                }
                let file = format!("{slug}-{}.tar.gz", timestamp());
                let target = dir.join(&file);
                self.run_ok(Command::new("tar", &["-czf", &target.display().to_string(), "-C", &home, "."]).timeout(3600)).await?;
                let meta = std::fs::metadata(&target);
                Ok(BackupResponse::Created {
                    info: BackupInfo {
                        file,
                        size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                        mtime: unix_seconds(meta.ok().and_then(|m| m.modified().ok())),
                    },
                })
            }
            BackupRequest::List => {
                let mut backups = Vec::new();
                if let Ok(read) = std::fs::read_dir(&dir) {
                    for e in read.flatten() {
                        let file = e.file_name().to_string_lossy().into_owned();
                        if validate::backup_file(&file).is_err() {
                            continue;
                        }
                        if let Ok(m) = e.metadata() {
                            backups.push(BackupInfo { file, size: m.len(), mtime: unix_seconds(m.modified().ok()) });
                        }
                    }
                }
                backups.sort_by_key(|a| std::cmp::Reverse(a.mtime));
                Ok(BackupResponse::List { backups })
            }
            BackupRequest::Delete { file } => {
                validate::backup_file(&file)?;
                match std::fs::remove_file(dir.join(&file)) {
                    Ok(()) => Ok(BackupResponse::Done),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::not_found("backup")),
                    Err(e) => Err(e.into()),
                }
            }
            BackupRequest::Restore { file, owner } => {
                validate::backup_file(&file)?;
                let home = home_of(&owner)?;
                let source = dir.join(&file);
                if !self.dry_run && !source.exists() {
                    return Err(Error::not_found("backup"));
                }
                self.run_ok(Command::new("tar", &["-xzf", &source.display().to_string(), "-C", &home, "--no-same-owner"]).timeout(3600))
                    .await?;
                self.run_ok(Command::new("chown", &["-R", &format!("{owner}:{owner}"), &home])).await?;
                Ok(BackupResponse::Done)
            }
        }
    }

    // ---- runtimes ------------------------------------------------------------------------------------------

    pub(crate) async fn setup_runtime(&self, slug: &str, owner: &str, runtime: Runtime) -> Result<()> {
        validate::slug(slug)?;
        let home = home_of(owner)?;
        let root = system_root(self);
        match runtime {
            Runtime::Php { version, max_children, memory_limit_mb, max_execution_time, upload_max_mb, display_errors } => {
                validate::php_version(&version)?;
                if !(1..=200).contains(&max_children)
                    || !(16..=8192).contains(&memory_limit_mb)
                    || !(1..=3600).contains(&max_execution_time)
                    || !(1..=102_400).contains(&upload_max_mb)
                {
                    return Err(Error::invalid("php limits are out of range"));
                }
                let socket = self.layout.php_run.join(format!("php{version}-fpm-{slug}.sock"));
                let pool = format!(
                    "; Managed by ExtraPanel\n[xp-{slug}]\nuser = {owner}\ngroup = {owner}\nlisten = {socket}\nlisten.owner = www-data\nlisten.group = www-data\n\
                     listen.mode = 0660\npm = ondemand\npm.max_children = {max_children}\npm.process_idle_timeout = 30s\n\
                     php_admin_value[open_basedir] = {home}:/tmp:/usr/share/php\n\
                     php_admin_value[memory_limit] = {memory_limit_mb}M\nphp_admin_value[max_execution_time] = {max_execution_time}\n\
                     php_admin_value[upload_max_filesize] = {upload_max_mb}M\nphp_admin_value[post_max_size] = {upload_max_mb}M\n\
                     php_admin_flag[display_errors] = {errors}\n",
                    errors = if display_errors { "on" } else { "off" },
                    socket = socket.display()
                );
                let path = root.join(format!("etc/php/{version}/fpm/pool.d/xp-{slug}.conf"));
                let previous = std::fs::read(&path).ok();
                write_atomic(&path, pool.as_bytes(), 0o644)?;
                let test = self.runner.run(&Command::new(&format!("php-fpm{version}"), &["-t"])).await?;
                if !test.success {
                    // put the old pool back (or remove the new one) before reporting
                    match previous {
                        Some(old) => write_atomic(&path, &old, 0o644)?,
                        None => {
                            let _ = std::fs::remove_file(&path);
                        }
                    }
                    return Err(Error::invalid(format!("php-fpm rejected the pool: {}", tail(&test.combined(), 600))));
                }
                self.run_ok(Command::new("systemctl", &["reload", &format!("php{version}-fpm.service")])).await
            }
            Runtime::Process { workdir, exec, port, env } => {
                validate::port(port)?;
                validate::path_within(&workdir, &home)?;
                let program = exec.first().ok_or_else(|| Error::invalid("a command is required"))?;
                let allowed = ["/usr/bin/node", "/usr/local/bin/node", "/usr/bin/npm", "/usr/bin/python3", "/usr/bin/gunicorn"];
                if !allowed.contains(&program.as_str()) && validate::path_within(program, &workdir).is_err() {
                    return Err(Error::invalid("the program must be node, npm, python3, gunicorn or a file inside the site directory"));
                }
                let safe = |s: &str| {
                    !s.is_empty()
                        && s.len() <= 200
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b':' | b'@' | b',' | b'+' | b'=' | b'-'))
                };
                if exec.len() > 16 || !exec.iter().all(|a| safe(a)) {
                    return Err(Error::invalid("arguments may use only letters, digits and / . _ : @ , + = -"));
                }
                let mut env_lines = format!("Environment=\"PORT={port}\"\nEnvironment=\"NODE_ENV=production\"\n");
                for (k, v) in &env {
                    let key_ok = k.bytes().next().is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
                        && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
                    if !key_ok || !safe(v) || matches!(k.as_str(), "PATH" | "LD_PRELOAD" | "LD_LIBRARY_PATH") {
                        return Err(Error::invalid(format!("environment variable {k} is not allowed")));
                    }
                    env_lines.push_str(&format!("Environment=\"{k}={v}\"\n"));
                }
                let unit = format!(
                    "# Managed by ExtraPanel\n[Unit]\nDescription=ExtraPanel site {slug}\nAfter=network.target\n\n[Service]\nUser={owner}\nGroup={owner}\n\
                     WorkingDirectory={workdir}\nExecStart={}\n{env_lines}Restart=on-failure\nRestartSec=3\nNoNewPrivileges=true\nPrivateTmp=true\n\
                     ProtectSystem=strict\nReadWritePaths={home}\n\n[Install]\nWantedBy=multi-user.target\n",
                    exec.join(" ")
                );
                write_atomic(&root.join(format!("etc/systemd/system/xp-{slug}.service")), unit.as_bytes(), 0o644)?;
                self.run_ok(Command::new("systemctl", &["daemon-reload"])).await?;
                self.run_ok(Command::new("systemctl", &["enable", &format!("xp-{slug}.service")])).await?;
                self.run_ok(Command::new("systemctl", &["restart", &format!("xp-{slug}.service")])).await
            }
        }
    }

    pub(crate) async fn remove_runtime(&self, slug: &str, php_version: Option<&str>) -> Result<()> {
        validate::slug(slug)?;
        let root = system_root(self);
        let remove = |p: PathBuf| match std::fs::remove_file(p) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::from(e)),
        };
        if let Some(v) = php_version {
            validate::php_version(v)?;
            if remove(root.join(format!("etc/php/{v}/fpm/pool.d/xp-{slug}.conf")))? {
                self.run_ok(Command::new("systemctl", &["reload", &format!("php{v}-fpm.service")])).await?;
            }
        }
        let unit = format!("xp-{slug}.service");
        if root.join(format!("etc/systemd/system/{unit}")).exists() {
            let _ = self.runner.run(&Command::new("systemctl", &["disable", "--now", &unit])).await?;
            remove(root.join(format!("etc/systemd/system/{unit}")))?;
            self.run_ok(Command::new("systemctl", &["daemon-reload"])).await?;
        }
        Ok(())
    }
    // ---- deployments -------------------------------------------------------------------------------

    pub(crate) async fn deploy(&self, req: DeployRequest) -> Result<DeployResponse> {
        match req {
            DeployRequest::DeployKey { owner } => {
                let home = home_of(&owner)?;
                let key = format!("{home}/.ssh/xp_deploy");
                self.run_ok(Self::as_user(&owner, "mkdir", &["-p", "-m", "700", &format!("{home}/.ssh")])).await?;
                let exists = self.runner.run(&Self::as_user(&owner, "test", &["-f", &key])).await?.success;
                if !exists {
                    self.run_ok(Self::as_user(
                        &owner,
                        "ssh-keygen",
                        &["-q", "-t", "ed25519", "-N", "", "-C", &format!("xp-deploy-{owner}"), "-f", &key],
                    ))
                    .await?;
                }
                let out = self.runner.run(&Self::as_user(&owner, "cat", &[&format!("{key}.pub")])).await?;
                Ok(DeployResponse::Key { public_key: out.stdout.trim().to_string() })
            }
            DeployRequest::Sync { owner, dir, repo_url, branch } => {
                let home = home_of(&owner)?;
                validate::path_within(&dir, &home)?;
                validate::git_url(&repo_url)?;
                validate::git_ref(&branch)?;
                let git = |args: &[&str]| {
                    let ssh =
                        format!("ssh -i {home}/.ssh/xp_deploy -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new -o BatchMode=yes");
                    let mut full = vec!["env", "GIT_TERMINAL_PROMPT=0"];
                    let ssh_env = format!("GIT_SSH_COMMAND={ssh}");
                    full.push(&ssh_env);
                    full.push("git");
                    full.extend_from_slice(args);
                    Self::as_user_owned(&owner, &full).timeout(900)
                };
                if !self.dry_run && !Path::new(&dir).join(".git").exists() {
                    self.run_ok(git(&["-C", &dir, "init", "-q"])).await?;
                }
                let _ = self.runner.run(&git(&["-C", &dir, "remote", "remove", "origin"])).await?;
                self.run_ok(git(&["-C", &dir, "remote", "add", "origin", &repo_url])).await?;
                let before = self.runner.run(&git(&["-C", &dir, "rev-parse", "HEAD"])).await?;
                let before = before.success.then(|| before.stdout.trim().to_string()).filter(|s| !s.is_empty());
                let fetch = self.runner.run(&git(&["-C", &dir, "fetch", "--depth", "50", "origin", &branch])).await?;
                if !fetch.success {
                    return Err(Error::Unavailable(format!("git fetch failed: {}", tail(&fetch.combined(), 600))));
                }
                self.run_ok(git(&["-C", &dir, "checkout", "-f", "-B", &branch, "FETCH_HEAD"])).await?;
                let after = self.runner.run(&git(&["-C", &dir, "rev-parse", "HEAD"])).await?;
                Ok(DeployResponse::Synced { before, after: after.stdout.trim().to_string() })
            }
            DeployRequest::Reset { owner, dir, sha } => {
                let home = home_of(&owner)?;
                validate::path_within(&dir, &home)?;
                validate::git_sha(&sha)?;
                self.run_ok(Self::as_user(&owner, "git", &["-C", &dir, "reset", "--hard", &sha])).await?;
                Ok(DeployResponse::Done { output: format!("reset to {sha}") })
            }
            DeployRequest::Run { owner, dir, argv } => {
                let home = home_of(&owner)?;
                validate::path_within(&dir, &home)?;
                validate::build_argv(&argv, &home)?;
                let mut full = vec!["-u", owner.as_str(), "--"];
                full.extend(argv.iter().map(String::as_str));
                let out = self.runner.run(&Command::new("runuser", &full).env("HOME", &home).timeout(1800).workdir(&dir)).await?;
                if !out.success {
                    return Err(Error::Internal(format!("`{}` failed: {}", argv.join(" "), tail(&out.combined(), 1200))));
                }
                Ok(DeployResponse::Done { output: tail(&out.combined(), 4000) })
            }
            DeployRequest::CloneFiles { from_owner, from_dir, to_owner, to_dir } => {
                validate::path_within(&from_dir, &home_of(&from_owner)?)?;
                validate::path_within(&to_dir, &home_of(&to_owner)?)?;
                self.run_ok(Command::new("cp", &["-a", "--", &format!("{}/.", from_dir.trim_end_matches('/')), &to_dir]).timeout(3600))
                    .await?;
                self.run_ok(Command::new("chown", &["-R", &format!("{to_owner}:{to_owner}"), &to_dir])).await?;
                Ok(DeployResponse::Done { output: String::new() })
            }
        }
    }

    /// Like [`Self::as_user`] for an argument list that is already owned strings.
    fn as_user_owned(owner: &str, argv: &[&str]) -> Command {
        Self::as_user(owner, argv[0], &argv[1..])
    }
}

fn unix_seconds(t: Option<std::time::SystemTime>) -> i64 {
    t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Last `max` characters, so a long installer log does not flood an error.
pub(crate) fn tail(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max { s.to_string() } else { format!("…{}", s.chars().skip(s.chars().count() - max).collect::<String>()) }
}

fn ssh_ports() -> Vec<u16> {
    let mut ports: Vec<u16> = std::fs::read_to_string("/etc/ssh/sshd_config")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Port ").and_then(|p| p.trim().parse().ok()))
        .collect();
    if ports.is_empty() {
        ports.push(22);
    }
    ports
}

fn parse_crontab(text: &str) -> Vec<CronEntry> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (schedule, command) = if l.starts_with('@') {
                let (s, c) = l.split_once(char::is_whitespace)?;
                (s.to_string(), c.trim())
            } else {
                let mut it = l.splitn(6, char::is_whitespace);
                let fields: Vec<&str> = it.by_ref().take(5).collect();
                (fields.join(" "), it.next()?.trim())
            };
            // environment lines (SHELL=..., PATH=...) are not entries
            if validate::cron_schedule(&schedule).is_ok() { Some(CronEntry { schedule, command: command.to_string() }) } else { None }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crontab_parsing_skips_comments_and_environment() {
        let text = "# Managed\nSHELL=/bin/sh\nPATH=/usr/bin\n*/5 * * * * php /home/a/artisan schedule:run\n@daily /home/a/backup.sh\n";
        let entries = parse_crontab(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], CronEntry { schedule: "*/5 * * * *".into(), command: "php /home/a/artisan schedule:run".into() });
        assert_eq!(entries[1].schedule, "@daily");
    }

    #[test]
    fn timestamp_is_well_formed() {
        let t = timestamp();
        assert_eq!(t.len(), 15);
        assert_eq!(t.as_bytes()[8], b'-');
        assert!(t.starts_with("20"));
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail("abcdef", 3), "…def");
        assert_eq!(tail("abc", 3), "abc");
    }
}
