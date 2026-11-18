use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use xp_auth::{Level, Section};
use xp_store::AuditRow;

use crate::error::ApiResult;
use crate::session::Authed;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct AuditQuery {
    limit: Option<i64>,
    before: Option<i64>,
}

pub async fn list(State(state): State<AppState>, auth: Authed, Query(q): Query<AuditQuery>) -> ApiResult<Json<Vec<AuditRow>>> {
    auth.require(Section::Audit, Level::Read)?;
    Ok(Json(state.store.list_audit(q.limit.unwrap_or(100), q.before).await?))
}
