use serde::Serialize;
use xp_core::{Error, Result, new_id, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub email: Option<String>,
    #[serde(skip)]
    pub password_hash: String,
    pub role: String,
    pub locale: String,
    /// TOTP secret sealed with the master key.
    #[serde(skip)]
    pub totp_secret: Option<String>,
    pub totp_enabled: bool,
    pub disabled: bool,
    pub created_at: i64,
    pub last_login_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct NewUser {
    pub username: String,
    pub email: Option<String>,
    pub password_hash: String,
    pub role: String,
    pub locale: String,
    pub totp_secret: Option<String>,
}

// sqlx 0.9 only accepts `&'static str` SQL, so shared column lists are macros.
macro_rules! user_columns {
    () => {
        "id, username, email, password_hash, role, locale, totp_secret, totp_enabled, disabled, created_at, last_login_at"
    };
}

impl Store {
    pub async fn create_user(&self, new: NewUser) -> Result<User> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        insert_user(&mut conn, new).await
    }

    pub async fn user_count(&self) -> Result<i64> {
        sqlx::query_scalar("SELECT COUNT(*) FROM users").fetch_one(&self.pool).await.map_err(db)
    }

    pub async fn user_by_id(&self, id: &str) -> Result<Option<User>> {
        sqlx::query_as(concat!("SELECT ", user_columns!(), " FROM users WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    /// Case-insensitive.
    pub async fn user_by_username(&self, username: &str) -> Result<Option<User>> {
        sqlx::query_as(concat!("SELECT ", user_columns!(), " FROM users WHERE username = ?"))
            .bind(username)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn list_users(&self) -> Result<Vec<User>> {
        sqlx::query_as(concat!("SELECT ", user_columns!(), " FROM users ORDER BY created_at")).fetch_all(&self.pool).await.map_err(db)
    }

    pub async fn set_user_role(&self, user_id: &str, role: &str) -> Result<()> {
        sqlx::query("UPDATE users SET role = ? WHERE id = ?").bind(role).bind(user_id).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    pub async fn set_user_disabled(&self, user_id: &str, disabled: bool) -> Result<()> {
        sqlx::query("UPDATE users SET disabled = ? WHERE id = ?").bind(disabled).bind(user_id).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    pub async fn delete_user(&self, user_id: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM users WHERE id = ?").bind(user_id).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected() > 0)
    }

    /// Enabled accounts with the owner role.
    pub async fn active_owner_count(&self) -> Result<i64> {
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'owner' AND disabled = 0").fetch_one(&self.pool).await.map_err(db)
    }

    pub async fn touch_login(&self, user_id: &str) -> Result<()> {
        sqlx::query("UPDATE users SET last_login_at = ? WHERE id = ?")
            .bind(now_ts())
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    pub async fn set_password_hash(&self, user_id: &str, hash: &str) -> Result<()> {
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(hash).bind(user_id).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    pub async fn set_totp(&self, user_id: &str, sealed_secret: Option<&str>, enabled: bool) -> Result<()> {
        sqlx::query("UPDATE users SET totp_secret = ?, totp_enabled = ? WHERE id = ?")
            .bind(sealed_secret)
            .bind(enabled)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    pub async fn set_user_locale(&self, user_id: &str, locale: &str) -> Result<()> {
        sqlx::query("UPDATE users SET locale = ? WHERE id = ?").bind(locale).bind(user_id).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    /// First-run completion as ONE transaction: consume the setup token, make
    /// sure no user exists yet, create the administrator and store settings.
    /// Two concurrent attempts cannot both succeed.
    pub async fn complete_setup(&self, token_hash: &str, admin: NewUser, settings: &[(&str, &str)]) -> Result<User> {
        let now = now_ts();
        let mut tx = self.pool.begin().await.map_err(db)?;

        let used = sqlx::query("UPDATE setup_tokens SET used_at = ? WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?")
            .bind(now)
            .bind(token_hash)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        if used.rows_affected() != 1 {
            return Err(Error::Unauthorized);
        }
        let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users").fetch_one(&mut *tx).await.map_err(db)?;
        if existing > 0 {
            return Err(Error::Conflict("setup was already completed".into()));
        }
        let user = insert_user(&mut tx, admin).await?;
        for (key, value) in settings {
            sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
                .bind(key)
                .bind(value)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(user)
    }

    // ---- setup tokens ----------------------------------------------------

    /// Issues a new setup token (stores its hash), invalidating older unused ones.
    pub async fn issue_setup_token(&self, token_hash: &str, ttl_secs: i64) -> Result<()> {
        let now = now_ts();
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("DELETE FROM setup_tokens WHERE used_at IS NULL").execute(&mut *tx).await.map_err(db)?;
        sqlx::query("INSERT INTO setup_tokens (token_hash, created_at, expires_at) VALUES (?, ?, ?)")
            .bind(token_hash)
            .bind(now)
            .bind(now + ttl_secs)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// True if the token exists, is unused and not expired.
    pub async fn setup_token_valid(&self, token_hash: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM setup_tokens WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?")
            .bind(token_hash)
            .bind(now_ts())
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        Ok(n == 1)
    }
}

async fn insert_user(conn: &mut sqlx::SqliteConnection, new: NewUser) -> Result<User> {
    let id = new_id();
    let now = now_ts();
    sqlx::query(
        "INSERT INTO users (id, username, email, password_hash, role, locale, totp_secret, totp_enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&new.username)
    .bind(&new.email)
    .bind(&new.password_hash)
    .bind(&new.role)
    .bind(&new.locale)
    .bind(&new.totp_secret)
    .bind(new.totp_secret.is_some())
    .bind(now)
    .execute(&mut *conn)
    .await
    .map_err(|e| match db(e) {
        Error::Conflict(_) => Error::Conflict(format!("user '{}' already exists", new.username)),
        other => other,
    })?;
    sqlx::query_as(concat!("SELECT ", user_columns!(), " FROM users WHERE id = ?")).bind(&id).fetch_one(&mut *conn).await.map_err(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(name: &str) -> NewUser {
        NewUser {
            username: name.into(),
            email: None,
            password_hash: "hash".into(),
            role: "owner".into(),
            locale: "en".into(),
            totp_secret: None,
        }
    }

    #[tokio::test]
    async fn setup_is_single_use_and_atomic() {
        let store = Store::open_in_memory().await.unwrap();
        store.issue_setup_token("tok", 1800).await.unwrap();
        assert!(store.setup_token_valid("tok").await.unwrap());
        assert!(!store.setup_token_valid("other").await.unwrap());

        let user = store.complete_setup("tok", admin("Admin"), &[("locale", "ru")]).await.unwrap();
        assert_eq!(user.username, "Admin");
        assert_eq!(store.setting("locale").await.unwrap().as_deref(), Some("ru"));

        // token is burnt, and a second admin can never be created through setup
        assert!(matches!(store.complete_setup("tok", admin("evil"), &[]).await, Err(Error::Unauthorized)));
        store.issue_setup_token("tok2", 1800).await.unwrap();
        assert!(matches!(store.complete_setup("tok2", admin("evil"), &[]).await, Err(Error::Conflict(_))));
        assert_eq!(store.user_count().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn expired_token_is_rejected_and_reissue_replaces_old() {
        let store = Store::open_in_memory().await.unwrap();
        store.issue_setup_token("old", -1).await.unwrap();
        assert!(!store.setup_token_valid("old").await.unwrap());
        assert!(matches!(store.complete_setup("old", admin("a"), &[]).await, Err(Error::Unauthorized)));

        store.issue_setup_token("a", 60).await.unwrap();
        store.issue_setup_token("b", 60).await.unwrap();
        assert!(!store.setup_token_valid("a").await.unwrap(), "reissue invalidates the previous token");
        assert!(store.setup_token_valid("b").await.unwrap());
    }

    #[tokio::test]
    async fn usernames_are_case_insensitive_unique() {
        let store = Store::open_in_memory().await.unwrap();
        store.create_user(admin("Alice")).await.unwrap();
        assert!(matches!(store.create_user(admin("alice")).await, Err(Error::Conflict(_))));
        assert!(store.user_by_username("ALICE").await.unwrap().is_some());
    }
}
