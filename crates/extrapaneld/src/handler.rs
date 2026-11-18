//! Dispatch of typed requests to their implementations.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use tokio::sync::Mutex;
use xp_core::validate;
use xp_core::{Error, Result, VERSION};
use xp_rpc::{
    ConfigFileInfo, Handler, HostInfo, PROTOCOL_VERSION, Peer, Request, Response, ServiceAction, ServiceRequest, ServiceStatus,
    SiteRequest, SiteResponse, WebServerRequest, WebServerResponse,
};
use xp_webserver::pipeline::{AppliedFile, write_atomic};
use xp_webserver::{CommandRunner, ConfigApplier, Layout, driver_for};

use crate::audit::AuditLog;
use crate::host;

pub struct AgentHandler {
    pub(crate) layout: Layout,
    pub(crate) runner: Arc<dyn CommandRunner>,
    pub(crate) dry_run: bool,
    audit: AuditLog,
    /// Config transactions snapshot and restore files, so they must not overlap.
    config_lock: Mutex<()>,
}

impl AgentHandler {
    pub fn new(layout: Layout, runner: Arc<dyn CommandRunner>, dry_run: bool, audit: AuditLog) -> Self {
        Self { layout, runner, dry_run, audit, config_lock: Mutex::new(()) }
    }

    async fn dispatch(&self, request: Request) -> Result<Response> {
        match request {
            Request::Ping => Ok(Response::Pong { protocol: PROTOCOL_VERSION, version: VERSION.to_string() }),
            Request::HostInfo => Ok(Response::HostInfo(HostInfo { dry_run: self.dry_run, ..host::info() })),
            Request::Service(req) => self.service(req).await.map(Response::Service),
            Request::WebServer(req) => self.webserver(req).await.map(Response::WebServer),
            Request::Site(req) => self.site(req).await.map(Response::Site),
            Request::Stack(req) => self.stack(req).await.map(Response::Stack),
            Request::Cert(req) => self.cert(req).await.map(Response::Cert),
            Request::Database(req) => self.database(req).await.map(Response::Database),
            Request::Files(req) => self.files(req).await.map(Response::Files),
            Request::Cron(req) => self.cron(req).await.map(Response::Cron),
            Request::Logs(req) => self.logs(req).await.map(Response::Logs),
            Request::Firewall(req) => self.firewall(req).await.map(Response::Firewall),
            Request::Backup(req) => self.backup(req).await.map(Response::Backup),
            Request::Deploy(req) => self.deploy(req).await.map(Response::Deploy),
            Request::Security(req) => self.security(req).await.map(Response::Security),
            Request::Docker(req) => self.docker(req).await.map(Response::Docker),
            Request::Wordpress(req) => self.wordpress(req).await.map(Response::Wordpress),
            Request::Dns(req) => self.dns(req).await.map(Response::Dns),
            Request::Cloudflare(req) => self.cloudflare(req).await.map(Response::Cloudflare),
            Request::Restic(req) => self.restic_op(req).await.map(Response::Restic),
            Request::Update(req) => self.update(req).await.map(Response::Update),
            Request::Ai(req) => self.ai(req).await.map(Response::Ai),
        }
    }

    async fn site(&self, req: SiteRequest) -> Result<SiteResponse> {
        use xp_webserver::Command;
        match req {
            SiteRequest::Provision { owner, docroot } => {
                validate::unix_user(&owner)?;
                let home = format!("/home/{owner}");
                validate::path_within(&docroot, &home)?;
                if docroot.trim_end_matches('/') == home {
                    return Err(Error::invalid("the document root must be inside the home directory, not the home itself"));
                }

                let exists = self.runner.run(&Command::new("id", &["-u", &owner])).await?.success;
                if !exists {
                    let out = self
                        .runner
                        .run(&Command::new(
                            "useradd",
                            &["--create-home", "--home-dir", &home, "--user-group", "--shell", "/usr/sbin/nologin", &owner],
                        ))
                        .await?;
                    if !out.success {
                        return Err(Error::Internal(format!("useradd {owner} failed: {}", out.combined())));
                    }
                }
                // the web server (another user) must be able to traverse the home directory
                self.run_ok(Command::new("chmod", &["0711", &home])).await?;

                let mut dirs = Vec::new();
                let mut path = home.clone();
                for part in docroot[home.len()..].split('/').filter(|p| !p.is_empty()) {
                    path = format!("{path}/{part}");
                    dirs.push(path.clone());
                }
                let mut args = vec!["-d", "-o", owner.as_str(), "-g", owner.as_str(), "-m", "0755"];
                args.extend(dirs.iter().map(String::as_str));
                self.run_ok(Command::new("install", &args)).await?;
                Ok(SiteResponse::Provisioned { account_created: !exists })
            }
            SiteRequest::InstallCert { slug, fullchain_pem, private_key_pem } => {
                validate::slug(&slug)?;
                if fullchain_pem.len() > 256 * 1024 || private_key_pem.len() > 64 * 1024 {
                    return Err(Error::invalid("certificate data is too large"));
                }
                if !fullchain_pem.contains("BEGIN CERTIFICATE") || !private_key_pem.contains("PRIVATE KEY") {
                    return Err(Error::invalid("expected a PEM certificate and a PEM private key"));
                }
                let dir = self.layout.site_ssl_dir(&slug);
                write_atomic(&dir.join("fullchain.pem"), fullchain_pem.as_bytes(), 0o644)?;
                write_atomic(&dir.join("privkey.pem"), private_key_pem.as_bytes(), 0o600)?;
                Ok(SiteResponse::CertInstalled)
            }
            SiteRequest::Deprovision { slug, owner, delete_account_and_files } => {
                validate::slug(&slug)?;
                validate::unix_user(&owner)?;
                match std::fs::remove_dir_all(self.layout.site_ssl_dir(&slug)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
                if delete_account_and_files {
                    let uid = self.runner.run(&Command::new("id", &["-u", &owner])).await?;
                    // never touch system accounts, whatever the panel asks
                    match uid.stdout.trim().parse::<u32>() {
                        Ok(n) if n >= 1000 => {}
                        Ok(_) => return Err(Error::Forbidden(format!("'{owner}' is a system account"))),
                        Err(_) if self.dry_run => {}
                        Err(_) => return Err(Error::not_found(format!("account '{owner}'"))),
                    }
                    self.run_ok(Command::new("userdel", &["--remove", &owner])).await?;
                }
                Ok(SiteResponse::Deprovisioned)
            }
            SiteRequest::SetupRuntime { slug, owner, runtime } => {
                self.setup_runtime(&slug, &owner, runtime).await.map(|()| SiteResponse::RuntimeReady)
            }
            SiteRequest::RemoveRuntime { slug, php_version } => {
                self.remove_runtime(&slug, php_version.as_deref()).await.map(|()| SiteResponse::RuntimeRemoved)
            }
        }
    }

    pub(crate) async fn run_ok(&self, cmd: xp_webserver::Command) -> Result<()> {
        let out = self.runner.run(&cmd).await?;
        if out.success { Ok(()) } else { Err(Error::Internal(format!("`{cmd}` failed: {}", out.combined()))) }
    }

    async fn service(&self, req: ServiceRequest) -> Result<ServiceStatus> {
        use xp_webserver::Command;
        let unit = req.unit.systemd_name();

        if req.action != ServiceAction::Status {
            let out = self.runner.run(&Command::new("systemctl", &[req.action.systemctl_verb(), &unit])).await?;
            if !out.success {
                return Err(Error::Internal(format!("systemctl {} {unit} failed: {}", req.action.systemctl_verb(), out.combined())));
            }
        }
        let active = self.runner.run(&Command::new("systemctl", &["is-active", &unit])).await?;
        let enabled = self.runner.run(&Command::new("systemctl", &["is-enabled", &unit])).await?;
        let state = match active.stdout.trim() {
            "" if self.dry_run => "dry-run".to_string(),
            "" => "unknown".to_string(),
            s => s.to_string(),
        };
        Ok(ServiceStatus { unit: req.unit, active: active.success, state, enabled: enabled.stdout.trim() == "enabled" })
    }

    async fn webserver(&self, req: WebServerRequest) -> Result<WebServerResponse> {
        let _guard = self.config_lock.lock().await;
        let kind = match &req {
            WebServerRequest::ApplySite { driver, .. }
            | WebServerRequest::RemoveSite { driver, .. }
            | WebServerRequest::ReadSite { driver, .. }
            | WebServerRequest::Validate { driver }
            | WebServerRequest::Reload { driver } => *driver,
        };
        let driver = driver_for(kind, self.layout.clone())?;
        let applier = ConfigApplier::new(driver.as_ref(), self.runner.as_ref());

        match req {
            WebServerRequest::ApplySite { site, .. } => {
                let applied = applier.apply(&site).await?;
                Ok(WebServerResponse::Applied { files: applied.files.into_iter().map(info).collect(), checksum: applied.checksum })
            }
            WebServerRequest::RemoveSite { slug, .. } => applier.remove(&slug).await.map(|()| WebServerResponse::Removed),
            WebServerRequest::ReadSite { slug, .. } => {
                Ok(WebServerResponse::Files { files: applier.read_site(&slug)?.into_iter().map(info).collect() })
            }
            WebServerRequest::Validate { .. } => applier.validate().await.map(|output| WebServerResponse::Valid { output }),
            WebServerRequest::Reload { .. } => applier.reload().await.map(|()| WebServerResponse::Reloaded),
        }
    }
}

fn info(f: AppliedFile) -> ConfigFileInfo {
    ConfigFileInfo { path: f.path, sha256: f.sha256, content: f.content }
}

/// Short, secret-free description of what a request touches (audit log).
fn target(request: &Request) -> String {
    match request {
        Request::Ping | Request::HostInfo => String::new(),
        Request::Service(s) => format!("{} {:?}", s.unit.as_str(), s.action),
        Request::Site(SiteRequest::Provision { owner, .. }) => owner.clone(),
        Request::Site(SiteRequest::InstallCert { slug, .. }) => slug.clone(),
        Request::Site(SiteRequest::Deprovision { slug, delete_account_and_files, .. }) => {
            format!("{slug} delete_account={delete_account_and_files}")
        }
        Request::Site(SiteRequest::SetupRuntime { slug, .. } | SiteRequest::RemoveRuntime { slug, .. }) => slug.clone(),
        Request::WebServer(w) => match w {
            WebServerRequest::ApplySite { site, .. } => site.slug.clone(),
            WebServerRequest::RemoveSite { slug, .. } | WebServerRequest::ReadSite { slug, .. } => slug.clone(),
            WebServerRequest::Validate { driver } | WebServerRequest::Reload { driver } => driver.as_str().to_string(),
        },
        other => crate::ops::describe(other),
    }
}

#[async_trait]
impl Handler for AgentHandler {
    async fn handle(&self, peer: &Peer, request: Request) -> Response {
        let started = Instant::now();
        let (name, target) = (request.name(), target(&request));
        let result = self.dispatch(request).await;
        let error = result.as_ref().err().map(|e| e.to_string());
        self.audit.record(peer, name, &target, error.as_deref(), started.elapsed()).await;
        match result {
            Ok(response) => response,
            Err(e) => Response::Error(e.to_body()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xp_core::site::fixtures::static_site;
    use xp_core::webserver::WebServerKind;
    use xp_rpc::ServiceUnit;
    use xp_webserver::DryRunRunner;

    fn handler(dir: &tempfile::TempDir) -> AgentHandler {
        AgentHandler::new(Layout::under(dir.path()), Arc::new(DryRunRunner::new()), true, AuditLog::new(dir.path().join("audit.log")))
    }

    async fn call(h: &AgentHandler, req: Request) -> Response {
        h.handle(&Peer { uid: Some(1000), pid: Some(1) }, req).await
    }

    #[tokio::test]
    async fn ping_and_host_info() {
        let dir = tempfile::tempdir().unwrap();
        let h = handler(&dir);
        assert!(matches!(call(&h, Request::Ping).await, Response::Pong { protocol: PROTOCOL_VERSION, .. }));
        let Response::HostInfo(info) = call(&h, Request::HostInfo).await else { panic!() };
        assert!(info.dry_run);
        assert_eq!(info.agent_version, VERSION);
    }

    #[tokio::test]
    async fn apply_read_remove_site_through_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let h = handler(&dir);
        let site = static_site();

        let Response::WebServer(WebServerResponse::Applied { files, checksum }) =
            call(&h, Request::WebServer(WebServerRequest::ApplySite { driver: WebServerKind::Nginx, site: Box::new(site.clone()) })).await
        else {
            panic!("apply failed")
        };
        assert_eq!(files[0].path, "sites/example-com.conf");
        assert_eq!(checksum.len(), 64);

        let Response::WebServer(WebServerResponse::Files { files: on_disk }) =
            call(&h, Request::WebServer(WebServerRequest::ReadSite { driver: WebServerKind::Nginx, slug: "example-com".into() })).await
        else {
            panic!()
        };
        assert_eq!(on_disk, files);

        let removed =
            call(&h, Request::WebServer(WebServerRequest::RemoveSite { driver: WebServerKind::Nginx, slug: "example-com".into() })).await;
        assert!(matches!(removed, Response::WebServer(WebServerResponse::Removed)));
    }

    #[tokio::test]
    async fn invalid_requests_come_back_as_errors_and_are_audited() {
        let dir = tempfile::tempdir().unwrap();
        let h = handler(&dir);
        let mut site = static_site();
        site.docroot = "/etc".into();

        let Response::Error(e) =
            call(&h, Request::WebServer(WebServerRequest::ApplySite { driver: WebServerKind::Nginx, site: Box::new(site) })).await
        else {
            panic!("invalid site must be rejected")
        };
        assert_eq!(e.code, "invalid");

        let mut caching = static_site();
        caching.kind = xp_core::site::SiteKind::Node;
        caching.backend = xp_core::site::Backend::Proxy {
            scheme: xp_core::site::Scheme::Http,
            host: "127.0.0.1".into(),
            port: 3000,
            websocket: false,
            preserve_host: true,
        };
        caching.cache.mode = xp_core::site::CacheMode::Proxy;
        let Response::Error(e) =
            call(&h, Request::WebServer(WebServerRequest::ApplySite { driver: WebServerKind::OpenLiteSpeed, site: Box::new(caching) }))
                .await
        else {
            panic!("a driver must refuse what it cannot do")
        };
        assert_eq!(e.code, "invalid");

        let log = std::fs::read_to_string(dir.path().join("audit.log")).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(log.contains("\"ok\":false"));
    }

    fn site_handler(dir: &tempfile::TempDir, runner: Arc<DryRunRunner>) -> AgentHandler {
        AgentHandler::new(Layout::under(dir.path()), runner, false, AuditLog::new(dir.path().join("audit.log")))
    }

    #[tokio::test]
    async fn provision_creates_the_account_and_directory_chain() {
        let dir = tempfile::tempdir().unwrap();
        // `id -u` fails: the account does not exist yet
        let runner = Arc::new(DryRunRunner::with_script(|c| {
            if c.program == "id" { xp_webserver::CommandOutput::failed("no such user") } else { xp_webserver::CommandOutput::ok() }
        }));
        let h = site_handler(&dir, runner.clone());
        let req = SiteRequest::Provision { owner: "shop".into(), docroot: "/home/shop/htdocs/shop.example.com/public".into() };
        let Response::Site(SiteResponse::Provisioned { account_created }) = call(&h, Request::Site(req)).await else { panic!() };
        assert!(account_created);
        assert_eq!(
            runner.commands(),
            [
                "id -u shop",
                "useradd --create-home --home-dir /home/shop --user-group --shell /usr/sbin/nologin shop",
                "chmod 0711 /home/shop",
                "install -d -o shop -g shop -m 0755 /home/shop/htdocs /home/shop/htdocs/shop.example.com /home/shop/htdocs/shop.example.com/public",
            ]
        );
    }

    #[tokio::test]
    async fn provision_is_idempotent_and_refuses_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(DryRunRunner::new()); // `id -u` succeeds: account exists
        let h = site_handler(&dir, runner.clone());
        let ok = SiteRequest::Provision { owner: "shop".into(), docroot: "/home/shop/htdocs/a.com".into() };
        let Response::Site(SiteResponse::Provisioned { account_created }) = call(&h, Request::Site(ok)).await else { panic!() };
        assert!(!account_created);
        assert!(!runner.commands().iter().any(|c| c.starts_with("useradd")));

        for (owner, docroot) in [
            ("shop", "/etc/passwd"),
            ("shop", "/home/other/x"),
            ("shop", "/home/shop"),
            ("root", "/home/root/x"),
            ("shop", "/home/shop/../x"),
        ] {
            let req = SiteRequest::Provision { owner: owner.into(), docroot: docroot.into() };
            assert!(matches!(call(&h, Request::Site(req)).await, Response::Error(_)), "{owner} {docroot}");
        }
    }

    #[tokio::test]
    async fn certificates_are_stored_with_private_key_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let h = site_handler(&dir, Arc::new(DryRunRunner::new()));
        let req = SiteRequest::InstallCert {
            slug: "example-com".into(),
            fullchain_pem: "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n".into(),
            private_key_pem: "-----BEGIN PRIVATE KEY-----\nBBBB\n-----END PRIVATE KEY-----\n".into(),
        };
        assert!(matches!(call(&h, Request::Site(req)).await, Response::Site(SiteResponse::CertInstalled)));
        let ssl = Layout::under(dir.path()).site_ssl_dir("example-com");
        assert!(std::fs::read_to_string(ssl.join("privkey.pem")).unwrap().contains("BBBB"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(ssl.join("privkey.pem")).unwrap().permissions().mode() & 0o777, 0o600);
        }

        let junk = SiteRequest::InstallCert { slug: "example-com".into(), fullchain_pem: "x".into(), private_key_pem: "y".into() };
        assert!(matches!(call(&h, Request::Site(junk)).await, Response::Error(_)));
        let bad_slug = SiteRequest::InstallCert {
            slug: "../x".into(),
            fullchain_pem: "BEGIN CERTIFICATE".into(),
            private_key_pem: "PRIVATE KEY".into(),
        };
        assert!(matches!(call(&h, Request::Site(bad_slug)).await, Response::Error(_)));
    }

    #[tokio::test]
    async fn deprovision_never_deletes_system_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(DryRunRunner::with_script(|c| {
            if c.program == "id" {
                xp_webserver::CommandOutput {
                    success: true,
                    stdout: if c.args.contains(&"shop".to_string()) { "1001\n".into() } else { "33\n".into() },
                    stderr: String::new(),
                }
            } else {
                xp_webserver::CommandOutput::ok()
            }
        }));
        let h = site_handler(&dir, runner.clone());
        let del = |owner: &str| {
            Request::Site(SiteRequest::Deprovision { slug: "a-com".into(), owner: owner.into(), delete_account_and_files: true })
        };
        assert!(matches!(call(&h, del("shop")).await, Response::Site(SiteResponse::Deprovisioned)));
        assert!(runner.commands().contains(&"userdel --remove shop".to_string()));
        assert!(matches!(call(&h, del("daemonx")).await, Response::Error(e) if e.code == "forbidden"), "uid 33 is a system account");
        assert!(!runner.commands().contains(&"userdel --remove daemonx".to_string()));
        // without the flag nothing about the account is touched
        let keep = Request::Site(SiteRequest::Deprovision { slug: "a-com".into(), owner: "shop".into(), delete_account_and_files: false });
        let before = runner.commands().len();
        assert!(matches!(call(&h, keep).await, Response::Site(SiteResponse::Deprovisioned)));
        assert_eq!(runner.commands().len(), before);
    }

    #[tokio::test]
    async fn service_control_goes_through_systemctl_only() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(DryRunRunner::new());
        let h = AgentHandler::new(Layout::under(dir.path()), runner.clone(), true, AuditLog::new(dir.path().join("audit.log")));
        let unit = ServiceUnit::parse("nginx").unwrap();
        let Response::Service(s) = call(&h, Request::Service(ServiceRequest { unit, action: ServiceAction::Restart })).await else {
            panic!()
        };
        assert_eq!(s.state, "dry-run");
        assert_eq!(
            runner.commands(),
            ["systemctl restart nginx.service", "systemctl is-active nginx.service", "systemctl is-enabled nginx.service"]
        );
    }
}
