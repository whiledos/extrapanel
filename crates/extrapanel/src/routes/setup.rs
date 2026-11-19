//! First-run wizard API. Every endpoint is only available while no user
//! exists, and the mutating ones need the one-time setup token (printed by the
//! installer / `xp setup-token`).

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{Role, UserMode, password, token, totp};
use xp_core::{Error, now_ts};
use xp_store::{AuditEntry, NewUser, setting_keys};

use crate::error::ApiResult;
use crate::session::{ClientAddr, session_cookie, user_agent};
use crate::state::AppState;

pub const LANGUAGES: [&str; 3] = ["en", "ru", "uk"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/status", get(status))
        .route("/verify", post(verify))
        .route("/totp", post(begin_totp))
        .route("/totp/check", post(check_totp))
        .route("/complete", post(complete))
}

#[derive(Serialize)]
struct Status {
    setup_required: bool,
}

async fn status(State(state): State<AppState>) -> ApiResult<Json<Status>> {
    Ok(Json(Status { setup_required: state.store.user_count().await? == 0 }))
}

/// 404 once the panel has an administrator: the wizard simply does not exist anymore.
async fn ensure_setup_open(state: &AppState) -> ApiResult<()> {
    if state.store.user_count().await? > 0 {
        return Err(Error::not_found("setup is already completed").into());
    }
    Ok(())
}

/// Checks the setup token without consuming it.
async fn check_token(state: &AppState, raw: &str) -> ApiResult<String> {
    ensure_setup_open(state).await?;
    let hash = token::hash_token(raw.trim());
    if !state.store.setup_token_valid(&hash).await? {
        return Err(Error::Unauthorized.into());
    }
    Ok(hash)
}

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

async fn verify(State(state): State<AppState>, Json(body): Json<TokenBody>) -> ApiResult<StatusCode> {
    check_token(&state, &body.token).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TotpBeginBody {
    token: String,
    username: String,
}

#[derive(Serialize)]
struct TotpBeginResponse {
    secret: String,
    otpauth_url: String,
    qr_svg: String,
    /// Send this back with the first code in `/complete`.
    sealed: String,
}

async fn begin_totp(State(state): State<AppState>, Json(body): Json<TotpBeginBody>) -> ApiResult<Json<TotpBeginResponse>> {
    check_token(&state, &body.token).await?;
    valid_username(&body.username)?;
    let e = totp::begin(state.auth.key(), &body.username)?;
    Ok(Json(TotpBeginResponse { secret: e.secret_base32, otpauth_url: e.otpauth_url, qr_svg: e.qr_svg, sealed: e.sealed }))
}

#[derive(Deserialize)]
struct TotpCheckBody {
    token: String,
    sealed: String,
    code: String,
}

/// Lets the wizard confirm the code before the final step; changes nothing.
async fn check_totp(State(state): State<AppState>, Json(body): Json<TotpCheckBody>) -> ApiResult<StatusCode> {
    check_token(&state, &body.token).await?;
    totp::confirm(state.auth.key(), &body.sealed, &body.code)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TotpProof {
    sealed: String,
    code: String,
}

#[derive(Deserialize)]
struct CompleteBody {
    token: String,
    language: String,
    username: String,
    email: Option<String>,
    password: String,
    mode: String,
    totp: Option<TotpProof>,
}

async fn complete(
    State(state): State<AppState>,
    addr: ClientAddr,
    headers: HeaderMap,
    Json(body): Json<CompleteBody>,
) -> ApiResult<Response> {
    // Cheap checks first; password hashing is deliberately expensive.
    let token_hash = check_token(&state, &body.token).await?;
    if !LANGUAGES.contains(&body.language.as_str()) {
        return Err(Error::invalid("unsupported language").into());
    }
    let username = body.username.trim().to_string();
    valid_username(&username)?;
    let email = body.email.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(str::to_string);
    if let Some(email) = &email {
        valid_email(email)?;
    }
    password::validate_new(&body.password, &username)?;
    let mode = UserMode::parse(&body.mode)?;

    let totp_secret = match &body.totp {
        Some(proof) => Some(totp::confirm(state.auth.key(), &proof.sealed, &proof.code)?),
        None => None,
    };
    let password_hash = password::hash_async(body.password).await?;

    let admin =
        NewUser { username, email, password_hash, role: Role::Owner.as_str().to_string(), locale: body.language.clone(), totp_secret };
    let now = now_ts().to_string();
    let user = state
        .store
        .complete_setup(
            &token_hash,
            admin,
            &[(setting_keys::LOCALE, &body.language), (setting_keys::USER_MODE, mode.as_str()), (setting_keys::SETUP_COMPLETED_AT, &now)],
        )
        .await?;

    let ip = addr.ip();
    let session = state.auth.start_session(&user, ip.as_deref(), user_agent(&headers).as_deref()).await?;
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(user.id.clone()),
            actor_name: user.username.clone(),
            action: "setup.complete".into(),
            detail: Some(serde_json::json!({ "mode": mode.as_str(), "language": body.language, "totp": user.totp_enabled })),
            ip,
            success: true,
            ..Default::default()
        })
        .await;

    let dto = super::auth::me_dto(&state, &user, Role::Owner).await?;
    Ok((StatusCode::CREATED, [(header::SET_COOKIE, session_cookie(&session, state.secure_cookies(&headers)))], Json(dto)).into_response())
}

pub(super) fn valid_username(name: &str) -> Result<(), Error> {
    let ok = (3..=32).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric());
    if ok { Ok(()) } else { Err(Error::invalid("username must be 3-32 characters: letters, digits, '.', '_' or '-'")) }
}

pub(super) fn valid_email(email: &str) -> Result<(), Error> {
    let ok = email.len() <= 254
        && !email.contains(char::is_whitespace)
        && email.split_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.'));
    if ok { Ok(()) } else { Err(Error::invalid("that does not look like an email address")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn username_and_email_rules() {
        assert!(valid_username("admin").is_ok());
        assert!(valid_username("a.b-c_d").is_ok());
        for bad in ["ab", "-admin", "ad min", "a;b", "Ð°Ð´Ð¼Ð¸Ð½", &"x".repeat(33)] {
            assert!(valid_username(bad).is_err(), "{bad:?}");
        }
        assert!(valid_email("a@b.co").is_ok());
        for bad in ["a", "@b.co", "a@b", "a b@c.co"] {
            assert!(valid_email(bad).is_err(), "{bad:?}");
        }
    }
}
