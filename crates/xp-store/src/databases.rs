use serde::Serialize;
use xp_core::{Error, Result, new_id, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct DatabaseRecord {
    pub id: String,
    pub site_id: Option<String>,
    pub engine: String,
    pub name: String,
    pub db_user: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProcessRecord {
    pub exec: String,
    pub workdir: String,
}

macro_rules! db_columns {
    () => {
        "id, site_id, engine, name, db_user, created_at"
    };
}

impl Store {
    pub async fn create_database(&self, site_id: Option<&str>, engine: &str, name: &str, db_user: &str) -> Result<DatabaseRecord> {
        let id = new_id();
        sqlx::query("INSERT INTO databases (id, site_id, engine, name, db_user, created_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(site_id)
            .bind(engine)
            .bind(name)
            .bind(db_user)
            .bind(now_ts())
            .execute(&self.pool)
            .await
            .map_err(|e| match e {
                sqlx::Error::Database(d) if d.is_unique_violation() => {
                    Error::Conflict(format!("a {engine} database named '{name}' already exists"))
                }
                other => db(other),
            })?;
        self.database(&id).await?.ok_or_else(|| Error::Internal("database record vanished".into()))
    }

    pub async fn database(&self, id: &str) -> Result<Option<DatabaseRecord>> {
        sqlx::query_as(concat!("SELECT ", db_columns!(), " FROM databases WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn list_databases(&self) -> Result<Vec<DatabaseRecord>> {
        sqlx::query_as(concat!("SELECT ", db_columns!(), " FROM databases ORDER BY name")).fetch_all(&self.pool).await.map_err(db)
    }

    pub async fn delete_database(&self, id: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM databases WHERE id = ?").bind(id).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected() > 0)
    }

    pub async fn set_site_process(&self, site_id: &str, exec_json: &str, workdir: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO site_process (site_id, exec, workdir, updated_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(site_id) DO UPDATE SET exec = excluded.exec, workdir = excluded.workdir, updated_at = excluded.updated_at",
        )
        .bind(site_id)
        .bind(exec_json)
        .bind(workdir)
        .bind(now_ts())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn site_process(&self, site_id: &str) -> Result<Option<ProcessRecord>> {
        sqlx::query_as("SELECT exec, workdir FROM site_process WHERE site_id = ?")
            .bind(site_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn database_names_are_unique_per_engine() {
        let store = Store::open_in_memory().await.unwrap();
        store.create_database(None, "mysql", "shop", "shop_u").await.unwrap();
        assert!(matches!(store.create_database(None, "mysql", "shop", "other").await, Err(Error::Conflict(_))));
        let pg = store.create_database(None, "postgres", "shop", "shop_u").await.unwrap();
        assert_eq!(store.list_databases().await.unwrap().len(), 2);
        assert!(store.delete_database(&pg.id).await.unwrap());
        assert!(!store.delete_database(&pg.id).await.unwrap());
    }
}
