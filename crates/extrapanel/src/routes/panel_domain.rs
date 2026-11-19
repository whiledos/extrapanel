//! The panel's own domain: a managed reverse-proxy site in front of the panel, with a Let's Encrypt
//! certificate that the panel renews like the certificate of any other site.
//!
//! `PUT /system/panel-domain` creates the site and, once it exists, asks for the certificate. Both steps
//! are ordinary jobs, so they show up in the task list with their steps and can be rolled back.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use xp_auth::{Level, Section};
use xp_core::site::{Backend, Scheme, SslMode};
use xp_core::{Error, validate};
use xp_jobs::{JobState, SubmitJob};
use xp_store::{AuditEntry, setting_keys};

use crate::error::ApiResult;
use crate::session::Authed;
use crate::site_jobs;
use crate::sites::{self, CreateSite};
use crate::state::AppState;

#[derive(Serialize, Deserialize, Clone)]
struct Stored {
    domain: String,
    site_id: String,
}

#[derive(Serialize)]
pub struct PanelDomainView {
    domain: Option<String>,
    site_id: Option<String>,
    /// Status of the proxy site (`creating`, `active`, `error`...); `None` when no domain is set.
    status: Option<String>,
    /// HTTPS mode of the proxy site (`none` until the certificate is issued).
    https: Option<String>,
    /// Certificate details (expiry...) once there is one.
    cert: Option<serde_json::Value>,
    url: Option<String>,
}

async fn stored(state: &AppState) -> ApiResult<Option<Stored>> {
    Ok(state.store.setting(setting_keys::PANEL_DOMAIN).await?.and_then(|s| serde_json::from_str(&s).ok()))
}

pub async fn get(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<PanelDomainView>> {
    auth.require(Section::Settings, Level::Read)?;
    let empty = PanelDomainView { domain: None, site_id: None, status: None, https: None, cert: None, url: None };
    let Some(s) = stored(&state).await? else { return Ok(Json(empty)) };
    // the site may have been deleted in the meantime: then there is no panel domain any more
    let Some(record) = state.store.site(&s.site_id).await? else { return Ok(Json(empty)) };
    let mode = match record.site.ssl.mode {
        SslMode::None => "none",
        SslMode::LetsEncrypt => "lets_encrypt",
        SslMode::Custom => "custom",
        SslMode::Cloudflare => "cloudflare",
        SslMode::SelfSigned => "self_signed",
    };
    let cert = state.store.site_cert(&s.site_id).await?.map(|c| serde_json::from_str(&c.info).unwrap_or_default());
    let scheme = if record.site.ssl.enabled() { "https" } else { "http" };
    Ok(Json(PanelDomainView {
        url: Some(format!("{scheme}://{}/", s.domain)),
        domain: Some(s.domain),
        site_id: Some(s.site_id),
        status: Some(record.status),
        https: Some(mode.into()),
        cert,
    }))
}

#[derive(Deserialize)]
pub struct SetBody {
    domain: String,
    /// Contact address for Let's Encrypt; the signed-in user's email when absent.
    email: Option<String>,
}

#[derive(Serialize)]
pub struct Started {
    site_id: String,
    job_id: String,
}

pub async fn set(State(state): State<AppState>, auth: Authed, Json(body): Json<SetBody>) -> ApiResult<(StatusCode, Json<Started>)> {
    auth.require(Section::Settings, Level::Manage)?;
    auth.require(Section::Sites, Level::Write)?;
    auth.require(Section::Ssl, Level::Write)?;

    let domain = validate::domain(&body.domain, false)?;
    if domain.parse::<std::net::IpAddr>().is_ok() {
        return Err(Error::invalid("use a domain name; a certificate cannot be issued for an IP address").into());
    }
    if let Some(cur) = stored(&state).await? {
        if state.store.site(&cur.site_id).await?.is_some() {
            return Err(
                Error::Conflict(format!("the panel already has the domain {}; remove that site first to change it", cur.domain)).into()
            );
        }
    }
    let email = body
        .email
        .clone()
        .filter(|e| !e.trim().is_empty())
        .or_else(|| auth.0.user.email.clone())
        .ok_or_else(|| Error::invalid("a contact email is required for Let's Encrypt"))?;

    let driver = state.driver().await;
    let req = CreateSite {
        domain: domain.clone(),
        aliases: Vec::new(),
        www: Default::default(),
        template: "reverse-proxy".into(),
        values: BTreeMap::from([
            ("upstream_host".to_string(), "127.0.0.1".to_string()),
            ("upstream_port".to_string(), state.config.listen.port().to_string()),
        ]),
        owner: None,
    };
    let mut plan = sites::plan_create(&state.store, &state.templates, req, true).await?;
    // a panel that serves HTTPS itself is reached over HTTPS (its own certificate is not verified, it is loopback)
    if state.config.tls {
        if let Backend::Proxy { scheme, .. } = &mut plan.site.backend {
            *scheme = Scheme::Https;
        }
    }
    let site_id = plan.site.id.clone();
    let params = serde_json::json!({
        "driver": driver, "site": plan.site, "template": plan.template, "values": plan.values, "port": plan.app_port,
    });
    let job_id = state
        .jobs
        .submit(SubmitJob {
            kind: site_jobs::CREATE.into(),
            title: format!("Create the panel site {domain}"),
            params,
            resource: Some(format!("site:{site_id}")),
            created_by: Some(auth.0.user.id.clone()),
        })
        .await?;
    state
        .store
        .set_setting(setting_keys::PANEL_DOMAIN, &serde_json::to_string(&Stored { domain: domain.clone(), site_id: site_id.clone() })?)
        .await?;
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: "panel.domain".into(),
            target_type: Some("site".into()),
            target_id: Some(site_id.clone()),
            detail: Some(serde_json::json!({ "domain": domain, "job": job_id })),
            success: true,
            ..Default::default()
        })
        .await;

    // step two runs when the site exists; a failed first step leaves nothing to certify
    let (st, user, job, sid, name) = (state.clone(), auth.0.user.id.clone(), job_id.clone(), site_id.clone(), domain);
    tokio::spawn(async move {
        let Ok(done) = st.jobs.wait(&job, Duration::from_secs(300)).await else { return };
        if done.state != JobState::Succeeded {
            return;
        }
        let Ok(Some(record)) = st.store.site(&sid).await else { return };
        let mut site = record.site.clone();
        site.ssl.mode = SslMode::LetsEncrypt;
        if site.validate().is_err() {
            return;
        }
        let params = serde_json::json!({
            "driver": record.driver, "site": site, "previous": record.site, "domains": [name.clone()], "email": email.trim(),
            "staging": false, "sealed_dns_token": serde_json::Value::Null,
        });
        let _ = st
            .jobs
            .submit(SubmitJob {
                kind: site_jobs::CERT_ISSUE.into(),
                title: format!("Issue a certificate for {name}"),
                params,
                resource: Some(format!("site:{sid}")),
                created_by: Some(user),
            })
            .await;
    });
    Ok((StatusCode::ACCEPTED, Json(Started { site_id, job_id })))
}
