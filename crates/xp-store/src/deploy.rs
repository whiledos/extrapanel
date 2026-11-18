use serde::Serialize;
use xp_core::{Result, new_id, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct DeployConfig {
    pub site_id: String,
    pub repo_url: String,
    pub branch: String,
    /// JSON array of command lines.
    pub build: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct DeploymentRow {
    pub id: String,
    pub site_id: String,
    pub job_id: Option<String>,
    pub sha_before: Option<String>,
    pub sha_after: Option<String>,
    pub state: String,
    pub created_at: i64,
}

macro_rules! deployment_columns {
    () => {
        "id, site_id, job_id, sha_before, sha_after, state, created_at"
    };
}

impl Store {
    pub async fn set_deploy_config(&self, site_id: &str, repo_url: &str, branch: &str, build_json: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO deploy_config (site_id, repo_url, branch, build, updated_at) VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT(site_id) DO UPDATE SET repo_url = excluded.repo_url, branch = excluded.branch, build = excluded.build, updated_at = excluded.updated_at",
        )
        .bind(site_id)
        .bind(repo_url)
        .bind(branch)
        .bind(build_json)
        .bind(now_ts())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn deploy_config(&self, site_id: &str) -> Result<Option<DeployConfig>> {
        sqlx::query_as("SELECT site_id, repo_url, branch, build, updated_at FROM deploy_config WHERE site_id = ?")
            .bind(site_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn start_deployment(&self, site_id: &str, job_id: Option<&str>) -> Result<String> {
        let id = new_id();
        sqlx::query("INSERT INTO deployments (id, site_id, job_id, state, created_at) VALUES (?, ?, ?, 'running', ?)")
            .bind(&id)
            .bind(site_id)
            .bind(job_id)
            .bind(now_ts())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(id)
    }

    /// `before` and `after` only overwrite when given.
    pub async fn finish_deployment(&self, id: &str, before: Option<&str>, after: Option<&str>, state: &str) -> Result<()> {
        sqlx::query(
            "UPDATE deployments SET sha_before = COALESCE(?, sha_before), sha_after = COALESCE(?, sha_after), state = ? WHERE id = ?",
        )
        .bind(before)
        .bind(after)
        .bind(state)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn deployments(&self, site_id: &str, limit: i64) -> Result<Vec<DeploymentRow>> {
        sqlx::query_as(concat!(
            "SELECT ",
            deployment_columns!(),
            " FROM deployments WHERE site_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?"
        ))
        .bind(site_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deployments_are_recorded_newest_first() {
        let store = Store::open_in_memory().await.unwrap();
        // foreign keys need a real site
        let site = xp_core::site::fixtures::static_site();
        store.upsert_site(&site, xp_core::webserver::WebServerKind::Nginx).await.unwrap();
        store.set_deploy_config(&site.id, "https://g.example/a.git", "main", "[\"npm ci\"]").await.unwrap();
        store.set_deploy_config(&site.id, "https://g.example/b.git", "dev", "[]").await.unwrap();
        assert_eq!(store.deploy_config(&site.id).await.unwrap().unwrap().branch, "dev");

        let first = store.start_deployment(&site.id, Some("job1")).await.unwrap();
        store.finish_deployment(&first, None, Some("aaa"), "succeeded").await.unwrap();
        let second = store.start_deployment(&site.id, None).await.unwrap();
        store.finish_deployment(&second, Some("aaa"), Some("bbb"), "failed").await.unwrap();
        let rows = store.deployments(&site.id, 10).await.unwrap();
        assert_eq!((rows[0].sha_before.as_deref(), rows[0].state.as_str()), (Some("aaa"), "failed"));
        assert_eq!(rows[1].sha_after.as_deref(), Some("aaa"));
    }
}
