//! HTTP API, mounted at `/api/v1`.

mod ai;
mod audit;
mod auth;
mod branding;
mod dns;
mod host;
mod jobs;
mod mcp;
mod offsite;
mod panel_domain;
mod setup;
mod sites;
mod system;
mod users;
mod ws;

use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{Level, Section};
use xp_core::webserver::{Capability, WebServerKind, capabilities};
use xp_rpc::{Component, StackRequest, StackResponse};

use crate::error::ApiResult;
use crate::session::Authed;
use crate::state::AppState;

pub fn api() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/webservers", get(webservers))
        .route("/webservers/default", put(set_default_webserver))
        .route("/audit", get(audit::list))
        .route("/ws", get(ws::handler))
        .route("/templates", get(sites::templates))
        .nest("/sites", sites::router())
        .merge(users::router())
        .merge(host::router())
        .merge(dns::router())
        .merge(offsite::router())
        .merge(mcp::router())
        .merge(branding::router())
        .merge(ai::router())
        .nest("/setup", setup::router())
        .nest("/auth", auth::router())
        .nest("/system", system::router())
        .nest("/jobs", jobs::router())
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
    setup_required: bool,
}

async fn health(axum::extract::State(state): axum::extract::State<AppState>) -> ApiResult<Json<Health>> {
    Ok(Json(Health { status: "ok", version: xp_core::VERSION, setup_required: state.store.user_count().await? == 0 }))
}

#[derive(Serialize)]
struct WebServerInfo {
    kind: WebServerKind,
    /// A driver exists in this build.
    available: bool,
    /// The software is on the host and set up for the panel.
    installed: bool,
    /// New sites are created on this one.
    default: bool,
    capabilities: Vec<Capability>,
}

/// The stack component that provides `kind`.
fn component_of(kind: WebServerKind) -> Component {
    match kind {
        WebServerKind::Nginx => Component::Nginx,
        WebServerKind::Apache => Component::Apache,
        WebServerKind::Caddy => Component::Caddy,
        WebServerKind::OpenLiteSpeed => Component::OpenLiteSpeed,
        WebServerKind::NginxApache => Component::NginxApache,
    }
}

/// Which web servers are installed. An unreachable agent means "none that we know of".
async fn installed_servers(state: &AppState) -> BTreeMap<WebServerKind, bool> {
    let components: Vec<Component> = WebServerKind::ALL.into_iter().map(component_of).collect();
    let status = state.agent.stack(StackRequest::Status { components }).await;
    WebServerKind::ALL
        .into_iter()
        .enumerate()
        .map(|(i, kind)| {
            let installed = match &status {
                Ok(StackResponse::Status { components }) => components.get(i).is_some_and(|c| c.installed),
                _ => false,
            };
            (kind, installed)
        })
        .collect()
}

/// Web servers, whether they are installed, and what each supports (the UI hides unsupported site features).
async fn webservers(State(state): State<AppState>, _: Authed) -> Json<Vec<WebServerInfo>> {
    let installed = installed_servers(&state).await;
    let default = state.driver().await;
    Json(
        WebServerKind::ALL
            .into_iter()
            .map(|kind| WebServerInfo {
                kind,
                available: true,
                installed: installed.get(&kind).copied().unwrap_or(false),
                default: kind == default,
                capabilities: capabilities(kind).into_iter().collect(),
            })
            .collect(),
    )
}

#[derive(Deserialize)]
struct DefaultServer {
    kind: WebServerKind,
}

/// Chooses the web server new sites are created on. Existing sites keep theirs.
async fn set_default_webserver(State(state): State<AppState>, auth: Authed, Json(body): Json<DefaultServer>) -> ApiResult<StatusCode> {
    auth.require(Section::Settings, Level::Manage)?;
    if !installed_servers(&state).await.get(&body.kind).copied().unwrap_or(false) {
        return Err(xp_core::Error::Conflict(format!(
            "{} is not installed; install it under Settings → Software first",
            body.kind.as_str()
        ))
        .into());
    }
    state.store.set_setting(xp_store::setting_keys::WEBSERVER, body.kind.as_str()).await?;
    let _ = state
        .store
        .append_audit(&xp_store::AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: "webserver.default".into(),
            target_type: Some("webserver".into()),
            target_id: Some(body.kind.as_str().into()),
            success: true,
            ..Default::default()
        })
        .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `{"sites": "manage", ...}` for the UI to show or hide sections.
pub(crate) fn sections_for(role: xp_auth::Role) -> BTreeMap<String, String> {
    fn key<T: Serialize>(v: &T) -> String {
        serde_json::to_value(v).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
    }
    xp_auth::Section::ALL.into_iter().filter_map(|s| role.level(s).map(|l| (key(&s), key(&l)))).collect()
}
