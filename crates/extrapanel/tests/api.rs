//! End-to-end tests of the HTTP API against a real (in-memory) database,
//! driving the router in-process.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use xp_auth::{MasterKey, password, token};
use xp_core::Paths;
use xp_core::config::PanelConfig;
use xp_store::{NewUser, Store};

use extrapanel::AppState;

struct Harness {
    router: Router,
    state: AppState,
    _dir: tempfile::TempDir,
}

async fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let config = PanelConfig { tls: false, agent: Some("unix:/nonexistent/agent.sock".into()), ..Default::default() };
    let store = Store::open_in_memory().await.unwrap();
    let state = AppState::assemble(Paths::dev(dir.path()), config, store, MasterKey::generate().unwrap()).await.unwrap();
    Harness { router: extrapanel::router(state.clone()), state, _dir: dir }
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    headers: axum::http::HeaderMap,
    body: Value,
    text: String,
}

impl Harness {
    async fn call(&self, method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>, csrf: bool) -> Reply {
        let mut req = Request::builder().method(method).uri(uri);
        if csrf {
            req = req.header("x-xp-csrf", "1");
        }
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let req = match body {
            Some(b) => req.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())).unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let cookie = headers.get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).map(|c| c.split(';').next().unwrap().to_string());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Reply { status, cookie, headers, body: serde_json::from_str(&text).unwrap_or(Value::Null), text }
    }

    async fn get(&self, uri: &str, cookie: Option<&str>) -> Reply {
        self.call("GET", uri, cookie, None, false).await
    }

    async fn post(&self, uri: &str, cookie: Option<&str>, body: Value) -> Reply {
        self.call("POST", uri, cookie, Some(body), true).await
    }

    /// Issues a setup token the way `xp setup-token` does.
    async fn setup_token(&self) -> String {
        let t = token::random_token().unwrap();
        self.state.store.issue_setup_token(&token::hash_token(&t), 1800).await.unwrap();
        t
    }

    async fn complete_setup(&self) -> String {
        let t = self.setup_token().await;
        let r = self.post("/api/v1/setup/complete", None, setup_body(&t)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
        r.cookie.expect("session cookie")
    }
}

const PASSWORD: &str = "a long enough passphrase";

fn setup_body(token: &str) -> Value {
    json!({ "token": token, "language": "en", "username": "admin", "email": "admin@example.com", "password": PASSWORD, "mode": "simple" })
}

#[tokio::test]
async fn setup_flow_end_to_end() {
    let h = harness().await;
    assert_eq!(h.get("/api/v1/setup/status", None).await.body["setup_required"], true);

    let t = h.setup_token().await;
    assert_eq!(h.post("/api/v1/setup/verify", None, json!({ "token": "wrong" })).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(h.post("/api/v1/setup/verify", None, json!({ "token": t })).await.status, StatusCode::NO_CONTENT);

    // weak password and bad mode are refused and do not burn the token
    let mut weak = setup_body(&t);
    weak["password"] = json!("short");
    assert_eq!(h.post("/api/v1/setup/complete", None, weak).await.status, StatusCode::BAD_REQUEST);
    let mut bad_mode = setup_body(&t);
    bad_mode["mode"] = json!("chaos");
    assert_eq!(h.post("/api/v1/setup/complete", None, bad_mode).await.status, StatusCode::BAD_REQUEST);

    let r = h.post("/api/v1/setup/complete", None, setup_body(&t)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    assert_eq!(r.body["user"]["role"], "owner");
    assert_eq!(r.body["user_mode"], "simple");
    let cookie = r.cookie.expect("setup logs the new admin in");

    let me = h.get("/api/v1/auth/me", Some(&cookie)).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["user"]["username"], "admin");
    assert_eq!(me.body["sections"]["settings"], "manage");

    // the wizard disappears once an administrator exists
    assert_eq!(h.get("/api/v1/setup/status", None).await.body["setup_required"], false);
    let t2 = h.setup_token().await;
    assert_eq!(h.post("/api/v1/setup/verify", None, json!({ "token": t2 })).await.status, StatusCode::NOT_FOUND);
    assert_eq!(h.post("/api/v1/setup/complete", None, setup_body(&t2)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(h.state.store.user_count().await.unwrap(), 1);
}

#[tokio::test]
async fn setup_with_two_factor() {
    let h = harness().await;
    let t = h.setup_token().await;
    let begin = h.post("/api/v1/setup/totp", None, json!({ "token": t, "username": "admin" })).await;
    assert_eq!(begin.status, StatusCode::OK, "{}", begin.text);
    assert!(begin.body["qr_svg"].as_str().unwrap().contains("<svg"));
    let secret = begin.body["secret"].as_str().unwrap().to_string();

    let code = || {
        let bytes = totp_rs::Secret::try_from_base32(&secret).unwrap().to_vec();
        totp_rs::Builder::new().with_secret(bytes).with_account_name("admin").build().unwrap().generate_current().to_string()
    };

    // a wrong code is rejected and the token survives
    let mut body = setup_body(&t);
    body["totp"] = json!({ "sealed": begin.body["sealed"], "code": "000000" });
    let other = totp_rs::Builder::new().with_secret(vec![7u8; 20]).with_account_name("x").build().unwrap().generate_current().to_string();
    body["totp"]["code"] = json!(other);
    assert_eq!(h.post("/api/v1/setup/complete", None, body).await.status, StatusCode::BAD_REQUEST);

    let mut body = setup_body(&t);
    body["totp"] = json!({ "sealed": begin.body["sealed"], "code": code() });
    assert_eq!(h.post("/api/v1/setup/complete", None, body).await.status, StatusCode::CREATED);

    // login now needs the code
    let login = |totp: Option<String>| json!({ "username": "admin", "password": PASSWORD, "totp": totp });
    let r = h.post("/api/v1/auth/login", None, login(None)).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("totp_required")));
    assert_eq!(h.post("/api/v1/auth/login", None, login(Some(code()))).await.status, StatusCode::OK);
}

#[tokio::test]
async fn csrf_header_is_required_for_state_changes() {
    let h = harness().await;
    let r = h.call("POST", "/api/v1/auth/login", None, Some(json!({ "username": "a", "password": "b" })), false).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["error"]["code"], "csrf");
    // reads do not need it
    assert_eq!(h.get("/api/v1/health", None).await.status, StatusCode::OK);
}

#[tokio::test]
async fn login_logout_and_session_invalidation() {
    let h = harness().await;
    h.complete_setup().await;

    let bad = h.post("/api/v1/auth/login", None, json!({ "username": "admin", "password": "wrong password!" })).await;
    assert_eq!((bad.status, bad.body["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthorized")));
    let unknown = h.post("/api/v1/auth/login", None, json!({ "username": "nobody", "password": "wrong password!" })).await;
    assert_eq!(unknown.body, bad.body, "same answer for unknown users: no account enumeration");

    let ok = h.post("/api/v1/auth/login", None, json!({ "username": "ADMIN", "password": PASSWORD })).await;
    assert_eq!(ok.status, StatusCode::OK);
    let cookie = ok.cookie.unwrap();
    let set_cookie = ok.headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));

    assert_eq!(h.get("/api/v1/auth/me", Some(&cookie)).await.status, StatusCode::OK);
    assert_eq!(h.post("/api/v1/auth/logout", Some(&cookie), json!({})).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.get("/api/v1/auth/me", Some(&cookie)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn repeated_failures_lock_the_account_out() {
    let h = harness().await;
    h.complete_setup().await;
    for _ in 0..5 {
        h.post("/api/v1/auth/login", None, json!({ "username": "admin", "password": "wrong password!" })).await;
    }
    let r = h.post("/api/v1/auth/login", None, json!({ "username": "admin", "password": PASSWORD })).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited")));
}

#[tokio::test]
async fn anonymous_requests_are_rejected() {
    let h = harness().await;
    for uri in ["/api/v1/auth/me", "/api/v1/system/info", "/api/v1/jobs", "/api/v1/audit", "/api/v1/webservers", "/api/v1/ws"] {
        assert_eq!(h.get(uri, None).await.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    assert_eq!(h.get("/api/v1/jobs", Some("xp_session=forged")).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn roles_limit_what_a_user_can_do() {
    let h = harness().await;
    h.complete_setup().await;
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
    let cookie = h.post("/api/v1/auth/login", None, json!({ "username": "viewer", "password": PASSWORD })).await.cookie.unwrap();

    assert_eq!(h.get("/api/v1/jobs", Some(&cookie)).await.status, StatusCode::OK);
    assert_eq!(h.get("/api/v1/audit", Some(&cookie)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(h.post("/api/v1/jobs/selfcheck", Some(&cookie), json!({})).await.status, StatusCode::FORBIDDEN);
    let me = h.get("/api/v1/auth/me", Some(&cookie)).await;
    assert!(me.body["sections"].get("settings").is_none(), "hidden sections are not even listed");
}

#[tokio::test]
async fn selfcheck_job_reports_an_unreachable_agent() {
    let h = harness().await;
    let cookie = h.complete_setup().await;

    let r = h.post("/api/v1/jobs/selfcheck", Some(&cookie), json!({})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text);
    let id = r.body["id"].as_str().unwrap().to_string();
    let done = h.state.jobs.wait(&id, std::time::Duration::from_secs(10)).await.unwrap();
    assert_eq!(format!("{:?}", done.state), "Failed");

    let detail = h.get(&format!("/api/v1/jobs/{id}"), Some(&cookie)).await;
    assert_eq!(detail.status, StatusCode::OK);
    let steps: Vec<&str> = detail.body["steps"].as_array().unwrap().iter().map(|s| s["state"].as_str().unwrap()).collect();
    assert_eq!(steps, ["failed", "skipped", "skipped"]);
    assert!(
        detail.body["logs"].as_array().unwrap().iter().any(|l| l["level"] == "error" && !l["line"].as_str().unwrap().is_empty()),
        "the failure reason is in the job log"
    );

    let info = h.get("/api/v1/system/info", Some(&cookie)).await;
    assert_eq!(info.body["agent"]["reachable"], false);
    assert_eq!(info.body["panel_version"], xp_core::VERSION);

    let audit = h.get("/api/v1/audit", Some(&cookie)).await;
    let actions: Vec<&str> = audit.body.as_array().unwrap().iter().map(|a| a["action"].as_str().unwrap()).collect();
    assert!(actions.contains(&"setup.complete") && actions.contains(&"job.selfcheck"), "{actions:?}");
}

#[tokio::test]
async fn embedded_ui_and_api_fallbacks() {
    let h = harness().await;
    let index = h.get("/", None).await;
    assert_eq!(index.status, StatusCode::OK);
    assert!(index.text.contains("ExtraPanel"));
    assert_eq!(h.get("/sites/some-client-route", None).await.text, index.text, "client-side routes get index.html");
    assert_eq!(h.get("/missing.js", None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(h.get("/api/v1/does-not-exist", None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn security_headers_are_set() {
    let h = harness().await;
    let r = h.get("/api/v1/health", None).await;
    for name in [
        "x-content-type-options",
        "x-frame-options",
        "content-security-policy",
        "referrer-policy",
        "strict-transport-security",
        "permissions-policy",
        "cross-origin-opener-policy",
        "cross-origin-resource-policy",
    ] {
        assert!(r.headers.contains_key(name), "{name} missing");
    }
    assert_eq!(r.headers.get("cache-control").unwrap(), "no-store");
}
