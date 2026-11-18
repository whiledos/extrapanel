use serde::Serialize;
use xp_core::{Result, new_id, now_ts};

use crate::users::User;
use crate::{Store, db};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ApiToken {
    pub id: String,
    pub user_id: String,
    pub name: String,
    #[serde(skip)]
    pub token_hash: String,
    pub prefix: String,
    pub scope: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub expires_at: Option<i64>,
}

macro_rules! token_columns {
    () => {
        "id, user_id, name, token_hash, prefix, scope, created_at, last_used_at, expires_at"
    };
}

impl Store {
    pub async fn create_api_token(
        &self,
        user_id: &str,
        name: &str,
        token_hash: &str,
        prefix: &str,
        scope: &str,
        expires_at: Option<i64>,
    ) -> Result<ApiToken> {
        let id = new_id();
        sqlx::query(
            "INSERT INTO api_tokens (id, user_id, name, token_hash, prefix, scope, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(name)
        .bind(token_hash)
        .bind(prefix)
        .bind(scope)
        .bind(now_ts())
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        sqlx::query_as(concat!("SELECT ", token_columns!(), " FROM api_tokens WHERE id = ?"))
            .bind(&id)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    /// The token and its (enabled) owner, if the token exists and has not expired.
    pub async fn api_token_with_user(&self, token_hash: &str) -> Result<Option<(ApiToken, User)>> {
        let Some(token): Option<ApiToken> = sqlx::query_as(concat!(
            "SELECT ",
            token_columns!(),
            " FROM api_tokens WHERE token_hash = ? AND (expires_at IS NULL OR expires_at > ?)"
        ))
        .bind(token_hash)
        .bind(now_ts())
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        else {
            return Ok(None);
        };
        let user = self.user_by_id(&token.user_id).await?.filter(|u| !u.disabled);
        Ok(user.map(|u| (token, u)))
    }

    pub async fn touch_api_token(&self, id: &str) -> Result<()> {
        sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?").bind(now_ts()).bind(id).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    pub async fn list_api_tokens(&self, user_id: &str) -> Result<Vec<ApiToken>> {
        sqlx::query_as(concat!("SELECT ", token_columns!(), " FROM api_tokens WHERE user_id = ? ORDER BY created_at DESC"))
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    /// True if a token with that id belonged to `user_id` and was removed.
    pub async fn delete_api_token(&self, id: &str, user_id: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM api_tokens WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(r.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewUser;

    #[tokio::test]
    async fn tokens_expire_and_follow_the_user() {
        let store = Store::open_in_memory().await.unwrap();
        let user = store
            .create_user(NewUser {
                username: "u".into(),
                email: None,
                password_hash: "h".into(),
                role: "admin".into(),
                locale: "en".into(),
                totp_secret: None,
            })
            .await
            .unwrap();
        let live = store.create_api_token(&user.id, "ci", "hash-live", "xpt_abcd", "write", None).await.unwrap();
        store.create_api_token(&user.id, "old", "hash-old", "xpt_efgh", "read", Some(now_ts() - 5)).await.unwrap();

        assert_eq!(store.api_token_with_user("hash-live").await.unwrap().unwrap().1.id, user.id);
        assert!(store.api_token_with_user("hash-old").await.unwrap().is_none(), "expired");
        assert!(store.api_token_with_user("nope").await.unwrap().is_none());
        assert_eq!(store.list_api_tokens(&user.id).await.unwrap().len(), 2);

        assert!(!store.delete_api_token(&live.id, "someone-else").await.unwrap(), "only the owner can revoke");
        assert!(store.delete_api_token(&live.id, &user.id).await.unwrap());
        assert!(store.api_token_with_user("hash-live").await.unwrap().is_none());
    }
}
