//! DNS section: zones and records, the server addresses used for new records, and the name server's state.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_core::dns::{self, DEFAULT_TTL, Record, RecordType};
use xp_rpc::{DnsRequest, DnsResponse};
use xp_store::{AuditEntry, ZoneRow, setting_keys};

use crate::cloudflare::{self, Cloudflare};
use crate::dns as logic;
use crate::error::ApiResult;
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/dns", get(overview))
        .route("/dns/settings", put(set_settings))
        .route("/dns/detect", post(detect))
        .route("/dns/server", delete(remove_server))
        .route("/dns/sync", post(sync_zones))
        .route("/dns/zones", post(create_zone))
        .route("/dns/zones/{id}", delete(delete_zone))
        .route("/dns/zones/{id}/records", get(list_records).post(add_record))
        .route("/dns/zones/{id}/records/{rid}", put(update_record).delete(delete_record))
        .route("/dns/zones/{id}/purge", post(purge))
        .route("/dns/cloudflare", put(set_token).delete(clear_token))
        .route("/dns/cloudflare/zones", get(remote_zones).post(import_zone))
}

async fn audit(state: &AppState, auth: &Authed, action: &str, target: &str, detail: serde_json::Value) {
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: action.into(),
            target_type: Some("dns".into()),
            target_id: Some(target.into()),
            detail: Some(detail),
            success: true,
            ..Default::default()
        })
        .await;
}

async fn zone_of(state: &AppState, id: &str) -> ApiResult<ZoneRow> {
    Ok(state.store.zone(id).await?.ok_or_else(|| Error::not_found("zone"))?)
}

// ---- overview -------------------------------------------------------------------------------

#[derive(Serialize)]
struct ZoneView {
    #[serde(flatten)]
    zone: ZoneRow,
    records: i64,
}

#[derive(Serialize)]
struct Overview {
    /// Which DNS server is installed: `powerdns` or `bind`.
    server: Option<String>,
    /// Local zones the panel knows that the installed server does not have yet.
    unsynced: usize,
    /// A DNS server is installed on this host.
    installed: bool,
    running: bool,
    zones: Vec<ZoneView>,
    ipv4: Option<String>,
    ipv6: Option<String>,
    name_servers: Vec<String>,
    /// A Cloudflare account is connected.
    cloudflare: bool,
}

async fn overview(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Overview>> {
    auth.require(Section::Dns, Level::Read)?;
    let (installed, running, server, loaded) = match state.agent.dns(DnsRequest::Status).await {
        Ok(DnsResponse::Status { installed, running, server, zones }) => (installed, running, server, zones),
        _ => (false, false, None, Vec::new()),
    };
    let mut zones = Vec::new();
    for zone in state.store.list_zones().await? {
        let records = state.store.record_count(&zone.id).await?;
        zones.push(ZoneView { zone, records });
    }
    let addr = logic::addresses(&state.store).await?;
    let name_servers =
        state.store.setting(setting_keys::DNS_NS).await?.map(|s| s.split(',').map(str::to_string).collect()).unwrap_or_default();
    let unsynced =
        if installed { zones.iter().filter(|z| z.zone.kind == "local" && !loaded.iter().any(|n| n == &z.zone.name)).count() } else { 0 };
    Ok(Json(Overview {
        server,
        unsynced,
        installed,
        running,
        zones,
        ipv4: addr.ipv4.map(|a| a.to_string()),
        ipv6: addr.ipv6.map(|a| a.to_string()),
        name_servers,
        cloudflare: state.store.setting(setting_keys::CLOUDFLARE_TOKEN).await?.is_some_and(|s| !s.is_empty()),
    }))
}

#[derive(Deserialize)]
struct SettingsBody {
    ipv4: Option<String>,
    ipv6: Option<String>,
    /// Comma-separated host names; empty means `ns1.<zone>`.
    name_servers: Option<String>,
}

async fn set_settings(State(state): State<AppState>, auth: Authed, Json(body): Json<SettingsBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Manage)?;
    let clean = |v: &Option<String>| v.as_deref().map(str::trim).unwrap_or_default().to_string();
    let (v4, v6) = (clean(&body.ipv4), clean(&body.ipv6));
    if !v4.is_empty() {
        v4.parse::<std::net::Ipv4Addr>().map_err(|_| Error::invalid("the IPv4 address is not valid"))?;
    }
    if !v6.is_empty() {
        v6.parse::<std::net::Ipv6Addr>().map_err(|_| Error::invalid("the IPv6 address is not valid"))?;
    }
    let ns = logic::parse_name_servers(body.name_servers.as_deref().unwrap_or_default())?.join(",");
    state.store.set_setting(setting_keys::DNS_IPV4, &v4).await?;
    state.store.set_setting(setting_keys::DNS_IPV6, &v6).await?;
    state.store.set_setting(setting_keys::DNS_NS, &ns).await?;
    audit(&state, &auth, "dns.settings", "settings", json!({ "ipv4": v4, "ipv6": v6, "name_servers": ns })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Detected {
    ipv4: Option<String>,
    ipv6: Option<String>,
}

/// Asks the host which addresses it uses to reach the internet.
async fn detect(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Detected>> {
    auth.require(Section::Dns, Level::Manage)?;
    match state.agent.dns(DnsRequest::DetectAddresses).await? {
        DnsResponse::Addresses { ipv4, ipv6 } => Ok(Json(Detected { ipv4, ipv6 })),
        _ => Err(Error::Internal("unexpected agent response".into()).into()),
    }
}

// ---- zones ------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct NewZone {
    name: String,
    /// Start with name servers and the records that point the domain at this server.
    #[serde(default = "yes")]
    defaults: bool,
}

fn yes() -> bool {
    true
}

async fn create_zone(State(state): State<AppState>, auth: Authed, Json(body): Json<NewZone>) -> ApiResult<(StatusCode, Json<ZoneRow>)> {
    auth.require(Section::Dns, Level::Manage)?;
    let name = dns::zone_name(&body.name)?;
    let zone = state.store.create_zone(&name, "local", None).await?;
    let result = async {
        if body.defaults {
            for r in logic::default_records(&state.store, &name).await? {
                state.store.add_record(&zone.id, &r.checked()?, false, None, None).await?;
            }
        }
        logic::push_zone(&state.store, &state.agent, &zone).await
    }
    .await;
    if let Err(e) = result {
        // the zone only exists if the name server has it
        let _ = state.store.delete_zone(&zone.id).await;
        return Err(e.into());
    }
    audit(&state, &auth, "dns.zone.create", &name, json!({})).await;
    Ok((StatusCode::CREATED, Json(zone)))
}

async fn delete_zone(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Manage)?;
    let zone = zone_of(&state, &id).await?;
    if zone.kind == "local" {
        state.agent.dns(DnsRequest::DeleteZone { zone: zone.name.clone() }).await?;
    }
    state.store.delete_zone(&id).await?;
    audit(&state, &auth, "dns.zone.delete", &zone.name, json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- records ----------------------------------------------------------------------------------

/// A record as the UI sees it, whichever provider holds it.
fn view<T: Serialize>(row: &T) -> ApiResult<Json<Value>> {
    Ok(Json(serde_json::to_value(row).map_err(|e| Error::Internal(e.to_string()))?))
}

fn remote_id(zone: &ZoneRow) -> Result<&str, Error> {
    zone.remote_id.as_deref().ok_or_else(|| Error::Internal("the zone has no Cloudflare id".into()))
}

async fn cloudflare(state: &AppState) -> Result<Cloudflare, Error> {
    Cloudflare::load(&state.store, &state.agent, state.auth.key()).await
}

async fn list_records(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    auth.require(Section::Dns, Level::Read)?;
    let zone = zone_of(&state, &id).await?;
    if zone.kind == "cloudflare" {
        return view(&cloudflare(&state).await?.records(remote_id(&zone)?, &zone.name).await?);
    }
    view(&state.store.zone_records(&id).await?)
}

#[derive(Deserialize)]
struct RecordBody {
    name: String,
    #[serde(rename = "type")]
    rtype: String,
    content: String,
    ttl: Option<u32>,
    priority: Option<u16>,
    /// Cloudflare zones only: send traffic through Cloudflare's proxy.
    proxied: Option<bool>,
}

impl RecordBody {
    fn record(&self) -> Result<Record, Error> {
        Record {
            name: self.name.clone(),
            rtype: RecordType::parse(&self.rtype)?,
            content: self.content.clone(),
            ttl: self.ttl.unwrap_or(DEFAULT_TTL),
            priority: self.priority,
        }
        .checked()
    }
}

/// The zone with `candidate` in place of record `replacing` (or in addition), validated as a whole.
async fn check_with(state: &AppState, zone: &ZoneRow, candidate: &Record, replacing: Option<&str>) -> Result<(), Error> {
    let mut all: Vec<Record> = Vec::new();
    for row in state.store.zone_records(&zone.id).await? {
        if Some(row.id.as_str()) != replacing {
            all.push(row.to_record()?);
        }
    }
    all.push(candidate.clone());
    dns::check_zone(&all)
}

async fn add_record(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(body): Json<RecordBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.require(Section::Dns, Level::Write)?;
    let zone = zone_of(&state, &id).await?;
    let record = body.record()?;
    let detail = json!({ "name": record.name, "type": record.rtype.as_str() });
    if zone.kind == "cloudflare" {
        let row = cloudflare(&state).await?.create_record(remote_id(&zone)?, &zone.name, &record, body.proxied.unwrap_or(false)).await?;
        audit(&state, &auth, "dns.record.add", &zone.name, detail).await;
        return Ok((StatusCode::CREATED, view(&row)?));
    }
    check_with(&state, &zone, &record, None).await?;
    let row = state.store.add_record(&zone.id, &record, false, None, None).await?;
    if let Err(e) = logic::push_zone(&state.store, &state.agent, &zone).await {
        let _ = state.store.delete_record(&row.id).await;
        return Err(e.into());
    }
    audit(&state, &auth, "dns.record.add", &zone.name, detail).await;
    Ok((StatusCode::CREATED, view(&row)?))
}

async fn update_record(
    State(state): State<AppState>,
    auth: Authed,
    Path((id, rid)): Path<(String, String)>,
    Json(body): Json<RecordBody>,
) -> ApiResult<Json<Value>> {
    auth.require(Section::Dns, Level::Write)?;
    let zone = zone_of(&state, &id).await?;
    let record = body.record()?;
    let detail = json!({ "name": record.name, "type": record.rtype.as_str() });
    if zone.kind == "cloudflare" {
        let row =
            cloudflare(&state).await?.update_record(remote_id(&zone)?, &zone.name, &rid, &record, body.proxied.unwrap_or(false)).await?;
        audit(&state, &auth, "dns.record.update", &zone.name, detail).await;
        return view(&row);
    }
    let before = state.store.record(&rid).await?.filter(|r| r.zone_id == zone.id).ok_or_else(|| Error::not_found("record"))?;
    check_with(&state, &zone, &record, Some(&rid)).await?;
    state.store.update_record(&rid, &record, before.proxied).await?;
    if let Err(e) = logic::push_zone(&state.store, &state.agent, &zone).await {
        let old = before.to_record()?;
        let _ = state.store.update_record(&rid, &old, before.proxied).await;
        return Err(e.into());
    }
    audit(&state, &auth, "dns.record.update", &zone.name, detail).await;
    view(&state.store.record(&rid).await?.ok_or_else(|| Error::not_found("record"))?)
}

async fn delete_record(State(state): State<AppState>, auth: Authed, Path((id, rid)): Path<(String, String)>) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Write)?;
    let zone = zone_of(&state, &id).await?;
    if zone.kind == "cloudflare" {
        cloudflare(&state).await?.delete_record(remote_id(&zone)?, &rid).await?;
        audit(&state, &auth, "dns.record.delete", &zone.name, json!({ "id": rid })).await;
        return Ok(StatusCode::NO_CONTENT);
    }
    let before = state.store.record(&rid).await?.filter(|r| r.zone_id == zone.id).ok_or_else(|| Error::not_found("record"))?;
    state.store.delete_record(&rid).await?;
    if let Err(e) = logic::push_zone(&state.store, &state.agent, &zone).await {
        let _ = state
            .store
            .add_record(&zone.id, &before.to_record()?, before.proxied, before.remote_id.as_deref(), before.auto_site.as_deref())
            .await;
        return Err(e.into());
    }
    audit(&state, &auth, "dns.record.delete", &zone.name, json!({ "name": before.name, "type": before.rtype })).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- Cloudflare -------------------------------------------------------------------------------

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

/// Connects a Cloudflare account: the token is checked with Cloudflare, then stored sealed.
async fn set_token(State(state): State<AppState>, auth: Authed, Json(body): Json<TokenBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Manage)?;
    let token = body.token.trim();
    Cloudflare::with_token(&state.agent, token).verify().await?;
    let sealed = state.auth.key().seal_str(token, cloudflare::SEAL_CONTEXT)?;
    state.store.set_setting(setting_keys::CLOUDFLARE_TOKEN, &sealed).await?;
    audit(&state, &auth, "cloudflare.connect", "cloudflare", json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn clear_token(State(state): State<AppState>, auth: Authed) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Manage)?;
    state.store.set_setting(setting_keys::CLOUDFLARE_TOKEN, "").await?;
    audit(&state, &auth, "cloudflare.disconnect", "cloudflare", json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct RemoteZone {
    id: String,
    name: String,
    imported: bool,
}

/// Zones of the connected account, with whether the panel already manages them.
async fn remote_zones(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<RemoteZone>>> {
    auth.require(Section::Dns, Level::Manage)?;
    let known: Vec<String> = state.store.list_zones().await?.into_iter().filter_map(|z| z.remote_id).collect();
    Ok(Json(
        cloudflare(&state)
            .await?
            .zones()
            .await?
            .into_iter()
            .map(|z| RemoteZone { imported: known.contains(&z.id), id: z.id, name: z.name })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct ImportBody {
    id: String,
}

async fn import_zone(State(state): State<AppState>, auth: Authed, Json(body): Json<ImportBody>) -> ApiResult<(StatusCode, Json<ZoneRow>)> {
    auth.require(Section::Dns, Level::Manage)?;
    let remote = cloudflare(&state)
        .await?
        .zones()
        .await?
        .into_iter()
        .find(|z| z.id == body.id)
        .ok_or_else(|| Error::not_found("Cloudflare zone"))?;
    let zone = state.store.create_zone(&remote.name, "cloudflare", Some(&remote.id)).await?;
    audit(&state, &auth, "dns.zone.import", &zone.name, json!({ "provider": "cloudflare" })).await;
    Ok((StatusCode::CREATED, Json(zone)))
}

/// Asks Cloudflare to forget its cached copies of the zone's pages.
async fn purge(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Write)?;
    let zone = zone_of(&state, &id).await?;
    if zone.kind != "cloudflare" {
        return Err(Error::invalid("only Cloudflare zones have a cache to purge").into());
    }
    cloudflare(&state).await?.purge_cache(remote_id(&zone)?).await?;
    audit(&state, &auth, "cloudflare.purge", &zone.name, json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Uninstalls the DNS server. The zones stay in the panel and can be loaded into another server.
async fn remove_server(State(state): State<AppState>, auth: Authed) -> ApiResult<StatusCode> {
    auth.require(Section::Dns, Level::Manage)?;
    let DnsResponse::Status { server, .. } = state.agent.dns(DnsRequest::Status).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    let component = match server.as_deref() {
        Some("powerdns") => xp_rpc::Component::PowerDns,
        Some("bind") => xp_rpc::Component::Bind,
        _ => return Err(Error::invalid("no DNS server is installed").into()),
    };
    state.agent.slow(600).stack(xp_rpc::StackRequest::Remove { component }).await?;
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: "dns.server.remove".into(),
            target_type: Some("dns".into()),
            target_id: server,
            success: true,
            ..Default::default()
        })
        .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Loads every local zone into the installed server (after installing another one, or after a reinstall).
async fn sync_zones(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Value>> {
    auth.require(Section::Dns, Level::Manage)?;
    let mut loaded = 0;
    for zone in state.store.list_zones().await?.into_iter().filter(|z| z.kind == "local") {
        logic::push_zone(&state.store, &state.agent, &zone).await?;
        loaded += 1;
    }
    Ok(Json(json!({ "loaded": loaded })))
}
