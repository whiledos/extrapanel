//! Jobs that change the host for a site. Each is a list of steps with
//! rollbacks; the REST layer validates everything first and puts the result in
//! the job's parameters, so a queued job can be rebuilt after a restart.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::Value;
use xp_auth::MasterKey;
use xp_core::site::Site;
use xp_core::webserver::WebServerKind;
use xp_core::{Error, Result};
use xp_jobs::{Engine, JobKind, Step, StepContext};
use xp_rpc::{CertRequest, CertResponse, Client, DeployRequest, DeployResponse, Runtime, SiteRequest, WebServerRequest, WebServerResponse};
use xp_store::Store;

pub const CREATE: &str = "site.create";
pub const UPDATE: &str = "site.update";
pub const CERT: &str = "site.cert";
pub const DELETE: &str = "site.delete";
pub const CERT_ISSUE: &str = "site.cert_issue";
pub const PROCESS: &str = "site.process";
pub const DEPLOY: &str = "site.deploy";
pub const STAGING: &str = "site.staging";
pub const DOCKER: &str = "site.docker";
pub const WP_INSTALL: &str = "site.wp_install";
pub const WP_UPDATE: &str = "site.wp_update";
pub const MOVE: &str = "site.move";

/// Context key for sealing certificate private keys inside job parameters.
pub const SEAL_CONTEXT: &str = "job-cert";

pub struct SiteCtx {
    pub store: Store,
    pub agent: Client,
    pub key: MasterKey,
}

pub fn register(engine: &Engine, ctx: Arc<SiteCtx>) {
    for kind in [CREATE, UPDATE, CERT, DELETE, CERT_ISSUE, PROCESS, DEPLOY, STAGING, DOCKER, WP_INSTALL, WP_UPDATE, MOVE] {
        engine.register(Arc::new(SiteJob { kind, ctx: ctx.clone() }));
    }
}

struct SiteJob {
    kind: &'static str,
    ctx: Arc<SiteCtx>,
}

fn get<T: DeserializeOwned>(params: &Value, key: &str) -> Result<T> {
    let v = params.get(key).ok_or_else(|| Error::Internal(format!("job parameter '{key}' is missing")))?;
    serde_json::from_value(v.clone()).map_err(|e| Error::Internal(format!("job parameter '{key}': {e}")))
}

fn opt<T: DeserializeOwned>(params: &Value, key: &str) -> Result<Option<T>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone()).map(Some).map_err(|e| Error::Internal(format!("job parameter '{key}': {e}"))),
    }
}

impl JobKind for SiteJob {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn plan(&self, p: &Value) -> Result<Vec<Box<dyn Step>>> {
        let c = &self.ctx;
        let driver: WebServerKind = get(p, "driver")?;
        let note = || -> String { self.kind.to_string() };
        Ok(match self.kind {
            CREATE => {
                let site: Site = get(p, "site")?;
                let template: Option<String> = opt(p, "template")?;
                let values: Value = opt(p, "values")?.unwrap_or(Value::Null);
                let port: Option<u16> = opt(p, "port")?;
                vec![
                    Box::new(Provision { ctx: c.clone(), site: site.clone(), created: AtomicBool::new(false) }),
                    Box::new(SaveSite {
                        ctx: c.clone(),
                        driver,
                        site: site.clone(),
                        previous: None,
                        meta: Some((template, values, port)),
                        cert_meta: None,
                    }),
                    Box::new(SetupRuntime { ctx: c.clone(), site: site.clone(), created: AtomicBool::new(false) }),
                    Box::new(ApplyConfig { ctx: c.clone(), driver, site: site.clone(), previous: None, note: note() }),
                    Box::new(AddDnsRecords { ctx: c.clone(), site: site.clone() }),
                    Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }),
                ]
            }
            UPDATE => {
                let site: Site = get(p, "site")?;
                let previous: Site = get(p, "previous")?;
                vec![
                    Box::new(SaveSite {
                        ctx: c.clone(),
                        driver,
                        site: site.clone(),
                        previous: Some(previous.clone()),
                        meta: None,
                        cert_meta: None,
                    }),
                    Box::new(SetupRuntime { ctx: c.clone(), site: site.clone(), created: AtomicBool::new(false) }),
                    Box::new(ApplyConfig { ctx: c.clone(), driver, site: site.clone(), previous: Some(previous), note: note() }),
                    Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }),
                ]
            }
            CERT => {
                let site: Site = get(p, "site")?;
                let previous: Site = get(p, "previous")?;
                let install: Option<CertMaterial> = opt(p, "cert")?;
                let mut steps: Vec<Box<dyn Step>> = Vec::new();
                let mut cert_meta = None;
                if let Some(m) = install {
                    cert_meta = Some((m.mode.clone(), m.info.clone()));
                    steps.push(Box::new(InstallCert { ctx: c.clone(), site: site.clone(), material: m }));
                }
                steps.push(Box::new(SaveSite {
                    ctx: c.clone(),
                    driver,
                    site: site.clone(),
                    previous: Some(previous.clone()),
                    meta: None,
                    cert_meta,
                }));
                steps.push(Box::new(ApplyConfig { ctx: c.clone(), driver, site: site.clone(), previous: Some(previous), note: note() }));
                steps.push(Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }));
                steps
            }
            DELETE => {
                let site: Site = get(p, "site")?;
                let delete_files: bool = opt(p, "delete_files")?.unwrap_or(false);
                vec![
                    Box::new(RemoveConfig { ctx: c.clone(), driver, site: site.clone() }),
                    Box::new(RemoveDnsRecords { ctx: c.clone(), site: site.clone() }),
                    Box::new(RemoveRuntime { ctx: c.clone(), site: site.clone() }),
                    Box::new(Deprovision { ctx: c.clone(), site: site.clone(), delete_files }),
                    Box::new(DeleteRecord { ctx: c.clone(), id: site.id.clone() }),
                ]
            }
            CERT_ISSUE => {
                let site: Site = get(p, "site")?;
                let previous: Site = get(p, "previous")?;
                let domains: Vec<String> = get(p, "domains")?;
                let email: String = get(p, "email")?;
                let staging: bool = opt(p, "staging")?.unwrap_or(false);
                let sealed_dns_token: Option<String> = opt(p, "sealed_dns_token")?;
                let info: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
                vec![
                    Box::new(IssueCert {
                        ctx: c.clone(),
                        site: site.clone(),
                        domains,
                        email,
                        staging,
                        sealed_dns_token,
                        info: info.clone(),
                    }),
                    Box::new(SaveSite {
                        ctx: c.clone(),
                        driver,
                        site: site.clone(),
                        previous: Some(previous.clone()),
                        meta: None,
                        cert_meta: None,
                    }),
                    Box::new(RecordCert { ctx: c.clone(), site_id: site.id.clone(), info }),
                    Box::new(ApplyConfig { ctx: c.clone(), driver, site: site.clone(), previous: Some(previous), note: note() }),
                    Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }),
                ]
            }
            PROCESS => {
                let site: Site = get(p, "site")?;
                let exec: Vec<String> = get(p, "exec")?;
                let workdir: String = get(p, "workdir")?;
                vec![Box::new(ApplyProcess { ctx: c.clone(), site, exec, workdir })]
            }
            DEPLOY => {
                let site: Site = get(p, "site")?;
                let deployment_id: String = get(p, "deployment_id")?;
                let repo_url: String = get(p, "repo_url")?;
                let branch: String = get(p, "branch")?;
                let build: Vec<Vec<String>> = opt(p, "build")?.unwrap_or_default();
                let rollback_to: Option<String> = opt(p, "rollback_to")?;
                let shas: Arc<std::sync::Mutex<(Option<String>, Option<String>)>> = Arc::default();
                let mut steps: Vec<Box<dyn Step>> = vec![Box::new(FetchCode {
                    ctx: c.clone(),
                    site: site.clone(),
                    repo_url,
                    branch,
                    rollback_to: rollback_to.clone(),
                    deployment_id: deployment_id.clone(),
                    shas: shas.clone(),
                })];
                if !build.is_empty() {
                    steps.push(Box::new(BuildCode { ctx: c.clone(), site: site.clone(), build }));
                }
                if matches!(site.kind, xp_core::site::SiteKind::Node | xp_core::site::SiteKind::Python) {
                    steps.push(Box::new(RestartApp { ctx: c.clone(), site: site.clone() }));
                }
                steps.push(Box::new(FinishDeployment { ctx: c.clone(), deployment_id, shas, rolled_back_to: rollback_to }));
                steps
            }
            STAGING => {
                let site: Site = get(p, "site")?;
                let template: Option<String> = opt(p, "template")?;
                let values: Value = opt(p, "values")?.unwrap_or(Value::Null);
                let port: Option<u16> = opt(p, "port")?;
                let source_owner: String = get(p, "source_owner")?;
                let source_dir: String = get(p, "source_dir")?;
                vec![
                    Box::new(Provision { ctx: c.clone(), site: site.clone(), created: AtomicBool::new(false) }),
                    Box::new(SaveSite {
                        ctx: c.clone(),
                        driver,
                        site: site.clone(),
                        previous: None,
                        meta: Some((template, values, port)),
                        cert_meta: None,
                    }),
                    Box::new(CloneFiles { ctx: c.clone(), site: site.clone(), source_owner, source_dir }),
                    Box::new(SetupRuntime { ctx: c.clone(), site: site.clone(), created: AtomicBool::new(false) }),
                    Box::new(ApplyConfig { ctx: c.clone(), driver, site: site.clone(), previous: None, note: note() }),
                    Box::new(AddDnsRecords { ctx: c.clone(), site: site.clone() }),
                    Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }),
                ]
            }
            DOCKER => {
                let app: String = get(p, "app")?;
                let host_port: u16 = get(p, "host_port")?;
                let mut steps: Vec<Box<dyn Step>> = vec![Box::new(RunApp { ctx: c.clone(), app, host_port })];
                if let Some(site) = opt::<Site>(p, "site")? {
                    let template: Option<String> = opt(p, "template")?;
                    let values: Value = opt(p, "values")?.unwrap_or(Value::Null);
                    steps.push(Box::new(Provision { ctx: c.clone(), site: site.clone(), created: AtomicBool::new(false) }));
                    steps.push(Box::new(SaveSite {
                        ctx: c.clone(),
                        driver,
                        site: site.clone(),
                        previous: None,
                        meta: Some((template, values, None)),
                        cert_meta: None,
                    }));
                    steps.push(Box::new(ApplyConfig { ctx: c.clone(), driver, site: site.clone(), previous: None, note: note() }));
                    steps.push(Box::new(AddDnsRecords { ctx: c.clone(), site: site.clone() }));
                    steps.push(Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }));
                }
                steps
            }
            WP_INSTALL => {
                let site: Site = get(p, "site")?;
                let spec: WpInstallSpec = get(p, "spec")?;
                vec![
                    Box::new(CreateWpDatabase { ctx: c.clone(), site: site.clone(), spec: spec.clone(), created: AtomicBool::new(false) }),
                    Box::new(InstallWordpress { ctx: c.clone(), site, spec }),
                ]
            }
            WP_UPDATE => {
                let site: Site = get(p, "site")?;
                vec![Box::new(UpdateWordpress { ctx: c.clone(), site })]
            }
            MOVE => {
                let site: Site = get(p, "site")?;
                let to: WebServerKind = get(p, "to")?;
                vec![
                    // the new server goes live first; the old configuration is dropped only afterwards
                    Box::new(ApplyConfig {
                        ctx: c.clone(),
                        driver: to,
                        site: site.clone(),
                        previous: None,
                        note: format!("moved from {}", driver.as_str()),
                    }),
                    Box::new(SwitchDriver { ctx: c.clone(), site: site.clone(), from: driver, to }),
                    Box::new(DropOldConfig { ctx: c.clone(), driver, site: site.clone() }),
                    Box::new(SetStatus { ctx: c.clone(), id: site.id.clone(), status: "active" }),
                ]
            }
            other => return Err(Error::Internal(format!("unknown site job '{other}'"))),
        })
    }
}

/// Certificate to install; the private key is sealed with the master key so it
/// never sits in the jobs table in clear text.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct CertMaterial {
    pub mode: String,
    pub fullchain_pem: String,
    pub sealed_private_key: String,
    /// JSON of `xp_ssl::CertInfo`.
    pub info: String,
}

// ---- steps ----------------------------------------------------------------

struct Provision {
    ctx: Arc<SiteCtx>,
    site: Site,
    created: AtomicBool,
}

#[async_trait]
impl Step for Provision {
    fn name(&self) -> String {
        "Prepare the account and directories".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let r = self.ctx.agent.site(SiteRequest::Provision { owner: self.site.owner.clone(), docroot: self.site.docroot.clone() }).await?;
        if let xp_rpc::SiteResponse::Provisioned { account_created } = r {
            self.created.store(account_created, Ordering::SeqCst);
            c.info(if account_created {
                format!("created account {}", self.site.owner)
            } else {
                format!("account {} already exists", self.site.owner)
            })
            .await;
        }
        c.info(format!("directory {} is ready", self.site.docroot)).await;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        if self.created.load(Ordering::SeqCst) {
            self.ctx
                .agent
                .site(SiteRequest::Deprovision {
                    slug: self.site.slug.clone(),
                    owner: self.site.owner.clone(),
                    delete_account_and_files: true,
                })
                .await?;
        }
        Ok(())
    }
}

type Meta = (Option<String>, Value, Option<u16>);

struct SaveSite {
    ctx: Arc<SiteCtx>,
    driver: WebServerKind,
    site: Site,
    previous: Option<Site>,
    meta: Option<Meta>,
    cert_meta: Option<(String, String)>,
}

#[async_trait]
impl Step for SaveSite {
    fn name(&self) -> String {
        "Save the site".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let s = &self.ctx.store;
        s.upsert_site(&self.site, self.driver).await?;
        s.set_site_status(&self.site.id, if self.previous.is_some() { "updating" } else { "creating" }, None).await?;
        if let Some((template, values, port)) = &self.meta {
            s.set_site_meta(&self.site.id, template.as_deref(), values, *port).await?;
        }
        if let Some((mode, info)) = &self.cert_meta {
            s.set_site_cert(&self.site.id, mode, info).await?;
        }
        c.info(format!("saved {}", self.site.domains.primary)).await;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        match &self.previous {
            Some(prev) => {
                self.ctx.store.upsert_site(prev, self.driver).await?;
                self.ctx.store.set_site_status(&prev.id, "active", None).await
            }
            None => self.ctx.store.delete_site(&self.site.id).await.map(|_| ()),
        }
    }
}

struct ApplyConfig {
    ctx: Arc<SiteCtx>,
    driver: WebServerKind,
    site: Site,
    previous: Option<Site>,
    note: String,
}

#[async_trait]
impl Step for ApplyConfig {
    fn name(&self) -> String {
        "Apply the web server configuration".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        c.info("rendering, validating and reloading the web server").await;
        let resp = self.ctx.agent.webserver(WebServerRequest::ApplySite { driver: self.driver, site: Box::new(self.site.clone()) }).await?;
        if let WebServerResponse::Applied { files, checksum } = resp {
            let version = self
                .ctx
                .store
                .add_config_version(&self.site.id, self.driver, &serde_json::to_string(&files)?, &checksum, Some(&self.note), None)
                .await?;
            c.info(format!("configuration version {version} is live ({} file(s))", files.len())).await;
        }
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        match &self.previous {
            Some(prev) => {
                self.ctx.agent.webserver(WebServerRequest::ApplySite { driver: self.driver, site: Box::new(prev.clone()) }).await?;
            }
            None => {
                self.ctx.agent.webserver(WebServerRequest::RemoveSite { driver: self.driver, slug: self.site.slug.clone() }).await?;
            }
        }
        Ok(())
    }
}

/// Points the site's host names at this server in the local DNS zones that cover them.
/// Nothing to do (and no failure) when there is no such zone or the server addresses are not set.
struct AddDnsRecords {
    ctx: Arc<SiteCtx>,
    site: Site,
}

#[async_trait]
impl Step for AddDnsRecords {
    fn name(&self) -> String {
        "Add DNS records".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let names = self.site.domains.server_names();
        match crate::dns::add_site_records(&self.ctx.store, &self.ctx.agent, &self.site.id, &names).await {
            Ok(added) if added.is_empty() => c.info("no local DNS zone needs records for this site").await,
            Ok(added) => c.info(format!("records added for {}", added.join(", "))).await,
            // a DNS problem must not undo a site that is otherwise ready
            Err(e) => c.warn(format!("DNS records were not added: {e}")).await,
        }
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        crate::dns::remove_site_records(&self.ctx.store, &self.ctx.agent, &self.site.id).await.map(|_| ())
    }
}

/// Removes the DNS records the site's creation added.
struct RemoveDnsRecords {
    ctx: Arc<SiteCtx>,
    site: Site,
}

#[async_trait]
impl Step for RemoveDnsRecords {
    fn name(&self) -> String {
        "Remove DNS records".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        match crate::dns::remove_site_records(&self.ctx.store, &self.ctx.agent, &self.site.id).await {
            Ok(0) => {}
            Ok(n) => c.info(format!("records removed from {n} zone(s)")).await,
            Err(e) => c.warn(format!("DNS records were not removed: {e}")).await,
        }
        Ok(())
    }
}

/// Records which web server serves the site.
struct SwitchDriver {
    ctx: Arc<SiteCtx>,
    site: Site,
    from: WebServerKind,
    to: WebServerKind,
}

#[async_trait]
impl Step for SwitchDriver {
    fn name(&self) -> String {
        format!("Serve the site from {}", self.to.as_str())
    }
    async fn run(&self, _: &StepContext) -> Result<()> {
        self.ctx.store.upsert_site(&self.site, self.to).await
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        self.ctx.store.upsert_site(&self.site, self.from).await
    }
}

/// Removes the site from the web server it moved away from; the site stays up on the new one.
struct DropOldConfig {
    ctx: Arc<SiteCtx>,
    driver: WebServerKind,
    site: Site,
}

#[async_trait]
impl Step for DropOldConfig {
    fn name(&self) -> String {
        format!("Remove the configuration from {}", self.driver.as_str())
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        self.ctx.agent.webserver(WebServerRequest::RemoveSite { driver: self.driver, slug: self.site.slug.clone() }).await?;
        c.info("the previous web server no longer serves this site").await;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        self.ctx.agent.webserver(WebServerRequest::ApplySite { driver: self.driver, site: Box::new(self.site.clone()) }).await?;
        Ok(())
    }
}

struct SetStatus {
    ctx: Arc<SiteCtx>,
    id: String,
    status: &'static str,
}

#[async_trait]
impl Step for SetStatus {
    fn name(&self) -> String {
        "Finish".into()
    }
    async fn run(&self, _: &StepContext) -> Result<()> {
        self.ctx.store.set_site_status(&self.id, self.status, None).await
    }
}

struct InstallCert {
    ctx: Arc<SiteCtx>,
    site: Site,
    material: CertMaterial,
}

#[async_trait]
impl Step for InstallCert {
    fn name(&self) -> String {
        "Install the certificate".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let key = self.ctx.key.open_str(&self.material.sealed_private_key, SEAL_CONTEXT)?;
        self.ctx
            .agent
            .site(SiteRequest::InstallCert {
                slug: self.site.slug.clone(),
                fullchain_pem: self.material.fullchain_pem.clone(),
                private_key_pem: key,
            })
            .await?;
        c.info("certificate and key stored (the key is readable by root only)").await;
        Ok(())
    }
}

struct RemoveConfig {
    ctx: Arc<SiteCtx>,
    driver: WebServerKind,
    site: Site,
}

#[async_trait]
impl Step for RemoveConfig {
    fn name(&self) -> String {
        "Remove the web server configuration".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        self.ctx.store.set_site_status(&self.site.id, "deleting", None).await?;
        self.ctx.agent.webserver(WebServerRequest::RemoveSite { driver: self.driver, slug: self.site.slug.clone() }).await?;
        c.info("configuration removed and the web server reloaded").await;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        self.ctx.agent.webserver(WebServerRequest::ApplySite { driver: self.driver, site: Box::new(self.site.clone()) }).await?;
        self.ctx.store.set_site_status(&self.site.id, "active", None).await
    }
}

struct Deprovision {
    ctx: Arc<SiteCtx>,
    site: Site,
    delete_files: bool,
}

#[async_trait]
impl Step for Deprovision {
    fn name(&self) -> String {
        if self.delete_files { "Delete certificates, files and the account".into() } else { "Delete certificates".into() }
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        self.ctx
            .agent
            .site(SiteRequest::Deprovision {
                slug: self.site.slug.clone(),
                owner: self.site.owner.clone(),
                delete_account_and_files: self.delete_files,
            })
            .await?;
        if self.delete_files {
            c.warn(format!("deleted account {} and its home directory", self.site.owner)).await;
        } else {
            c.info(format!("kept the files of {} in /home/{}", self.site.domains.primary, self.site.owner)).await;
        }
        Ok(())
    }
}

struct DeleteRecord {
    ctx: Arc<SiteCtx>,
    id: String,
}

#[async_trait]
impl Step for DeleteRecord {
    fn name(&self) -> String {
        "Remove the site from the panel".into()
    }
    async fn run(&self, _: &StepContext) -> Result<()> {
        self.ctx.store.delete_site(&self.id).await.map(|_| ())
    }
}

// ---- runtime, Let's Encrypt and process steps -----------------------------------

/// The PHP-FPM pool of a PHP site. Other kinds have nothing to set up here.
struct SetupRuntime {
    ctx: Arc<SiteCtx>,
    site: Site,
    created: AtomicBool,
}

#[async_trait]
impl Step for SetupRuntime {
    fn name(&self) -> String {
        "Prepare the PHP-FPM pool".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let xp_core::site::Backend::Php { version, .. } = &self.site.backend else {
            c.info("this site does not use PHP").await;
            return Ok(());
        };
        self.created.store(true, Ordering::SeqCst);
        let p = &self.site.php;
        let runtime = Runtime::Php {
            version: version.clone(),
            max_children: p.max_children,
            memory_limit_mb: p.memory_limit_mb,
            max_execution_time: p.max_execution_time,
            upload_max_mb: self.site.max_body_mb,
            display_errors: p.display_errors,
        };
        self.ctx.agent.site(SiteRequest::SetupRuntime { slug: self.site.slug.clone(), owner: self.site.owner.clone(), runtime }).await?;
        c.info(format!("PHP {version} pool for {} is running", self.site.owner)).await;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        // an existing site keeps its pool; the pool is idempotent, so there is nothing to undo safely
        Ok(())
    }
}

struct RemoveRuntime {
    ctx: Arc<SiteCtx>,
    site: Site,
}

#[async_trait]
impl Step for RemoveRuntime {
    fn name(&self) -> String {
        "Remove the PHP pool and the process unit".into()
    }
    async fn run(&self, _: &StepContext) -> Result<()> {
        let php_version = match &self.site.backend {
            xp_core::site::Backend::Php { version, .. } => Some(version.clone()),
            _ => None,
        };
        self.ctx.agent.site(SiteRequest::RemoveRuntime { slug: self.site.slug.clone(), php_version }).await?;
        Ok(())
    }
}

struct IssueCert {
    ctx: Arc<SiteCtx>,
    site: Site,
    domains: Vec<String>,
    email: String,
    staging: bool,
    /// Cloudflare token (sealed): prove the names through DNS-01 instead of HTTP-01.
    sealed_dns_token: Option<String>,
    info: Arc<std::sync::Mutex<Option<String>>>,
}

#[async_trait]
impl Step for IssueCert {
    fn name(&self) -> String {
        "Request the certificate from Let's Encrypt".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        if self.sealed_dns_token.is_some() {
            c.info(format!("asking for {} through a DNS challenge at Cloudflare", self.domains.join(", "))).await;
        } else {
            c.info(format!("asking for {}; the domains must already point at this server", self.domains.join(", "))).await;
        }
        let req = CertRequest::Issue {
            slug: self.site.slug.clone(),
            domains: self.domains.clone(),
            email: self.email.clone(),
            staging: self.staging,
            dns_cloudflare_token: match &self.sealed_dns_token {
                Some(sealed) => Some(self.ctx.key.open_str(sealed, SEAL_CONTEXT)?),
                None => None,
            },
        };
        let (CertResponse::Issued { fullchain_pem } | CertResponse::Renewed { fullchain_pem }) = self.ctx.agent.slow(420).cert(req).await?;
        let info = xp_ssl::describe(&fullchain_pem)?;
        *self.info.lock().unwrap_or_else(|e| e.into_inner()) = Some(serde_json::to_string(&info)?);
        if self.staging {
            c.warn("this is a staging certificate: browsers will not trust it").await;
        }
        c.info("certificate issued and stored; it renews automatically").await;
        Ok(())
    }
}

struct RecordCert {
    ctx: Arc<SiteCtx>,
    site_id: String,
    info: Arc<std::sync::Mutex<Option<String>>>,
}

#[async_trait]
impl Step for RecordCert {
    fn name(&self) -> String {
        "Record the certificate".into()
    }
    async fn run(&self, _: &StepContext) -> Result<()> {
        let info = self
            .info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Error::Internal("no certificate was issued".into()))?;
        self.ctx.store.set_site_cert(&self.site_id, "lets_encrypt", &info).await
    }
}

struct ApplyProcess {
    ctx: Arc<SiteCtx>,
    site: Site,
    exec: Vec<String>,
    workdir: String,
}

#[async_trait]
impl Step for ApplyProcess {
    fn name(&self) -> String {
        "Install and start the site's process".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let xp_core::site::Backend::Proxy { port, .. } = &self.site.backend else {
            return Err(Error::invalid("only proxy sites (Node.js, Python) run their own process"));
        };
        self.ctx.store.set_site_process(&self.site.id, &serde_json::to_string(&self.exec)?, &self.workdir).await?;
        let runtime = Runtime::Process { workdir: self.workdir.clone(), exec: self.exec.clone(), port: *port, env: Vec::new() };
        self.ctx.agent.site(SiteRequest::SetupRuntime { slug: self.site.slug.clone(), owner: self.site.owner.clone(), runtime }).await?;
        c.info(format!("xp-{}.service is running: {}", self.site.slug, self.exec.join(" "))).await;
        Ok(())
    }
}

// ---- deployments ------------------------------------------------------------------

type Shas = Arc<std::sync::Mutex<(Option<String>, Option<String>)>>;

struct FetchCode {
    ctx: Arc<SiteCtx>,
    site: Site,
    repo_url: String,
    branch: String,
    rollback_to: Option<String>,
    deployment_id: String,
    shas: Shas,
}

#[async_trait]
impl Step for FetchCode {
    fn name(&self) -> String {
        if self.rollback_to.is_some() { "Go back to the earlier version".into() } else { "Fetch the code".into() }
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let dir = self.site.app_dir();
        let agent = self.ctx.agent.slow(1000);
        if let Some(sha) = &self.rollback_to {
            let DeployResponse::Done { .. } =
                agent.deploy(DeployRequest::Reset { owner: self.site.owner.clone(), dir, sha: sha.clone() }).await?
            else {
                return Err(Error::Internal("unexpected agent response".into()));
            };
            self.shas.lock().unwrap_or_else(|e| e.into_inner()).1 = Some(sha.clone());
            c.info(format!("files are back at {sha}")).await;
            return Ok(());
        }
        let r = agent
            .deploy(DeployRequest::Sync {
                owner: self.site.owner.clone(),
                dir,
                repo_url: self.repo_url.clone(),
                branch: self.branch.clone(),
            })
            .await?;
        let DeployResponse::Synced { before, after } = r else { return Err(Error::Internal("unexpected agent response".into())) };
        self.ctx.store.finish_deployment(&self.deployment_id, before.as_deref(), Some(&after), "running").await?;
        c.info(format!("{} at {}", self.branch, after.chars().take(10).collect::<String>())).await;
        *self.shas.lock().unwrap_or_else(|e| e.into_inner()) = (before, Some(after));
        Ok(())
    }
    async fn rollback(&self, c: &StepContext) -> Result<()> {
        // a later step failed: put the files back where they were
        let before = self.shas.lock().unwrap_or_else(|e| e.into_inner()).0.clone();
        if let (Some(sha), None) = (before, &self.rollback_to) {
            self.ctx
                .agent
                .slow(300)
                .deploy(DeployRequest::Reset { owner: self.site.owner.clone(), dir: self.site.app_dir(), sha: sha.clone() })
                .await?;
            self.ctx.store.finish_deployment(&self.deployment_id, None, None, "rolled_back").await?;
            c.warn(format!("restored the previous version {sha}")).await;
        }
        Ok(())
    }
}

struct BuildCode {
    ctx: Arc<SiteCtx>,
    site: Site,
    build: Vec<Vec<String>>,
}

#[async_trait]
impl Step for BuildCode {
    fn name(&self) -> String {
        "Build the application".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        for argv in &self.build {
            c.info(format!("$ {}", argv.join(" "))).await;
            let r = self
                .ctx
                .agent
                .slow(1900)
                .deploy(DeployRequest::Run { owner: self.site.owner.clone(), dir: self.site.app_dir(), argv: argv.clone() })
                .await?;
            if let DeployResponse::Done { output } = r {
                for line in output.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
                    c.info(line.to_string()).await;
                }
            }
        }
        Ok(())
    }
}

struct RestartApp {
    ctx: Arc<SiteCtx>,
    site: Site,
}

#[async_trait]
impl Step for RestartApp {
    fn name(&self) -> String {
        "Restart the application".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        // only a site that already has a process unit is restarted; a fresh site is started from its Process card
        if self.ctx.store.site_process(&self.site.id).await?.is_none() {
            c.info("no process is configured for this site yet; skipping the restart").await;
            return Ok(());
        }
        let unit = xp_rpc::ServiceUnit::parse(&format!("xp-{}", self.site.slug)).map_err(Error::invalid)?;
        self.ctx.agent.service(unit, xp_rpc::ServiceAction::Restart).await?;
        c.info("the application was restarted").await;
        Ok(())
    }
}

struct FinishDeployment {
    ctx: Arc<SiteCtx>,
    deployment_id: String,
    shas: Shas,
    rolled_back_to: Option<String>,
}

#[async_trait]
impl Step for FinishDeployment {
    fn name(&self) -> String {
        "Record the deployment".into()
    }
    async fn run(&self, _: &StepContext) -> Result<()> {
        let (before, after) = self.shas.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let state = if self.rolled_back_to.is_some() { "rolled_back" } else { "succeeded" };
        self.ctx.store.finish_deployment(&self.deployment_id, before.as_deref(), after.as_deref(), state).await
    }
}

struct CloneFiles {
    ctx: Arc<SiteCtx>,
    site: Site,
    source_owner: String,
    source_dir: String,
}

#[async_trait]
impl Step for CloneFiles {
    fn name(&self) -> String {
        "Copy the files of the original site".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let req = DeployRequest::CloneFiles {
            from_owner: self.source_owner.clone(),
            from_dir: self.source_dir.clone(),
            to_owner: self.site.owner.clone(),
            to_dir: self.site.app_dir(),
        };
        self.ctx.agent.slow(3700).deploy(req).await?;
        c.warn("files were copied; databases were not: point the copy at its own database").await;
        Ok(())
    }
}
struct RunApp {
    ctx: Arc<SiteCtx>,
    app: String,
    host_port: u16,
}

#[async_trait]
impl Step for RunApp {
    fn name(&self) -> String {
        format!("Download and start {}", self.app)
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        c.info(format!("pulling the image and starting the container on 127.0.0.1:{}", self.host_port)).await;
        self.ctx.agent.slow(1600).docker(xp_rpc::DockerRequest::Run { app: self.app.clone(), host_port: self.host_port }).await?;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        self.ctx.agent.docker(xp_rpc::DockerRequest::Remove { app: self.app.clone(), purge: false }).await?;
        Ok(())
    }
}
// ---- WordPress ---------------------------------------------------------------------------

/// Everything the installer needs. The two passwords are sealed with the master key, so the
/// jobs table never holds them in clear text.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct WpInstallSpec {
    pub url: String,
    pub title: String,
    pub admin_user: String,
    pub admin_email: String,
    pub locale: String,
    pub db_name: String,
    pub sealed_db_password: String,
    pub sealed_admin_password: String,
}

struct CreateWpDatabase {
    ctx: Arc<SiteCtx>,
    site: Site,
    spec: WpInstallSpec,
    created: AtomicBool,
}

#[async_trait]
impl Step for CreateWpDatabase {
    fn name(&self) -> String {
        "Create the database".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let password = self.ctx.key.open_str(&self.spec.sealed_db_password, SEAL_CONTEXT)?;
        let req = xp_rpc::DbRequest::Create {
            engine: xp_rpc::DbEngine::Mysql,
            name: self.spec.db_name.clone(),
            user: self.spec.db_name.clone(),
            password,
        };
        self.ctx.agent.database(req).await?;
        self.created.store(true, Ordering::SeqCst);
        self.ctx.store.create_database(Some(&self.site.id), "mysql", &self.spec.db_name, &self.spec.db_name).await?;
        c.info(format!("database {} is ready", self.spec.db_name)).await;
        Ok(())
    }
    async fn rollback(&self, _: &StepContext) -> Result<()> {
        if self.created.load(Ordering::SeqCst) {
            let name = self.spec.db_name.clone();
            self.ctx
                .agent
                .database(xp_rpc::DbRequest::Drop { engine: xp_rpc::DbEngine::Mysql, name: name.clone(), user: name.clone() })
                .await?;
            if let Some(rec) = self.ctx.store.list_databases().await?.into_iter().find(|d| d.name == name && d.engine == "mysql") {
                self.ctx.store.delete_database(&rec.id).await?;
            }
        }
        Ok(())
    }
}

struct InstallWordpress {
    ctx: Arc<SiteCtx>,
    site: Site,
    spec: WpInstallSpec,
}

#[async_trait]
impl Step for InstallWordpress {
    fn name(&self) -> String {
        "Download and install WordPress".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let s = &self.spec;
        let req = xp_rpc::WpRequest::Install {
            owner: self.site.owner.clone(),
            dir: self.site.app_dir(),
            url: s.url.clone(),
            title: s.title.clone(),
            admin_user: s.admin_user.clone(),
            admin_email: s.admin_email.clone(),
            admin_password: self.ctx.key.open_str(&s.sealed_admin_password, SEAL_CONTEXT)?,
            db_name: s.db_name.clone(),
            db_user: s.db_name.clone(),
            db_password: self.ctx.key.open_str(&s.sealed_db_password, SEAL_CONTEXT)?,
            locale: s.locale.clone(),
        };
        self.ctx.agent.slow(1000).wordpress(req).await?;
        c.info(format!("WordPress is installed at {}", s.url)).await;
        Ok(())
    }
}

struct UpdateWordpress {
    ctx: Arc<SiteCtx>,
    site: Site,
}

#[async_trait]
impl Step for UpdateWordpress {
    fn name(&self) -> String {
        "Update core, plugins and themes".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let xp_rpc::WpResponse::Done { output } = self
            .ctx
            .agent
            .slow(1000)
            .wordpress(xp_rpc::WpRequest::Update { owner: self.site.owner.clone(), dir: self.site.app_dir() })
            .await?
        else {
            return Err(Error::Internal("unexpected agent response".into()));
        };
        for line in output.lines().filter(|l| !l.trim().is_empty()).take(20) {
            c.info(line.to_string()).await;
        }
        Ok(())
    }
}
