use serde::Serialize;
use xp_core::{Result, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, Default)]
pub struct AuditEntry {
    pub actor_id: Option<String>,
    /// Display name captured at the time (survives user deletion).
    pub actor_name: String,
    /// Dotted action name, e.g. `auth.login`, `site.create`.
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub detail: Option<serde_json::Value>,
    pub ip: Option<String>,
    pub success: bool,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct AuditRow {
    pub id: i64,
    pub ts: i64,
    pub actor_id: Option<String>,
    pub actor_name: String,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub detail: Option<String>,
    pub ip: Option<String>,
    pub success: bool,
}

impl Store {
    pub async fn append_audit(&self, e: &AuditEntry) -> Result<()> {
        sqlx::query(
            "INSERT INTO audit_log (ts, actor_id, actor_name, action, target_type, target_id, detail, ip, success)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(now_ts())
        .bind(&e.actor_id)
        .bind(&e.actor_name)
        .bind(&e.action)
        .bind(&e.target_type)
        .bind(&e.target_id)
        .bind(e.detail.as_ref().map(|d| d.to_string()))
        .bind(&e.ip)
        .bind(e.success)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Newest first; pass the last seen id as `before` to page.
    pub async fn list_audit(&self, limit: i64, before: Option<i64>) -> Result<Vec<AuditRow>> {
        sqlx::query_as(
            "SELECT id, ts, actor_id, actor_name, action, target_type, target_id, detail, ip, success
             FROM audit_log WHERE id < ? ORDER BY id DESC LIMIT ?",
        )
        .bind(before.unwrap_or(i64::MAX))
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn append_and_page() {
        let store = Store::open_in_memory().await.unwrap();
        for i in 0..5 {
            store
                .append_audit(&AuditEntry { actor_name: "root".into(), action: format!("test.{i}"), success: true, ..Default::default() })
                .await
                .unwrap();
        }
        let page1 = store.list_audit(2, None).await.unwrap();
        assert_eq!(page1.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(), ["test.4", "test.3"]);
        let page2 = store.list_audit(2, Some(page1[1].id)).await.unwrap();
        assert_eq!(page2[0].action, "test.2");
    }
}
