//! Job kinds implemented by the panel itself.

use std::sync::Arc;

use async_trait::async_trait;
use xp_core::{Error, Result};
use xp_jobs::{Engine, JobKind, Step, StepContext};
use xp_rpc::{Client, PROTOCOL_VERSION};
use xp_store::Store;

pub const SELFCHECK: &str = "system.selfcheck";

pub fn register_all(engine: &Engine, agent: &Client, store: &Store) {
    engine.register(Arc::new(SelfCheck { agent: agent.clone(), store: store.clone() }));
}

/// Read-only health check of the panel's own plumbing: agent, protocol, database.
struct SelfCheck {
    agent: Client,
    store: Store,
}

impl JobKind for SelfCheck {
    fn kind(&self) -> &'static str {
        SELFCHECK
    }

    fn plan(&self, _params: &serde_json::Value) -> Result<Vec<Box<dyn Step>>> {
        Ok(vec![
            Box::new(PingAgent(self.agent.clone())),
            Box::new(HostInfo(self.agent.clone())),
            Box::new(CheckDatabase(self.store.clone())),
        ])
    }
}

struct PingAgent(Client);

#[async_trait]
impl Step for PingAgent {
    fn name(&self) -> String {
        "Reach the root agent".into()
    }

    async fn run(&self, ctx: &StepContext) -> Result<()> {
        ctx.info("connecting to extrapaneld").await;
        let (protocol, version) = self.0.ping().await?;
        ctx.info(format!("agent {version}, protocol {protocol}")).await;
        if protocol != PROTOCOL_VERSION {
            return Err(Error::Internal(format!("agent speaks protocol {protocol}, the panel expects {PROTOCOL_VERSION}")));
        }
        Ok(())
    }
}

struct HostInfo(Client);

#[async_trait]
impl Step for HostInfo {
    fn name(&self) -> String {
        "Read host information".into()
    }

    async fn run(&self, ctx: &StepContext) -> Result<()> {
        let info = self.0.host_info().await?;
        ctx.info(format!("{} — {} ({}), kernel {}", info.hostname, info.os, info.arch, info.kernel)).await;
        if info.dry_run {
            ctx.warn("the agent runs in dry-run mode: commands are logged, not executed").await;
        }
        Ok(())
    }
}

struct CheckDatabase(Store);

#[async_trait]
impl Step for CheckDatabase {
    fn name(&self) -> String {
        "Check the panel database".into()
    }

    async fn run(&self, ctx: &StepContext) -> Result<()> {
        let users = self.0.user_count().await?;
        ctx.info(format!("database reachable, {users} user(s)")).await;
        Ok(())
    }
}
