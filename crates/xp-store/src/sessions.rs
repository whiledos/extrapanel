use serde::Serialize;
use xp_core::{Result, now_ts};

use crate::users::User;
use crate::{Store, db};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Session {
    /// SHA-256 (hex) of the cookie token.
    pub id: String,
    pub user_id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_seen_at: i64,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewSession<'a> {
    pub id_hash: &'a str,
    pub user_id: &'a str,
    pub expires_at: i64,
    pub ip: Option<&'a str>,
    pub user_agent: Option<&'a str>,
}

impl Store {
    pub async fn create_session(&self, s: NewSession<'_>) -> Result<()> {
        let now = now_ts();
        sqlx::query(
            "INSERT INTO sessions (id, user_id, created_at, expires_at, last_seen_at, ip, user_agent) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(s.id_hash)
        .bind(s.user_id)
        .bind(now)
        .bind(s.expires_at)
        .bind(now)
        .bind(s.ip)
        .bind(s.user_agent.map(|ua| ua.chars().take(200).collect::<String>()))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// The session and its user, if the session exists, has not expired and
    /// the account is enabled.
    pub async fn session_with_user(&self, id_hash: &str) -> Result<Option<(Session, User)>> {
        let now = now_ts();
        let Some(session): Option<Session> = sqlx::query_as(
            "SELECT id, user_id, created_at, expires_at, last_seen_at, ip, user_agent FROM sessions WHERE id = ? AND expires_at > ?",
        )
        .bind(id_hash)
        .bind(now)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        else {
            return Ok(None);
        };
        let user = self.user_by_id(&session.user_id).await?.filter(|u| !u.disabled);
        Ok(user.map(|u| (session, u)))
    }

    /// Sliding expiry: extends the session and records activity.
    pub async fn touch_session(&self, id_hash: &str, new_expires_at: i64) -> Result<()> {
        sqlx::query("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?")
            .bind(now_ts())
            .bind(new_expires_at)
            .bind(id_hash)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    pub async fn delete_session(&self, id_hash: &str) -> Result<()> {
        sqlx::query("DELETE FROM sessions WHERE id = ?").bind(id_hash).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    pub async fn delete_user_sessions(&self, user_id: &str) -> Result<u64> {
        let r = sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(user_id).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected())
    }

    pub async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<Session>> {
        sqlx::query_as("SELECT id, user_id, created_at, expires_at, last_seen_at, ip, user_agent FROM sessions WHERE user_id = ? AND expires_at > ? ORDER BY last_seen_at DESC")
            .bind(user_id)
            .bind(now_ts())
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn purge_expired_sessions(&self) -> Result<u64> {
        let r = sqlx::query("DELETE FROM sessions WHERE expires_at <= ?").bind(now_ts()).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewUser;

    #[tokio::test]
    async fn session_lifecycle() {
        let store = Store::open_in_memory().await.unwrap();
        let user = store
            .create_user(NewUser {
                username: "u".into(),
                email: None,
                password_hash: "h".into(),
                role: "owner".into(),
                locale: "en".into(),
                totp_secret: None,
            })
            .await
            .unwrap();
        let now = now_ts();
        store
            .create_session(NewSession { id_hash: "live", user_id: &user.id, expires_at: now + 100, ip: Some("1.2.3.4"), user_agent: None })
            .await
            .unwrap();
        store
            .create_session(NewSession { id_hash: "dead", user_id: &user.id, expires_at: now - 1, ip: None, user_agent: None })
            .await
            .unwrap();

        assert!(store.session_with_user("live").await.unwrap().is_some());
        assert!(store.session_with_user("dead").await.unwrap().is_none(), "expired sessions never authenticate");
        assert!(store.session_with_user("nope").await.unwrap().is_none());
        assert_eq!(store.purge_expired_sessions().await.unwrap(), 1);

        store.delete_session("live").await.unwrap();
        assert!(store.session_with_user("live").await.unwrap().is_none());
    }
}
