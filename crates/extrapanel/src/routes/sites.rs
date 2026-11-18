use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_core::site::{Site, SslConfig, SslMode};
use xp_jobs::SubmitJob;
use xp_rpc::{ConfigFileInfo, WebServerRequest, WebServerResponse};
use xp_store::{AuditEntry, SiteRecord};
use xp_templates::{InputType, Manifest, Runtime};
use xp_webserver::pipeline::{AppliedFile, DriftReport, detect_drift};

use crate::cloudflare::Cloudflare;
use crate::error::ApiResult;
use crate::session::Authed;
use crate::site_jobs::{self, CertMaterial, SEAL_CONTEXT};
use crate::sites::{self, CreateSite, SiteSettings};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/bulk-https", post(bulk_https))
        .route("/{id}", get(detail).patch(update).delete(remove))
        .route("/{id}/ssl", post(set_ssl))
        .route("/{id}/webserver", post(move_webserver))
        .route("/{id}/config", get(config_versions))
        .route("/{id}/drift", get(drift))
}

// ---- templates ------------------------------------------------------------

#[derive(Serialize)]
pub struct TemplateView {
    id: String,
    name: String,
    category: String,
    description: String,
    runtime: &'static str,
    inputs: Vec<InputView>,
}

#[derive(Serialize)]
struct InputView {
    key: String,
    kind: InputType,
    label: String,
    default: Option<String>,
    options: Vec<String>,
}

fn template_view(m: &Manifest) -> TemplateView {
    TemplateView {
        id: m.id.clone(),
        name: m.name.clone(),
        category: m.category.clone(),
        description: m.description.clone(),
        runtime: match m.runtime {
            Runtime::Static { .. } => "static",
            Runtime::Php { .. } => "php",
            Runtime::Node { .. } => "node",
            Runtime::Python { .. } => "python",
            Runtime::Proxy => "proxy",
            Runtime::Redirect => "redirect",
        },
        inputs: m
            .inputs
            .iter()
            .filter(|i| !i.auto)
            .map(|i| InputView {
                key: i.key.clone(),
                kind: i.kind,
                label: i.label.clone().unwrap_or_else(|| i.key.clone()),
                default: i.default.clone(),
                options: i.options.clone(),
            })
            .collect(),
    }
}

pub async fn templates(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<TemplateView>>> {
    auth.require(Section::Sites, Level::Read)?;
    Ok(Json(state.templates.list().map(template_view).collect()))
}

// ---- views ----------------------------------------------------------------

#[derive(Serialize)]
struct SiteView {
    #[serde(flatten)]
    record: SiteRecord,
    cert: Option<CertView>,
}

#[derive(Serialize)]
struct CertView {
    mode: String,
    info: serde_json::Value,
    updated_at: i64,
}

async fn view(state: &AppState, mut record: SiteRecord) -> ApiResult<SiteView> {
    // password hashes never leave the server
    if let Some(ba) = &mut record.site.access.basic_auth {
        for u in &mut ba.users {
            u.hash.clear();
        }
    }
    let cert = state.store.site_cert(&record.site.id).await?.map(|c| CertView {
        mode: c.mode,
        info: serde_json::from_str(&c.info).unwrap_or_default(),
        updated_at: c.updated_at,
    });
    Ok(SiteView { record, cert })
}

async fn load(state: &AppState, id: &str) -> ApiResult<SiteRecord> {
    Ok(state.store.site(id).await?.ok_or_else(|| Error::not_found("site"))?)
}

fn ensure_idle(record: &SiteRecord) -> ApiResult<()> {
    if matches!(record.status.as_str(), "creating" | "updating" | "deleting") {
        return Err(Error::Conflict(format!("the site is busy ({}); wait for the running task to finish", record.status)).into());
    }
    Ok(())
}

async fn audit(state: &AppState, auth: &Authed, action: &str, site: &Site, job: Option<&str>) {
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: action.into(),
            target_type: Some("site".into()),
            target_id: Some(site.id.clone()),
            detail: Some(serde_json::json!({ "domain": site.domains.primary, "job": job })),
            success: true,
            ..Default::default()
        })
        .await;
}

async fn submit(state: &AppState, auth: &Authed, kind: &str, title: String, site: &Site, params: serde_json::Value) -> ApiResult<String> {
    Ok(state
        .jobs
        .submit(SubmitJob {
            kind: kind.into(),
            title,
            params,
            resource: Some(format!("site:{}", site.id)),
            created_by: Some(auth.0.user.id.clone()),
        })
        .await?)
}

// ---- handlers -------------------------------------------------------------

async fn list(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<SiteView>>> {
    auth.require(Section::Sites, Level::Read)?;
    let mut out = Vec::new();
    for r in state.store.list_sites().await? {
        out.push(view(&state, r).await?);
    }
    Ok(Json(out))
}

async fn detail(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<SiteView>> {
    auth.require(Section::Sites, Level::Read)?;
    Ok(Json(view(&state, load(&state, &id).await?).await?))
}

#[derive(Serialize)]
struct Accepted {
    site_id: String,
    job_id: String,
}

async fn create(State(state): State<AppState>, auth: Authed, Json(body): Json<CreateSite>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Sites, Level::Write)?;
    let driver = state.driver().await;
    let plan = sites::plan_create(&state.store, &state.templates, body, true).await?;
    let title = format!("Create site {}", plan.site.domains.primary);
    let params = serde_json::json!({
        "driver": driver, "site": plan.site, "template": plan.template, "values": plan.values, "port": plan.app_port,
    });
    let job = submit(&state, &auth, site_jobs::CREATE, title, &plan.site, params).await?;
    audit(&state, &auth, "site.create", &plan.site, Some(&job)).await;
    Ok((StatusCode::ACCEPTED, Json(Accepted { site_id: plan.site.id, job_id: job })))
}

async fn update(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(body): Json<SiteSettings>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Sites, Level::Write)?;
    let record = load(&state, &id).await?;
    ensure_idle(&record)?;
    // raw web server directives can expose files and reach other services: administrators only
    if body.advanced.as_ref().is_some_and(|a| *a != record.site.advanced) {
        auth.require(Section::Sites, Level::Manage)?;
    }
    let site = sites::apply_settings(&state.store, &record.site, body).await?;
    let params = serde_json::json!({ "driver": record.driver, "site": site, "previous": record.site });
    let job = submit(&state, &auth, site_jobs::UPDATE, format!("Update site {}", site.domains.primary), &site, params).await?;
    audit(&state, &auth, "site.update", &site, Some(&job)).await;
    Ok((StatusCode::ACCEPTED, Json(Accepted { site_id: id, job_id: job })))
}

#[derive(Deserialize)]
struct BulkHttpsBody {
    /// Also serve HTTP/3 (QUIC). HTTP/2 is always on for sites with HTTPS.
    #[serde(default = "yes")]
    http3: bool,
}

fn yes() -> bool {
    true
}

#[derive(Serialize)]
struct Skipped {
    domain: String,
    reason: &'static str,
}

#[derive(Serialize)]
struct BulkHttpsResult {
    started: Vec<Accepted>,
    skipped: Vec<Skipped>,
    /// Whether UDP 443 was opened in the firewall for HTTP/3.
    udp_opened: bool,
}

/// Turns on the HTTP to HTTPS redirect (and HTTP/3) for every site that already has a certificate.
/// Sites without HTTPS, busy sites and sites that already have it are reported, not touched.
async fn bulk_https(State(state): State<AppState>, auth: Authed, Json(body): Json<BulkHttpsBody>) -> ApiResult<Json<BulkHttpsResult>> {
    auth.require(Section::Sites, Level::Write)?;
    auth.require(Section::Ssl, Level::Write)?;
    let (mut started, mut skipped) = (Vec::new(), Vec::new());
    for record in state.store.list_sites().await? {
        let domain = record.site.domains.primary.clone();
        let skip = |reason| Skipped { domain: domain.clone(), reason };
        if !record.site.ssl.enabled() {
            skipped.push(skip("no certificate yet"));
            continue;
        }
        if ensure_idle(&record).is_err() {
            skipped.push(skip("busy"));
            continue;
        }
        let mut ssl = record.site.ssl.clone();
        ssl.redirect_http = true;
        // an HTTP/3 switch only ever turns it on here; turning it off is done per site
        ssl.http3 = ssl.http3 || body.http3;
        if ssl == record.site.ssl {
            skipped.push(skip("already on"));
            continue;
        }
        let settings = SiteSettings { ssl: Some(ssl), ..Default::default() };
        let site = sites::apply_settings(&state.store, &record.site, settings).await?;
        let params = serde_json::json!({ "driver": record.driver, "site": site, "previous": record.site });
        let job = submit(&state, &auth, site_jobs::UPDATE, format!("Update site {}", site.domains.primary), &site, params).await?;
        audit(&state, &auth, "site.update", &site, Some(&job)).await;
        started.push(Accepted { site_id: record.site.id.clone(), job_id: job });
    }
    // QUIC runs over UDP: without this rule browsers silently fall back to HTTP/2
    let mut udp_opened = false;
    if body.http3 && !started.is_empty() {
        udp_opened = state
            .agent
            .firewall(xp_rpc::FirewallRequest::Allow { port: 443, proto: xp_rpc::Proto::Udp, from: None })
            .await
            .is_ok();
    }
    Ok(Json(BulkHttpsResult { started, skipped, udp_opened }))
}

#[derive(Deserialize)]
struct DeleteQuery {
    #[serde(default)]
    delete_files: bool,
}

async fn remove(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Sites, Level::Manage)?;
    let record = load(&state, &id).await?;
    ensure_idle(&record)?;
    let params = serde_json::json!({ "driver": record.driver, "site": record.site, "delete_files": q.delete_files });
    let job =
        submit(&state, &auth, site_jobs::DELETE, format!("Delete site {}", record.site.domains.primary), &record.site, params).await?;
    audit(&state, &auth, "site.delete", &record.site, Some(&job)).await;
    Ok((StatusCode::ACCEPTED, Json(Accepted { site_id: id, job_id: job })))
}

#[derive(Deserialize)]
struct MoveBody {
    kind: xp_core::webserver::WebServerKind,
}

/// Serves the site from another installed web server. The new configuration is validated by that
/// server first; the old one is removed only after it is live.
async fn move_webserver(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(body): Json<MoveBody>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Sites, Level::Manage)?;
    let record = load(&state, &id).await?;
    ensure_idle(&record)?;
    if record.driver == body.kind {
        return Err(Error::Conflict("the site is already on that web server".into()).into());
    }
    // render once now so unsupported features are reported before anything is touched
    xp_webserver::driver_for(body.kind, xp_webserver::Layout::system())?.render(&record.site)?;
    let params = serde_json::json!({ "driver": record.driver, "to": body.kind, "site": record.site });
    let title = format!("Move {} to {}", record.site.domains.primary, body.kind.as_str());
    let job = submit(&state, &auth, site_jobs::MOVE, title, &record.site, params).await?;
    audit(&state, &auth, "site.move", &record.site, Some(&job)).await;
    Ok((StatusCode::ACCEPTED, Json(Accepted { site_id: id, job_id: job })))
}

#[derive(Deserialize)]
struct SslBody {
    /// `none`, `self_signed`, `custom` or `cloudflare`.
    mode: String,
    certificate: Option<String>,
    private_key: Option<String>,
    chain: Option<String>,
    /// Let's Encrypt: contact address (defaults to the signed-in user's email).
    email: Option<String>,
    /// Let's Encrypt staging environment (untrusted certificates, no rate limits).
    #[serde(default)]
    staging: bool,
    /// Let's Encrypt: prove the names through a DNS challenge at Cloudflare (needed for wildcards).
    #[serde(default)]
    dns: bool,
}

async fn set_ssl(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(body): Json<SslBody>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Ssl, Level::Write)?;
    let record = load(&state, &id).await?;
    ensure_idle(&record)?;
    let mut site = record.site.clone();
    let domains: Vec<String> = sites::names(&site).into_iter().collect();

    let (mode, material) = match body.mode.as_str() {
        "none" => {
            // HTTPS-only options make no sense without HTTPS
            site.ssl = SslConfig { mode: SslMode::None, ..Default::default() };
            site.cloudflare.authenticated_origin_pulls = false;
            (SslMode::None, None)
        }
        "self_signed" => {
            let bundle = xp_ssl::self_signed(&domains, 365)?;
            (SslMode::SelfSigned, Some(("self_signed", bundle)))
        }
        m @ ("custom" | "cloudflare") => {
            let cert = body
                .certificate
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::invalid("the certificate is required"))?;
            let key = body
                .private_key
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::invalid("the private key is required"))?;
            let bundle = xp_ssl::validate_custom(cert, key, body.chain.as_deref().unwrap_or(""), &domains)?;
            (if m == "custom" { SslMode::Custom } else { SslMode::Cloudflare }, Some((m, bundle)))
        }
        // one click: Cloudflare signs a certificate for this site's names (15 years, trusted by Cloudflare only)
        "cloudflare_origin" => {
            let cf = Cloudflare::load(&state.store, &state.agent, state.auth.key()).await?;
            let (csr, key) = xp_ssl::request_for(&domains)?;
            let issued = cf.origin_certificate(&domains, &csr).await?;
            let bundle = xp_ssl::validate_custom(&issued, &key, "", &domains)?;
            (SslMode::Cloudflare, Some(("cloudflare", bundle)))
        }
        "lets_encrypt" => {
            let email = body
                .email
                .clone()
                .filter(|e| !e.trim().is_empty())
                .or_else(|| auth.0.user.email.clone())
                .ok_or_else(|| Error::invalid("a contact email is required for Let's Encrypt"))?;
            // the DNS challenge can issue wildcards, HTTP-01 cannot
            let (names, sealed_dns_token) = if body.dns {
                let cf = Cloudflare::load(&state.store, &state.agent, state.auth.key()).await?;
                (domains.clone(), Some(state.auth.key().seal_str(cf.token(), SEAL_CONTEXT)?))
            } else {
                (domains.iter().filter(|d| !d.starts_with("*.")).cloned().collect(), None)
            };
            if names.is_empty() {
                return Err(Error::invalid("Let's Encrypt over HTTP needs at least one non-wildcard domain").into());
            }
            site.ssl.mode = SslMode::LetsEncrypt;
            site.validate()?;
            let params = serde_json::json!({
                "driver": record.driver, "site": site, "previous": record.site, "domains": names, "email": email.trim(), "staging": body.staging,
                "sealed_dns_token": sealed_dns_token,
            });
            let job =
                submit(&state, &auth, site_jobs::CERT_ISSUE, format!("Issue a certificate for {}", site.domains.primary), &site, params)
                    .await?;
            audit(&state, &auth, "site.ssl", &site, Some(&job)).await;
            return Ok((StatusCode::ACCEPTED, Json(Accepted { site_id: id, job_id: job })));
        }
        _ => return Err(Error::invalid("mode must be none, self_signed, lets_encrypt, custom, cloudflare or cloudflare_origin").into()),
    };
    if mode != SslMode::None {
        site.ssl.mode = mode;
    }
    site.validate()?;

    let cert = match material {
        Some((label, bundle)) => Some(CertMaterial {
            mode: label.into(),
            fullchain_pem: bundle.fullchain_pem,
            sealed_private_key: state.auth.key().seal_str(&bundle.private_key_pem, SEAL_CONTEXT)?,
            info: serde_json::to_string(&bundle.info)?,
        }),
        None => None,
    };
    let params = serde_json::json!({ "driver": record.driver, "site": site, "previous": record.site, "cert": cert });
    let job = submit(&state, &auth, site_jobs::CERT, format!("Change HTTPS of {}", site.domains.primary), &site, params).await?;
    audit(&state, &auth, "site.ssl", &site, Some(&job)).await;
    Ok((StatusCode::ACCEPTED, Json(Accepted { site_id: id, job_id: job })))
}

#[derive(Serialize)]
struct VersionView {
    version: i64,
    checksum: String,
    note: Option<String>,
    created_at: i64,
    files: Vec<ConfigFileInfo>,
}

async fn config_versions(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Vec<VersionView>>> {
    auth.require(Section::Sites, Level::Read)?;
    load(&state, &id).await?;
    let rows = state.store.config_versions(&id, 20).await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| VersionView {
                version: r.version,
                checksum: r.checksum,
                note: r.note,
                created_at: r.created_at,
                files: serde_json::from_str(&r.files).unwrap_or_default(),
            })
            .collect(),
    ))
}

#[derive(Serialize)]
struct DriftView {
    clean: bool,
    modified: Vec<String>,
    missing: Vec<String>,
    unexpected: Vec<String>,
}

/// Compares the files on disk with the last configuration the panel applied.
async fn drift(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<DriftView>> {
    auth.require(Section::Sites, Level::Read)?;
    let record = load(&state, &id).await?;
    let latest = state
        .store
        .config_versions(&id, 1)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::not_found("no configuration has been applied yet"))?;
    let expected: Vec<ConfigFileInfo> = serde_json::from_str(&latest.files)?;
    let WebServerResponse::Files { files: actual } =
        state.agent.webserver(WebServerRequest::ReadSite { driver: record.driver, slug: record.site.slug.clone() }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    let conv = |v: Vec<ConfigFileInfo>| {
        v.into_iter().map(|f| AppliedFile { path: f.path, sha256: f.sha256, content: f.content }).collect::<Vec<_>>()
    };
    let DriftReport { modified, missing, unexpected } = detect_drift(&conv(expected), &conv(actual));
    Ok(Json(DriftView { clean: modified.is_empty() && missing.is_empty() && unexpected.is_empty(), modified, missing, unexpected }))
}
