use serde::Serialize;
use xp_core::{Error, Result, now_ts, site::Site, webserver::WebServerKind};

use crate::{Store, db};

#[derive(Debug, Clone, Serialize)]
pub struct SiteRecord {
    pub site: Site,
    pub driver: WebServerKind,
    /// `creating`, `active`, `updating`, `deleting` or `error`.
    pub status: String,
    pub error: Option<String>,
    pub template: Option<String>,
    pub template_values: serde_json::Value,
    pub app_port: Option<u16>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct RawSite {
    spec: String,
    driver: String,
    status: String,
    error: Option<String>,
    template: Option<String>,
    template_values: String,
    app_port: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

impl RawSite {
    fn into_record(self) -> Result<SiteRecord> {
        Ok(SiteRecord {
            site: serde_json::from_str(&self.spec)?,
            driver: WebServerKind::parse(&self.driver)
                .ok_or_else(|| Error::Internal(format!("unknown driver '{}' in database", self.driver)))?,
            status: self.status,
            error: self.error,
            template: self.template,
            template_values: serde_json::from_str(&self.template_values).unwrap_or_default(),
            app_port: self.app_port.and_then(|p| u16::try_from(p).ok()),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ConfigVersionRow {
    pub id: i64,
    pub site_id: String,
    pub version: i64,
    pub driver: String,
    /// JSON array of `{path, sha256, content}`.
    pub files: String,
    pub checksum: String,
    pub note: Option<String>,
    pub created_by: Option<String>,
    pub created_at: i64,
}

macro_rules! raw_columns {
    () => {
        "spec, driver, status, error, template, template_values, app_port, created_at, updated_at"
    };
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct SiteCertRow {
    pub site_id: String,
    pub mode: String,
    /// JSON `xp_ssl::CertInfo`.
    pub info: String,
    pub updated_at: i64,
}

impl Store {
    /// Inserts or updates a site. The model is validated first so the
    /// database never holds a site that could not be rendered.
    pub async fn upsert_site(&self, site: &Site, driver: WebServerKind) -> Result<()> {
        site.validate()?;
        let now = now_ts();
        sqlx::query(
            "INSERT INTO sites (id, slug, owner, kind, driver, spec, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET owner = excluded.owner, kind = excluded.kind, driver = excluded.driver,
                 spec = excluded.spec, updated_at = excluded.updated_at",
        )
        .bind(&site.id)
        .bind(&site.slug)
        .bind(&site.owner)
        .bind(serde_json::to_value(site.kind)?.as_str().unwrap_or_default())
        .bind(driver.as_str())
        .bind(serde_json::to_string(site)?)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| match db(e) {
            Error::Conflict(_) => Error::Conflict(format!("a site with slug '{}' already exists", site.slug)),
            other => other,
        })?;
        Ok(())
    }

    pub async fn site(&self, id: &str) -> Result<Option<SiteRecord>> {
        let raw: Option<RawSite> = sqlx::query_as(concat!("SELECT ", raw_columns!(), " FROM sites WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        raw.map(RawSite::into_record).transpose()
    }

    pub async fn site_by_slug(&self, slug: &str) -> Result<Option<SiteRecord>> {
        let raw: Option<RawSite> = sqlx::query_as(concat!("SELECT ", raw_columns!(), " FROM sites WHERE slug = ?"))
            .bind(slug)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        raw.map(RawSite::into_record).transpose()
    }

    pub async fn list_sites(&self) -> Result<Vec<SiteRecord>> {
        let raw: Vec<RawSite> =
            sqlx::query_as(concat!("SELECT ", raw_columns!(), " FROM sites ORDER BY slug")).fetch_all(&self.pool).await.map_err(db)?;
        raw.into_iter().map(RawSite::into_record).collect()
    }

    /// Records which template and inputs a site came from.
    pub async fn set_site_meta(&self, id: &str, template: Option<&str>, values: &serde_json::Value, app_port: Option<u16>) -> Result<()> {
        sqlx::query("UPDATE sites SET template = ?, template_values = ?, app_port = ?, updated_at = ? WHERE id = ?")
            .bind(template)
            .bind(values.to_string())
            .bind(app_port.map(i64::from))
            .bind(now_ts())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    pub async fn set_site_status(&self, id: &str, status: &str, error: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE sites SET status = ?, error = ?, updated_at = ? WHERE id = ?")
            .bind(status)
            .bind(error)
            .bind(now_ts())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Ports already taken by app sites.
    pub async fn used_app_ports(&self) -> Result<Vec<u16>> {
        let rows: Vec<i64> =
            sqlx::query_scalar("SELECT app_port FROM sites WHERE app_port IS NOT NULL").fetch_all(&self.pool).await.map_err(db)?;
        Ok(rows.into_iter().filter_map(|p| u16::try_from(p).ok()).collect())
    }

    pub async fn set_site_cert(&self, site_id: &str, mode: &str, info_json: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO site_certs (site_id, mode, info, updated_at) VALUES (?, ?, ?, ?)
             ON CONFLICT(site_id) DO UPDATE SET mode = excluded.mode, info = excluded.info, updated_at = excluded.updated_at",
        )
        .bind(site_id)
        .bind(mode)
        .bind(info_json)
        .bind(now_ts())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn site_cert(&self, site_id: &str) -> Result<Option<SiteCertRow>> {
        sqlx::query_as("SELECT site_id, mode, info, updated_at FROM site_certs WHERE site_id = ?")
            .bind(site_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn delete_site(&self, id: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM sites WHERE id = ?").bind(id).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected() > 0)
    }

    /// Appends a config version and returns its number (1, 2, ...).
    pub async fn add_config_version(
        &self,
        site_id: &str,
        driver: WebServerKind,
        files_json: &str,
        checksum: &str,
        note: Option<&str>,
        created_by: Option<&str>,
    ) -> Result<i64> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let next: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) + 1 FROM config_versions WHERE site_id = ?")
            .bind(site_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query("INSERT INTO config_versions (site_id, version, driver, files, checksum, note, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(site_id)
            .bind(next)
            .bind(driver.as_str())
            .bind(files_json)
            .bind(checksum)
            .bind(note)
            .bind(created_by)
            .bind(now_ts())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(next)
    }

    /// Newest first.
    pub async fn config_versions(&self, site_id: &str, limit: i64) -> Result<Vec<ConfigVersionRow>> {
        sqlx::query_as(
            "SELECT id, site_id, version, driver, files, checksum, note, created_by, created_at
             FROM config_versions WHERE site_id = ? ORDER BY version DESC LIMIT ?",
        )
        .bind(site_id)
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xp_core::site::fixtures::static_site;

    #[tokio::test]
    async fn site_round_trip_and_versions() {
        let store = Store::open_in_memory().await.unwrap();
        let site = static_site();
        store.upsert_site(&site, WebServerKind::Nginx).await.unwrap();

        let got = store.site(&site.id).await.unwrap().unwrap();
        assert_eq!(got.site, site);
        assert_eq!(got.driver, WebServerKind::Nginx);
        assert_eq!(store.site_by_slug("example-com").await.unwrap().unwrap().site.id, site.id);

        // update keeps one row
        let mut changed = site.clone();
        changed.maintenance = true;
        store.upsert_site(&changed, WebServerKind::Nginx).await.unwrap();
        assert_eq!(store.list_sites().await.unwrap().len(), 1);
        assert!(store.site(&site.id).await.unwrap().unwrap().site.maintenance);

        // another site id with the same slug conflicts
        let mut dup = site.clone();
        dup.id = "other-id".into();
        assert!(matches!(store.upsert_site(&dup, WebServerKind::Nginx).await, Err(Error::Conflict(_))));

        assert_eq!(store.add_config_version(&site.id, WebServerKind::Nginx, "[]", "aa", Some("first"), None).await.unwrap(), 1);
        assert_eq!(store.add_config_version(&site.id, WebServerKind::Nginx, "[]", "bb", None, None).await.unwrap(), 2);
        let versions = store.config_versions(&site.id, 10).await.unwrap();
        assert_eq!(versions.iter().map(|v| v.version).collect::<Vec<_>>(), [2, 1]);

        assert!(store.delete_site(&site.id).await.unwrap());
        assert!(store.config_versions(&site.id, 10).await.unwrap().is_empty(), "versions cascade with the site");
    }

    #[tokio::test]
    async fn invalid_sites_never_reach_the_database() {
        let store = Store::open_in_memory().await.unwrap();
        let mut site = static_site();
        site.docroot = "/etc".into();
        assert!(store.upsert_site(&site, WebServerKind::Nginx).await.is_err());
        assert!(store.list_sites().await.unwrap().is_empty());
    }
}
