use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_jobs::SubmitJob;
use xp_store::{AuditEntry, JobLogRow, JobRow, StepRow};

use crate::error::ApiResult;
use crate::kinds;
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(list)).route("/selfcheck", post(selfcheck)).route("/{id}", get(detail)).route("/{id}/logs", get(logs))
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<i64>,
}

async fn list(State(state): State<AppState>, auth: Authed, Query(q): Query<ListQuery>) -> ApiResult<Json<Vec<JobRow>>> {
    auth.require(Section::Jobs, Level::Read)?;
    Ok(Json(state.store.list_jobs(q.limit.unwrap_or(50)).await?))
}

#[derive(Serialize)]
struct JobDetail {
    job: JobRow,
    steps: Vec<StepRow>,
    logs: Vec<JobLogRow>,
}

async fn detail(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<JobDetail>> {
    auth.require(Section::Jobs, Level::Read)?;
    let job = state.store.job(&id).await?.ok_or_else(|| Error::not_found("job"))?;
    let steps = state.store.job_steps(&id).await?;
    let logs = state.store.job_logs(&id, 0, 2000).await?;
    Ok(Json(JobDetail { job, steps, logs }))
}

#[derive(Deserialize)]
struct LogsQuery {
    after: Option<i64>,
}

async fn logs(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<LogsQuery>,
) -> ApiResult<Json<Vec<JobLogRow>>> {
    auth.require(Section::Jobs, Level::Read)?;
    Ok(Json(state.store.job_logs(&id, q.after.unwrap_or(0), 2000).await?))
}

#[derive(Serialize)]
struct Submitted {
    id: String,
}

async fn selfcheck(State(state): State<AppState>, auth: Authed) -> ApiResult<(StatusCode, Json<Submitted>)> {
    auth.require(Section::Jobs, Level::Write)?;
    let id = state
        .jobs
        .submit(SubmitJob {
            kind: kinds::SELFCHECK.into(),
            title: "System self-check".into(),
            params: serde_json::json!({}),
            resource: Some("system:selfcheck".into()),
            created_by: Some(auth.0.user.id.clone()),
        })
        .await?;
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: "job.selfcheck".into(),
            target_type: Some("job".into()),
            target_id: Some(id.clone()),
            success: true,
            ..Default::default()
        })
        .await;
    Ok((StatusCode::ACCEPTED, Json(Submitted { id })))
}
