use std::path::PathBuf;
use std::sync::Arc;

use xp_auth::{AuthService, MasterKey};
use xp_core::config::PanelConfig;
use xp_core::webserver::WebServerKind;
use xp_core::{Paths, Result};
use xp_jobs::Engine;
use xp_rpc::{Client, Endpoint};
use xp_store::Store;
use xp_templates::Templates;

use crate::metrics::MetricsHub;
use crate::{kinds, ops_jobs, site_jobs};

#[derive(Clone)]
pub struct AppState {
    pub paths: Arc<Paths>,
    pub config: Arc<PanelConfig>,
    pub store: Store,
    pub auth: AuthService,
    pub jobs: Engine,
    pub agent: Client,
    pub metrics: Arc<MetricsHub>,
    pub templates: Arc<Templates>,
}

impl AppState {
    /// Wires everything together. Opens the database and the master key from
    /// `paths` (creating them on first run).
    pub async fn open(paths: Paths, config: PanelConfig) -> Result<Self> {
        let store = Store::open(&paths.db_file()).await?;
        let key = MasterKey::load_or_create(&paths.master_key_file())?;
        Self::assemble(paths, config, store, key).await
    }

    pub async fn assemble(paths: Paths, config: PanelConfig, store: Store, key: MasterKey) -> Result<Self> {
        let agent_endpoint = match &config.agent {
            Some(s) => s.parse::<Endpoint>()?,
            None => Endpoint::Unix(paths.agent_socket()),
        };
        let agent = Client::new(agent_endpoint).with_timeout(std::time::Duration::from_secs(30));

        let jobs = Engine::new(store.clone());
        kinds::register_all(&jobs, &agent, &store);
        let site_ctx = Arc::new(site_jobs::SiteCtx { store: store.clone(), agent: agent.clone(), key: key.clone() });
        site_jobs::register(&jobs, site_ctx.clone());
        crate::offsite::register(&jobs, site_ctx);
        ops_jobs::register(&jobs, &agent);
        jobs.recover().await?;

        Ok(Self {
            templates: Arc::new(Templates::builtin()),
            auth: AuthService::new(store.clone(), key),
            paths: Arc::new(paths),
            config: Arc::new(config),
            store,
            jobs,
            agent,
            metrics: MetricsHub::start(),
        })
    }

    /// Cookies carry `Secure` when the panel serves HTTPS itself or sits behind a web server that
    /// terminates HTTPS for it (the panel's own domain). A forged header can only add `Secure`.
    pub fn secure_cookies(&self, headers: &axum::http::HeaderMap) -> bool {
        self.config.tls
            || headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
    }

    /// The web server used for new sites: the setting chosen in the wizard or in Settings, nginx until then.
    pub async fn driver(&self) -> WebServerKind {
        match self.store.setting(xp_store::setting_keys::WEBSERVER).await {
            Ok(Some(v)) => WebServerKind::parse(&v).unwrap_or(WebServerKind::Nginx),
            _ => WebServerKind::Nginx,
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.paths.data_dir.clone()
    }
}
