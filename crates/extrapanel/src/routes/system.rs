use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_rpc::{HostInfo, ServiceAction, ServiceStatus, ServiceUnit};
use xp_store::AuditEntry;

use crate::error::ApiResult;
use crate::metrics::Metrics;
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/info", get(info))
        .route("/metrics", get(metrics))
        .route("/agent/ping", post(ping_agent))
        .route("/panel-domain", get(super::panel_domain::get).put(super::panel_domain::set))
        .route("/services", get(services))
        .route("/services/{unit}/{action}", post(service_action))
        .route("/update", get(update_state))
        .route("/update/settings", axum::routing::put(update_settings))
        .route("/update/check", post(update_check))
        .route("/update/apply", post(update_apply))
        .route("/update/rollback", post(update_rollback))
}

/// Stack services the panel manages (the agent whitelists the same names).
const MANAGED: &[&str] = &[
    "nginx",
    "apache2",
    "caddy",
    "lshttpd",
    "php8.4-fpm",
    "php8.3-fpm",
    "php8.2-fpm",
    "php8.1-fpm",
    "mariadb",
    "mysql",
    "postgresql",
    "redis-server",
    "valkey",
    "docker",
    "fail2ban",
];

async fn services(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<ServiceStatus>>> {
    auth.require(Section::Dashboard, Level::Read)?;
    let calls = MANAGED.iter().map(|name| {
        let agent = state.agent.clone();
        async move {
            let unit = ServiceUnit::parse(name).ok()?;
            agent.service(unit, ServiceAction::Status).await.ok()
        }
    });
    let all = futures_util::future::join_all(calls).await;
    if all.iter().all(Option::is_none) {
        // nothing answered: the agent itself is the problem
        state.agent.ping().await?;
    }
    // units that are not installed report "inactive"/"unknown" and no unit file;
    // keep only those that are running, failed, enabled or otherwise known
    Ok(Json(
        all.into_iter()
            .flatten()
            .filter(|s| s.active || s.enabled || matches!(s.state.as_str(), "failed" | "activating" | "dry-run"))
            .collect(),
    ))
}

async fn service_action(
    State(state): State<AppState>,
    auth: Authed,
    Path((unit, action)): Path<(String, String)>,
) -> ApiResult<Json<ServiceStatus>> {
    auth.require(Section::Settings, Level::Manage)?;
    let unit = ServiceUnit::parse(&unit).map_err(Error::invalid)?;
    let action: ServiceAction = serde_json::from_value(serde_json::Value::String(action)).map_err(|_| Error::invalid("unknown action"))?;
    if action == ServiceAction::Status {
        return Err(Error::invalid("use GET /services for status").into());
    }
    let status = state.agent.service(unit.clone(), action).await?;
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: "service.control".into(),
            target_type: Some("service".into()),
            target_id: Some(unit.as_str().into()),
            detail: Some(serde_json::json!({ "action": action })),
            success: true,
            ..Default::default()
        })
        .await;
    Ok(Json(status))
}

#[derive(Serialize)]
struct AgentStatus {
    reachable: bool,
    error: Option<String>,
}

#[derive(Serialize)]
struct SystemInfo {
    panel_version: &'static str,
    agent: AgentStatus,
    /// Reported by the agent; absent while it is unreachable.
    host: Option<HostInfo>,
    metrics: Metrics,
}

async fn info(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<SystemInfo>> {
    auth.require(Section::Dashboard, Level::Read)?;
    let (host, agent) = match state.agent.host_info().await {
        Ok(host) => (Some(host), AgentStatus { reachable: true, error: None }),
        Err(e) => (None, AgentStatus { reachable: false, error: Some(e.detail()) }),
    };
    Ok(Json(SystemInfo { panel_version: xp_core::VERSION, agent, host, metrics: state.metrics.latest() }))
}

async fn metrics(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Metrics>> {
    auth.require(Section::Dashboard, Level::Read)?;
    Ok(Json(state.metrics.latest()))
}

#[derive(Serialize)]
struct Pong {
    protocol: u32,
    version: String,
}

async fn ping_agent(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Pong>> {
    auth.require(Section::Dashboard, Level::Read)?;
    let (protocol, version) = state.agent.ping().await?;
    Ok(Json(Pong { protocol, version }))
}

// ---- updates ----------------------------------------------------------------------------------------

#[derive(Serialize)]
struct UpdateState {
    current: &'static str,
    channel: String,
    base_url: String,
}

async fn update_prefs(state: &AppState) -> ApiResult<(String, String)> {
    let channel =
        state.store.setting(xp_store::setting_keys::UPDATE_CHANNEL).await?.filter(|c| !c.is_empty()).unwrap_or_else(|| "stable".into());
    let base_url = state
        .store
        .setting(xp_store::setting_keys::UPDATE_URL)
        .await?
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| xp_rpc::DEFAULT_UPDATE_URL.into());
    Ok((channel, base_url))
}

async fn update_state(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<UpdateState>> {
    auth.require(Section::Settings, Level::Read)?;
    let (channel, base_url) = update_prefs(&state).await?;
    Ok(Json(UpdateState { current: xp_core::VERSION, channel, base_url }))
}

#[derive(serde::Deserialize)]
struct UpdateSettings {
    channel: String,
    base_url: Option<String>,
}

async fn update_settings(
    State(state): State<AppState>,
    auth: Authed,
    Json(body): Json<UpdateSettings>,
) -> ApiResult<axum::http::StatusCode> {
    auth.require(Section::Settings, Level::Manage)?;
    let base_url = body.base_url.as_deref().map(str::trim).filter(|u| !u.is_empty()).unwrap_or(xp_rpc::DEFAULT_UPDATE_URL).to_string();
    // the same checks the agent applies, so a bad value is refused here and never stored
    xp_rpc::UpdateRequest::Check { channel: body.channel.clone(), base_url: base_url.clone() }.validate()?;
    state.store.set_setting(xp_store::setting_keys::UPDATE_CHANNEL, &body.channel).await?;
    state.store.set_setting(xp_store::setting_keys::UPDATE_URL, &base_url).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct CheckResult {
    current: String,
    latest: String,
    newer: bool,
}

async fn update_check(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<CheckResult>> {
    auth.require(Section::Settings, Level::Manage)?;
    let (channel, base_url) = update_prefs(&state).await?;
    match state.agent.slow(120).update(xp_rpc::UpdateRequest::Check { channel, base_url }).await? {
        xp_rpc::UpdateResponse::Check { current, latest, newer } => Ok(Json(CheckResult { current, latest, newer })),
        _ => Err(Error::Internal("unexpected agent response".into()).into()),
    }
}

#[derive(serde::Deserialize)]
struct ApplyBody {
    version: String,
}

async fn audit_update(state: &AppState, auth: &Authed, action: &str, detail: serde_json::Value) {
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: action.into(),
            target_type: Some("panel".into()),
            target_id: Some("update".into()),
            detail: Some(detail),
            success: true,
            ..Default::default()
        })
        .await;
}

/// Backs up the panel's database, then switches to the release. The page loses its connection for a
/// few seconds while the services restart.
async fn update_apply(State(state): State<AppState>, auth: Authed, Json(body): Json<ApplyBody>) -> ApiResult<Json<serde_json::Value>> {
    auth.require(Section::Settings, Level::Manage)?;
    let (channel, base_url) = update_prefs(&state).await?;
    xp_rpc::UpdateRequest::Apply { channel: channel.clone(), base_url: base_url.clone(), version: body.version.clone() }.validate()?;

    // a copy of the database to go back to if the new version's migrations do not suit the old one
    let dir = state.data_dir().join("backups");
    std::fs::create_dir_all(&dir).map_err(Error::from)?;
    let copy = dir.join(format!("panel-{}-before-{}.db", xp_core::now_ts(), body.version));
    state.store.backup_to(&copy).await?;
    let mut old: Vec<_> = std::fs::read_dir(&dir)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "db")).collect())
        .unwrap_or_default();
    old.sort();
    while old.len() > 5 {
        let _ = std::fs::remove_file(old.remove(0));
    }

    match state.agent.slow(1200).update(xp_rpc::UpdateRequest::Apply { channel, base_url, version: body.version.clone() }).await? {
        xp_rpc::UpdateResponse::Scheduled { from, to } => {
            audit_update(&state, &auth, "panel.update", serde_json::json!({ "from": from, "to": to })).await;
            Ok(Json(serde_json::json!({ "from": from, "to": to, "restarting": true })))
        }
        _ => Err(Error::Internal("unexpected agent response".into()).into()),
    }
}

async fn update_rollback(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<serde_json::Value>> {
    auth.require(Section::Settings, Level::Manage)?;
    match state.agent.update(xp_rpc::UpdateRequest::Rollback).await? {
        xp_rpc::UpdateResponse::RolledBack { to } => {
            audit_update(&state, &auth, "panel.rollback", serde_json::json!({ "to": to })).await;
            Ok(Json(serde_json::json!({ "to": to, "restarting": true })))
        }
        _ => Err(Error::Internal("unexpected agent response".into()).into()),
    }
}
