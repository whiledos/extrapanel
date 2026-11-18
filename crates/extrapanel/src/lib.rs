//! ExtraPanel web panel: HTTP API, WebSocket, embedded UI.
//!
//! This process runs unprivileged. Everything that needs root goes through the
//! typed RPC to `extrapaneld`.

pub mod analytics;
pub mod assets;
pub mod cloudflare;
pub mod dns;
pub mod error;
pub mod kinds;
pub mod metrics;
pub mod monitor;
pub mod offsite;
pub mod ops_jobs;
pub mod routes;
pub mod session;
pub mod site_jobs;
pub mod sites;
pub mod state;
pub mod tls;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue};
use axum::middleware;
use tower_http::compression::CompressionLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

pub use state::AppState;

/// The complete application: `/api/v1/*` plus the embedded single-page UI.
pub fn router(state: AppState) -> Router {
    let header = |name: &'static str, value: &'static str| {
        SetResponseHeaderLayer::if_not_present(HeaderName::from_static(name), HeaderValue::from_static(value))
    };
    Router::new()
        .nest("/api/v1", routes::api().layer(middleware::from_fn(session::csrf_guard)))
        .fallback(assets::serve)
        .with_state(state)
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(header("x-content-type-options", "nosniff"))
        .layer(header("x-frame-options", "DENY"))
        .layer(header("referrer-policy", "same-origin"))
        .layer(header(
            "content-security-policy",
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ))
        .layer(header("cache-control", "no-store"))
        .layer(TraceLayer::new_for_http())
}
