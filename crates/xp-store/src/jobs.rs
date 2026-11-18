use serde::{Deserialize, Serialize};
use xp_core::{Result, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    /// A step failed and completed steps were undone successfully.
    RolledBack,
    /// The panel stopped while the job was running.
    Interrupted,
}

impl JobState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Running,
    Succeeded,
    Failed,
    RolledBack,
    Skipped,
    Interrupted,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct JobRow {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(skip)]
    pub params: String,
    pub resource: Option<String>,
    pub state: JobState,
    pub created_by: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct StepRow {
    pub job_id: String,
    pub idx: i64,
    pub name: String,
    pub state: StepState,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct JobLogRow {
    pub id: i64,
    pub job_id: String,
    pub step: Option<i64>,
    pub ts: i64,
    pub level: String,
    pub line: String,
}

#[derive(Debug, Clone)]
pub struct NewJob {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub params: serde_json::Value,
    pub resource: Option<String>,
    pub created_by: Option<String>,
}

macro_rules! job_columns {
    () => {
        "id, kind, title, params, resource, state, created_by, created_at, started_at, finished_at, error"
    };
}

impl Store {
    /// Inserts a queued job together with its (pending) step list.
    pub async fn insert_job(&self, job: &NewJob, step_names: &[String]) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query(
            "INSERT INTO jobs (id, kind, title, params, resource, state, created_by, created_at) VALUES (?, ?, ?, ?, ?, 'queued', ?, ?)",
        )
        .bind(&job.id)
        .bind(&job.kind)
        .bind(&job.title)
        .bind(job.params.to_string())
        .bind(&job.resource)
        .bind(&job.created_by)
        .bind(now_ts())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        for (idx, name) in step_names.iter().enumerate() {
            sqlx::query("INSERT INTO job_steps (job_id, idx, name, state) VALUES (?, ?, ?, 'pending')")
                .bind(&job.id)
                .bind(idx as i64)
                .bind(name)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    pub async fn job(&self, id: &str) -> Result<Option<JobRow>> {
        sqlx::query_as(concat!("SELECT ", job_columns!(), " FROM jobs WHERE id = ?")).bind(id).fetch_optional(&self.pool).await.map_err(db)
    }

    /// Newest first.
    pub async fn list_jobs(&self, limit: i64) -> Result<Vec<JobRow>> {
        sqlx::query_as(concat!("SELECT ", job_columns!(), " FROM jobs ORDER BY created_at DESC, id DESC LIMIT ?"))
            .bind(limit.clamp(1, 500))
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    /// Jobs waiting to run, oldest first (re-queued after a restart).
    pub async fn queued_jobs(&self) -> Result<Vec<JobRow>> {
        sqlx::query_as(concat!("SELECT ", job_columns!(), " FROM jobs WHERE state = 'queued' ORDER BY created_at, id"))
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn job_steps(&self, job_id: &str) -> Result<Vec<StepRow>> {
        sqlx::query_as("SELECT job_id, idx, name, state, started_at, finished_at, error FROM job_steps WHERE job_id = ? ORDER BY idx")
            .bind(job_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn set_job_state(&self, id: &str, state: JobState, error: Option<&str>) -> Result<()> {
        let now = now_ts();
        sqlx::query(
            "UPDATE jobs SET state = ?,
                 started_at  = CASE WHEN ? = 'running' THEN COALESCE(started_at, ?) ELSE started_at END,
                 finished_at = CASE WHEN ? THEN ? ELSE finished_at END,
                 error = COALESCE(?, error)
             WHERE id = ?",
        )
        .bind(state)
        .bind(match state {
            JobState::Running => "running",
            _ => "",
        })
        .bind(now)
        .bind(state.is_terminal())
        .bind(now)
        .bind(error)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn set_step_state(&self, job_id: &str, idx: i64, state: StepState, error: Option<&str>) -> Result<()> {
        let now = now_ts();
        let running = state == StepState::Running;
        let finished = !matches!(state, StepState::Pending | StepState::Running);
        sqlx::query(
            "UPDATE job_steps SET state = ?,
                 started_at  = CASE WHEN ? THEN ? ELSE started_at END,
                 finished_at = CASE WHEN ? THEN ? ELSE finished_at END,
                 error = COALESCE(?, error)
             WHERE job_id = ? AND idx = ?",
        )
        .bind(state)
        .bind(running)
        .bind(now)
        .bind(finished)
        .bind(now)
        .bind(error)
        .bind(job_id)
        .bind(idx)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn append_job_log(&self, job_id: &str, step: Option<i64>, level: &str, line: &str) -> Result<i64> {
        let r = sqlx::query("INSERT INTO job_logs (job_id, step, ts, level, line) VALUES (?, ?, ?, ?, ?)")
            .bind(job_id)
            .bind(step)
            .bind(now_ts())
            .bind(level)
            .bind(line)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(r.last_insert_rowid())
    }

    /// Log lines with id greater than `after` (pass 0 for all), oldest first.
    pub async fn job_logs(&self, job_id: &str, after: i64, limit: i64) -> Result<Vec<JobLogRow>> {
        sqlx::query_as("SELECT id, job_id, step, ts, level, line FROM job_logs WHERE job_id = ? AND id > ? ORDER BY id LIMIT ?")
            .bind(job_id)
            .bind(after)
            .bind(limit.clamp(1, 5000))
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    /// Called once at startup: a job that was running when the panel stopped
    /// cannot be resumed safely, so it is marked interrupted (visible in the UI).
    pub async fn interrupt_running_jobs(&self) -> Result<u64> {
        let now = now_ts();
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("UPDATE job_steps SET state = 'interrupted', finished_at = ? WHERE state = 'running'")
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let r = sqlx::query("UPDATE jobs SET state = 'interrupted', finished_at = ?, error = 'panel stopped while the job was running' WHERE state = 'running'")
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(r.rows_affected())
    }

    /// Housekeeping: drop finished jobs (and, by cascade, steps/logs) older than `ts`.
    pub async fn purge_jobs_finished_before(&self, ts: i64) -> Result<u64> {
        let r = sqlx::query("DELETE FROM jobs WHERE finished_at IS NOT NULL AND finished_at < ?")
            .bind(ts)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(r.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str) -> NewJob {
        NewJob {
            id: id.into(),
            kind: "test".into(),
            title: "Test".into(),
            params: serde_json::json!({"a": 1}),
            resource: None,
            created_by: None,
        }
    }

    #[tokio::test]
    async fn job_state_machine_is_persisted() {
        let store = Store::open_in_memory().await.unwrap();
        store.insert_job(&job("j1"), &["one".into(), "two".into()]).await.unwrap();
        assert_eq!(store.queued_jobs().await.unwrap().len(), 1);

        store.set_job_state("j1", JobState::Running, None).await.unwrap();
        store.set_step_state("j1", 0, StepState::Running, None).await.unwrap();
        store.append_job_log("j1", Some(0), "info", "hello").await.unwrap();
        store.set_step_state("j1", 0, StepState::Succeeded, None).await.unwrap();
        store.set_job_state("j1", JobState::Failed, Some("boom")).await.unwrap();

        let row = store.job("j1").await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Failed);
        assert_eq!(row.error.as_deref(), Some("boom"));
        assert!(row.started_at.is_some() && row.finished_at.is_some());

        let steps = store.job_steps("j1").await.unwrap();
        assert_eq!((steps[0].state, steps[1].state), (StepState::Succeeded, StepState::Pending));
        let logs = store.job_logs("j1", 0, 100).await.unwrap();
        assert_eq!(logs.len(), 1);
        assert!(store.job_logs("j1", logs[0].id, 100).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn running_jobs_are_interrupted_on_startup() {
        let store = Store::open_in_memory().await.unwrap();
        store.insert_job(&job("run"), &["s".into()]).await.unwrap();
        store.insert_job(&job("wait"), &["s".into()]).await.unwrap();
        store.set_job_state("run", JobState::Running, None).await.unwrap();
        store.set_step_state("run", 0, StepState::Running, None).await.unwrap();

        assert_eq!(store.interrupt_running_jobs().await.unwrap(), 1);
        assert_eq!(store.job("run").await.unwrap().unwrap().state, JobState::Interrupted);
        assert_eq!(store.job_steps("run").await.unwrap()[0].state, StepState::Interrupted);
        assert_eq!(store.job("wait").await.unwrap().unwrap().state, JobState::Queued, "queued jobs survive");
    }
}
