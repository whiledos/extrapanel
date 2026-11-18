//! Append-only JSON-lines audit log of everything the agent does.
//! Never records request bodies (they may contain secrets), only the
//! operation name, a short target and the outcome.

use std::path::PathBuf;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use xp_core::now_ts;
use xp_rpc::Peer;

pub struct AuditLog {
    path: PathBuf,
}

impl AuditLog {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub async fn record(&self, peer: &Peer, op: &str, target: &str, error: Option<&str>, took: Duration) {
        let line = serde_json::json!({
            "ts": now_ts(),
            "uid": peer.uid,
            "pid": peer.pid,
            "op": op,
            "target": target,
            "ok": error.is_none(),
            "error": error.map(|e| e.chars().take(300).collect::<String>()),
            "ms": took.as_millis() as u64,
        });
        if let Err(e) = self.append(&format!("{line}\n")).await {
            // Auditing must not take the agent down, but it must be loud.
            tracing::error!(path = %self.path.display(), error = %e, "cannot write audit log");
        }
        tracing::info!(op, target, ok = error.is_none(), "request");
    }

    async fn append(&self, text: &str) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let mut f = tokio::fs::OpenOptions::new().create(true).append(true).open(&self.path).await?;
        f.write_all(text.as_bytes()).await
    }
}
