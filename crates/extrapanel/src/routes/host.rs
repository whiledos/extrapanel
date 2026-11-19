//! Host-level sections: software stack, databases, files, cron, logs,
//! firewall, backups and site processes. Each handler checks the section's
//! permission, validates, and asks the agent; slow work becomes a job.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use xp_auth::{Level, Section, token::random_token};
use xp_core::site::SiteKind;
use xp_core::{Error, validate};
use xp_jobs::SubmitJob;
use xp_rpc::{
    BackupInfo, BackupRequest, BackupResponse, Component, CronEntry, CronRequest, CronResponse, DbEngine, DbRequest, FirewallRequest,
    FirewallResponse, FsEntry, FsRequest, FsResponse, LogKind, LogRequest, Proto, ServiceUnit, StackRequest, StackResponse,
};
use xp_store::{AuditEntry, DatabaseRecord, DeploymentRow, SiteRecord};

use crate::error::ApiResult;
use crate::ops_jobs;
use crate::session::Authed;
use crate::site_jobs;
use crate::sites::{self, CreateSite};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/stack", get(stack_status))
        .route("/stack/{id}/install", post(stack_install))
        .route("/stack/{id}/plan", get(stack_plan))
        .route("/databases", get(db_list).post(db_create))
        .route("/databases/{id}", delete(db_delete))
        .route("/databases/{id}/password", post(db_password))
        .route("/sites/{id}/files", get(fs_list))
        .route("/sites/{id}/files/content", get(fs_read).put(fs_write))
        .route("/sites/{id}/files/mkdir", post(fs_mkdir))
        .route("/sites/{id}/files/delete", post(fs_delete))
        .route("/sites/{id}/files/rename", post(fs_rename))
        .route("/sites/{id}/cron", get(cron_get).put(cron_set))
        .route("/sites/{id}/logs", get(site_logs))
        .route("/sites/{id}/analytics", get(site_analytics))
        .route("/logs/service/{unit}", get(service_logs))
        .route("/sites/{id}/process", get(process_get).put(process_set))
        .route("/sites/{id}/backups", post(backup_create))
        .route("/sites/{id}/backups/{file}/restore", post(backup_restore))
        .route("/sites/{id}/deploy", get(deploy_get).put(deploy_set))
        .route("/sites/{id}/deploy/run", post(deploy_run))
        .route("/sites/{id}/deploy/rollback", post(deploy_rollback))
        .route("/sites/{id}/deploy/key", post(deploy_key))
        .route("/sites/{id}/staging", post(staging_create))
        .route("/backups", get(backup_list))
        .route("/backups/{file}", delete(backup_delete))
        .route("/sites/{id}/wordpress", get(wp_status))
        .route("/sites/{id}/wordpress/install", post(wp_install))
        .route("/sites/{id}/wordpress/update", post(wp_update))
        .route("/sites/{id}/wordpress/password", post(wp_password))
        .route("/docker/apps", get(docker_list))
        .route("/docker/apps/{id}/install", post(docker_install))
        .route("/docker/apps/{id}/{action}", post(docker_control))
        .route("/docker/apps/{id}", delete(docker_remove))
        .route("/docker/apps/{id}/logs", get(docker_logs))
        .route("/monitoring/history", get(mon_history))
        .route("/monitoring/alerts", get(mon_alerts))
        .route("/monitoring/config", get(mon_config).put(mon_config_set))
        .route("/monitoring/test", post(mon_test))
        .route("/security/audit", get(security_audit))
        .route("/security/fail2ban", get(f2b_status))
        .route("/security/fail2ban/unban", post(f2b_unban))
        .route("/sites/{id}/scan", post(site_scan))
        .route("/sites/{id}/quarantine", post(site_quarantine))
        .route("/firewall", get(fw_status))
        .route("/firewall/rules", post(fw_rule))
        .route("/firewall/rules/{number}", delete(fw_delete))
        .route("/firewall/enable", post(fw_enable))
        .route("/firewall/disable", post(fw_disable))
}

async fn site_of(state: &AppState, id: &str) -> ApiResult<SiteRecord> {
    Ok(state.store.site(id).await?.ok_or_else(|| Error::not_found("site"))?)
}

async fn audit(state: &AppState, auth: &Authed, action: &str, target: (&str, &str), detail: Value) {
    let _ = state
        .store
        .append_audit(&AuditEntry {
            actor_id: Some(auth.0.user.id.clone()),
            actor_name: auth.0.user.username.clone(),
            action: action.into(),
            target_type: Some(target.0.into()),
            target_id: Some(target.1.into()),
            detail: Some(detail),
            success: true,
            ..Default::default()
        })
        .await;
}

#[derive(Serialize)]
struct Accepted {
    job_id: String,
}

async fn submit(
    state: &AppState,
    auth: &Authed,
    kind: &str,
    title: String,
    resource: String,
    params: Value,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    let job_id = state
        .jobs
        .submit(SubmitJob { kind: kind.into(), title, params, resource: Some(resource), created_by: Some(auth.0.user.id.clone()) })
        .await?;
    Ok((StatusCode::ACCEPTED, Json(Accepted { job_id })))
}

// ---- stack ---------------------------------------------------------------------

fn catalogue() -> Vec<(Component, &'static str, &'static str)> {
    vec![
        (Component::Nginx, "nginx", "web"),
        (Component::Apache, "Apache", "web"),
        (Component::Caddy, "Caddy", "web"),
        (Component::OpenLiteSpeed, "OpenLiteSpeed", "web"),
        (Component::NginxApache, "nginx + Apache", "web"),
        (Component::Php("8.4".into()), "PHP 8.4", "php"),
        (Component::Php("8.3".into()), "PHP 8.3", "php"),
        (Component::Php("8.2".into()), "PHP 8.2", "php"),
        (Component::Php("8.1".into()), "PHP 8.1", "php"),
        (Component::Mariadb, "MariaDB", "data"),
        (Component::Postgresql, "PostgreSQL", "data"),
        (Component::Redis, "Redis", "data"),
        (Component::Nodejs, "Node.js", "runtime"),
        (Component::Python, "Python", "runtime"),
        (Component::Docker, "Docker", "runtime"),
        (Component::WpCli, "WP-CLI (WordPress tools)", "runtime"),
        (Component::PowerDns, "PowerDNS (name server)", "dns"),
        (Component::Bind, "BIND (name server)", "dns"),
        (Component::Restic, "restic (offsite backups)", "data"),
        (Component::WafNginx, "Firewall rules for nginx (ModSecurity + OWASP CRS)", "security"),
        (Component::WafApache, "Firewall rules for Apache (ModSecurity + OWASP CRS)", "security"),
        (Component::Certbot, "Let's Encrypt (certbot)", "security"),
        (Component::CertbotCloudflare, "Let's Encrypt DNS challenge (Cloudflare)", "security"),
        (Component::Ufw, "Firewall (ufw)", "security"),
        (Component::Fail2ban, "fail2ban", "security"),
    ]
}

fn parse_component(id: &str) -> Result<Component, Error> {
    catalogue().into_iter().map(|(c, ..)| c).find(|c| c.id() == id).ok_or_else(|| Error::not_found(format!("component '{id}'")))
}

#[derive(Serialize)]
struct ComponentView {
    id: String,
    label: &'static str,
    group: &'static str,
    installed: bool,
    version: Option<String>,
}

async fn stack_status(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<ComponentView>>> {
    auth.require(Section::Settings, Level::Read)?;
    let items = catalogue();
    let StackResponse::Status { components } =
        state.agent.stack(StackRequest::Status { components: items.iter().map(|(c, ..)| c.clone()).collect() }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(
        items
            .into_iter()
            .zip(components)
            .map(|((c, label, group), s)| ComponentView { id: c.id(), label, group, installed: s.installed, version: s.version })
            .collect(),
    ))
}

async fn stack_install(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Settings, Level::Manage)?;
    let component = parse_component(&id)?;
    audit(&state, &auth, "stack.install", ("component", &id), json!({})).await;
    submit(&state, &auth, ops_jobs::STACK_INSTALL, format!("Install {id}"), "stack".into(), json!({ "component": component })).await
}

// ---- databases -------------------------------------------------------------------

#[derive(Deserialize)]
struct NewDatabase {
    engine: DbEngine,
    name: String,
    /// Defaults to the database name.
    user: Option<String>,
    site_id: Option<String>,
}

#[derive(Serialize)]
struct CreatedDatabase {
    database: DatabaseRecord,
    /// Shown once; the panel does not keep it.
    password: String,
}

fn engine_label(e: DbEngine) -> &'static str {
    match e {
        DbEngine::Mysql => "mysql",
        DbEngine::Postgres => "postgres",
    }
}

fn parse_engine(s: &str) -> Result<DbEngine, Error> {
    match s {
        "mysql" => Ok(DbEngine::Mysql),
        "postgres" => Ok(DbEngine::Postgres),
        other => Err(Error::Internal(format!("unknown stored engine '{other}'"))),
    }
}

fn new_password() -> Result<String, Error> {
    // base64url characters (letters, digits, - and _) are all valid database password characters
    Ok(random_token()?.chars().take(28).collect())
}

async fn db_list(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<DatabaseRecord>>> {
    auth.require(Section::Databases, Level::Read)?;
    Ok(Json(state.store.list_databases().await?))
}

async fn db_create(
    State(state): State<AppState>,
    auth: Authed,
    Json(body): Json<NewDatabase>,
) -> ApiResult<(StatusCode, Json<CreatedDatabase>)> {
    auth.require(Section::Databases, Level::Write)?;
    let user = body.user.clone().unwrap_or_else(|| body.name.chars().take(32).collect());
    validate::db_ident(&body.name)?;
    validate::db_ident(&user)?;
    if let Some(site) = &body.site_id {
        site_of(&state, site).await?;
    }
    let password = new_password()?;
    // the record first: a name clash is reported before anything touches the server
    let record = state.store.create_database(body.site_id.as_deref(), engine_label(body.engine), &body.name, &user).await?;
    let req = DbRequest::Create { engine: body.engine, name: body.name.clone(), user, password: password.clone() };
    if let Err(e) = state.agent.database(req).await {
        let _ = state.store.delete_database(&record.id).await;
        return Err(e.into());
    }
    audit(&state, &auth, "database.create", ("database", &record.id), json!({ "engine": record.engine, "name": record.name })).await;
    Ok((StatusCode::CREATED, Json(CreatedDatabase { database: record, password })))
}

async fn db_delete(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    auth.require(Section::Databases, Level::Manage)?;
    let record = state.store.database(&id).await?.ok_or_else(|| Error::not_found("database"))?;
    state
        .agent
        .database(DbRequest::Drop { engine: parse_engine(&record.engine)?, name: record.name.clone(), user: record.db_user.clone() })
        .await?;
    state.store.delete_database(&id).await?;
    audit(&state, &auth, "database.delete", ("database", &id), json!({ "name": record.name })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct NewPassword {
    password: String,
}

async fn db_password(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<NewPassword>> {
    auth.require(Section::Databases, Level::Write)?;
    let record = state.store.database(&id).await?.ok_or_else(|| Error::not_found("database"))?;
    let password = new_password()?;
    state
        .agent
        .database(DbRequest::SetPassword {
            engine: parse_engine(&record.engine)?,
            user: record.db_user.clone(),
            password: password.clone(),
        })
        .await?;
    audit(&state, &auth, "database.password", ("database", &id), json!({ "name": record.name })).await;
    Ok(Json(NewPassword { password }))
}

// ---- files -----------------------------------------------------------------------------

#[derive(Deserialize)]
struct PathQuery {
    path: Option<String>,
}

#[derive(Deserialize)]
struct PathBody {
    path: String,
}

#[derive(Serialize)]
struct Listing {
    path: String,
    home: String,
    entries: Vec<FsEntry>,
}

fn file_path(record: &SiteRecord, path: Option<String>) -> (String, String) {
    let home = format!("/home/{}", record.site.owner);
    (path.unwrap_or_else(|| home.clone()), home)
}

async fn fs_list(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<Listing>> {
    auth.require(Section::Files, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let (path, home) = file_path(&record, q.path);
    let FsResponse::Entries { entries } =
        state.agent.files(FsRequest::List { owner: record.site.owner.clone(), path: path.clone() }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(Listing { path, home, entries }))
}

#[derive(Serialize)]
struct FileContent {
    data_b64: String,
}

async fn fs_read(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<FileContent>> {
    auth.require(Section::Files, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let path = q.path.ok_or_else(|| Error::invalid("path is required"))?;
    let FsResponse::File { data_b64, .. } =
        state.agent.files(FsRequest::Read { owner: record.site.owner.clone(), path, max_bytes: 2 * 1024 * 1024 }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(FileContent { data_b64 }))
}

#[derive(Deserialize)]
struct WriteBody {
    path: String,
    data_b64: String,
}

async fn fs_write(State(state): State<AppState>, auth: Authed, Path(id): Path<String>, Json(b): Json<WriteBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Files, Level::Write)?;
    let record = site_of(&state, &id).await?;
    state.agent.files(FsRequest::Write { owner: record.site.owner.clone(), path: b.path.clone(), data_b64: b.data_b64 }).await?;
    audit(&state, &auth, "files.write", ("site", &id), json!({ "path": b.path })).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn fs_mkdir(State(state): State<AppState>, auth: Authed, Path(id): Path<String>, Json(b): Json<PathBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Files, Level::Write)?;
    let record = site_of(&state, &id).await?;
    state.agent.files(FsRequest::Mkdir { owner: record.site.owner.clone(), path: b.path }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn fs_delete(State(state): State<AppState>, auth: Authed, Path(id): Path<String>, Json(b): Json<PathBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Files, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    state.agent.files(FsRequest::Delete { owner: record.site.owner.clone(), path: b.path.clone() }).await?;
    audit(&state, &auth, "files.delete", ("site", &id), json!({ "path": b.path })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RenameBody {
    from: String,
    to: String,
}

async fn fs_rename(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<RenameBody>,
) -> ApiResult<StatusCode> {
    auth.require(Section::Files, Level::Write)?;
    let record = site_of(&state, &id).await?;
    state.agent.files(FsRequest::Rename { owner: record.site.owner.clone(), from: b.from, to: b.to }).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- cron ------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct CronBody {
    entries: Vec<CronEntry>,
}

async fn cron_get(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<CronBody>> {
    auth.require(Section::Cron, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let CronResponse::Entries { entries } = state.agent.cron(CronRequest::Get { owner: record.site.owner.clone() }).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(CronBody { entries }))
}

async fn cron_set(State(state): State<AppState>, auth: Authed, Path(id): Path<String>, Json(b): Json<CronBody>) -> ApiResult<StatusCode> {
    // a cron command is arbitrary code running as the site account
    auth.require(Section::Cron, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    let count = b.entries.len();
    state.agent.cron(CronRequest::Set { owner: record.site.owner.clone(), entries: b.entries }).await?;
    audit(&state, &auth, "cron.set", ("site", &id), json!({ "entries": count })).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- logs ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct LogQuery {
    kind: Option<String>,
    lines: Option<u32>,
}

#[derive(Serialize)]
struct LogText {
    text: String,
}

async fn site_logs(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Json<LogText>> {
    auth.require(Section::Logs, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let kind = if q.kind.as_deref() == Some("error") { LogKind::Error } else { LogKind::Access };
    let r = state.agent.logs(LogRequest::Site { slug: record.site.slug.clone(), kind, lines: q.lines.unwrap_or(200) }).await?;
    Ok(Json(LogText { text: r.text }))
}

/// A summary of the site's recent access log: pages, status codes, visitors and crawlers.
async fn site_analytics(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Json<crate::analytics::Report>> {
    auth.require(Section::Logs, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let r = state
        .agent
        .logs(LogRequest::Site { slug: record.site.slug.clone(), kind: LogKind::Access, lines: q.lines.unwrap_or(2000).clamp(100, 2000) })
        .await?;
    Ok(Json(crate::analytics::analyze(&r.text)))
}

async fn service_logs(
    State(state): State<AppState>,
    auth: Authed,
    Path(unit): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Json<LogText>> {
    auth.require(Section::Logs, Level::Read)?;
    let unit = ServiceUnit::parse(&unit).map_err(Error::invalid)?;
    let r = state.agent.logs(LogRequest::Service { unit, lines: q.lines.unwrap_or(200) }).await?;
    Ok(Json(LogText { text: r.text }))
}

// ---- site process (Node.js, Python) -----------------------------------------------------------------

#[derive(Serialize)]
struct ProcessView {
    exec: Vec<String>,
    workdir: String,
    /// What the template would run, offered as a starting point.
    suggested: Vec<String>,
    supported: bool,
}

fn suggested_exec(record: &SiteRecord) -> Vec<String> {
    let port = match &record.site.backend {
        xp_core::site::Backend::Proxy { port, .. } => *port,
        _ => 0,
    };
    match record.site.kind {
        SiteKind::Python => vec!["/usr/bin/gunicorn".into(), "--bind".into(), format!("127.0.0.1:{port}"), "app:app".into()],
        _ => vec!["/usr/bin/npm".into(), "start".into()],
    }
}

async fn process_get(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<ProcessView>> {
    auth.require(Section::Sites, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let stored = state.store.site_process(&id).await?;
    let supported = matches!(record.site.kind, SiteKind::Node | SiteKind::Python);
    Ok(Json(ProcessView {
        exec: stored.as_ref().and_then(|p| serde_json::from_str(&p.exec).ok()).unwrap_or_default(),
        workdir: stored.map(|p| p.workdir).unwrap_or_else(|| record.site.docroot.clone()),
        suggested: suggested_exec(&record),
        supported,
    }))
}

#[derive(Deserialize)]
struct ProcessBody {
    /// One command line; split on spaces (no shell is involved).
    command: String,
    workdir: Option<String>,
}

async fn process_set(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<ProcessBody>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Sites, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    if !matches!(record.site.kind, SiteKind::Node | SiteKind::Python) {
        return Err(Error::invalid("only Node.js and Python sites run their own process").into());
    }
    let exec: Vec<String> = b.command.split_whitespace().map(String::from).collect();
    if exec.is_empty() {
        return Err(Error::invalid("a command is required").into());
    }
    let workdir = b.workdir.unwrap_or_else(|| record.site.docroot.clone());
    audit(&state, &auth, "site.process", ("site", &id), json!({ "command": b.command })).await;
    let params = json!({ "driver": record.driver, "site": record.site, "exec": exec, "workdir": workdir });
    submit(&state, &auth, site_jobs::PROCESS, format!("Set the process of {}", record.site.domains.primary), format!("site:{id}"), params)
        .await
}

// ---- backups -------------------------------------------------------------------------------------------------

async fn backup_list(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<BackupInfo>>> {
    auth.require(Section::Backups, Level::Read)?;
    let BackupResponse::List { backups } = state.agent.backup(BackupRequest::List).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(backups))
}

async fn backup_create(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Backups, Level::Write)?;
    let record = site_of(&state, &id).await?;
    let params = json!({ "slug": record.site.slug, "owner": record.site.owner });
    audit(&state, &auth, "backup.create", ("site", &id), json!({})).await;
    submit(&state, &auth, ops_jobs::BACKUP_CREATE, format!("Back up {}", record.site.domains.primary), format!("site:{id}"), params).await
}

async fn backup_delete(State(state): State<AppState>, auth: Authed, Path(file): Path<String>) -> ApiResult<StatusCode> {
    auth.require(Section::Backups, Level::Manage)?;
    state.agent.backup(BackupRequest::Delete { file: file.clone() }).await?;
    audit(&state, &auth, "backup.delete", ("backup", &file), json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn backup_restore(
    State(state): State<AppState>,
    auth: Authed,
    Path((id, file)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Backups, Level::Manage)?;
    validate::backup_file(&file)?;
    let record = site_of(&state, &id).await?;
    // an archive only restores onto the site it was made from
    if !file.starts_with(&format!("{}-", record.site.slug)) {
        return Err(Error::invalid("this backup belongs to another site").into());
    }
    audit(&state, &auth, "backup.restore", ("site", &id), json!({ "file": file })).await;
    let params = json!({ "file": file, "owner": record.site.owner });
    submit(&state, &auth, ops_jobs::BACKUP_RESTORE, format!("Restore {}", record.site.domains.primary), format!("site:{id}"), params).await
}

// ---- firewall ------------------------------------------------------------------------------------------------------

async fn fw_status(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<FirewallResponse>> {
    auth.require(Section::Security, Level::Read)?;
    Ok(Json(state.agent.firewall(FirewallRequest::Status).await?))
}

#[derive(Deserialize)]
struct RuleBody {
    action: String,
    port: u16,
    proto: Proto,
    from: Option<String>,
}

async fn fw_rule(State(state): State<AppState>, auth: Authed, Json(b): Json<RuleBody>) -> ApiResult<Json<FirewallResponse>> {
    auth.require(Section::Security, Level::Manage)?;
    let from = b.from.filter(|s| !s.trim().is_empty());
    let req = match b.action.as_str() {
        "allow" => FirewallRequest::Allow { port: b.port, proto: b.proto, from: from.clone() },
        "deny" => FirewallRequest::Deny { port: b.port, proto: b.proto, from: from.clone() },
        _ => return Err(Error::invalid("action must be allow or deny").into()),
    };
    let r = state.agent.firewall(req).await?;
    audit(&state, &auth, "firewall.rule", ("firewall", &b.port.to_string()), json!({ "action": b.action, "from": from })).await;
    Ok(Json(r))
}

async fn fw_delete(State(state): State<AppState>, auth: Authed, Path(number): Path<u32>) -> ApiResult<Json<FirewallResponse>> {
    auth.require(Section::Security, Level::Manage)?;
    let r = state.agent.firewall(FirewallRequest::Delete { number }).await?;
    audit(&state, &auth, "firewall.delete", ("firewall", &number.to_string()), json!({})).await;
    Ok(Json(r))
}

async fn fw_enable(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<FirewallResponse>> {
    auth.require(Section::Security, Level::Manage)?;
    let r = state.agent.firewall(FirewallRequest::Enable { panel_port: state.config.listen.port() }).await?;
    audit(&state, &auth, "firewall.enable", ("firewall", "ufw"), json!({})).await;
    Ok(Json(r))
}

async fn fw_disable(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<FirewallResponse>> {
    auth.require(Section::Security, Level::Manage)?;
    let r = state.agent.firewall(FirewallRequest::Disable).await?;
    audit(&state, &auth, "firewall.disable", ("firewall", "ufw"), json!({})).await;
    Ok(Json(r))
}

// ---- git deployments and staging ----------------------------------------------------------------

#[derive(Serialize)]
struct DeployView {
    repo_url: String,
    branch: String,
    build: Vec<String>,
}

#[derive(Serialize)]
struct DeployState {
    config: Option<DeployView>,
    history: Vec<DeploymentRow>,
    app_dir: String,
}

async fn deploy_get(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<DeployState>> {
    auth.require(Section::Deployments, Level::Read)?;
    let record = site_of(&state, &id).await?;
    let config = state.store.deploy_config(&id).await?.map(|c| DeployView {
        repo_url: c.repo_url,
        branch: c.branch,
        build: serde_json::from_str(&c.build).unwrap_or_default(),
    });
    let mut history = state.store.deployments(&id, 20).await?;
    // a job that failed before its last step cannot update its own row: settle it from the job
    for row in history.iter_mut().filter(|r| r.state == "running") {
        let Some(job) = row.job_id.as_deref() else { continue };
        if let Some(j) = state.store.job(job).await? {
            let finished = match j.state {
                xp_store::JobState::Failed | xp_store::JobState::Interrupted => Some("failed"),
                xp_store::JobState::RolledBack => Some("rolled_back"),
                _ => None,
            };
            if let Some(s) = finished {
                state.store.finish_deployment(&row.id, None, None, s).await?;
                row.state = s.into();
            }
        }
    }
    Ok(Json(DeployState { config, history, app_dir: record.site.app_dir() }))
}

#[derive(Deserialize)]
struct DeployBody {
    repo_url: String,
    branch: String,
    /// One command per line, no shell.
    build: Vec<String>,
}

async fn deploy_set(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<DeployBody>,
) -> ApiResult<StatusCode> {
    auth.require(Section::Deployments, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    validate::git_url(&b.repo_url)?;
    validate::git_ref(&b.branch)?;
    let home = format!("/home/{}", record.site.owner);
    let lines: Vec<String> = b.build.iter().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    for line in &lines {
        validate::build_argv(&line.split_whitespace().map(String::from).collect::<Vec<_>>(), &home)?;
    }
    state.store.set_deploy_config(&id, &b.repo_url, &b.branch, &serde_json::to_string(&lines)?).await?;
    audit(&state, &auth, "deploy.config", ("site", &id), json!({ "repo": b.repo_url, "branch": b.branch })).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn start_deploy(
    state: &AppState,
    auth: &Authed,
    record: &SiteRecord,
    rollback_to: Option<String>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    let config = state.store.deploy_config(&record.site.id).await?.ok_or_else(|| Error::invalid("set the repository first"))?;
    let build: Vec<Vec<String>> =
        serde_json::from_str::<Vec<String>>(&config.build)?.iter().map(|l| l.split_whitespace().map(String::from).collect()).collect();
    let deployment_id = state.store.start_deployment(&record.site.id, None).await?;
    let params = json!({
        "driver": record.driver, "site": record.site, "deployment_id": deployment_id, "repo_url": config.repo_url,
        "branch": config.branch, "build": build, "rollback_to": rollback_to,
    });
    let title = if rollback_to.is_some() {
        format!("Roll back {}", record.site.domains.primary)
    } else {
        format!("Deploy {}", record.site.domains.primary)
    };
    let accepted = submit(state, auth, site_jobs::DEPLOY, title, format!("site:{}", record.site.id), params).await?;
    audit(state, auth, if rollback_to.is_some() { "deploy.rollback" } else { "deploy.run" }, ("site", &record.site.id), json!({})).await;
    Ok(accepted)
}

async fn deploy_run(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Deployments, Level::Write)?;
    let record = site_of(&state, &id).await?;
    start_deploy(&state, &auth, &record, None).await
}

async fn deploy_rollback(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Deployments, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    let target = state
        .store
        .deployments(&id, 20)
        .await?
        .into_iter()
        .find(|d| d.state == "succeeded" && d.sha_before.is_some())
        .and_then(|d| d.sha_before)
        .ok_or_else(|| Error::invalid("there is no earlier version to go back to"))?;
    start_deploy(&state, &auth, &record, Some(target)).await
}

#[derive(Serialize)]
struct DeployKey {
    public_key: String,
}

async fn deploy_key(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<DeployKey>> {
    auth.require(Section::Deployments, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    let xp_rpc::DeployResponse::Key { public_key } =
        state.agent.deploy(xp_rpc::DeployRequest::DeployKey { owner: record.site.owner.clone() }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(DeployKey { public_key }))
}

#[derive(Deserialize)]
struct StagingBody {
    domain: String,
}

#[derive(Serialize)]
struct StagingAccepted {
    site_id: String,
    job_id: String,
}

/// A copy of a site under another domain: same template, its own account, port and files copied over.
async fn staging_create(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<StagingBody>,
) -> ApiResult<(StatusCode, Json<StagingAccepted>)> {
    auth.require(Section::Sites, Level::Write)?;
    auth.require(Section::Files, Level::Write)?;
    let source = site_of(&state, &id).await?;
    let template = source.template.clone().ok_or_else(|| Error::invalid("this site was not created from a template"))?;
    let values = source
        .template_values
        .as_object()
        .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
        .unwrap_or_default();
    let req = CreateSite { domain: b.domain, aliases: Vec::new(), www: Default::default(), template, values, owner: None };
    let plan = sites::plan_create(&state.store, &state.templates, req, true).await?;
    let params = json!({
        "driver": state.driver().await, "site": plan.site, "template": plan.template, "values": plan.values, "port": plan.app_port,
        "source_owner": source.site.owner, "source_dir": source.site.app_dir(),
    });
    let job_id = state
        .jobs
        .submit(SubmitJob {
            kind: site_jobs::STAGING.into(),
            title: format!("Create a copy of {} as {}", source.site.domains.primary, plan.site.domains.primary),
            params,
            resource: Some(format!("site:{}", plan.site.id)),
            created_by: Some(auth.0.user.id.clone()),
        })
        .await?;
    audit(&state, &auth, "site.staging", ("site", &id), json!({ "domain": plan.site.domains.primary })).await;
    Ok((StatusCode::ACCEPTED, Json(StagingAccepted { site_id: plan.site.id, job_id })))
}
// ---- security center ----------------------------------------------------------------------------------

async fn security_audit(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<xp_rpc::SecurityCheck>>> {
    auth.require(Section::Security, Level::Read)?;
    let xp_rpc::SecurityResponse::Audit { mut checks } = state.agent.slow(150).security(xp_rpc::SecurityRequest::Audit).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    use xp_rpc::CheckStatus::{Fail, Ok as Good, Warn};
    // the panel's own settings
    let users = state.store.list_users().await?;
    let admins: Vec<_> = users.iter().filter(|u| !u.disabled && matches!(u.role.as_str(), "owner" | "admin")).collect();
    let without_2fa = admins.iter().filter(|u| !u.totp_enabled).count();
    checks.push(xp_rpc::SecurityCheck {
        id: "panel_2fa".into(),
        status: if without_2fa == 0 { Good } else { Warn },
        detail: if without_2fa == 0 {
            "every administrator uses two-factor authentication".into()
        } else {
            format!("{without_2fa} administrator(s) have no two-factor authentication")
        },
    });
    checks.push(xp_rpc::SecurityCheck {
        id: "panel_tls".into(),
        status: if state.config.tls { Good } else { Fail },
        detail: if state.config.tls { "the panel is served over HTTPS".into() } else { "the panel is served without HTTPS".into() },
    });
    Ok(Json(checks))
}

async fn f2b_status(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Value>> {
    auth.require(Section::Security, Level::Read)?;
    let xp_rpc::SecurityResponse::Fail2ban { running, jails } = state.agent.security(xp_rpc::SecurityRequest::Fail2banStatus).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(json!({ "running": running, "jails": jails })))
}

#[derive(Deserialize)]
struct UnbanBody {
    ip: String,
}

async fn f2b_unban(State(state): State<AppState>, auth: Authed, Json(b): Json<UnbanBody>) -> ApiResult<StatusCode> {
    auth.require(Section::Security, Level::Manage)?;
    state.agent.security(xp_rpc::SecurityRequest::Unban { ip: b.ip.clone() }).await?;
    audit(&state, &auth, "fail2ban.unban", ("ip", &b.ip), json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}
// ---- monitoring --------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct HistoryQuery {
    hours: Option<i64>,
}

async fn mon_history(State(state): State<AppState>, auth: Authed, Query(q): Query<HistoryQuery>) -> ApiResult<Json<Vec<xp_store::Sample>>> {
    auth.require(Section::Monitoring, Level::Read)?;
    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 14);
    // about 240 points whatever the range
    let bucket = (hours * 3600 / 240).max(60);
    Ok(Json(state.store.samples(xp_core::now_ts() - hours * 3600, bucket).await?))
}

async fn mon_alerts(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Vec<xp_store::AlertRow>>> {
    auth.require(Section::Monitoring, Level::Read)?;
    Ok(Json(state.store.alerts(50).await?))
}

async fn mon_config(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<crate::monitor::AlertConfig>> {
    auth.require(Section::Monitoring, Level::Read)?;
    Ok(Json(crate::monitor::load_config(&state).await?))
}

async fn mon_config_set(
    State(state): State<AppState>,
    auth: Authed,
    Json(cfg): Json<crate::monitor::AlertConfig>,
) -> ApiResult<StatusCode> {
    auth.require(Section::Monitoring, Level::Manage)?;
    let cfg = crate::monitor::AlertConfig { webhook: cfg.webhook.filter(|w| !w.trim().is_empty()), ..cfg };
    cfg.validate()?;
    state.store.set_setting(crate::monitor::SETTING, &serde_json::to_string(&cfg)?).await?;
    audit(&state, &auth, "monitoring.config", ("monitoring", "alerts"), json!({ "enabled": cfg.enabled })).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a test message to the configured webhook.
async fn mon_test(State(state): State<AppState>, auth: Authed) -> ApiResult<StatusCode> {
    auth.require(Section::Monitoring, Level::Manage)?;
    let cfg = crate::monitor::load_config(&state).await?;
    let url = cfg.webhook.filter(|u| !u.is_empty()).ok_or_else(|| Error::invalid("save a webhook address first"))?;
    state.agent.security(xp_rpc::SecurityRequest::Notify { url, text: "ExtraPanel: test message".into() }).await?;
    Ok(StatusCode::NO_CONTENT)
}
// ---- docker apps -----------------------------------------------------------------------------------------

#[derive(Serialize)]
struct AppView {
    #[serde(flatten)]
    app: xp_rpc::DockerApp,
    container: Option<xp_rpc::DockerContainer>,
}

#[derive(Serialize)]
struct AppList {
    /// Docker is installed and its daemon answers.
    available: bool,
    apps: Vec<AppView>,
}

async fn docker_list(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<AppList>> {
    auth.require(Section::Docker, Level::Read)?;
    let xp_rpc::DockerResponse::Status { available, containers } = state.agent.docker(xp_rpc::DockerRequest::Status).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    let apps =
        xp_rpc::DOCKER_APPS.iter().map(|a| AppView { app: *a, container: containers.iter().find(|c| c.app == a.id).cloned() }).collect();
    Ok(Json(AppList { available, apps }))
}

#[derive(Deserialize)]
struct InstallApp {
    /// Optional: publish the app under this domain through a reverse-proxy site.
    domain: Option<String>,
}

async fn docker_install(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<InstallApp>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Docker, Level::Manage)?;
    xp_rpc::docker_app(&id).ok_or_else(|| Error::not_found("app"))?;
    let host_port = sites::allocate_port(&state.store).await?;
    let mut params = json!({ "driver": state.driver().await, "app": id, "host_port": host_port });
    let mut resource = "docker".to_string();
    if let Some(domain) = b.domain.filter(|d| !d.trim().is_empty()) {
        auth.require(Section::Sites, Level::Write)?;
        let values =
            [("upstream_host", "127.0.0.1".to_string()), ("upstream_port", host_port.to_string()), ("websocket", "true".to_string())]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
        let req =
            CreateSite { domain, aliases: Vec::new(), www: Default::default(), template: "reverse-proxy".into(), values, owner: None };
        let plan = sites::plan_create(&state.store, &state.templates, req, true).await?;
        resource = format!("site:{}", plan.site.id);
        params["site"] = json!(plan.site);
        params["template"] = json!(plan.template);
        params["values"] = json!(plan.values);
    }
    audit(&state, &auth, "docker.install", ("app", &id), json!({})).await;
    submit(&state, &auth, site_jobs::DOCKER, format!("Install {id}"), resource, params).await
}

async fn docker_control(State(state): State<AppState>, auth: Authed, Path((id, action)): Path<(String, String)>) -> ApiResult<StatusCode> {
    auth.require(Section::Docker, Level::Write)?;
    let action = match action.as_str() {
        "start" => xp_rpc::DockerAction::Start,
        "stop" => xp_rpc::DockerAction::Stop,
        "restart" => xp_rpc::DockerAction::Restart,
        _ => return Err(Error::invalid("action must be start, stop or restart").into()),
    };
    state.agent.docker(xp_rpc::DockerRequest::Control { app: id.clone(), action }).await?;
    audit(&state, &auth, "docker.control", ("app", &id), json!({ "action": format!("{action:?}") })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RemoveQuery {
    #[serde(default)]
    purge: bool,
}

async fn docker_remove(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult<StatusCode> {
    auth.require(Section::Docker, Level::Manage)?;
    state.agent.docker(xp_rpc::DockerRequest::Remove { app: id.clone(), purge: q.purge }).await?;
    audit(&state, &auth, "docker.remove", ("app", &id), json!({ "purge": q.purge })).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn docker_logs(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Json<LogText>> {
    auth.require(Section::Docker, Level::Read)?;
    let xp_rpc::DockerResponse::Logs { text } =
        state.agent.docker(xp_rpc::DockerRequest::Logs { app: id, lines: q.lines.unwrap_or(200) }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(LogText { text }))
}
// ---- WordPress ----------------------------------------------------------------------------------------------

fn wordpress_site(record: &SiteRecord) -> Result<(), Error> {
    if record.template.as_deref() != Some("wordpress") {
        return Err(Error::invalid("this is not a WordPress site"));
    }
    Ok(())
}

async fn wp_status(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    auth.require(Section::Sites, Level::Read)?;
    let record = site_of(&state, &id).await?;
    wordpress_site(&record)?;
    let r = state.agent.wordpress(xp_rpc::WpRequest::Status { owner: record.site.owner.clone(), dir: record.site.app_dir() }).await?;
    let xp_rpc::WpResponse::Status { installed, version, core_update, plugins } = r else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(json!({ "installed": installed, "version": version, "core_update": core_update, "plugins": plugins })))
}

#[derive(Deserialize)]
struct WpInstallBody {
    title: String,
    admin_user: String,
    admin_email: String,
    locale: Option<String>,
}

#[derive(Serialize)]
struct WpInstalled {
    job_id: String,
    /// Shown once.
    admin_password: String,
}

async fn wp_install(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<WpInstallBody>,
) -> ApiResult<(StatusCode, Json<WpInstalled>)> {
    auth.require(Section::Sites, Level::Manage)?;
    auth.require(Section::Databases, Level::Write)?;
    let record = site_of(&state, &id).await?;
    wordpress_site(&record)?;
    validate::quoted_text(&b.title, 100)?;
    let slug = record.site.slug.replace('-', "_");
    let db_name: String = format!("wp_{slug}").chars().take(32).collect();
    validate::db_ident(&db_name)?;
    let admin_password = new_password()?;
    let spec = site_jobs::WpInstallSpec {
        url: format!("{}://{}", if record.site.ssl.enabled() { "https" } else { "http" }, record.site.domains.primary),
        title: b.title,
        admin_user: b.admin_user,
        admin_email: b.admin_email,
        locale: b.locale.unwrap_or_else(|| "en_US".into()),
        db_name,
        sealed_db_password: state.auth.key().seal_str(&new_password()?, site_jobs::SEAL_CONTEXT)?,
        sealed_admin_password: state.auth.key().seal_str(&admin_password, site_jobs::SEAL_CONTEXT)?,
    };
    let params = json!({ "driver": record.driver, "site": record.site, "spec": spec });
    audit(&state, &auth, "wordpress.install", ("site", &id), json!({})).await;
    let (status, Json(accepted)) = submit(
        &state,
        &auth,
        site_jobs::WP_INSTALL,
        format!("Install WordPress on {}", record.site.domains.primary),
        format!("site:{id}"),
        params,
    )
    .await?;
    Ok((status, Json(WpInstalled { job_id: accepted.job_id, admin_password })))
}

async fn wp_update(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<(StatusCode, Json<Accepted>)> {
    auth.require(Section::Sites, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    wordpress_site(&record)?;
    audit(&state, &auth, "wordpress.update", ("site", &id), json!({})).await;
    submit(
        &state,
        &auth,
        site_jobs::WP_UPDATE,
        format!("Update WordPress on {}", record.site.domains.primary),
        format!("site:{id}"),
        json!({ "driver": record.driver, "site": record.site }),
    )
    .await
}

#[derive(Deserialize)]
struct WpPasswordBody {
    user: String,
}

async fn wp_password(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(b): Json<WpPasswordBody>,
) -> ApiResult<Json<NewPassword>> {
    auth.require(Section::Sites, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    wordpress_site(&record)?;
    let password = new_password()?;
    state
        .agent
        .wordpress(xp_rpc::WpRequest::ResetPassword {
            owner: record.site.owner.clone(),
            dir: record.site.app_dir(),
            user: b.user,
            password: password.clone(),
        })
        .await?;
    audit(&state, &auth, "wordpress.password", ("site", &id), json!({})).await;
    Ok(Json(NewPassword { password }))
}

// ---- malware scan -------------------------------------------------------------------------------

async fn site_scan(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    auth.require(Section::Security, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    let xp_rpc::SecurityResponse::Scan { engine, findings, truncated } =
        state.agent.slow(3700).security(xp_rpc::SecurityRequest::Scan { owner: record.site.owner.clone() }).await?
    else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    audit(&state, &auth, "security.scan", ("site", &record.site.id), json!({ "findings": findings.len() })).await;
    Ok(Json(json!({ "engine": engine, "findings": findings, "truncated": truncated })))
}

#[derive(Deserialize)]
struct QuarantineBody {
    path: String,
    /// Put a quarantined file back.
    #[serde(default)]
    restore: bool,
}

async fn site_quarantine(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
    Json(body): Json<QuarantineBody>,
) -> ApiResult<StatusCode> {
    auth.require(Section::Security, Level::Manage)?;
    let record = site_of(&state, &id).await?;
    let owner = record.site.owner.clone();
    let req = if body.restore {
        xp_rpc::SecurityRequest::Unquarantine { owner, path: body.path.clone() }
    } else {
        xp_rpc::SecurityRequest::Quarantine { owner, path: body.path.clone() }
    };
    state.agent.security(req).await?;
    audit(
        &state,
        &auth,
        if body.restore { "security.unquarantine" } else { "security.quarantine" },
        ("site", &record.site.id),
        json!({ "path": body.path }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// What installing a component would bring: package names and the versions apt would choose.
async fn stack_plan(State(state): State<AppState>, auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    auth.require(Section::Settings, Level::Manage)?;
    let component = parse_component(&id)?;
    let xp_rpc::StackResponse::Plan { packages, note } = state.agent.slow(150).stack(StackRequest::Plan { component }).await? else {
        return Err(Error::Internal("unexpected agent response".into()).into());
    };
    Ok(Json(json!({ "packages": packages, "note": note })))
}
