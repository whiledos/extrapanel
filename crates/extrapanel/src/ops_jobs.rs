//! Long-running host jobs that are not about one site's web server config:
//! installing the software stack, creating and restoring backups.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use xp_core::{Error, Result};
use xp_jobs::{Engine, JobKind, Step, StepContext};
use xp_rpc::{BackupRequest, BackupResponse, Client, Component, StackRequest, StackResponse};

pub const STACK_INSTALL: &str = "stack.install";
pub const BACKUP_CREATE: &str = "backup.create";
pub const BACKUP_RESTORE: &str = "backup.restore";

pub fn register(engine: &Engine, agent: &Client) {
    for kind in [STACK_INSTALL, BACKUP_CREATE, BACKUP_RESTORE] {
        engine.register(Arc::new(OpsJob { kind, agent: agent.clone() }));
    }
}

struct OpsJob {
    kind: &'static str,
    agent: Client,
}

fn text(p: &Value, key: &str) -> Result<String> {
    p.get(key).and_then(Value::as_str).map(String::from).ok_or_else(|| Error::Internal(format!("job parameter '{key}' is missing")))
}

impl JobKind for OpsJob {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn plan(&self, p: &Value) -> Result<Vec<Box<dyn Step>>> {
        let agent = self.agent.clone();
        Ok(match self.kind {
            STACK_INSTALL => {
                let component: Component = serde_json::from_value(p.get("component").cloned().unwrap_or(Value::Null))
                    .map_err(|e| Error::Internal(format!("component: {e}")))?;
                vec![Box::new(InstallStack { agent, component })]
            }
            BACKUP_CREATE => vec![Box::new(CreateBackup { agent, slug: text(p, "slug")?, owner: text(p, "owner")? })],
            BACKUP_RESTORE => vec![Box::new(RestoreBackup { agent, file: text(p, "file")?, owner: text(p, "owner")? })],
            other => return Err(Error::Internal(format!("unknown job '{other}'"))),
        })
    }
}

struct InstallStack {
    agent: Client,
    component: Component,
}

#[async_trait]
impl Step for InstallStack {
    fn name(&self) -> String {
        format!("Install {}", self.component.id())
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        c.info(format!("installing {}", self.component.packages().join(", "))).await;
        let StackResponse::Installed { output, .. } =
            self.agent.slow(1500).stack(StackRequest::Install { component: self.component.clone() }).await?
        else {
            return Err(Error::Internal("unexpected agent response".into()));
        };
        for line in output.lines().filter(|l| !l.trim().is_empty()).take(40) {
            c.info(line.to_string()).await;
        }
        Ok(())
    }
}

struct CreateBackup {
    agent: Client,
    slug: String,
    owner: String,
}

#[async_trait]
impl Step for CreateBackup {
    fn name(&self) -> String {
        "Archive the site's files".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        let BackupResponse::Created { info } =
            self.agent.slow(3700).backup(BackupRequest::Create { slug: self.slug.clone(), owner: self.owner.clone() }).await?
        else {
            return Err(Error::Internal("unexpected agent response".into()));
        };
        c.info(format!("{} ({} bytes)", info.file, info.size)).await;
        Ok(())
    }
}

struct RestoreBackup {
    agent: Client,
    file: String,
    owner: String,
}

#[async_trait]
impl Step for RestoreBackup {
    fn name(&self) -> String {
        "Restore the files".into()
    }
    async fn run(&self, c: &StepContext) -> Result<()> {
        self.agent.slow(3700).backup(BackupRequest::Restore { file: self.file.clone(), owner: self.owner.clone() }).await?;
        c.warn(format!("files of {} were overwritten with {}", self.owner, self.file)).await;
        Ok(())
    }
}
