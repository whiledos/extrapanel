//! A Model Context Protocol server, so AI agents can look after the panel.
//!
//! Streamable HTTP, JSON responses only: `POST /api/v1/mcp` with a Bearer API token. Every tool checks the
//! same permission the matching REST endpoint does, against the token's own role, so an agent can never
//! do more than the person who created its token could. There is deliberately no tool that deletes
//! anything or runs arbitrary commands: reading, restarting a service and starting a backup is the lot.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use xp_auth::{Level, Section};
use xp_core::Error;
use xp_jobs::SubmitJob;
use xp_rpc::{BackupRequest, BackupResponse, ServiceAction, ServiceUnit};

use crate::ops_jobs;
use crate::session::Authed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/mcp", post(rpc).get(not_allowed))
}

const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Units `list_services` reports on.
const UNITS: &[&str] = &[
    "nginx",
    "apache2",
    "caddy",
    "lshttpd",
    "php8.4-fpm",
    "php8.3-fpm",
    "php8.2-fpm",
    "php8.1-fpm",
    "mariadb",
    "postgresql",
    "redis-server",
    "docker",
    "fail2ban",
    "pdns",
];

async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

struct Tool {
    name: &'static str,
    description: &'static str,
    /// JSON Schema of the arguments.
    schema: fn() -> Value,
    section: Section,
    level: Level,
}

fn none() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn one(name: &'static str, description: &'static str) -> Value {
    json!({ "type": "object", "properties": { name: { "type": "string", "description": description } }, "required": [name], "additionalProperties": false })
}

fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "server_status",
            description: "CPU, memory, disk and network use, uptime, and the system the panel runs on.",
            schema: none,
            section: Section::Dashboard,
            level: Level::Read,
        },
        Tool {
            name: "list_sites",
            description: "All sites with domain, type, web server, HTTPS mode and status.",
            schema: none,
            section: Section::Sites,
            level: Level::Read,
        },
        Tool {
            name: "get_site",
            description: "One site in full, found by its primary domain.",
            schema: || one("domain", "The site's primary domain, such as example.com"),
            section: Section::Sites,
            level: Level::Read,
        },
        Tool {
            name: "list_jobs",
            description: "Recent tasks (creating sites, installs, backups) and how they ended.",
            schema: || json!({ "type": "object", "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 100 } }, "additionalProperties": false }),
            section: Section::Jobs,
            level: Level::Read,
        },
        Tool {
            name: "get_job",
            description: "A task with its steps and the end of its log, to find out why it failed.",
            schema: || one("id", "The task id"),
            section: Section::Jobs,
            level: Level::Read,
        },
        Tool {
            name: "list_services",
            description: "State of the web servers, PHP, databases and other services.",
            schema: none,
            section: Section::Dashboard,
            level: Level::Read,
        },
        Tool {
            name: "restart_service",
            description: "Restart one service, for example nginx or php8.3-fpm.",
            schema: || one("unit", "Service name"),
            section: Section::Settings,
            level: Level::Manage,
        },
        Tool {
            name: "list_databases",
            description: "Databases created through the panel (names and owners, never passwords).",
            schema: none,
            section: Section::Databases,
            level: Level::Read,
        },
        Tool {
            name: "list_dns_zones",
            description: "DNS zones with their provider and record counts.",
            schema: none,
            section: Section::Dns,
            level: Level::Read,
        },
        Tool {
            name: "list_dns_records",
            description: "Records of a zone served by this server.",
            schema: || one("zone", "The zone name, such as example.com"),
            section: Section::Dns,
            level: Level::Read,
        },
        Tool {
            name: "list_backups",
            description: "Backup archives on this server.",
            schema: none,
            section: Section::Backups,
            level: Level::Read,
        },
        Tool {
            name: "create_backup",
            description: "Start a backup of one site's files. Returns the task id.",
            schema: || one("domain", "The site's primary domain"),
            section: Section::Backups,
            level: Level::Write,
        },
    ]
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })).into_response()
}

async fn rpc(State(state): State<AppState>, auth: Authed, Json(msg): Json<Value>) -> Response {
    let id = msg.get("id").cloned();
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return rpc_error(id.unwrap_or(Value::Null), -32600, "invalid request");
    };
    // notifications carry no id and get no answer
    let Some(id) = id else { return StatusCode::ACCEPTED.into_response() };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            let version = PROTOCOLS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOLS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "extrapanel", "version": xp_core::VERSION },
                "instructions": "Manage this ExtraPanel server. Tools only do what the token's role allows.",
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            // only what this token may use is offered
            let list: Vec<Value> = tools()
                .into_iter()
                .filter(|t| auth.require(t.section, t.level).is_ok())
                .map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": (t.schema)() }))
                .collect();
            json!({ "tools": list })
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let Some(tool) = tools().into_iter().find(|t| t.name == name) else {
                return rpc_error(id, -32602, &format!("unknown tool '{name}'"));
            };
            match auth.require(tool.section, tool.level) {
                Err(_) => tool_result(Err(Error::Forbidden(format!("your token's role may not use {name}")))),
                Ok(()) => tool_result(call(&state, &auth, name, &args).await),
            }
        }
        other => return rpc_error(id, -32601, &format!("method '{other}' is not supported")),
    };
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

/// The MCP shape of a tool's outcome: failures are results the model can read, not protocol errors.
fn tool_result(r: Result<Value, Error>) -> Value {
    match r {
        Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }], "isError": false }),
        Err(e) => json!({ "content": [{ "type": "text", "text": e.detail() }], "isError": true }),
    }
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, Error> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid(format!("'{key}' is required")))
}

async fn find_site(state: &AppState, domain: &str) -> Result<xp_store::SiteRecord, Error> {
    state
        .store
        .list_sites()
        .await?
        .into_iter()
        .find(|r| r.site.domains.primary.eq_ignore_ascii_case(domain))
        .ok_or_else(|| Error::not_found(format!("site {domain}")))
}

async fn call(state: &AppState, auth: &Authed, name: &str, args: &Value) -> Result<Value, Error> {
    match name {
        "server_status" => {
            let host = state.agent.host_info().await.ok();
            Ok(json!({ "panel_version": xp_core::VERSION, "host": host, "metrics": state.metrics.latest() }))
        }
        "list_sites" => {
            let sites = state.store.list_sites().await?;
            Ok(json!(
                sites
                    .iter()
                    .map(|r| json!({
                        "domain": r.site.domains.primary,
                        "aliases": r.site.domains.aliases,
                        "type": r.site.kind,
                        "web_server": r.driver,
                        "https": r.site.ssl.mode,
                        "status": r.status,
                        "error": r.error,
                    }))
                    .collect::<Vec<_>>()
            ))
        }
        "get_site" => {
            let mut record = find_site(state, arg(args, "domain")?).await?;
            // password hashes never leave the panel
            if let Some(ba) = &mut record.site.access.basic_auth {
                ba.users.iter_mut().for_each(|u| u.hash.clear());
            }
            Ok(serde_json::to_value(record)?)
        }
        "list_jobs" => {
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(20).clamp(1, 100);
            Ok(serde_json::to_value(state.store.list_jobs(limit).await?)?)
        }
        "get_job" => {
            let id = arg(args, "id")?;
            let job = state.store.job(id).await?.ok_or_else(|| Error::not_found("job"))?;
            let steps = state.store.job_steps(id).await?;
            let logs = state.store.job_logs(id, 0, 500).await?;
            let tail: Vec<_> = logs.iter().rev().take(40).rev().collect();
            Ok(json!({ "job": job, "steps": steps, "log_tail": tail }))
        }
        "list_services" => {
            let mut out = Vec::new();
            for unit in UNITS {
                if let Ok(s) = state.agent.service(ServiceUnit::parse(unit).map_err(Error::invalid)?, ServiceAction::Status).await {
                    if s.active || s.enabled || s.state == "failed" {
                        out.push(json!({ "unit": unit, "state": s.state, "enabled": s.enabled }));
                    }
                }
            }
            Ok(json!(out))
        }
        "restart_service" => {
            let unit = ServiceUnit::parse(arg(args, "unit")?).map_err(Error::invalid)?;
            let s = state.agent.service(unit.clone(), ServiceAction::Restart).await?;
            let _ = state
                .store
                .append_audit(&xp_store::AuditEntry {
                    actor_id: Some(auth.0.user.id.clone()),
                    actor_name: auth.0.user.username.clone(),
                    action: "service.control".into(),
                    target_type: Some("service".into()),
                    target_id: Some(unit.as_str().into()),
                    detail: Some(json!({ "action": "restart", "via": "mcp" })),
                    success: true,
                    ..Default::default()
                })
                .await;
            Ok(json!({ "unit": unit.as_str(), "state": s.state }))
        }
        "list_databases" => Ok(serde_json::to_value(state.store.list_databases().await?)?),
        "list_dns_zones" => {
            let mut out = Vec::new();
            for z in state.store.list_zones().await? {
                out.push(json!({ "zone": z.name, "provider": z.kind, "records": state.store.record_count(&z.id).await? }));
            }
            Ok(json!(out))
        }
        "list_dns_records" => {
            let zone = arg(args, "zone")?.trim_end_matches('.').to_ascii_lowercase();
            let z = state.store.list_zones().await?.into_iter().find(|z| z.name == zone).ok_or_else(|| Error::not_found("zone"))?;
            if z.kind != "local" {
                return Err(Error::invalid(format!("{} is managed at {}; use that provider's tools for its records", z.name, z.kind)));
            }
            let rows = state.store.zone_records(&z.id).await?;
            Ok(json!(
                rows.iter()
                    .map(|r| json!({ "name": r.name, "type": r.rtype, "value": r.content, "ttl": r.ttl, "priority": r.priority }))
                    .collect::<Vec<_>>()
            ))
        }
        "list_backups" => match state.agent.backup(BackupRequest::List).await? {
            BackupResponse::List { backups } => Ok(serde_json::to_value(backups)?),
            _ => Err(Error::Internal("unexpected agent response".into())),
        },
        "create_backup" => {
            let record = find_site(state, arg(args, "domain")?).await?;
            let job_id = state
                .jobs
                .submit(SubmitJob {
                    kind: ops_jobs::BACKUP_CREATE.into(),
                    title: format!("Back up {}", record.site.domains.primary),
                    params: json!({ "slug": record.site.slug, "owner": record.site.owner }),
                    resource: Some(format!("backup:{}", record.site.slug)),
                    created_by: Some(auth.0.user.id.clone()),
                })
                .await?;
            Ok(json!({ "job_id": job_id, "note": "started; follow it with get_job" }))
        }
        other => Err(Error::not_found(format!("tool {other}"))),
    }
}
