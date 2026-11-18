//! Offsite backups (restic) under the Backups section.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_jobs::SubmitJob;
use xp_rpc::{ResticAccess, ResticRepo, ResticRequest, ResticResponse, ResticSnapshot};
use xp_store::AuditEntry;

use crate::error::ApiResult;
use crate::offsite::{self, OffsiteConfig, Secrets};
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/backups/offsite", get(overview).put(configure).delete(forget))
        .route("/backups/offsite/snapshots", get(snapshots))
        .route("/backups/offsite/key", get(public_key))
        .route("/backups/offsite/run", post(run))
        .route("/backups/offsite/check", post(check))
        .route("/backups/offsite/restore", post(restore))
}

async fn audit(state: &AppState, auth: &Authed, action: &str, detail: serde_json::Value) {
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: action.into(),
            target_type: Some("backup".into()),
            target_id: Some("offsite".into()),
            detail: Some(detail),
            success: true,
            ..Default::default()
        })
        .await;
}

#[derive(Serialize)]
struct Overview {
    configured: bool,
    config: Option<OffsiteConfig>,
    /// The storage keys are saved (their values are never sent back).
    has_s3_keys: bool,
}

async fn overview(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Overview>> {
    auth.require(Section::Backups, Level::Read)?;
    let config = offsite::load_config(&state.store).await?;
    let has_s3_keys = match &config {
        Some(_) => offsite::stored_secrets(&state.store, state.auth.key()).await.is_some_and(|s| offsite::has_s3_keys(&s)),
        None => false,
    };
    Ok(Json(Overview { configured: config.is_some(), config, has_s3_keys }))
}

#[derive(Deserialize)]
struct ConfigBody {
    repo: ResticRepo,
    /// Left out when the stored one should stay.
    password: Option<String>,
    s3_key_id: Option<String>,
    s3_secret: Option<String>,
    #[serde(default = "seven")]
    keep_daily: u32,
    #[serde(default = "four")]
    keep_weekly: u32,
    #[serde(default = "six")]
    keep_monthly: u32,
    schedule_hour: Option<u8>,
}

fn seven() -> u32 {
    7
}
fn four() -> u32 {
    4
}
fn six() -> u32 {
    6
}

/// Saves the repository and creates it (an existing one is fine). Nothing is kept if the repository is unusable.
async fn configure(State(state): State<AppState>, auth: Authed, Json(body): Json<ConfigBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Backups, Level::Manage)?;
    let config = OffsiteConfig {
        repo: body.repo,
        keep_daily: body.keep_daily,
        keep_weekly: body.keep_weekly,
        keep_monthly: body.keep_monthly,
        schedule_hour: body.schedule_hour,
    };
    config.validate()?;
    let previous_config = offsite::load_config(&state.store).await?;
    let previous_secrets = offsite::stored_secrets(&state.store, state.auth.key()).await;
    let access = offsite::save(
        &state.store,
        state.auth.key(),
        &config,
        Secrets { password: body.password.unwrap_or_default(), s3_key_id: body.s3_key_id, s3_secret: body.s3_secret },
    )
    .await?;
    if let Err(e) = state.agent.slow(300).restic(ResticRequest::Init { access }).await {
        // put the previous settings back: a repository that cannot be opened must not replace a working one
        match (previous_config, previous_secrets) {
            (Some(cfg), Some(sec)) => {
                let _ = offsite::save(&state.store, state.auth.key(), &cfg, sec).await;
            }
            _ => {
                let _ = offsite::clear(&state.store).await;
            }
        }
        return Err(e.into());
    }
    audit(&state, &auth, "backup.offsite.configure", json!({ "repo": config.repo.url(), "schedule_hour": config.schedule_hour })).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops using the repository. Its contents are not touched.
async fn forget(State(state): State<AppState>, auth: Authed) -> ApiResult<StatusCode> {
    auth.require(Section::Backups, Level::Manage)?;
    offsite::clear(&state.store).await?;
    audit(&state, &auth, "backup.offsite.disconnect", json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn access(state: &AppState) -> ApiResult<ResticAccess> {
    Ok(offsite::load_access(&state.store, state.auth.key()).await?.0)
}

async fn snapshots(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<ResticSnapshot>>> {
    auth.require(Section::Backups, Level::Read)?;
    match state.agent.slow(300).restic(ResticRequest::Snapshots { access: access(&state).await? }).await? {
        ResticResponse::Snapshots { snapshots } => Ok(Json(snapshots)),
        _ => Err(Error::Internal("unexpected agent response".into()).into()),
    }
}

#[derive(Serialize)]
struct KeyView {
    public_key: String,
}

/// The key to authorise on an SFTP backup server.
async fn public_key(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<KeyView>> {
    auth.require(Section::Backups, Level::Manage)?;
    match state.agent.restic(ResticRequest::PublicKey).await? {
        ResticResponse::Key { public_key } => Ok(Json(KeyView { public_key })),
        _ => Err(Error::Internal("unexpected agent response".into()).into()),
    }
}

#[derive(Serialize)]
struct Accepted {
    job_id: String,
}

async fn submit(
    state: &AppState,
    auth: &Authed,
    kind: &str,
    title: &str,
    params: serde_json::Value,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    offsite::load_config(&state.store).await?.ok_or_else(|| Error::Conflict("offsite backups are not set up".into()))?;
    let job_id = state
        .jobs
        .submit(SubmitJob {
            kind: kind.into(),
            title: title.into(),
            params,
            resource: Some("offsite".into()),
            created_by: Some(auth.0.user.id.clone()),
        })
        .await?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { job_id })))
}

async fn run(State(state): State<AppState>, auth: Authed) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Backups, Level::Write)?;
    audit(&state, &auth, "backup.offsite.run", json!({})).await;
    submit(&state, &auth, offsite::BACKUP, "Offsite backup", json!({})).await
}

async fn check(State(state): State<AppState>, auth: Authed) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Backups, Level::Manage)?;
    submit(&state, &auth, offsite::CHECK, "Check the offsite repository", json!({})).await
}

#[derive(Deserialize)]
struct RestoreBody {
    snapshot: String,
    site_id: String,
}

async fn restore(State(state): State<AppState>, auth: Authed, Json(body): Json<RestoreBody>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Backups, Level::Manage)?;
    let site = state.store.site(&body.site_id).await?.ok_or_else(|| Error::not_found("site"))?;
    let id_ok =
        body.snapshot == "latest" || ((8..=64).contains(&body.snapshot.len()) && body.snapshot.bytes().all(|b| b.is_ascii_hexdigit()));
    if !id_ok {
        return Err(Error::invalid("not a snapshot id").into());
    }
    audit(&state, &auth, "backup.offsite.restore", json!({ "snapshot": body.snapshot, "site": site.site.domains.primary })).await;
    let title = format!("Restore {} from snapshot {}", site.site.domains.primary, body.snapshot);
    submit(&state, &auth, offsite::RESTORE, &title, json!({ "snapshot": body.snapshot, "owner": site.site.owner })).await
}
