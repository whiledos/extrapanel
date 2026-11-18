use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{LoginOutcome, LoginRequest, Role, UserMode};
use xp_core::Error;
use xp_store::{User, setting_keys};

use crate::error::{ApiError, ApiResult};
use crate::session::{Authed, ClientAddr, clear_cookie, session_cookie, user_agent};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/login", post(login)).route("/logout", post(logout)).route("/me", get(me)).route("/locale", put(set_locale))
}

#[derive(Serialize)]
pub struct UserDto {
    pub id: String,
    pub username: String,
    pub email: Option<String>,
    pub role: String,
    pub locale: String,
    pub totp_enabled: bool,
    pub created_at: i64,
}

#[derive(Serialize)]
pub struct MeDto {
    pub user: UserDto,
    pub user_mode: String,
    pub sections: BTreeMap<String, String>,
}

impl From<&User> for UserDto {
    fn from(u: &User) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            email: u.email.clone(),
            role: u.role.clone(),
            locale: u.locale.clone(),
            totp_enabled: u.totp_enabled,
            created_at: u.created_at,
        }
    }
}

pub async fn me_dto(state: &AppState, user: &User, role: Role) -> ApiResult<MeDto> {
    let mode = state.store.setting(setting_keys::USER_MODE).await?.unwrap_or_else(|| UserMode::Simple.as_str().to_string());
    Ok(MeDto { user: user.into(), user_mode: mode, sections: super::sections_for(role) })
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
    totp: Option<String>,
}

async fn login(State(state): State<AppState>, addr: ClientAddr, headers: HeaderMap, Json(body): Json<LoginBody>) -> ApiResult<Response> {
    let ip = addr.ip();
    let outcome = state
        .auth
        .login(LoginRequest {
            username: body.username.trim(),
            password: &body.password,
            totp: body.totp.as_deref(),
            ip: ip.as_deref(),
            user_agent: user_agent(&headers).as_deref(),
        })
        .await?;
    match outcome {
        LoginOutcome::TotpRequired => Err(ApiError::new(StatusCode::UNAUTHORIZED, "totp_required", "a verification code is required")),
        LoginOutcome::Success { token, user } => {
            let role = Role::parse(&user.role)?;
            let dto = me_dto(&state, &user, role).await?;
            Ok(([(header::SET_COOKIE, session_cookie(&token, state.secure_cookies(&headers)))], Json(dto)).into_response())
        }
    }
}

async fn logout(State(state): State<AppState>, addr: ClientAddr, headers: HeaderMap, auth: Authed) -> ApiResult<Response> {
    state.auth.logout(&auth.0, addr.ip().as_deref()).await?;
    Ok(([(header::SET_COOKIE, clear_cookie(state.secure_cookies(&headers)))], StatusCode::NO_CONTENT).into_response())
}

async fn me(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<MeDto>> {
    Ok(Json(me_dto(&state, &auth.0.user, auth.0.role).await?))
}

#[derive(Deserialize)]
struct LocaleBody {
    locale: String,
}

async fn set_locale(State(state): State<AppState>, auth: Authed, Json(body): Json<LocaleBody>) -> ApiResult<StatusCode> {
    if !super::setup::LANGUAGES.contains(&body.locale.as_str()) {
        return Err(Error::invalid("unsupported language").into());
    }
    state.store.set_user_locale(&auth.0.user.id, &body.locale).await?;
    Ok(StatusCode::NO_CONTENT)
}
