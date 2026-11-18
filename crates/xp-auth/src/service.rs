//! Login, sessions and brute-force throttling on top of the store.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use xp_core::{Error, Result, now_ts};
use xp_store::{AuditEntry, NewSession, Store, User};

use crate::rbac::Role;
use crate::secrets::MasterKey;
use crate::{password, token, totp};

/// A session expires after this long without activity...
pub const IDLE_TIMEOUT_SECS: i64 = 12 * 3600;
/// ...and in any case this long after login.
pub const ABSOLUTE_TIMEOUT_SECS: i64 = 7 * 24 * 3600;
/// Every API token starts with this, so leaked tokens are easy to spot in logs and scanners.
pub const API_TOKEN_PREFIX: &str = "xpt_";
/// Activity is written to the database at most this often.
const TOUCH_INTERVAL_SECS: i64 = 300;

#[derive(Debug, Clone, Copy)]
pub struct LoginRequest<'a> {
    pub username: &'a str,
    pub password: &'a str,
    pub totp: Option<&'a str>,
    pub ip: Option<&'a str>,
    pub user_agent: Option<&'a str>,
}

#[derive(Debug)]
pub enum LoginOutcome {
    /// `token` goes into the session cookie; only its hash is stored.
    Success { token: String, user: Box<User> },
    /// Password was right but a TOTP code is needed (or was not supplied).
    TotpRequired,
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user: User,
    pub role: Role,
    /// Hash of the session token (identifies the current session).
    pub session: String,
    /// API tokens may be limited to a level below their owner's role.
    pub cap: Option<crate::rbac::Level>,
}

impl AuthContext {
    /// True for requests authenticated with an API token (not a browser session).
    pub fn is_token(&self) -> bool {
        self.session.starts_with("token:")
    }

    /// Role permission, further limited by the token's scope.
    pub fn can(&self, section: crate::rbac::Section, level: crate::rbac::Level) -> bool {
        self.cap.is_none_or(|cap| level <= cap) && self.role.can(section, level)
    }
}

#[derive(Clone)]
pub struct AuthService {
    store: Store,
    key: MasterKey,
    limiter: Arc<LoginLimiter>,
}

impl AuthService {
    pub fn new(store: Store, key: MasterKey) -> Self {
        Self { store, key, limiter: Arc::new(LoginLimiter::default()) }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn key(&self) -> &MasterKey {
        &self.key
    }

    pub async fn login(&self, req: LoginRequest<'_>) -> Result<LoginOutcome> {
        let now = now_ts();
        let keys = limiter_keys(req.ip, req.username);
        self.limiter.check(&keys, now)?;

        let user = self.store.user_by_username(req.username).await?.filter(|u| !u.disabled);
        let Some(user) = user else {
            password::verify_dummy(req.password);
            return self.fail(&keys, &req, None, "unknown user or disabled").await;
        };
        if !password::verify_async(req.password.to_string(), user.password_hash.clone()).await {
            return self.fail(&keys, &req, Some(&user), "wrong password").await;
        }
        if user.totp_enabled {
            let Some(code) = req.totp.filter(|c| !c.trim().is_empty()) else {
                return Ok(LoginOutcome::TotpRequired);
            };
            let sealed = user.totp_secret.as_deref().ok_or_else(|| Error::Internal("totp enabled without a secret".into()))?;
            if !totp::verify_stored(&self.key, sealed, &user.username, code)? {
                return self.fail(&keys, &req, Some(&user), "wrong totp code").await;
            }
        }

        self.limiter.success(&keys);
        self.store.touch_login(&user.id).await?;
        let token = self.start_session(&user, req.ip, req.user_agent).await?;
        self.audit(&req, Some(&user), "auth.login", true, None).await;
        Ok(LoginOutcome::Success { token, user: Box::new(user) })
    }

    /// Creates a session for an already-authenticated user (login, setup).
    pub async fn start_session(&self, user: &User, ip: Option<&str>, user_agent: Option<&str>) -> Result<String> {
        let token = token::random_token()?;
        self.store
            .create_session(NewSession {
                id_hash: &token::hash_token(&token),
                user_id: &user.id,
                expires_at: now_ts() + IDLE_TIMEOUT_SECS,
                ip,
                user_agent,
            })
            .await?;
        Ok(token)
    }

    /// Resolves a session cookie to its user, enforcing idle and absolute
    /// timeouts and extending the idle window on activity.
    pub async fn authenticate(&self, token: &str) -> Result<Option<AuthContext>> {
        let hash = token::hash_token(token);
        let Some((session, user)) = self.store.session_with_user(&hash).await? else {
            return Ok(None);
        };
        let now = now_ts();
        if now - session.created_at > ABSOLUTE_TIMEOUT_SECS {
            self.store.delete_session(&hash).await?;
            return Ok(None);
        }
        if now - session.last_seen_at > TOUCH_INTERVAL_SECS {
            let expires = (now + IDLE_TIMEOUT_SECS).min(session.created_at + ABSOLUTE_TIMEOUT_SECS);
            self.store.touch_session(&hash, expires).await?;
        }
        let role = Role::parse(&user.role)?;
        Ok(Some(AuthContext { user, role, session: hash, cap: None }))
    }

    /// Authenticates `Authorization: Bearer xpt_...` tokens.
    pub async fn authenticate_token(&self, token: &str) -> Result<Option<AuthContext>> {
        if !token.starts_with(API_TOKEN_PREFIX) {
            return Ok(None);
        }
        let Some((record, user)) = self.store.api_token_with_user(&token::hash_token(token)).await? else {
            return Ok(None);
        };
        if now_ts() - record.last_used_at.unwrap_or(0) > TOUCH_INTERVAL_SECS {
            self.store.touch_api_token(&record.id).await?;
        }
        let role = Role::parse(&user.role)?;
        Ok(Some(AuthContext { user, role, session: format!("token:{}", record.id), cap: Some(crate::rbac::Level::parse(&record.scope)?) }))
    }

    /// Creates a token; the plaintext is returned once and never stored.
    pub async fn create_api_token(
        &self,
        user: &User,
        name: &str,
        scope: crate::rbac::Level,
        expires_at: Option<i64>,
    ) -> Result<(xp_store::ApiToken, String)> {
        let plain = format!("{API_TOKEN_PREFIX}{}", token::random_token()?);
        let prefix: String = plain.chars().take(API_TOKEN_PREFIX.len() + 4).collect();
        let record = self.store.create_api_token(&user.id, name, &token::hash_token(&plain), &prefix, scope.as_str(), expires_at).await?;
        Ok((record, plain))
    }

    pub async fn logout(&self, ctx: &AuthContext, ip: Option<&str>) -> Result<()> {
        self.store.delete_session(&ctx.session).await?;
        let _ = self
            .store
            .append_audit(&AuditEntry {
                actor_id: Some(ctx.user.id.clone()),
                actor_name: ctx.user.username.clone(),
                action: "auth.logout".into(),
                ip: ip.map(Into::into),
                success: true,
                ..Default::default()
            })
            .await;
        Ok(())
    }

    async fn fail(&self, keys: &[String], req: &LoginRequest<'_>, user: Option<&User>, why: &str) -> Result<LoginOutcome> {
        self.limiter.failure(keys, now_ts());
        self.audit(req, user, "auth.login", false, Some(why)).await;
        // One generic answer for every failure: no user enumeration.
        Err(Error::Unauthorized)
    }

    async fn audit(&self, req: &LoginRequest<'_>, user: Option<&User>, action: &str, success: bool, why: Option<&str>) {
        let entry = AuditEntry {
            actor_id: user.map(|u| u.id.clone()),
            actor_name: user.map(|u| u.username.clone()).unwrap_or_else(|| req.username.chars().take(64).collect()),
            action: action.into(),
            detail: why.map(|w| serde_json::json!({ "reason": w })),
            ip: req.ip.map(Into::into),
            success,
            ..Default::default()
        };
        if let Err(e) = self.store.append_audit(&entry).await {
            tracing::warn!(error = %e, "could not write audit entry");
        }
    }
}

fn limiter_keys(ip: Option<&str>, username: &str) -> Vec<String> {
    let mut keys = vec![format!("user:{}", username.to_lowercase())];
    if let Some(ip) = ip {
        keys.push(format!("ip:{ip}"));
    }
    keys
}

// ---- brute-force throttling ----------------------------------------------

const MAX_FAILURES: u32 = 5;
const WINDOW_SECS: i64 = 15 * 60;
const LOCKOUT_SECS: i64 = 15 * 60;
const MAX_TRACKED: usize = 4096;

#[derive(Default)]
pub(crate) struct LoginLimiter {
    entries: Mutex<HashMap<String, Entry>>,
}

#[derive(Clone, Copy)]
struct Entry {
    failures: u32,
    window_start: i64,
    locked_until: i64,
}

impl LoginLimiter {
    /// `Err(RateLimited)` while any of the keys is locked out.
    pub(crate) fn check(&self, keys: &[String], now: i64) -> Result<()> {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        for key in keys {
            if let Some(e) = map.get(key) {
                if e.locked_until > now {
                    return Err(Error::RateLimited(format!(
                        "too many failed attempts, try again in {} minutes",
                        ((e.locked_until - now) + 59) / 60
                    )));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn failure(&self, keys: &[String], now: i64) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > MAX_TRACKED {
            map.retain(|_, e| e.locked_until > now || now - e.window_start < WINDOW_SECS);
        }
        for key in keys {
            let e = map.entry(key.clone()).or_insert(Entry { failures: 0, window_start: now, locked_until: 0 });
            if now - e.window_start >= WINDOW_SECS {
                *e = Entry { failures: 0, window_start: now, locked_until: 0 };
            }
            e.failures += 1;
            if e.failures >= MAX_FAILURES {
                e.locked_until = now + LOCKOUT_SECS;
            }
        }
    }

    pub(crate) fn success(&self, keys: &[String]) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        for key in keys {
            map.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xp_store::NewUser;

    const PW: &str = "correct horse battery";

    async fn service_with_user() -> (AuthService, User) {
        let store = Store::open_in_memory().await.unwrap();
        let svc = AuthService::new(store.clone(), MasterKey::generate().unwrap());
        let user = store
            .create_user(NewUser {
                username: "alice".into(),
                email: None,
                password_hash: password::hash(PW).unwrap(),
                role: "owner".into(),
                locale: "en".into(),
                totp_secret: None,
            })
            .await
            .unwrap();
        (svc, user)
    }

    fn req<'a>(user: &'a str, pw: &'a str, totp: Option<&'a str>) -> LoginRequest<'a> {
        LoginRequest { username: user, password: pw, totp, ip: Some("203.0.113.5"), user_agent: Some("test") }
    }

    #[tokio::test]
    async fn login_session_logout() {
        let (svc, _) = service_with_user().await;
        let LoginOutcome::Success { token, user } = svc.login(req("ALICE", PW, None)).await.unwrap() else { panic!("expected success") };
        assert_eq!(user.username, "alice");

        let ctx = svc.authenticate(&token).await.unwrap().expect("valid session");
        assert_eq!(ctx.role, Role::Owner);
        assert!(svc.authenticate("not-a-token").await.unwrap().is_none());

        svc.logout(&ctx, None).await.unwrap();
        assert!(svc.authenticate(&token).await.unwrap().is_none(), "logout invalidates the token");
    }

    #[tokio::test]
    async fn failures_are_generic_and_audited() {
        let (svc, _) = service_with_user().await;
        assert!(matches!(svc.login(req("alice", "wrong password!", None)).await, Err(Error::Unauthorized)));
        assert!(matches!(svc.login(req("nobody", PW, None)).await, Err(Error::Unauthorized)));
        let log = svc.store().list_audit(10, None).await.unwrap();
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|r| r.action == "auth.login" && !r.success));
    }

    #[tokio::test]
    async fn lockout_after_repeated_failures_even_with_the_right_password() {
        let (svc, _) = service_with_user().await;
        for _ in 0..MAX_FAILURES {
            let _ = svc.login(req("alice", "wrong password!", None)).await;
        }
        assert!(matches!(svc.login(req("alice", PW, None)).await, Err(Error::RateLimited(_))));
        // a different account from another address is unaffected
        let ok = LoginRequest { ip: Some("198.51.100.7"), ..req("someone-else", "x", None) };
        assert!(matches!(svc.login(ok).await, Err(Error::Unauthorized)));
    }

    #[tokio::test]
    async fn totp_is_required_when_enabled() {
        let (svc, user) = service_with_user().await;
        let e = totp::begin(svc.key(), "alice").unwrap();
        let sealed = totp::confirm(svc.key(), &e.sealed, &totp::current_code(&e.secret_base32)).unwrap();
        svc.store().set_totp(&user.id, Some(&sealed), true).await.unwrap();

        assert!(matches!(svc.login(req("alice", PW, None)).await.unwrap(), LoginOutcome::TotpRequired));
        let other = totp::begin(svc.key(), "x").unwrap();
        assert!(matches!(svc.login(req("alice", PW, Some(&totp::current_code(&other.secret_base32)))).await, Err(Error::Unauthorized)));
        let code = totp::current_code(&e.secret_base32);
        assert!(matches!(svc.login(req("alice", PW, Some(&code))).await.unwrap(), LoginOutcome::Success { .. }));
    }

    #[test]
    fn limiter_window_resets() {
        let l = LoginLimiter::default();
        let keys = vec!["k".to_string()];
        for _ in 0..MAX_FAILURES {
            l.failure(&keys, 1000);
        }
        assert!(l.check(&keys, 1001).is_err());
        assert!(l.check(&keys, 1000 + LOCKOUT_SECS + 1).is_ok(), "lockout expires");
        l.failure(&keys, 1000 + WINDOW_SECS + 5);
        assert!(l.check(&keys, 1000 + WINDOW_SECS + 6).is_ok(), "old failures are forgotten");
    }
}
