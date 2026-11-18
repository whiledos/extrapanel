//! Offsite backups: restic repositories, the daily schedule and the jobs that run them.
//!
//! The non-secret settings live in one JSON setting; the repository password and storage keys are a
//! second setting, sealed with the master key. Jobs read both when they run, so no secret ever sits
//! in a job's parameters.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use xp_auth::MasterKey;
use xp_core::{Error, Result, now_ts};
use xp_jobs::{Engine, JobKind, Step, StepContext, SubmitJob};
use xp_rpc::{DbEngine, ResticAccess, ResticRepo, ResticRequest, ResticResponse};
use xp_store::Store;

use crate::site_jobs::SiteCtx;
use crate::state::AppState;

const SETTING: &str = "restic";
const SECRET_SETTING: &str = "restic_secret";
const LAST_DAY: &str = "restic_last_day";
const SEAL_CONTEXT: &str = "restic-secret";

pub const BACKUP: &str = "offsite.backup";
pub const CHECK: &str = "offsite.check";
pub const RESTORE: &str = "offsite.restore";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffsiteConfig {
    pub repo: ResticRepo,
    pub keep_daily: u32,
    pub keep_weekly: u32,
    pub keep_monthly: u32,
    /// Hour of the day (UTC) for the automatic backup; none means manual only.
    pub schedule_hour: Option<u8>,
}

impl OffsiteConfig {
    pub fn validate(&self) -> Result<()> {
        self.repo.validate()?;
        if self.keep_daily.max(self.keep_weekly).max(self.keep_monthly) == 0 {
            return Err(Error::invalid("keep at least one snapshot"));
        }
        if self.keep_daily > 3650 || self.keep_weekly > 520 || self.keep_monthly > 120 {
            return Err(Error::invalid("the retention numbers are too large"));
        }
        if self.schedule_hour.is_some_and(|h| h > 23) {
            return Err(Error::invalid("the hour must be 0-23"));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct Secrets {
    pub password: String,
    pub s3_key_id: Option<String>,
    pub s3_secret: Option<String>,
}

pub async fn load_config(store: &Store) -> Result<Option<OffsiteConfig>> {
    Ok(store.setting(SETTING).await?.filter(|s| !s.is_empty()).and_then(|s| serde_json::from_str(&s).ok()))
}

async fn load_secrets(store: &Store, key: &MasterKey) -> Result<Secrets> {
    let sealed = store
        .setting(SECRET_SETTING)
        .await?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Conflict("offsite backups are not set up".into()))?;
    serde_json::from_str(&key.open_str(&sealed, SEAL_CONTEXT)?).map_err(|e| Error::Internal(format!("stored backup secrets: {e}")))
}

/// What the agent needs to open the repository, and the policy around it.
pub async fn load_access(store: &Store, key: &MasterKey) -> Result<(ResticAccess, OffsiteConfig)> {
    let config = load_config(store).await?.ok_or_else(|| Error::Conflict("offsite backups are not set up".into()))?;
    let s = load_secrets(store, key).await?;
    Ok((ResticAccess { repo: config.repo.clone(), password: s.password, s3_key_id: s.s3_key_id, s3_secret: s.s3_secret }, config))
}

/// Stores the settings and secrets. Secrets left out keep their stored values.
pub async fn save(store: &Store, key: &MasterKey, config: &OffsiteConfig, update: Secrets) -> Result<ResticAccess> {
    config.validate()?;
    let old = load_secrets(store, key).await.ok();
    let merged = Secrets {
        password: if update.password.is_empty() { old.as_ref().map(|o| o.password.clone()).unwrap_or_default() } else { update.password },
        s3_key_id: update.s3_key_id.filter(|s| !s.is_empty()).or_else(|| old.as_ref().and_then(|o| o.s3_key_id.clone())),
        s3_secret: update.s3_secret.filter(|s| !s.is_empty()).or_else(|| old.as_ref().and_then(|o| o.s3_secret.clone())),
    };
    if merged.password.is_empty() {
        return Err(Error::invalid("a repository password is required; keep a copy of it, the backups cannot be opened without it"));
    }
    let access = ResticAccess {
        repo: config.repo.clone(),
        password: merged.password.clone(),
        s3_key_id: merged.s3_key_id.clone(),
        s3_secret: merged.s3_secret.clone(),
    };
    store.set_setting(SETTING, &serde_json::to_string(config)?).await?;
    store.set_setting(SECRET_SETTING, &key.seal_str(&serde_json::to_string(&merged)?, SEAL_CONTEXT)?).await?;
    Ok(access)
}

pub async fn clear(store: &Store) -> Result<()> {
    store.set_setting(SETTING, "").await?;
    store.set_setting(SECRET_SETTING, "").await
}

pub fn has_s3_keys(secrets: &Secrets) -> bool {
    secrets.s3_key_id.is_some() && secrets.s3_secret.is_some()
}

pub async fn stored_secrets(store: &Store, key: &MasterKey) -> Option<Secrets> {
    load_secrets(store, key).await.ok()
}

fn engine_of(s: &str) -> Option<DbEngine> {
    match s {
        "mysql" => Some(DbEngine::Mysql),
        "postgres" => Some(DbEngine::Postgres),
        _ => None,
    }
}

// ---- jobs ---------------------------------------------------------------------------------------

pub fn register(engine: &Engine, ctx: Arc<SiteCtx>) {
    for kind in [BACKUP, CHECK, RESTORE] {
        engine.register(Arc::new(OffsiteJob { kind, ctx: ctx.clone() }));
    }
}

struct OffsiteJob {
    kind: &'static str,
    ctx: Arc<SiteCtx>,
}

impl JobKind for OffsiteJob {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn plan(&self, p: &Value) -> Result<Vec<Box<dyn Step>>> {
        let ctx = self.ctx.clone();
        let text = |k: &str| {
            p.get(k).and_then(Value::as_str).map(String::from).ok_or_else(|| Error::Internal(format!("job parameter '{k}' is missing")))
        };
        Ok(match self.kind {
            BACKUP => vec![Box::new(Snapshot { ctx: ctx.clone() }), Box::new(Retention { ctx })],
            CHECK => vec![Box::new(Verify { ctx })],
            RESTORE => vec![Box::new(RestoreSite { ctx, snapshot: text("snapshot")?, owner: text("owner")? })],
            other => return Err(Error::Internal(format!("unknown job '{other}'"))),
        })
    }
}

struct Snapshot {
    ctx: Arc<SiteCtx>,
}

#[async_trait]
impl Step for Snapshot {
    fn name(&self) -> String {
        "Back up sites and databases".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let (access, _) = load_access(&self.ctx.store, &self.ctx.key).await?;
        let mut owners: Vec<String> = self.ctx.store.list_sites().await?.into_iter().map(|r| r.site.owner).collect();
        owners.sort();
        owners.dedup();
        let databases: Vec<(DbEngine, String)> =
            self.ctx.store.list_databases().await?.into_iter().filter_map(|d| engine_of(&d.engine).map(|e| (e, d.name))).collect();
        if owners.is_empty() && databases.is_empty() {
            c.info("there are no sites or databases to back up yet").await;
            return Ok(());
        }
        c.info(format!("{} site account(s), {} database(s)", owners.len(), databases.len())).await;
        let ResticResponse::Done { output } =
            self.ctx.agent.slow(14_500).restic(ResticRequest::Backup { access, owners, databases }).await?
        else {
            return Err(Error::Internal("unexpected agent response".into()));
        };
        for line in output.lines().filter(|l| !l.trim().is_empty()).take(12) {
            c.info(line.to_string()).await;
        }
        Ok(())
    }
}

struct Retention {
    ctx: Arc<SiteCtx>,
}

#[async_trait]
impl Step for Retention {
    fn name(&self) -> String {
        "Apply the retention policy".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let (access, cfg) = load_access(&self.ctx.store, &self.ctx.key).await?;
        let req =
            ResticRequest::Forget { access, keep_daily: cfg.keep_daily, keep_weekly: cfg.keep_weekly, keep_monthly: cfg.keep_monthly };
        self.ctx.agent.slow(7300).restic(req).await?;
        c.info(format!("keeping {} daily, {} weekly, {} monthly snapshots", cfg.keep_daily, cfg.keep_weekly, cfg.keep_monthly)).await;
        Ok(())
    }
}

struct Verify {
    ctx: Arc<SiteCtx>,
}

#[async_trait]
impl Step for Verify {
    fn name(&self) -> String {
        "Check the repository".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let (access, _) = load_access(&self.ctx.store, &self.ctx.key).await?;
        self.ctx.agent.slow(7300).restic(ResticRequest::Check { access }).await?;
        c.info("the repository is consistent and a sample of the stored data was read back").await;
        Ok(())
    }
}

struct RestoreSite {
    ctx: Arc<SiteCtx>,
    snapshot: String,
    owner: String,
}

#[async_trait]
impl Step for RestoreSite {
    fn name(&self) -> String {
        "Restore the site's files".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let (access, _) = load_access(&self.ctx.store, &self.ctx.key).await?;
        self.ctx
            .agent
            .slow(14_500)
            .restic(ResticRequest::Restore { access, snapshot: self.snapshot.clone(), owner: self.owner.clone() })
            .await?;
        c.warn(format!("files of {} were overwritten with snapshot {}", self.owner, self.snapshot)).await;
        Ok(())
    }
}

// ---- schedule -----------------------------------------------------------------------------------

/// Starts the daily backup when its hour comes, once per day. Called every minute.
pub async fn scheduled(state: &AppState) -> Result<()> {
    let Some(cfg) = load_config(&state.store).await? else { return Ok(()) };
    let Some(hour) = cfg.schedule_hour else { return Ok(()) };
    let now = now_ts();
    let (day, current_hour) = (now / 86_400, (now / 3600) % 24);
    if current_hour != i64::from(hour) {
        return Ok(());
    }
    let last: Option<i64> = state.store.setting(LAST_DAY).await?.and_then(|s| s.parse().ok());
    if last == Some(day) {
        return Ok(());
    }
    state.store.set_setting(LAST_DAY, &day.to_string()).await?;
    state
        .jobs
        .submit(SubmitJob {
            kind: BACKUP.into(),
            title: "Daily offsite backup".into(),
            params: json!({}),
            resource: Some("offsite".into()),
            created_by: None,
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> OffsiteConfig {
        OffsiteConfig {
            repo: ResticRepo::Local { path: "/var/backups/restic".into() },
            keep_daily: 7,
            keep_weekly: 4,
            keep_monthly: 6,
            schedule_hour: Some(3),
        }
    }

    #[test]
    fn the_policy_is_checked() {
        assert!(config().validate().is_ok());
        assert!(OffsiteConfig { keep_daily: 0, keep_weekly: 0, keep_monthly: 0, ..config() }.validate().is_err());
        assert!(OffsiteConfig { schedule_hour: Some(24), ..config() }.validate().is_err());
        assert!(OffsiteConfig { repo: ResticRepo::Local { path: "/etc".into() }, ..config() }.validate().is_err());
    }

    #[tokio::test]
    async fn secrets_are_sealed_and_kept_when_left_out() {
        let store = Store::open_in_memory().await.unwrap();
        let key = MasterKey::generate().unwrap();
        assert!(load_config(&store).await.unwrap().is_none());
        assert!(save(&store, &key, &config(), Secrets::default()).await.is_err(), "no password yet");

        save(&store, &key, &config(), Secrets { password: "a repository passphrase".into(), ..Default::default() }).await.unwrap();
        let raw = store.setting(SECRET_SETTING).await.unwrap().unwrap();
        assert!(!raw.contains("passphrase"), "sealed at rest");

        // changing the schedule without retyping the password keeps it
        let changed = OffsiteConfig { schedule_hour: None, ..config() };
        let access = save(&store, &key, &changed, Secrets::default()).await.unwrap();
        assert_eq!(access.password, "a repository passphrase");
        let (access, cfg) = load_access(&store, &key).await.unwrap();
        assert_eq!((access.password.as_str(), cfg.schedule_hour), ("a repository passphrase", None));
        clear(&store).await.unwrap();
        assert!(load_config(&store).await.unwrap().is_none() && load_access(&store, &key).await.is_err());
    }
}
