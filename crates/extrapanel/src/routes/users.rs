//! Accounts, roles, API tokens and the simple/full user mode.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{Level, Role, Section, UserMode, password};
use xp_core::{Error, now_ts};
use xp_store::{ApiToken, AuditEntry, NewUser, User, setting_keys};

use crate::error::ApiResult;
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/users", get(list).post(create))
        .route("/users/{id}", patch(update).delete(remove))
        .route("/tokens", get(tokens).post(create_token))
        .route("/tokens/{id}", axum::routing::delete(revoke_token))
        .route("/settings/user-mode", put(set_mode))
}

#[derive(Serialize)]
struct UserRow {
    id: String,
    username: String,
    email: Option<String>,
    role: String,
    totp_enabled: bool,
    disabled: bool,
    created_at: i64,
    last_login_at: Option<i64>,
}

impl From<&User> for UserRow {
    fn from(u: &User) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            email: u.email.clone(),
            role: u.role.clone(),
            totp_enabled: u.totp_enabled,
            disabled: u.disabled,
            created_at: u.created_at,
            last_login_at: u.last_login_at,
        }
    }
}

async fn audit(state: &AppState, auth: &Authed, action: &str, target: &str, detail: serde_json::Value) {
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: action.into(),
            target_type: Some("user".into()),
            target_id: Some(target.into()),
            detail: Some(detail),
            success: true,
            ..Default::default()
        })
        .await;
}

async fn mode(state: &AppState) -> ApiResult<UserMode> {
    Ok(match state.store.setting(setting_keys::USER_MODE).await? {
        Some(m) => UserMode::parse(&m)?,
        None => UserMode::Simple,
    })
}

async fn list(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<UserRow>>> {
    auth.require(Section::Users, Level::Read)?;
    Ok(Json(state.store.list_users().await?.iter().map(UserRow::from).collect()))
}

#[derive(Deserialize)]
struct CreateBody {
    username: String,
    email: Option<String>,
    password: String,
    role: String,
}

async fn create(State(state): State<AppState>, auth: Authed, Json(b): Json<CreateBody>) -> ApiResult<(StatusCode, Json<UserRow>)> {
    auth.require(Section::Users, Level::Write)?;
    let role = Role::parse(&b.role)?;
    if !auth.0.role.can_assign(role) {
        return Err(Error::Forbidden(format!("your role cannot create {} accounts", role.as_str())).into());
    }
    if !mode(&state).await?.assignable_roles().contains(&role) {
        return Err(Error::invalid("this role is not available in simple mode; switch to full mode first").into());
    }
    let username = b.username.trim().to_string();
    super::setup::valid_username(&username)?;
    password::validate_new(&b.password, &username)?;
    let email = b.email.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(str::to_string);
    if let Some(e) = &email {
        super::setup::valid_email(e)?;
    }
    let locale = state.store.setting(setting_keys::LOCALE).await?.unwrap_or_else(|| "en".into());
    let user = state
        .store
        .create_user(NewUser {
            username,
            email,
            password_hash: password::hash_async(b.password).await?,
            role: role.as_str().into(),
            locale,
            totp_secret: None,
        })
        .await?;
    audit(&state, &auth, "user.create", &user.id, serde_json::json!({ "username": user.username, "role": user.role })).await;
    Ok((StatusCode::CREATED, Json(UserRow::from(&user))))
}

#[derive(Deserialize)]
struct UpdateBody {
    role: Option<String>,
    disabled: Option<bool>,
    password: Option<String>,
}

/// Shared rules for changing or removing someone else's account.
async fn guard_target(state: &AppState, auth: &Authed, target: &User, will_lose_owner: bool) -> ApiResult<()> {
    if target.id == auth.0.user.id {
        return Err(Error::Forbidden("you cannot change your own role, status or account here".into()).into());
    }
    let target_role = Role::parse(&target.role)?;
    if !auth.0.role.can_assign(target_role) {
        return Err(Error::Forbidden("your role cannot manage this account".into()).into());
    }
    if will_lose_owner && target_role == Role::Owner && !target.disabled && state.store.active_owner_count().await? <= 1 {
        return Err(Error::Conflict("the panel needs at least one active owner".into()).into());
    }
    Ok(())
}

async fn update(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<UpdateBody>,
) -> ApiResult<Json<UserRow>> {
    auth.require(Section::Users, Level::Write)?;
    let target = state.store.user_by_id(&id).await?.ok_or_else(|| Error::not_found("user"))?;
    let new_role = b.role.as_deref().map(Role::parse).transpose()?;
    let demotes = new_role.is_some_and(|r| r != Role::Owner) || b.disabled == Some(true);
    guard_target(&state, &auth, &target, demotes).await?;

    if let Some(role) = new_role {
        if !auth.0.role.can_assign(role) {
            return Err(Error::Forbidden(format!("your role cannot grant {}", role.as_str())).into());
        }
        if !mode(&state).await?.assignable_roles().contains(&role) {
            return Err(Error::invalid("this role is not available in simple mode; switch to full mode first").into());
        }
        state.store.set_user_role(&id, role.as_str()).await?;
    }
    let mut revoke_sessions = new_role.is_some();
    if let Some(d) = b.disabled {
        state.store.set_user_disabled(&id, d).await?;
        revoke_sessions |= d;
    }
    if let Some(pw) = b.password {
        password::validate_new(&pw, &target.username)?;
        state.store.set_password_hash(&id, &password::hash_async(pw).await?).await?;
        revoke_sessions = true;
    }
    if revoke_sessions {
        state.store.delete_user_sessions(&id).await?;
    }
    audit(&state, &auth, "user.update", &id, serde_json::json!({ "role": b.role, "disabled": b.disabled, "password_reset": revoke_sessions && new_role.is_none() && b.disabled.is_none() })).await;
    let user = state.store.user_by_id(&id).await?.ok_or_else(|| Error::not_found("user"))?;
    Ok(Json(UserRow::from(&user)))
}

async fn remove(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    auth.require(Section::Users, Level::Manage)?;
    let target = state.store.user_by_id(&id).await?.ok_or_else(|| Error::not_found("user"))?;
    guard_target(&state, &auth, &target, true).await?;
    state.store.delete_user(&id).await?;
    audit(&state, &auth, "user.delete", &id, serde_json::json!({ "username": target.username })).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- API tokens (own tokens only) ------------------------------------------

async fn tokens(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<ApiToken>>> {
    Ok(Json(state.store.list_api_tokens(&auth.0.user.id).await?))
}

#[derive(Deserialize)]
struct TokenBody {
    name: String,
    /// `read`, `write` or `manage`; never above the owner's role.
    scope: String,
    /// Lifetime in days; omit for a token that does not expire.
    expires_in_days: Option<i64>,
}

#[derive(Serialize)]
struct CreatedToken {
    #[serde(flatten)]
    token: ApiToken,
    /// Shown once. Only its hash is stored.
    secret: String,
}

async fn create_token(
    State(state): State<AppState>,
    auth: Authed,
    Json(b): Json<TokenBody>,
) -> ApiResult<(StatusCode, Json<CreatedToken>)> {
    if auth.0.is_token() {
        return Err(Error::Forbidden("API tokens cannot create other tokens; sign in with a browser session".into()).into());
    }
    let name = b.name.trim();
    if name.is_empty() || name.len() > 60 || name.chars().any(char::is_control) {
        return Err(Error::invalid("token name must be 1..=60 printable characters").into());
    }
    let scope = Level::parse(&b.scope)?;
    // a token can never do more than its owner's role allows
    if !Section::ALL.iter().any(|s| auth.0.role.can(*s, scope)) {
        return Err(Error::Forbidden("your role does not allow tokens with that scope".into()).into());
    }
    let expires = match b.expires_in_days {
        Some(d) if !(1..=3650).contains(&d) => return Err(Error::invalid("expires_in_days must be 1..=3650").into()),
        Some(d) => Some(now_ts() + d * 86_400),
        None => None,
    };
    let (token, secret) = state.auth.create_api_token(&auth.0.user, name, scope, expires).await?;
    audit(&state, &auth, "token.create", &token.id, serde_json::json!({ "name": name, "scope": b.scope })).await;
    Ok((StatusCode::CREATED, Json(CreatedToken { token, secret })))
}

async fn revoke_token(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    if !state.store.delete_api_token(&id, &auth.0.user.id).await? {
        return Err(Error::not_found("token").into());
    }
    audit(&state, &auth, "token.revoke", &id, serde_json::json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- mode ---------------------------------------------------------------------

#[derive(Deserialize)]
struct ModeBody {
    mode: String,
}

/// Switching only changes which roles can be handed out and which UI parts are
/// shown; existing accounts and their data are untouched.
async fn set_mode(State(state): State<AppState>, auth: Authed, Json(b): Json<ModeBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Settings, Level::Manage)?;
    let m = UserMode::parse(&b.mode)?;
    state.store.set_setting(setting_keys::USER_MODE, m.as_str()).await?;
    audit(&state, &auth, "settings.user_mode", "user_mode", serde_json::json!({ "mode": m.as_str() })).await;
    Ok(StatusCode::NO_CONTENT)
}
