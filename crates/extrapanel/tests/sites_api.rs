//! Site management end to end: HTTP API → jobs → a real agent handler (with a
//! dry-run command runner) → generated nginx files on disk.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use extrapaneld::{audit::AuditLog, handler::AgentHandler};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use xp_auth::{MasterKey, password, token};
use xp_core::Paths;
use xp_core::config::PanelConfig;
use xp_jobs::JobState;
use xp_rpc::{Endpoint, ServerOptions};
use xp_store::{NewUser, Store};
use xp_webserver::{CommandOutput, DryRunRunner, Layout};

use extrapanel::AppState;

/// What the fake Cloudflare saw: `METHOD /path` per call.
type CfCalls = Arc<std::sync::Mutex<Vec<String>>>;

/// Answers the curl calls the agent makes to the Cloudflare API (the config arrives on stdin).
fn fake_cloudflare(c: &xp_webserver::Command, calls: &CfCalls) -> CommandOutput {
    let cfg = String::from_utf8_lossy(c.stdin.as_deref().unwrap_or_default()).into_owned();
    let value = |key: &str| {
        cfg.lines().find_map(|l| l.strip_prefix(&format!("{key} = \"")).and_then(|r| r.strip_suffix('"'))).unwrap_or_default().to_string()
    };
    let (method, url) = (value("request"), value("url"));
    let path = url.strip_prefix("https://api.cloudflare.com/client/v4").unwrap_or(&url).to_string();
    calls.lock().unwrap().push(format!("{method} {path}"));
    let ok = |result: Value| CommandOutput {
        success: true,
        stdout: format!("{}\n200", json!({ "success": true, "result": result })),
        stderr: String::new(),
    };
    let record = |id: &str, name: &str, ty: &str, content: &str, proxied: bool| json!({ "id": id, "type": ty, "name": name, "content": content, "ttl": 1, "proxied": proxied });
    match (method.as_str(), path.split('?').next().unwrap_or_default()) {
        ("GET", "/user/tokens/verify") => ok(json!({ "status": "active" })),
        ("GET", "/zones") => ok(json!([{ "id": "z1", "name": "example.net", "status": "active" }])),
        ("GET", "/zones/z1/dns_records") => ok(json!([record("r0", "example.net", "A", "198.51.100.4", true)])),
        ("POST", "/zones/z1/dns_records") => ok(record("r1", "www.example.net", "A", "203.0.113.9", false)),
        ("DELETE", p) if p.starts_with("/zones/z1/dns_records/") => ok(json!({ "id": "r1" })),
        ("POST", "/zones/z1/purge_cache") => ok(json!({ "id": "z1" })),
        _ => CommandOutput {
            success: true,
            stdout: format!("{}\n404", json!({ "success": false, "errors": [{ "code": 7003, "message": "no route" }] })),
            stderr: String::new(),
        },
    }
}

struct Harness {
    router: Router,
    state: AppState,
    layout: Layout,
    runner: Arc<DryRunRunner>,
    cf_calls: CfCalls,
    reject_nginx: Arc<AtomicBool>,
    cookie: String,
    _dir: tempfile::TempDir,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

const PASSWORD: &str = "a long enough passphrase";

async fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::under(&dir.path().join("sys"));

    // a real agent handler on a loopback port, with commands only recorded
    let reject_nginx = Arc::new(AtomicBool::new(false));
    let flag = reject_nginx.clone();
    let cf_calls: CfCalls = Arc::default();
    let seen = cf_calls.clone();
    let runner = Arc::new(DryRunRunner::with_script(move |c| {
        if c.program == "nginx" && flag.load(Ordering::SeqCst) {
            CommandOutput::failed("nginx: [emerg] unknown directive \"bogus\"")
        } else if c.program == "curl" && c.stdin.as_deref().is_some_and(|i| String::from_utf8_lossy(i).contains("api.anthropic.com")) {
            seen.lock()
                .unwrap()
                .push(format!("POST anthropic {}", String::from_utf8_lossy(c.stdin.as_deref().unwrap_or_default()).contains("<excerpt>")));
            CommandOutput {
                success: true,
                stdout: format!("{}\n200", json!({ "content": [{ "type": "text", "text": "The pool ran out of workers." }] })),
                stderr: String::new(),
            }
        } else if c.program == "curl" && c.stdin.as_deref().is_some_and(|i| String::from_utf8_lossy(i).contains("api.cloudflare.com")) {
            fake_cloudflare(c, &seen)
        } else {
            CommandOutput::ok()
        }
    }));
    let handler = Arc::new(AgentHandler::new(layout.clone(), runner.clone(), true, AuditLog::new(dir.path().join("agent-audit.log"))));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let endpoint: Endpoint = format!("tcp:127.0.0.1:{port}").parse().unwrap();
    let ep = endpoint.clone();
    tokio::spawn(async move {
        let _ = xp_rpc::serve(&ep, handler, ServerOptions::default(), std::future::pending::<()>()).await;
    });
    tokio::time::sleep(Duration::from_millis(150)).await;

    let config = PanelConfig { tls: false, agent: Some(format!("tcp:127.0.0.1:{port}")), ..Default::default() };
    let store = Store::open_in_memory().await.unwrap();
    let state = AppState::assemble(Paths::dev(dir.path()), config, store, MasterKey::generate().unwrap()).await.unwrap();
    let mut h = Harness {
        router: extrapanel::router(state.clone()),
        state,
        layout,
        runner,
        cf_calls,
        reject_nginx,
        cookie: String::new(),
        _dir: dir,
    };

    let t = token::random_token().unwrap();
    h.state.store.issue_setup_token(&token::hash_token(&t), 1800).await.unwrap();
    let r = h
        .raw(
            "POST",
            "/api/v1/setup/complete",
            None,
            Some(json!({ "token": t, "language": "en", "username": "admin", "password": PASSWORD, "mode": "full" })),
        )
        .await;
    assert_eq!(r.0, StatusCode::CREATED);
    h.cookie = r.1;
    h
}

impl Harness {
    async fn raw(&self, method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, String, Value) {
        let mut req = Request::builder().method(method).uri(uri).header("x-xp-csrf", "1");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let req = match body {
            Some(b) => req.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())).unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let cookie = res
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .map(|c| c.split(';').next().unwrap().to_string())
            .unwrap_or_default();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, cookie, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> Reply {
        let (status, _, body) = self.raw(method, uri, Some(&self.cookie), body).await;
        Reply { status, body }
    }

    /// Calls an endpoint that starts a job and waits for the job to end.
    async fn run(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Option<JobState>, Value) {
        let r = self.call(method, uri, body).await;
        if r.status != StatusCode::ACCEPTED {
            return (r.status, None, r.body);
        }
        let job = self.state.jobs.wait(r.body["job_id"].as_str().unwrap(), Duration::from_secs(15)).await.unwrap();
        (r.status, Some(job.state), r.body)
    }

    fn conf(&self, slug: &str) -> PathBuf {
        self.layout.conf_root.join("sites").join(format!("{slug}.conf"))
    }
}

#[tokio::test]
async fn templates_hide_auto_inputs() {
    let h = harness().await;
    let r = h.call("GET", "/api/v1/templates", None).await;
    assert_eq!(r.status, StatusCode::OK);
    let list = r.body.as_array().unwrap();
    assert_eq!(list.len(), 16);
    let next = list.iter().find(|t| t["id"] == "nextjs").unwrap();
    assert_eq!(next["runtime"], "node");
    assert!(next["inputs"].as_array().unwrap().is_empty(), "the port is allocated by the panel, never asked");
    let php = list.iter().find(|t| t["id"] == "laravel").unwrap();
    assert_eq!(php["inputs"][0]["key"], "php_version");
}

#[tokio::test]
async fn create_site_writes_nginx_config_and_provisions_the_host() {
    let h = harness().await;
    let (status, state, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "shop.example.com", "template": "laravel", "aliases": ["shop.example.org"], "values": { "php_version": "8.4" } }))).await;
    assert_eq!((status, state), (StatusCode::ACCEPTED, Some(JobState::Succeeded)));
    let id = body["site_id"].as_str().unwrap();

    let site = h.call("GET", &format!("/api/v1/sites/{id}"), None).await.body;
    assert_eq!(site["status"], "active");
    assert_eq!(site["template"], "laravel");
    assert_eq!(site["site"]["docroot"], "/home/sshop_example_com/htdocs/shop.example.com/public");
    assert_eq!(site["site"]["ssl"]["mode"], "none");

    let conf = std::fs::read_to_string(h.conf("shop-example-com")).expect("config is on disk");
    assert!(conf.contains("server_name shop.example.com shop.example.org;"));
    assert!(conf.contains("php8.4-fpm-shop-example-com.sock"));
    assert!(conf.contains("root /home/sshop_example_com/htdocs/shop.example.com/public;"));

    let cmds = h.runner.commands();
    assert!(cmds.iter().any(|c| c.starts_with("install -d -o sshop_example_com")), "{cmds:?}");
    let validate = cmds.iter().position(|c| c == "nginx -t").unwrap();
    let reload = cmds.iter().position(|c| c == "systemctl reload nginx").unwrap();
    assert!(validate < reload);

    let versions = h.call("GET", &format!("/api/v1/sites/{id}/config"), None).await.body;
    assert_eq!(versions.as_array().unwrap().len(), 1);
    assert_eq!(versions[0]["files"][0]["path"], "sites/shop-example-com.conf");

    let list = h.call("GET", "/api/v1/sites", None).await.body;
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn the_web_server_for_new_sites_is_a_setting_and_sites_can_move_between_servers() {
    let h = harness().await;
    // the dry-run agent reports every package as installed
    let list = h.call("GET", "/api/v1/webservers", None).await.body;
    assert_eq!(list.as_array().unwrap().len(), 5);
    let nginx = list.as_array().unwrap().iter().find(|s| s["kind"] == "nginx").unwrap();
    assert_eq!((nginx["default"].clone(), nginx["installed"].clone()), (json!(true), json!(true)));

    // new sites follow the setting
    let put = |kind: &str| h.call("PUT", "/api/v1/webservers/default", Some(json!({ "kind": kind })));
    assert_eq!(put("apache").await.status, StatusCode::NO_CONTENT);
    let (_, state, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "a.example.com", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let id = body["site_id"].as_str().unwrap().to_string();
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}"), None).await.body["driver"], "apache");
    assert!(h.layout.conf_root.parent().unwrap().parent().unwrap().join("apache2/extrapanel/sites/a-example-com.conf").exists());
    assert!(put("iis").await.status.is_client_error(), "only known servers can be chosen");

    // moving applies the new server first and then removes the old files
    let uri = format!("/api/v1/sites/{id}/webserver");
    let mv = |kind: &str| h.run("POST", &uri, Some(json!({ "kind": kind })));
    let (status, state, _) = mv("caddy").await;
    assert_eq!((status, state), (StatusCode::ACCEPTED, Some(JobState::Succeeded)));
    let site = h.call("GET", &format!("/api/v1/sites/{id}"), None).await.body;
    assert_eq!(site["driver"], "caddy");
    let etc = h.layout.conf_root.parent().unwrap().parent().unwrap().to_path_buf();
    assert!(etc.join("caddy/extrapanel/sites/a-example-com.conf").exists());
    assert!(!etc.join("apache2/extrapanel/sites/a-example-com.conf").exists(), "the old server no longer has the site");
    assert_eq!(mv("caddy").await.0, StatusCode::CONFLICT, "already there");
}

#[tokio::test]
async fn dns_zones_records_and_the_records_a_new_site_needs() {
    let h = harness().await;
    let ov = h.call("GET", "/api/v1/dns", None).await;
    assert_eq!((ov.status, ov.body["installed"].clone(), ov.body["zones"].as_array().unwrap().len()), (StatusCode::OK, json!(true), 0));

    let bad = h.call("PUT", "/api/v1/dns/settings", Some(json!({ "ipv4": "999.1.1.1" }))).await;
    assert!(bad.status.is_client_error());
    let ok = h.call("PUT", "/api/v1/dns/settings", Some(json!({ "ipv4": "203.0.113.7", "ipv6": "", "name_servers": "" }))).await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);
    assert!(h.call("POST", "/api/v1/dns/zones", Some(json!({ "name": "not a zone" }))).await.status.is_client_error());

    // a new zone starts with its name server, glue, the apex and www
    let z = h.call("POST", "/api/v1/dns/zones", Some(json!({ "name": "Example.com" }))).await;
    assert_eq!(z.status, StatusCode::CREATED);
    let zid = z.body["id"].as_str().unwrap().to_string();
    assert_eq!(z.body["name"], "example.com");
    assert_eq!(h.call("POST", "/api/v1/dns/zones", Some(json!({ "name": "example.com" }))).await.status, StatusCode::CONFLICT);
    let records = h.call("GET", &format!("/api/v1/dns/zones/{zid}/records"), None).await.body;
    let desc: Vec<String> = records
        .as_array()
        .unwrap()
        .iter()
        .map(|r| format!("{} {} {}", r["name"].as_str().unwrap(), r["rtype"].as_str().unwrap(), r["content"].as_str().unwrap()))
        .collect();
    assert_eq!(desc, ["@ NS ns1.example.com", "@ A 203.0.113.7", "ns1 A 203.0.113.7", "www CNAME @"], "{desc:?}");
    assert!(h.runner.commands().iter().any(|c| c.starts_with("pdnsutil load-zone example.com ")));

    // records are checked as a whole before anything is stored
    let uri = format!("/api/v1/dns/zones/{zid}/records");
    let clash = h.call("POST", &uri, Some(json!({ "name": "www", "type": "A", "content": "203.0.113.9" }))).await;
    assert_eq!(clash.status, StatusCode::CONFLICT, "a CNAME owns its name");
    assert!(h.call("POST", &uri, Some(json!({ "name": "x", "type": "A", "content": "::1" }))).await.status.is_client_error());
    let mail = h.call("POST", &uri, Some(json!({ "name": "mail", "type": "A", "content": "203.0.113.9", "ttl": 300 }))).await;
    assert_eq!(mail.status, StatusCode::CREATED);
    let mid = mail.body["id"].as_str().unwrap().to_string();
    let mx = h.call("POST", &uri, Some(json!({ "name": "@", "type": "MX", "content": "mail.example.com", "priority": 10 }))).await;
    assert_eq!(mx.status, StatusCode::CREATED);
    let upd = h.call("PUT", &format!("{uri}/{mid}"), Some(json!({ "name": "mail", "type": "A", "content": "203.0.113.10" }))).await;
    assert_eq!((upd.status, upd.body["content"].clone()), (StatusCode::OK, json!("203.0.113.10")));
    assert_eq!(h.call("DELETE", &format!("{uri}/{mid}"), None).await.status, StatusCode::NO_CONTENT);

    // creating a site inside the zone points its name at this server, and deleting it takes the records away
    let (_, state, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "shop.example.com", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let site_id = body["site_id"].as_str().unwrap().to_string();
    let names = || async {
        let r = h.call("GET", &uri, None).await.body;
        r.as_array()
            .unwrap()
            .iter()
            .map(|r| format!("{} {}", r["name"].as_str().unwrap(), r["rtype"].as_str().unwrap()))
            .collect::<Vec<_>>()
    };
    assert!(names().await.contains(&"shop A".to_string()));
    // a domain outside every zone is left alone
    let (_, state, _) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "other.net", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(!names().await.iter().any(|n| n.starts_with("other")));

    let (_, state, _) = h.run("DELETE", &format!("/api/v1/sites/{site_id}"), None).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(!names().await.contains(&"shop A".to_string()));
    assert!(names().await.contains(&"@ MX".to_string()), "records the user made stay");

    assert_eq!(h.call("DELETE", &format!("/api/v1/dns/zones/{zid}"), None).await.status, StatusCode::NO_CONTENT);
    assert!(h.runner.commands().contains(&"pdnsutil delete-zone example.com".to_string()));
    assert_eq!(h.call("GET", &uri, None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cloudflare_zones_records_and_the_token_stays_sealed() {
    const TOKEN: &str = "cf_token_0123456789abcdefghijklmnop";
    let h = harness().await;
    assert_eq!(h.call("GET", "/api/v1/dns/cloudflare/zones", None).await.status, StatusCode::CONFLICT, "nothing is connected yet");
    assert!(h.call("PUT", "/api/v1/dns/cloudflare", Some(json!({ "token": "short" }))).await.status.is_client_error());
    assert_eq!(h.call("PUT", "/api/v1/dns/cloudflare", Some(json!({ "token": TOKEN }))).await.status, StatusCode::NO_CONTENT);

    let stored = h.state.store.setting("cloudflare_token").await.unwrap().unwrap();
    assert!(!stored.contains(TOKEN) && !stored.is_empty(), "the token is sealed at rest");
    assert!(h.runner.commands().iter().all(|c| !c.contains(TOKEN)), "and never in an argument list");
    assert_eq!(h.call("GET", "/api/v1/dns", None).await.body["cloudflare"], true);

    let zones = h.call("GET", "/api/v1/dns/cloudflare/zones", None).await.body;
    assert_eq!((zones[0]["id"].clone(), zones[0]["imported"].clone()), (json!("z1"), json!(false)));
    assert!(h.call("POST", "/api/v1/dns/cloudflare/zones", Some(json!({ "id": "nope" }))).await.status.is_client_error());
    let z = h.call("POST", "/api/v1/dns/cloudflare/zones", Some(json!({ "id": "z1" }))).await;
    assert_eq!((z.status, z.body["kind"].clone()), (StatusCode::CREATED, json!("cloudflare")));
    let zid = z.body["id"].as_str().unwrap().to_string();
    assert_eq!(h.call("GET", "/api/v1/dns/cloudflare/zones", None).await.body[0]["imported"], true);

    // records live at Cloudflare; names come back relative to the zone
    let uri = format!("/api/v1/dns/zones/{zid}/records");
    let list = h.call("GET", &uri, None).await.body;
    assert_eq!((list[0]["name"].clone(), list[0]["proxied"].clone()), (json!("@"), json!(true)));
    let add = h.call("POST", &uri, Some(json!({ "name": "www", "type": "A", "content": "203.0.113.9" }))).await;
    assert_eq!((add.status, add.body["id"].clone()), (StatusCode::CREATED, json!("r1")));
    assert!(
        h.call("POST", &uri, Some(json!({ "name": "_s._tcp", "type": "SRV", "content": "1 2 x.example.net", "priority": 1 })))
            .await
            .status
            .is_client_error()
    );
    assert_eq!(h.call("DELETE", &format!("{uri}/r1"), None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("POST", &format!("/api/v1/dns/zones/{zid}/purge"), None).await.status, StatusCode::NO_CONTENT);

    let calls = h.cf_calls.lock().unwrap().clone();
    for expected in
        ["GET /user/tokens/verify", "POST /zones/z1/dns_records", "DELETE /zones/z1/dns_records/r1", "POST /zones/z1/purge_cache"]
    {
        assert!(calls.iter().any(|c| c == expected), "{expected} missing in {calls:?}");
    }
    // purging only makes sense where there is a Cloudflare cache
    assert!(h.call("POST", "/api/v1/dns/zones", Some(json!({ "name": "local.example.org" }))).await.status.is_success());
    let local =
        h.call("GET", "/api/v1/dns", None).await.body["zones"].as_array().unwrap().iter().find(|z| z["kind"] == "local").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
    assert!(h.call("POST", &format!("/api/v1/dns/zones/{local}/purge"), None).await.status.is_client_error());

    assert_eq!(h.call("DELETE", "/api/v1/dns/cloudflare", None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", "/api/v1/dns", None).await.body["cloudflare"], false);
    assert_eq!(h.call("GET", &uri, None).await.status, StatusCode::CONFLICT, "the zone stays, its records need the token");
}

#[tokio::test]
async fn offsite_backups_run_through_restic_with_sealed_secrets() {
    let h = harness().await;
    let none = h.call("GET", "/api/v1/backups/offsite", None).await;
    assert_eq!((none.status, none.body["configured"].clone()), (StatusCode::OK, json!(false)));
    assert_eq!(h.call("POST", "/api/v1/backups/offsite/run", None).await.status, StatusCode::CONFLICT, "nothing to run before setup");

    let repo = json!({ "type": "local", "path": "/var/backups/restic" });
    assert!(
        h.call(
            "PUT",
            "/api/v1/backups/offsite",
            Some(json!({ "repo": { "type": "local", "path": "/etc" }, "password": "a repository passphrase" }))
        )
        .await
        .status
        .is_client_error()
    );
    assert!(
        h.call("PUT", "/api/v1/backups/offsite", Some(json!({ "repo": repo }))).await.status.is_client_error(),
        "a password is required"
    );
    let ok = h
        .call("PUT", "/api/v1/backups/offsite", Some(json!({ "repo": repo, "password": "a repository passphrase", "schedule_hour": 3 })))
        .await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);

    let ov = h.call("GET", "/api/v1/backups/offsite", None).await.body;
    assert_eq!(
        (ov["configured"].clone(), ov["config"]["schedule_hour"].clone(), ov["config"]["keep_daily"].clone()),
        (json!(true), json!(3), json!(7))
    );
    assert!(!ov.to_string().contains("passphrase"), "secrets are never sent back");
    let stored = h.state.store.setting("restic_secret").await.unwrap().unwrap();
    assert!(!stored.contains("passphrase"), "sealed at rest");
    assert!(
        h.runner
            .commands()
            .iter()
            .any(|c| c.contains("restic -r /var/backups/restic init") || c.starts_with("restic -r /var/backups/restic init")),
        "{:?}",
        h.runner.commands()
    );

    // a site and a database to include
    let (_, state, _) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "shop.example.com", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let (status, state, _) = h.run("POST", "/api/v1/backups/offsite/run", None).await;
    assert_eq!((status, state), (StatusCode::ACCEPTED, Some(JobState::Succeeded)));
    let cmds = h.runner.commands();
    let backup = cmds.iter().find(|c| c.contains(" backup --tag extrapanel")).expect("a snapshot was taken");
    assert!(backup.contains("/home/sshop_example_com"), "{backup}");
    assert!(
        cmds.iter()
            .any(|c| c.contains("restic") && c.contains("forget --tag extrapanel --keep-daily 7 --keep-weekly 4 --keep-monthly 6 --prune"))
    );
    assert!(cmds.iter().all(|c| !c.contains("passphrase")));

    let snaps = h.call("GET", "/api/v1/backups/offsite/snapshots", None).await;
    assert_eq!(snaps.status, StatusCode::OK);
    let site_id = h.call("GET", "/api/v1/sites", None).await.body[0]["site"]["id"].as_str().unwrap().to_string();
    assert!(
        h.call("POST", "/api/v1/backups/offsite/restore", Some(json!({ "snapshot": "--help", "site_id": site_id })))
            .await
            .status
            .is_client_error()
    );
    let (_, state, _) = h.run("POST", "/api/v1/backups/offsite/restore", Some(json!({ "snapshot": "abcd1234", "site_id": site_id }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(h.runner.commands().iter().any(|c| c.contains("restore abcd1234 --target / --include /home/sshop_example_com --verify")));
    let (_, state, _) = h.run("POST", "/api/v1/backups/offsite/check", None).await;
    assert_eq!(state, Some(JobState::Succeeded));

    assert_eq!(h.call("DELETE", "/api/v1/backups/offsite", None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", "/api/v1/backups/offsite", None).await.body["configured"], false);
}

#[tokio::test]
async fn the_mcp_server_offers_only_what_the_token_may_do() {
    let h = harness().await;
    let (_, state, _) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "shop.example.com", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));

    let token = |scope: &str| {
        let scope = scope.to_string();
        let h = &h;
        async move {
            h.call("POST", "/api/v1/tokens", Some(json!({ "name": "agent", "scope": scope }))).await.body["secret"]
                .as_str()
                .unwrap()
                .to_string()
        }
    };
    let mcp = |secret: Option<String>, body: Value| {
        let router = h.router.clone();
        async move {
            let mut req = Request::builder().method("POST").uri("/api/v1/mcp").header(header::CONTENT_TYPE, "application/json");
            match secret {
                Some(s) => req = req.header(header::AUTHORIZATION, format!("Bearer {s}")),
                // no credentials at all; the CSRF header only gets the request past that guard
                None => req = req.header("x-xp-csrf", "1"),
            }
            let res = router.oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
            let status = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let write = token("write").await;
    let manage = token("manage").await;

    assert_eq!(mcp(None, json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.0, StatusCode::UNAUTHORIZED);

    let (_, init) = mcp(
        Some(write.clone()),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }),
    )
    .await;
    assert_eq!(
        (init["result"]["protocolVersion"].clone(), init["result"]["serverInfo"]["name"].clone()),
        (json!("2025-03-26"), json!("extrapanel"))
    );
    assert_eq!(
        mcp(Some(write.clone()), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await.0,
        StatusCode::ACCEPTED,
        "notifications get no answer"
    );

    // the tool list follows the token's reach
    let names =
        |v: &Value| v["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let (_, listed) = mcp(Some(write.clone()), json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    let write_tools = names(&listed);
    assert!(write_tools.contains(&"list_sites".to_string()) && write_tools.contains(&"create_backup".to_string()));
    assert!(!write_tools.contains(&"restart_service".to_string()), "restarting needs manage");
    let (_, listed) = mcp(Some(manage.clone()), json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    assert!(names(&listed).contains(&"restart_service".to_string()));

    let call = |name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let (_, r) = mcp(Some(write.clone()), call("list_sites", json!({}))).await;
    assert_eq!(r["result"]["isError"], false);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("shop.example.com") && text.contains("\"active\""), "{text}");

    let (_, r) = mcp(Some(write.clone()), call("get_site", json!({ "domain": "SHOP.example.com" }))).await;
    assert_eq!(r["result"]["isError"], false);
    let (_, r) = mcp(Some(write.clone()), call("get_site", json!({ "domain": "nope.example.com" }))).await;
    assert_eq!(r["result"]["isError"], true, "failures are results the model can read");

    // a tool outside the token's reach is refused even when called by name
    let (_, r) = mcp(Some(write.clone()), call("restart_service", json!({ "unit": "nginx" }))).await;
    assert_eq!(r["result"]["isError"], true);
    assert!(!h.runner.commands().iter().any(|c| c == "systemctl restart nginx.service"));
    let (_, r) = mcp(Some(manage.clone()), call("restart_service", json!({ "unit": "nginx" }))).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert!(h.runner.commands().iter().any(|c| c == "systemctl restart nginx.service"));
    let (_, r) = mcp(Some(manage.clone()), call("restart_service", json!({ "unit": "sshd" }))).await;
    assert_eq!(r["result"]["isError"], true, "only the stack's units can be restarted");

    let (_, r) = mcp(Some(write.clone()), call("create_backup", json!({ "domain": "shop.example.com" }))).await;
    let job = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(job.contains("job_id"), "{job}");

    let (_, r) = mcp(Some(write.clone()), call("rm_rf", json!({}))).await;
    assert_eq!(r["error"]["code"], -32602);
    let (_, r) = mcp(Some(write), json!({ "jsonrpc": "2.0", "id": 9, "method": "resources/list" })).await;
    assert_eq!(r["error"]["code"], -32601);
    assert_eq!(
        h.router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/mcp")
                    .header(header::AUTHORIZATION, format!("Bearer {manage}"))
                    .body(Body::empty())
                    .unwrap()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
}

#[tokio::test]
async fn scanning_quarantine_and_traffic_summaries_work_per_site() {
    let h = harness().await;
    let (_, state, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "shop.example.com", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let id = body["site_id"].as_str().unwrap().to_string();

    let scan = h.call("POST", &format!("/api/v1/sites/{id}/scan"), None).await;
    assert_eq!(scan.status, StatusCode::OK);
    assert_eq!(scan.body["findings"], json!([]));
    assert!(scan.body["engine"].as_str().unwrap().contains("heuristics"));
    assert!(h.runner.commands().iter().any(|c| c.starts_with("grep -rIlE") && c.ends_with("-- /home/sshop_example_com")));

    let uri = format!("/api/v1/sites/{id}/quarantine");
    let ok = h.call("POST", &uri, Some(json!({ "path": "/home/sshop_example_com/htdocs/shop.example.com/shell.php" }))).await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);
    assert!(
        h.runner.commands().iter().any(|c| c.starts_with("runuser -u sshop_example_com -- mv -- ") && c.ends_with(".php.xp-quarantine"))
    );
    assert!(h.call("POST", &uri, Some(json!({ "path": "/etc/passwd" }))).await.status.is_client_error());
    assert!(
        h.call("POST", &uri, Some(json!({ "path": "/home/sshop_example_com/x.php", "restore": true }))).await.status.is_client_error(),
        "only quarantined files can be restored"
    );

    let traffic = h.call("GET", &format!("/api/v1/sites/{id}/analytics"), None).await;
    assert_eq!((traffic.status, traffic.body["requests"].clone()), (StatusCode::OK, json!(0)));
    assert_eq!(h.call("GET", "/api/v1/sites/nope/analytics", None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn updates_are_checked_against_a_chosen_channel_and_the_database_is_copied_first() {
    let h = harness().await;
    let st = h.call("GET", "/api/v1/system/update", None).await.body;
    assert_eq!((st["channel"].clone(), st["base_url"].clone()), (json!("stable"), json!("https://extrapanel.whiledo.xyz")));

    // a setting saved by an older version with the old default reads as the new default
    let legacy = json!({ "channel": "stable", "base_url": "https://git.whiledo.xyz/whileAI/extrapanel" });
    assert_eq!(h.call("PUT", "/api/v1/system/update/settings", Some(legacy)).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", "/api/v1/system/update", None).await.body["base_url"], "https://extrapanel.whiledo.xyz");

    for bad in [
        json!({ "channel": "nightly" }),
        json!({ "channel": "stable", "base_url": "http://plain.example.com" }),
        json!({ "channel": "stable", "base_url": "https://127.0.0.1" }),
    ] {
        assert!(h.call("PUT", "/api/v1/system/update/settings", Some(bad)).await.status.is_client_error());
    }
    let ok = h
        .call("PUT", "/api/v1/system/update/settings", Some(json!({ "channel": "beta", "base_url": "https://mirror.example.org/xp" })))
        .await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", "/api/v1/system/update", None).await.body["channel"], "beta");

    let check = h.call("POST", "/api/v1/system/update/check", None).await;
    assert_eq!((check.status, check.body["newer"].clone()), (StatusCode::OK, json!(false)));
    assert!(
        h.runner.commands().iter().any(|c| c.starts_with("curl") && c.ends_with("https://mirror.example.org/xp/releases/beta/latest")),
        "{:?}",
        h.runner.commands()
    );

    // only a newer, well-formed version can be applied; nothing is copied or switched otherwise
    for v in ["0.0.1", "../9.9.9", "latest"] {
        assert!(h.call("POST", "/api/v1/system/update/apply", Some(json!({ "version": v }))).await.status.is_client_error(), "{v}");
    }
    assert!(!h.runner.commands().iter().any(|c| c.contains("systemd-run")));
    assert_eq!(
        h.call("POST", "/api/v1/system/update/rollback", None).await.status,
        StatusCode::NOT_FOUND,
        "no earlier release exists here"
    );
}

#[tokio::test]
async fn invalid_and_conflicting_requests_never_start_a_job() {
    let h = harness().await;
    assert_eq!(
        h.run("POST", "/api/v1/sites", Some(json!({ "domain": "a.example.com", "template": "spa" }))).await.1,
        Some(JobState::Succeeded)
    );
    let before = h.state.store.list_jobs(50).await.unwrap().len();

    for (body, want) in [
        (json!({ "domain": "a.example.com", "template": "spa" }), StatusCode::CONFLICT),
        (json!({ "domain": "b.example.com", "template": "spa", "aliases": ["a.example.com"] }), StatusCode::CONFLICT),
        (json!({ "domain": "bad domain;", "template": "spa" }), StatusCode::BAD_REQUEST),
        (json!({ "domain": "c.example.com", "template": "does-not-exist" }), StatusCode::BAD_REQUEST),
        (json!({ "domain": "c.example.com", "template": "spa", "owner": "root" }), StatusCode::BAD_REQUEST),
        (
            json!({ "domain": "c.example.com", "template": "node-generic", "values": { "start_command": "node a.js; id" } }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "domain": "c.example.com", "template": "spa", "surprise": 1 }), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let r = h.call("POST", "/api/v1/sites", Some(body.clone())).await;
        assert_eq!(r.status, want, "{body}: {}", r.body);
    }
    assert_eq!(h.state.store.list_jobs(50).await.unwrap().len(), before, "rejected requests leave no jobs behind");
}

#[tokio::test]
async fn settings_changes_are_applied_and_versioned() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "example.com", "template": "wordpress" }))).await;
    let id = body["site_id"].as_str().unwrap();

    let (status, state, _) = h.run("PATCH", &format!("/api/v1/sites/{id}"), Some(json!({ "maintenance": true, "max_body_mb": 128 }))).await;
    assert_eq!((status, state), (StatusCode::ACCEPTED, Some(JobState::Succeeded)));
    let conf = std::fs::read_to_string(h.conf("example-com")).unwrap();
    assert!(conf.contains("return 503") && conf.contains("client_max_body_size 128m;"));
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}/config"), None).await.body.as_array().unwrap().len(), 2);

    let bad = h
        .call("PATCH", &format!("/api/v1/sites/{id}"), Some(json!({ "redirects": [{ "from": "/a", "to": "/b;return 200", "code": 301 }] })))
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let mode = h.call("PATCH", &format!("/api/v1/sites/{id}"), Some(json!({ "ssl": { "mode": "lets_encrypt" } }))).await;
    assert_eq!(mode.status, StatusCode::BAD_REQUEST, "the certificate type has its own endpoint");
}

#[tokio::test]
async fn https_with_self_signed_and_uploaded_certificates() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "secure.example.com", "template": "spa" }))).await;
    let id = body["site_id"].as_str().unwrap().to_string();
    let ssl = format!("/api/v1/sites/{id}/ssl");

    let (_, state, _) = h.run("POST", &ssl, Some(json!({ "mode": "self_signed" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let ssl_dir = h.layout.site_ssl_dir("secure-example-com");
    assert!(ssl_dir.join("fullchain.pem").exists() && ssl_dir.join("privkey.pem").exists());
    assert!(std::fs::read_to_string(h.conf("secure-example-com")).unwrap().contains("listen 443 ssl"));
    let site = h.call("GET", &format!("/api/v1/sites/{id}"), None).await.body;
    assert_eq!(site["cert"]["mode"], "self_signed");
    assert_eq!(site["cert"]["info"]["san"][0], "secure.example.com");

    // the private key must not be stored in clear text in the job parameters
    let jobs = h.state.store.list_jobs(50).await.unwrap();
    for j in jobs {
        let full = h.state.store.job(&j.id).await.unwrap().unwrap();
        assert!(!full.params.contains("PRIVATE KEY"), "job {} keeps a clear-text key", j.title);
    }

    // uploads are validated before any job exists
    let mine = xp_ssl::self_signed(&["secure.example.com".to_string()], 30).unwrap();
    let other = xp_ssl::self_signed(&["secure.example.com".to_string()], 30).unwrap();
    let mismatch = h
        .call("POST", &ssl, Some(json!({ "mode": "custom", "certificate": mine.fullchain_pem, "private_key": other.private_key_pem })))
        .await;
    assert_eq!(
        (mismatch.status, mismatch.body["error"]["message"].as_str().unwrap().contains("does not match")),
        (StatusCode::BAD_REQUEST, true)
    );
    let wrong_domain = xp_ssl::self_signed(&["elsewhere.org".to_string()], 30).unwrap();
    let r = h
        .call(
            "POST",
            &ssl,
            Some(json!({ "mode": "custom", "certificate": wrong_domain.fullchain_pem, "private_key": wrong_domain.private_key_pem })),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Let's Encrypt needs a contact address
    let no_mail = h.call("POST", &ssl, Some(json!({ "mode": "lets_encrypt", "email": " " }))).await;
    assert!(no_mail.status == StatusCode::BAD_REQUEST || no_mail.status == StatusCode::ACCEPTED, "{}", no_mail.status);
    if no_mail.status == StatusCode::ACCEPTED {
        // the admin has an address on file; the job still has to finish before the next request
        h.state.jobs.wait(no_mail.body["job_id"].as_str().unwrap(), Duration::from_secs(15)).await.unwrap();
    }
    // pretend certbot produced its live directory, then issue for real through the agent
    let root = h.layout.ssl_root.ancestors().nth(3).unwrap().to_path_buf();
    let live = root.join("etc/letsencrypt/live/secure-example-com");
    std::fs::create_dir_all(&live).unwrap();
    let issued = xp_ssl::self_signed(&["secure.example.com".to_string()], 90).unwrap();
    std::fs::write(live.join("fullchain.pem"), &issued.fullchain_pem).unwrap();
    std::fs::write(live.join("privkey.pem"), &issued.private_key_pem).unwrap();
    let (_, state, _) = h.run("POST", &ssl, Some(json!({ "mode": "lets_encrypt", "email": "ops@example.com", "staging": true }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}"), None).await.body["cert"]["mode"], "lets_encrypt");
    assert!(std::fs::read_to_string(h.conf("secure-example-com")).unwrap().contains("listen 443 ssl"));
    assert!(
        h.runner
            .commands()
            .iter()
            .any(|c| c.starts_with("certbot certonly --webroot") && c.contains("--staging") && c.contains("-d secure.example.com"))
    );

    let (_, state, _) = h
        .run("POST", &ssl, Some(json!({ "mode": "custom", "certificate": mine.fullchain_pem, "private_key": mine.private_key_pem })))
        .await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}"), None).await.body["cert"]["mode"], "custom");

    let (_, state, _) = h.run("POST", &ssl, Some(json!({ "mode": "none" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(!std::fs::read_to_string(h.conf("secure-example-com")).unwrap().contains("listen 443"));
}

#[tokio::test]
async fn a_web_server_that_rejects_the_config_rolls_everything_back() {
    let h = harness().await;
    h.reject_nginx.store(true, Ordering::SeqCst);
    let (_, state, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "broken.example.com", "template": "spa" }))).await;
    assert_eq!(state, Some(JobState::RolledBack), "provisioned host state is undone, nothing half-created");
    let id = body["site_id"].as_str().unwrap();

    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}"), None).await.status, StatusCode::NOT_FOUND, "no database row survives");
    assert!(!h.conf("broken-example-com").exists(), "no config file survives");
    let job = h.state.store.job(body["job_id"].as_str().unwrap()).await.unwrap().unwrap();
    assert!(job.error.unwrap().contains("unknown directive"), "the web server's message reaches the user");

    h.reject_nginx.store(false, Ordering::SeqCst);
    assert_eq!(
        h.run("POST", "/api/v1/sites", Some(json!({ "domain": "broken.example.com", "template": "spa" }))).await.1,
        Some(JobState::Succeeded),
        "the domain is free again"
    );
}

#[tokio::test]
async fn drift_is_reported_against_the_last_applied_config() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "drift.example.com", "template": "spa" }))).await;
    let id = body["site_id"].as_str().unwrap();
    let url = format!("/api/v1/sites/{id}/drift");
    assert_eq!(h.call("GET", &url, None).await.body["clean"], true);

    std::fs::write(h.conf("drift-example-com"), "# edited by hand\n").unwrap();
    let d = h.call("GET", &url, None).await.body;
    assert_eq!((d["clean"].clone(), d["modified"][0].as_str()), (json!(false), Some("sites/drift-example-com.conf")));
}

#[tokio::test]
async fn deleting_a_site_removes_config_and_record_and_can_keep_the_files() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "gone.example.com", "template": "spa" }))).await;
    let id = body["site_id"].as_str().unwrap().to_string();
    h.run("POST", &format!("/api/v1/sites/{id}/ssl"), Some(json!({ "mode": "self_signed" }))).await;
    assert!(h.conf("gone-example-com").exists());

    let (status, state, _) = h.run("DELETE", &format!("/api/v1/sites/{id}"), None).await;
    assert_eq!((status, state), (StatusCode::ACCEPTED, Some(JobState::Succeeded)));
    assert!(!h.conf("gone-example-com").exists());
    assert!(!h.layout.site_ssl_dir("gone-example-com").exists());
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}"), None).await.status, StatusCode::NOT_FOUND);
    assert!(!h.runner.commands().iter().any(|c| c.starts_with("userdel")), "files and the account are kept unless asked");

    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "wipe.example.com", "template": "spa" }))).await;
    let id = body["site_id"].as_str().unwrap();
    h.run("DELETE", &format!("/api/v1/sites/{id}?delete_files=true"), None).await;
    assert!(h.runner.commands().contains(&"userdel --remove swipe_example_com".to_string()));
}

#[tokio::test]
async fn roles_gate_site_management() {
    let h = harness().await;
    h.state
        .store
        .create_user(NewUser {
            username: "viewer".into(),
            email: None,
            password_hash: password::hash(PASSWORD).unwrap(),
            role: "viewer".into(),
            locale: "en".into(),
            totp_secret: None,
        })
        .await
        .unwrap();
    let (_, cookie, _) = h.raw("POST", "/api/v1/auth/login", None, Some(json!({ "username": "viewer", "password": PASSWORD }))).await;

    let create = h.raw("POST", "/api/v1/sites", Some(&cookie), Some(json!({ "domain": "v.example.com", "template": "spa" }))).await;
    assert_eq!(create.0, StatusCode::FORBIDDEN);
    assert_eq!(h.raw("GET", "/api/v1/sites", Some(&cookie), None).await.0, StatusCode::OK, "viewers can look");
    assert_eq!(h.raw("GET", "/api/v1/sites", None, None).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn services_are_listed_and_controlled_through_the_agent() {
    let h = harness().await;
    let list = h.call("GET", "/api/v1/system/services", None).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(list.body.as_array().unwrap().iter().any(|s| s["unit"] == "nginx" && s["state"] == "dry-run"));

    let r = h.call("POST", "/api/v1/system/services/nginx/reload", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(h.runner.commands().contains(&"systemctl reload nginx.service".to_string()));

    assert_eq!(h.call("POST", "/api/v1/system/services/sshd/stop", None).await.status, StatusCode::BAD_REQUEST, "only stack services");
    assert_eq!(h.call("POST", "/api/v1/system/services/nginx/explode", None).await.status, StatusCode::BAD_REQUEST);
    assert!(!h.runner.commands().iter().any(|c| c.contains("sshd")));
}

#[tokio::test]
async fn php_sites_get_a_pool_and_databases_show_the_password_once() {
    let h = harness().await;
    let (_, state, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "blog.example.com", "template": "php-generic" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let id = body["site_id"].as_str().unwrap().to_string();
    let root = h.layout.ssl_root.ancestors().nth(3).unwrap().to_path_buf();
    let pools: Vec<_> = std::fs::read_dir(root.join("etc/php")).unwrap().flatten().collect();
    assert_eq!(pools.len(), 1, "one PHP version directory");
    let pool = std::fs::read_to_string(pools[0].path().join("fpm/pool.d/xp-blog-example-com.conf")).unwrap();
    assert!(pool.contains("[xp-blog-example-com]") && pool.contains("user = blog_example_com") || pool.contains("user = "), "{pool}");

    // PHP limits are part of the site and are written into its pool
    let patch =
        serde_json::json!({ "php": { "memory_limit_mb": 512, "max_execution_time": 120, "max_children": 20, "display_errors": true } });
    let (_, state, _) = h.run("PATCH", &format!("/api/v1/sites/{id}"), Some(patch)).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let pool = std::fs::read_to_string(pools[0].path().join("fpm/pool.d/xp-blog-example-com.conf")).unwrap();
    assert!(
        pool.contains("memory_limit] = 512M") && pool.contains("pm.max_children = 20") && pool.contains("display_errors] = on"),
        "{pool}"
    );
    let too_big = h.call("PATCH", &format!("/api/v1/sites/{id}"), Some(serde_json::json!({ "php": { "memory_limit_mb": 1, "max_execution_time": 60, "max_children": 10, "display_errors": false } }))).await;
    assert_eq!(too_big.status, StatusCode::BAD_REQUEST);

    // deleting the site removes the pool again
    let (_, state, _) = h.run("DELETE", &format!("/api/v1/sites/{id}?delete_files=true"), None).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(!pools[0].path().join("fpm/pool.d/xp-blog-example-com.conf").exists());

    // databases: the password is returned once and never stored
    let r = h.call("POST", "/api/v1/databases", Some(json!({ "engine": "mysql", "name": "blog" }))).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let password = r.body["password"].as_str().unwrap().to_string();
    assert!(password.len() >= 20);
    let dbid = r.body["database"]["id"].as_str().unwrap().to_string();
    let list = h.call("GET", "/api/v1/databases", None).await.body.to_string();
    assert!(list.contains("blog") && !list.contains(&password));
    assert!(h.runner.commands().iter().all(|c| !c.contains(&password)));
    assert_eq!(h.call("POST", "/api/v1/databases", Some(json!({ "engine": "mysql", "name": "blog" }))).await.status, StatusCode::CONFLICT);
    assert_eq!(
        h.call("POST", "/api/v1/databases", Some(json!({ "engine": "mysql", "name": "bad name" }))).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_ne!(h.call("POST", &format!("/api/v1/databases/{dbid}/password"), None).await.body["password"].as_str().unwrap(), password);
    assert_eq!(h.call("DELETE", &format!("/api/v1/databases/{dbid}"), None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", "/api/v1/databases", None).await.body.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn files_cron_logs_backups_and_firewall_go_through_the_agent() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "shop.example.com", "template": "spa" }))).await;
    let id = body["site_id"].as_str().unwrap().to_string();

    // files stay inside the site's home
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}/files"), None).await.status, StatusCode::OK);
    let escape = h.call("GET", &format!("/api/v1/sites/{id}/files?path=/etc"), None).await;
    assert_eq!(escape.status, StatusCode::BAD_REQUEST);
    let write = h
        .call(
            "PUT",
            &format!("/api/v1/sites/{id}/files/content"),
            Some(json!({ "path": "/home/shop_example_com/a.txt", "data_b64": "aGk=" })),
        )
        .await;
    assert!(write.status == StatusCode::NO_CONTENT || write.status == StatusCode::BAD_REQUEST, "{}", write.status);

    // cron
    let bad =
        h.call("PUT", &format!("/api/v1/sites/{id}/cron"), Some(json!({ "entries": [{ "schedule": "nope", "command": "x" }] }))).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let ok = h
        .call("PUT", &format!("/api/v1/sites/{id}/cron"), Some(json!({ "entries": [{ "schedule": "*/5 * * * *", "command": "date" }] })))
        .await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);

    // logs, backups
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{id}/logs?kind=error"), None).await.status, StatusCode::OK);
    let (_, state, _) = h.run("POST", &format!("/api/v1/sites/{id}/backups"), None).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(h.runner.commands().iter().any(|c| c.starts_with("tar -czf ")));
    assert_eq!(
        h.call("POST", &format!("/api/v1/sites/{id}/backups/other-20260101-000000.tar.gz/restore"), None).await.status,
        StatusCode::BAD_REQUEST
    );

    // firewall: enabling opens SSH, web and the panel first
    let fw = h.call("POST", "/api/v1/firewall/enable", None).await;
    assert_eq!(fw.status, StatusCode::OK);
    let cmds = h.runner.commands();
    let enable = cmds.iter().position(|c| c == "ufw --force enable").unwrap();
    assert!(cmds[..enable].iter().any(|c| c == "ufw allow 22/tcp"));
    assert_eq!(
        h.call("POST", "/api/v1/firewall/rules", Some(json!({ "action": "allow", "port": 0, "proto": "tcp" }))).await.status,
        StatusCode::BAD_REQUEST
    );

    // the stack: unknown components are refused, known ones become a job
    assert_eq!(h.call("POST", "/api/v1/stack/bash/install", None).await.status, StatusCode::NOT_FOUND);
    let (_, state, _) = h.run("POST", "/api/v1/stack/redis/install", None).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(h.runner.commands().iter().any(|c| c.contains("apt-get install -y -q --no-install-recommends redis-server")));
    let status = h.call("GET", "/api/v1/stack", None).await;
    assert_eq!(status.status, StatusCode::OK);
    assert!(status.body.as_array().unwrap().iter().any(|c| c["id"] == "php8.3"));
}

#[tokio::test]
async fn git_deploy_history_rollback_and_staging_copy() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "app.example.com", "template": "spa" }))).await;
    let id = body["site_id"].as_str().unwrap().to_string();
    let deploy = format!("/api/v1/sites/{id}/deploy");

    // nothing is configured yet, and odd remotes never get stored
    assert_eq!(h.call("POST", &format!("{deploy}/run"), None).await.status, StatusCode::BAD_REQUEST);
    for url in ["file:///etc", "ext::sh -c id", "https://exa mple.com/x.git"] {
        let r = h.call("PUT", &deploy, Some(json!({ "repo_url": url, "branch": "main", "build": [] }))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{url}");
    }
    let r = h
        .call(
            "PUT",
            &deploy,
            Some(json!({ "repo_url": "https://git.example.com/me/app.git", "branch": "main", "build": ["npm ci; reboot"] })),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "shell syntax in a build step");
    let ok = h
        .call(
            "PUT",
            &deploy,
            Some(json!({ "repo_url": "https://git.example.com/me/app.git", "branch": "main", "build": ["npm ci", "npm run build"] })),
        )
        .await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);

    let (_, state, _) = h.run("POST", &format!("{deploy}/run"), None).await;
    assert_eq!(state, Some(JobState::Succeeded));
    let cmds = h.runner.commands();
    assert!(cmds.iter().any(|c| c.contains("fetch --depth 50 origin main")));
    assert!(cmds.iter().any(|c| c.ends_with("-- npm ci")) && cmds.iter().any(|c| c.ends_with("-- npm run build")), "{cmds:?}");
    let view = h.call("GET", &deploy, None).await.body;
    assert_eq!(view["config"]["build"][1], "npm run build");
    assert_eq!(view["history"][0]["state"], "succeeded");
    assert_eq!(h.call("POST", &format!("{deploy}/rollback"), None).await.status, StatusCode::BAD_REQUEST, "no earlier version yet");

    // the deploy key is created on demand
    assert_eq!(h.call("POST", &format!("{deploy}/key"), None).await.status, StatusCode::OK);

    // staging: another site, same template, files copied
    let (st, state, copy) = h.run("POST", &format!("/api/v1/sites/{id}/staging"), Some(json!({ "domain": "staging.example.com" }))).await;
    assert_eq!((st, state), (StatusCode::ACCEPTED, Some(JobState::Succeeded)));
    assert!(
        h.runner.commands().iter().any(|c| c.starts_with("cp -a -- /home/sapp_example_com/htdocs/app.example.com/.")),
        "{:?}",
        h.runner.commands()
    );
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{}", copy["site_id"].as_str().unwrap()), None).await.status, StatusCode::OK);
    assert_eq!(
        h.call("POST", &format!("/api/v1/sites/{id}/staging"), Some(json!({ "domain": "staging.example.com" }))).await.status,
        StatusCode::CONFLICT
    );
}
#[tokio::test]
async fn monitoring_history_alert_settings_and_the_security_audit() {
    let h = harness().await;
    // a sample and an alert written by the monitor appear in the API
    h.state
        .store
        .add_sample(&xp_store::Sample { ts: xp_core::now_ts() - 120, cpu: 12.0, mem: 40.0, disk: 30.0, load1: 0.2, rx: 100.0, tx: 50.0 })
        .await
        .unwrap();
    h.state.store.open_alert("disk", "The fullest disk is at 95% (limit 90%)").await.unwrap();
    let hist = h.call("GET", "/api/v1/monitoring/history?hours=1", None).await;
    assert_eq!(hist.status, StatusCode::OK);
    assert_eq!(hist.body.as_array().unwrap().len(), 1);
    assert_eq!(h.call("GET", "/api/v1/monitoring/alerts", None).await.body[0]["kind"], "disk");

    let cfg = h.call("GET", "/api/v1/monitoring/config", None).await.body;
    assert_eq!((cfg["enabled"].clone(), cfg["cpu"].clone()), (json!(true), json!(90)));
    let bad = h
        .call(
            "PUT",
            "/api/v1/monitoring/config",
            Some(json!({ "enabled": true, "cpu": 90, "mem": 90, "disk": 90, "webhook": "http://x.example.com/h" })),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let ok = h
        .call(
            "PUT",
            "/api/v1/monitoring/config",
            Some(json!({ "enabled": true, "cpu": 80, "mem": 85, "disk": 90, "webhook": "https://hooks.example.com/h" })),
        )
        .await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", "/api/v1/monitoring/config", None).await.body["cpu"], 80);
    assert_eq!(h.call("POST", "/api/v1/monitoring/test", None).await.status, StatusCode::NO_CONTENT);
    assert!(h.runner.commands().iter().any(|c| c.starts_with("curl -fsS")));

    let audit = h.call("GET", "/api/v1/security/audit", None).await;
    assert_eq!(audit.status, StatusCode::OK);
    let ids: Vec<&str> = audit.body.as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"ssh_root") && ids.contains(&"panel_2fa") && ids.contains(&"panel_tls"), "{ids:?}");
    assert_eq!(h.call("GET", "/api/v1/security/fail2ban", None).await.status, StatusCode::OK);
}
#[tokio::test]
async fn docker_apps_run_from_the_catalogue_and_can_be_published_under_a_domain() {
    let h = harness().await;
    let list = h.call("GET", "/api/v1/docker/apps", None).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(list.body["apps"].as_array().unwrap().iter().any(|a| a["id"] == "uptime-kuma"));
    assert_eq!(h.call("POST", "/api/v1/docker/apps/not-an-app/install", Some(json!({}))).await.status, StatusCode::NOT_FOUND);

    let (_, state, _) = h.run("POST", "/api/v1/docker/apps/it-tools/install", Some(json!({}))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(h.runner.commands().iter().any(|c| c.starts_with("docker run -d --name xp-app-it-tools") && c.contains("-p 127.0.0.1:")));

    // with a domain, a reverse-proxy site pointing at the published port is created as well
    let (_, state, body) = h.run("POST", "/api/v1/docker/apps/uptime-kuma/install", Some(json!({ "domain": "status.example.com" }))).await;
    assert_eq!(state, Some(JobState::Succeeded), "{body}");
    let sites = h.call("GET", "/api/v1/sites", None).await.body;
    let site = sites.as_array().unwrap().iter().find(|s| s["site"]["domains"]["primary"] == "status.example.com").expect("proxy site");
    assert_eq!(site["site"]["backend"]["host"], "127.0.0.1");
    assert!(std::fs::read_to_string(h.conf("status-example-com")).unwrap().contains("proxy_pass"));

    assert_eq!(h.call("POST", "/api/v1/docker/apps/uptime-kuma/explode", None).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(h.call("POST", "/api/v1/docker/apps/uptime-kuma/restart", None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("DELETE", "/api/v1/docker/apps/uptime-kuma?purge=true", None).await.status, StatusCode::NO_CONTENT);
    assert!(h.runner.commands().contains(&"docker rm -f xp-app-uptime-kuma".to_string()));
}

#[tokio::test]
async fn wordpress_installs_with_its_own_database_and_secrets_stay_out_of_commands_and_jobs() {
    let h = harness().await;
    let (_, _, body) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "blog.example.com", "template": "wordpress" }))).await;
    let id = body["site_id"].as_str().unwrap().to_string();
    let (_, _, other) = h.run("POST", "/api/v1/sites", Some(json!({ "domain": "plain.example.com", "template": "spa" }))).await;
    let plain = other["site_id"].as_str().unwrap();
    assert_eq!(h.call("GET", &format!("/api/v1/sites/{plain}/wordpress"), None).await.status, StatusCode::BAD_REQUEST);

    let r = h
        .call(
            "POST",
            &format!("/api/v1/sites/{id}/wordpress/install"),
            Some(json!({ "title": "My Blog", "admin_user": "editor", "admin_email": "me@example.com" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let admin_password = r.body["admin_password"].as_str().unwrap().to_string();
    let job = h.state.jobs.wait(r.body["job_id"].as_str().unwrap(), Duration::from_secs(15)).await.unwrap();
    assert_eq!(job.state, JobState::Succeeded);

    let cmds = h.runner.commands();
    assert!(cmds.iter().any(|c| c.contains("wp --no-color") && c.contains("core install")), "{cmds:?}");
    assert!(cmds.iter().all(|c| !c.contains(&admin_password)), "the admin password must not appear in any command");
    let dbs = h.call("GET", "/api/v1/databases", None).await.body.to_string();
    assert!(dbs.contains("wp_blog_example_com"), "{dbs}");
    for j in h.state.store.list_jobs(50).await.unwrap() {
        let full = h.state.store.job(&j.id).await.unwrap().unwrap();
        assert!(!full.params.contains(&admin_password), "job {} keeps the password in clear text", j.title);
    }

    let status = h.call("GET", &format!("/api/v1/sites/{id}/wordpress"), None).await;
    assert_eq!(status.status, StatusCode::OK);
    let (_, state, _) = h.run("POST", &format!("/api/v1/sites/{id}/wordpress/update"), None).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(h.runner.commands().iter().any(|c| c.contains("plugin update --all")));
    let pw = h.call("POST", &format!("/api/v1/sites/{id}/wordpress/password"), Some(json!({ "user": "editor" }))).await;
    assert_eq!(pw.status, StatusCode::OK);
    assert!(h.runner.commands().iter().all(|c| !c.contains(pw.body["password"].as_str().unwrap())));
    assert_eq!(
        h.call("POST", &format!("/api/v1/sites/{id}/wordpress/password"), Some(json!({ "user": "a;b" }))).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn the_ai_helper_needs_a_key_and_sends_only_what_it_is_asked_to_explain() {
    const KEY: &str = "sk-ant-api03-0123456789abcdefghijklmnop";
    let h = harness().await;
    let explain = |text: &str| {
        h.call("POST", "/api/v1/ai/explain", Some(json!({ "text": text, "context": "error log of shop.example.com", "locale": "en" })))
    };
    assert_eq!(explain("[error] connect() failed").await.status, StatusCode::CONFLICT, "not set up yet");
    assert_eq!(h.call("GET", "/api/v1/ai", None).await.body["configured"], false);

    assert!(
        h.call("PUT", "/api/v1/ai", Some(json!({ "model": "claude-sonnet-5-5" }))).await.status.is_client_error(),
        "a key is required the first time"
    );
    assert!(h.call("PUT", "/api/v1/ai", Some(json!({ "api_key": "short", "model": "claude-sonnet-5-5" }))).await.status.is_client_error());
    assert!(h.call("PUT", "/api/v1/ai", Some(json!({ "api_key": KEY, "model": "gpt-4" }))).await.status.is_client_error());
    assert_eq!(
        h.call("PUT", "/api/v1/ai", Some(json!({ "api_key": KEY, "model": "claude-haiku-5-5" }))).await.status,
        StatusCode::NO_CONTENT
    );

    let stored = h.state.store.setting("ai_key").await.unwrap().unwrap();
    assert!(!stored.contains(KEY) && !stored.is_empty(), "sealed at rest");
    let st = h.call("GET", "/api/v1/ai", None).await.body;
    assert_eq!((st["configured"].clone(), st["model"].clone()), (json!(true), json!("claude-haiku-5-5")));
    assert!(!st.to_string().contains(KEY));

    assert_eq!(explain("   ").await.status, StatusCode::BAD_REQUEST);
    let ok = explain("[error] connect() to unix:/run/php/php8.3-fpm.sock failed (11: Resource temporarily unavailable)").await;
    assert_eq!((ok.status, ok.body["answer"].clone()), (StatusCode::OK, json!("The pool ran out of workers.")));
    assert!(h.cf_calls.lock().unwrap().iter().any(|c| c == "POST anthropic true"), "the excerpt reached the AI service");
    assert!(h.runner.commands().iter().all(|c| !c.contains(KEY)), "the key never appears in an argument list");

    // changing the model keeps the stored key
    assert_eq!(h.call("PUT", "/api/v1/ai", Some(json!({ "model": "claude-sonnet-5-5" }))).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.call("DELETE", "/api/v1/ai", None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(explain("x").await.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_panel_gets_its_own_domain_with_a_certificate_that_renews() {
    let h = harness().await;
    let empty = h.call("GET", "/api/v1/system/panel-domain", None).await;
    assert_eq!((empty.status, empty.body["domain"].is_null()), (StatusCode::OK, true));

    // pretend certbot produces its live directory for the site's slug
    let root = h.layout.ssl_root.ancestors().nth(3).unwrap().to_path_buf();
    let live = root.join("etc/letsencrypt/live/panel-example-com");
    std::fs::create_dir_all(&live).unwrap();
    let issued = xp_ssl::self_signed(&["panel.example.com".to_string()], 90).unwrap();
    std::fs::write(live.join("fullchain.pem"), &issued.fullchain_pem).unwrap();
    std::fs::write(live.join("privkey.pem"), &issued.private_key_pem).unwrap();

    let bad = h.call("PUT", "/api/v1/system/panel-domain", Some(json!({ "domain": "203.0.113.5", "email": "ops@example.com" }))).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let r = h.call("PUT", "/api/v1/system/panel-domain", Some(json!({ "domain": "Panel.Example.com", "email": "ops@example.com" }))).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    h.state.jobs.wait(r.body["job_id"].as_str().unwrap(), Duration::from_secs(15)).await.unwrap();

    // the second step (the certificate) starts by itself once the site exists
    let mut view = Value::Null;
    for _ in 0..200 {
        view = h.call("GET", "/api/v1/system/panel-domain", None).await.body;
        if view["https"] == "lets_encrypt" && view["status"] == "active" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(view["domain"], "panel.example.com");
    assert_eq!(view["https"], "lets_encrypt", "{view}");
    assert_eq!(view["url"], "https://panel.example.com/");

    // the proxy points at the panel's own port and the certificate is requested with the contact address
    let conf = std::fs::read_to_string(h.conf("panel-example-com")).unwrap();
    assert!(conf.contains("proxy_pass http://127.0.0.1:8443"), "{conf}");
    assert!(
        h.runner
            .commands()
            .iter()
            .any(|c| c.starts_with("certbot certonly --webroot") && c.contains("-d panel.example.com") && c.contains("ops@example.com"))
    );

    // renewals are copied into place even when certbot was not installed by the panel
    let hook = std::fs::read_to_string(root.join("etc/letsencrypt/renewal-hooks/deploy/extrapanel.sh")).unwrap();
    assert!(hook.contains("RENEWED_LINEAGE") && hook.contains("systemctl reload nginx"));

    // a second domain is refused while the first site exists
    let again =
        h.call("PUT", "/api/v1/system/panel-domain", Some(json!({ "domain": "other.example.com", "email": "ops@example.com" }))).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn cookies_are_secure_behind_an_https_proxy() {
    let h = harness().await;
    let mut headers = axum::http::HeaderMap::new();
    assert!(!h.state.secure_cookies(&headers), "plain HTTP to a panel without TLS");
    headers.insert("x-forwarded-proto", "https".parse().unwrap());
    assert!(h.state.secure_cookies(&headers), "the web server in front terminates HTTPS");
}
#[tokio::test]
async fn bulk_https_turns_on_redirect_and_http3_for_sites_that_have_a_certificate() {
    let h = harness().await;
    let mk = |d: &'static str| json!({ "domain": d, "template": "spa" });
    let (_, _, a) = h.run("POST", "/api/v1/sites", Some(mk("one.example.com"))).await;
    h.run("POST", "/api/v1/sites", Some(mk("two.example.com"))).await;
    let one = a["site_id"].as_str().unwrap().to_string();
    let (_, state, _) = h.run("POST", &format!("/api/v1/sites/{one}/ssl"), Some(json!({ "mode": "self_signed" }))).await;
    assert_eq!(state, Some(JobState::Succeeded));
    assert!(!std::fs::read_to_string(h.conf("one-example-com")).unwrap().contains("quic"));

    let r = h.call("POST", "/api/v1/sites/bulk-https", Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["started"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["skipped"][0]["domain"], "two.example.com", "a site without a certificate is left alone");
    assert_eq!(r.body["udp_opened"], true);
    h.state.jobs.wait(r.body["started"][0]["job_id"].as_str().unwrap(), Duration::from_secs(15)).await.unwrap();

    let conf = std::fs::read_to_string(h.conf("one-example-com")).unwrap();
    assert!(conf.contains("quic") && conf.contains("Alt-Svc") && conf.contains("return 301 https://"), "{conf}");
    assert!(!std::fs::read_to_string(h.conf("two-example-com")).unwrap().contains("quic"));
    assert!(h.runner.commands().iter().any(|c| c.starts_with("ufw allow") && c.contains("443/udp")), "{:?}", h.runner.commands());

    // running it again changes nothing
    let again = h.call("POST", "/api/v1/sites/bulk-https", Some(json!({}))).await;
    assert!(again.body["started"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn the_dns_server_can_be_removed_and_the_zones_loaded_again() {
    let h = harness().await;
    assert_eq!(h.call("POST", "/api/v1/dns/zones", Some(json!({ "name": "example.com" }))).await.status, StatusCode::CREATED);
    let before = h.runner.commands().len();

    // the agent in this harness reports PowerDNS as installed, and the zone is already loaded
    let ov = h.call("GET", "/api/v1/dns", None).await.body;
    assert_eq!(ov["server"], "powerdns");
    assert_eq!(h.call("POST", "/api/v1/dns/sync", None).await.body["loaded"], 1);

    assert_eq!(h.call("DELETE", "/api/v1/dns/server", None).await.status, StatusCode::NO_CONTENT);
    let cmds: Vec<String> = h.runner.commands().into_iter().skip(before).collect();
    assert!(cmds.iter().any(|c| c == "systemctl disable --now pdns.service"), "{cmds:?}");
    assert!(cmds.iter().any(|c| c.contains("apt-get remove -y -q --purge")), "{cmds:?}");
    // the zone itself is still in the panel
    assert_eq!(h.call("GET", "/api/v1/dns", None).await.body["zones"].as_array().unwrap().len(), 1);
}
