//! Accounts, role rules, user mode and API tokens over HTTP.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use xp_auth::{MasterKey, token};
use xp_core::Paths;
use xp_core::config::PanelConfig;
use xp_store::Store;

use extrapanel::AppState;

struct H {
    router: Router,
    state: AppState,
    owner: String,
    _dir: tempfile::TempDir,
}

const PW: &str = "a long enough passphrase";

async fn harness() -> H {
    let dir = tempfile::tempdir().unwrap();
    let config = PanelConfig { tls: false, agent: Some("unix:/nonexistent/agent.sock".into()), ..Default::default() };
    let store = Store::open_in_memory().await.unwrap();
    let state = AppState::assemble(Paths::dev(dir.path()), config, store, MasterKey::generate().unwrap()).await.unwrap();
    let mut h = H { router: extrapanel::router(state.clone()), state, owner: String::new(), _dir: dir };
    let t = token::random_token().unwrap();
    h.state.store.issue_setup_token(&token::hash_token(&t), 1800).await.unwrap();
    let r = h
        .req(
            "POST",
            "/api/v1/setup/complete",
            Auth::None,
            Some(json!({ "token": t, "language": "en", "username": "owner", "password": PW, "mode": "simple" })),
        )
        .await;
    h.owner = r.cookie;
    h
}

enum Auth<'a> {
    None,
    Cookie(&'a str),
    Bearer(&'a str),
}

struct R {
    status: StatusCode,
    cookie: String,
    body: Value,
}

impl H {
    async fn req(&self, method: &str, uri: &str, auth: Auth<'_>, body: Option<Value>) -> R {
        let mut b = Request::builder().method(method).uri(uri);
        match auth {
            Auth::Cookie(c) => b = b.header(header::COOKIE, c).header("x-xp-csrf", "1"),
            Auth::Bearer(t) => b = b.header(header::AUTHORIZATION, format!("Bearer {t}")), // no CSRF header on purpose
            Auth::None => b = b.header("x-xp-csrf", "1"),
        }
        let req = match body {
            Some(v) => b.header(header::CONTENT_TYPE, "application/json").body(Body::from(v.to_string())).unwrap(),
            None => b.body(Body::empty()).unwrap(),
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
        R { status, cookie, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
    }

    async fn owner(&self, method: &str, uri: &str, body: Option<Value>) -> R {
        self.req(method, uri, Auth::Cookie(&self.owner), body).await
    }

    async fn login(&self, user: &str) -> String {
        let r = self.req("POST", "/api/v1/auth/login", Auth::None, Some(json!({ "username": user, "password": PW }))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.cookie
    }

    async fn make_user(&self, name: &str, role: &str) -> String {
        let r = self.owner("POST", "/api/v1/users", Some(json!({ "username": name, "password": PW, "role": role }))).await;
        assert_eq!(r.status, StatusCode::CREATED, "{name}: {}", r.body);
        r.body["id"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn simple_mode_limits_roles_and_full_mode_unlocks_them() {
    let h = harness().await;
    let r = h.owner("POST", "/api/v1/users", Some(json!({ "username": "dev", "password": PW, "role": "developer" }))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "developer is a full-mode role");
    h.make_user("manager", "site_manager").await;

    assert_eq!(h.owner("PUT", "/api/v1/settings/user-mode", Some(json!({ "mode": "full" }))).await.status, StatusCode::NO_CONTENT);
    h.make_user("dev", "developer").await;
    assert_eq!(h.owner("PUT", "/api/v1/settings/user-mode", Some(json!({ "mode": "simple" }))).await.status, StatusCode::NO_CONTENT);
    let users = h.owner("GET", "/api/v1/users", None).await.body;
    assert_eq!(users.as_array().unwrap().len(), 3, "switching back loses nothing");
    assert_eq!(h.owner("PUT", "/api/v1/settings/user-mode", Some(json!({ "mode": "chaos" }))).await.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn nobody_can_grant_or_touch_more_than_their_own_role() {
    let h = harness().await;
    h.owner("PUT", "/api/v1/settings/user-mode", Some(json!({ "mode": "full" }))).await;
    let admin_id = h.make_user("boss", "admin").await;
    h.make_user("viewer", "viewer").await;
    let admin = h.login("boss").await;
    let viewer = h.login("viewer").await;

    let as_admin = |m: &str, u: &str, b: Option<Value>| {
        let (m, u) = (m.to_string(), u.to_string());
        let admin = admin.clone();
        let h = &h;
        async move { h.req(&m, &u, Auth::Cookie(&admin), b).await }
    };
    assert_eq!(
        as_admin("POST", "/api/v1/users", Some(json!({ "username": "o2", "password": PW, "role": "owner" }))).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        as_admin("POST", "/api/v1/users", Some(json!({ "username": "dev", "password": PW, "role": "developer" }))).await.status,
        StatusCode::CREATED
    );

    let owner_id = h.state.store.user_by_username("owner").await.unwrap().unwrap().id;
    assert_eq!(
        as_admin("PATCH", &format!("/api/v1/users/{owner_id}"), Some(json!({ "disabled": true }))).await.status,
        StatusCode::FORBIDDEN,
        "admins cannot touch owners"
    );
    assert_eq!(as_admin("DELETE", &format!("/api/v1/users/{owner_id}"), None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        as_admin("PATCH", &format!("/api/v1/users/{admin_id}"), Some(json!({ "role": "viewer" }))).await.status,
        StatusCode::FORBIDDEN,
        "not even your own role"
    );
    assert_eq!(
        h.req("POST", "/api/v1/users", Auth::Cookie(&viewer), Some(json!({ "username": "x1x", "password": PW, "role": "viewer" })))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn the_last_active_owner_cannot_be_removed() {
    let h = harness().await;
    h.owner("PUT", "/api/v1/settings/user-mode", Some(json!({ "mode": "full" }))).await;
    let first = h.state.store.user_by_username("owner").await.unwrap().unwrap().id;
    let second = h.make_user("owner2", "owner").await;
    let o2 = h.login("owner2").await;

    // two owners: one may disable the other, and the disabled one's sessions die
    let r = h.req("PATCH", &format!("/api/v1/users/{first}"), Auth::Cookie(&o2), Some(json!({ "disabled": true }))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(h.owner("GET", "/api/v1/auth/me", None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.req("POST", "/api/v1/auth/login", Auth::None, Some(json!({ "username": "owner", "password": PW }))).await.status,
        StatusCode::UNAUTHORIZED
    );

    // now only one active owner remains; re-enabling is fine, deleting the disabled one too
    assert_eq!(h.req("DELETE", &format!("/api/v1/users/{first}"), Auth::Cookie(&o2), None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        h.req("DELETE", &format!("/api/v1/users/{second}"), Auth::Cookie(&o2), None).await.status,
        StatusCode::FORBIDDEN,
        "not yourself"
    );
    assert_eq!(h.state.store.active_owner_count().await.unwrap(), 1);
}

#[tokio::test]
async fn password_reset_revokes_sessions() {
    let h = harness().await;
    let id = h.make_user("manager", "site_manager").await;
    let session = h.login("manager").await;
    assert_eq!(h.req("GET", "/api/v1/auth/me", Auth::Cookie(&session), None).await.status, StatusCode::OK);

    let r = h.owner("PATCH", &format!("/api/v1/users/{id}"), Some(json!({ "password": "another long passphrase" }))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(h.req("GET", "/api/v1/auth/me", Auth::Cookie(&session), None).await.status, StatusCode::UNAUTHORIZED);
    let weak = h.owner("PATCH", &format!("/api/v1/users/{id}"), Some(json!({ "password": "short" }))).await;
    assert_eq!(weak.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn api_tokens_authenticate_respect_scope_and_can_be_revoked() {
    let h = harness().await;
    let made = h.owner("POST", "/api/v1/tokens", Some(json!({ "name": "ci", "scope": "read" }))).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let secret = made.body["secret"].as_str().unwrap().to_string();
    assert!(secret.starts_with("xpt_"));
    assert!(made.body.get("token_hash").is_none(), "the hash never leaves the server");
    let id = made.body["id"].as_str().unwrap().to_string();

    // the listing never shows the secret again
    let list = h.owner("GET", "/api/v1/tokens", None).await.body;
    assert_eq!(list[0]["prefix"].as_str().unwrap(), &secret[..8]);
    assert!(list[0].get("secret").is_none());

    // bearer works without cookies or the CSRF header
    assert_eq!(h.req("GET", "/api/v1/sites", Auth::Bearer(&secret), None).await.status, StatusCode::OK);
    let write = h.req("POST", "/api/v1/sites", Auth::Bearer(&secret), Some(json!({ "domain": "a.example.com", "template": "spa" }))).await;
    assert_eq!(write.status, StatusCode::FORBIDDEN, "a read token cannot write even though its owner can");
    assert_eq!(h.req("GET", "/api/v1/sites", Auth::Bearer("xpt_forged"), None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(h.req("GET", "/api/v1/sites", Auth::Bearer("not-a-token"), None).await.status, StatusCode::UNAUTHORIZED);

    // tokens cannot mint tokens
    let child = h.req("POST", "/api/v1/tokens", Auth::Bearer(&secret), Some(json!({ "name": "child", "scope": "read" }))).await;
    assert_eq!(child.status, StatusCode::FORBIDDEN);

    assert_eq!(h.owner("DELETE", &format!("/api/v1/tokens/{id}"), None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(h.req("GET", "/api/v1/sites", Auth::Bearer(&secret), None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(h.owner("DELETE", &format!("/api/v1/tokens/{id}"), None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn token_validation_and_role_ceiling() {
    let h = harness().await;
    for body in [
        json!({ "name": "", "scope": "read" }),
        json!({ "name": "x", "scope": "root" }),
        json!({ "name": "x", "scope": "read", "expires_in_days": 0 }),
    ] {
        assert_eq!(h.owner("POST", "/api/v1/tokens", Some(body)).await.status, StatusCode::BAD_REQUEST);
    }
    h.make_user("manager", "site_manager").await;
    let s = h.login("manager").await;
    // site managers top out at write; a manage-scope token would claim more than the role has
    let r = h.req("POST", "/api/v1/tokens", Auth::Cookie(&s), Some(json!({ "name": "t", "scope": "manage" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = h.req("POST", "/api/v1/tokens", Auth::Cookie(&s), Some(json!({ "name": "t", "scope": "write" }))).await;
    assert_eq!(r.status, StatusCode::CREATED);
}
