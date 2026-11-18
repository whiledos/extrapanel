//! White-label: the product name and accent colour. Readable without signing in, because the sign-in
//! page wears them too.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_store::{AuditEntry, setting_keys};

use crate::error::ApiResult;
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/branding", get(read).put(write))
}

pub const DEFAULT_NAME: &str = "ExtraPanel";

#[derive(Serialize)]
struct Branding {
    name: String,
    /// `#rrggbb`, or none for the built-in colour.
    accent: Option<String>,
}

async fn read(State(state): State<AppState>) -> ApiResult<Json<Branding>> {
    let name = state.store.setting(setting_keys::BRAND_NAME).await?.filter(|n| !n.is_empty()).unwrap_or_else(|| DEFAULT_NAME.into());
    let accent = state.store.setting(setting_keys::BRAND_ACCENT).await?.filter(|a| !a.is_empty());
    Ok(Json(Branding { name, accent }))
}

#[derive(Deserialize)]
struct Body {
    name: String,
    accent: Option<String>,
}

fn clean_name(raw: &str) -> Result<String, Error> {
    let name = raw.trim();
    if name.is_empty() {
        return Ok(DEFAULT_NAME.into());
    }
    if name.chars().count() > 40 || name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"')) {
        return Err(Error::invalid("the name is 1-40 characters of plain text"));
    }
    Ok(name.to_string())
}

fn clean_accent(raw: Option<&str>) -> Result<String, Error> {
    let a = raw.map(str::trim).unwrap_or_default();
    if a.is_empty() {
        return Ok(String::new());
    }
    let ok = a.len() == 7 && a.starts_with('#') && a[1..].bytes().all(|b| b.is_ascii_hexdigit());
    if ok { Ok(a.to_ascii_lowercase()) } else { Err(Error::invalid("the colour is written like #3b82f6")) }
}

async fn write(State(state): State<AppState>, auth: Authed, Json(body): Json<Body>) -> ApiResult<StatusCode> {
    auth.require(Section::Settings, Level::Manage)?;
    let name = clean_name(&body.name)?;
    let accent = clean_accent(body.accent.as_deref())?;
    state.store.set_setting(setting_keys::BRAND_NAME, &name).await?;
    state.store.set_setting(setting_keys::BRAND_ACCENT, &accent).await?;
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: "settings.branding".into(),
            target_type: Some("settings".into()),
            target_id: Some("branding".into()),
            detail: Some(serde_json::json!({ "name": name, "accent": accent })),
            success: true,
            ..Default::default()
        })
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_colours_are_checked() {
        assert_eq!(clean_name("  Acme Hosting ").unwrap(), "Acme Hosting");
        assert_eq!(clean_name("").unwrap(), DEFAULT_NAME);
        assert!(clean_name("<script>").is_err() && clean_name(&"x".repeat(41)).is_err() && clean_name("a\nb").is_err());
        assert_eq!(clean_accent(Some("#3B82F6")).unwrap(), "#3b82f6");
        assert_eq!(clean_accent(None).unwrap(), "");
        for bad in ["3b82f6", "#3b82f", "#3b82fg", "red", "#3b82f6; x"] {
            assert!(clean_accent(Some(bad)).is_err(), "{bad}");
        }
    }
}
