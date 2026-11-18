//! Request authentication: session cookie extractor, permission checks,
//! CSRF guard and small request helpers.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use xp_auth::service::{AuthContext, IDLE_TIMEOUT_SECS};
use xp_auth::{Level, Section};
use xp_core::Error;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub const COOKIE_NAME: &str = "xp_session";
/// Every state-changing request must carry this header. Browsers do not let
/// other sites attach custom headers without a CORS preflight (which the panel
/// never grants), so together with `SameSite=Strict` this blocks CSRF.
pub const CSRF_HEADER: &str = "x-xp-csrf";

/// The logged-in user. Using it as a handler argument makes the route
/// require authentication.
pub struct Authed(pub AuthContext);

impl Authed {
    pub fn require(&self, section: Section, level: Level) -> ApiResult<()> {
        if self.0.can(section, level) { Ok(()) } else { Err(Error::Forbidden(format!("not allowed to access {section:?}")).into()) }
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        if let Some(token) = bearer(&parts.headers) {
            let ctx = state.auth.authenticate_token(token).await?.ok_or(Error::Unauthorized)?;
            return Ok(Authed(ctx));
        }
        let token = cookie_value(&parts.headers, COOKIE_NAME).ok_or(Error::Unauthorized)?;
        let ctx = state.auth.authenticate(&token).await?.ok_or(Error::Unauthorized)?;
        Ok(Authed(ctx))
    }
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

pub fn session_cookie(token: &str, secure: bool) -> String {
    format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={IDLE_TIMEOUT_SECS}{}", if secure { "; Secure" } else { "" })
}

pub fn clear_cookie(secure: bool) -> String {
    format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}", if secure { "; Secure" } else { "" })
}

/// Peer address of the connection, when the server provides it (absent in
/// in-process tests). Proxy headers are deliberately not trusted.
pub struct ClientAddr(pub Option<SocketAddr>);

impl ClientAddr {
    pub fn ip(&self) -> Option<String> {
        self.0.map(|a| a.ip().to_string())
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientAddr {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(ClientAddr(parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0)))
    }
}

pub fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).map(str::to_string)
}

/// Rejects state-changing API requests that lack the CSRF header.
pub async fn csrf_guard(req: Request, next: Next) -> Response {
    // Token clients send no cookies, and a foreign page cannot add an
    // Authorization header without a CORS preflight, so CSRF does not apply.
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) || bearer(req.headers()).is_some();
    if !safe && !req.headers().contains_key(CSRF_HEADER) {
        return ApiError::new(StatusCode::FORBIDDEN, "csrf", "missing CSRF header").into_response();
    }
    next.run(req).await
}

/// WebSocket handshakes are GETs and carry cookies, so verify the page that
/// opened the socket belongs to this origin.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true; // not a browser
    };
    let origin_host = origin.split_once("://").map(|(_, rest)| rest).unwrap_or(origin);
    headers.get(header::HOST).and_then(|v| v.to_str().ok()).is_some_and(|host| host == origin_host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn parses_cookie_among_others() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; xp_session=tok123; b=2"));
        assert_eq!(cookie_value(&h, "xp_session").as_deref(), Some("tok123"));
        assert_eq!(cookie_value(&h, "missing"), None);
        assert_eq!(cookie_value(&h, "xp_sess"), None, "exact name match only");
    }

    #[test]
    fn cookie_flags() {
        let c = session_cookie("t", true);
        for flag in ["HttpOnly", "SameSite=Strict", "Secure", "Path=/"] {
            assert!(c.contains(flag), "{flag} missing in {c}");
        }
        assert!(!session_cookie("t", false).contains("Secure"));
        assert!(clear_cookie(false).contains("Max-Age=0"));
    }

    #[test]
    fn origin_check() {
        let mk = |origin: Option<&str>, host: &str| {
            let mut h = HeaderMap::new();
            if let Some(o) = origin {
                h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
            }
            h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
            h
        };
        assert!(same_origin(&mk(Some("https://panel.example.com:8443"), "panel.example.com:8443")));
        assert!(same_origin(&mk(None, "panel.example.com:8443")));
        assert!(!same_origin(&mk(Some("https://evil.example"), "panel.example.com:8443")));
    }
}
