use serde::Serialize;
use xp_core::dns::{Record, RecordType};
use xp_core::{Error, Result, new_id, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ZoneRow {
    pub id: String,
    pub name: String,
    /// `local` or `cloudflare`
    pub kind: String,
    pub remote_id: Option<String>,
    pub serial: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct RecordRow {
    pub id: String,
    pub zone_id: String,
    pub name: String,
    pub rtype: String,
    pub content: String,
    pub ttl: i64,
    pub priority: Option<i64>,
    pub proxied: bool,
    pub remote_id: Option<String>,
    /// Set when a site's creation added the record.
    pub auto_site: Option<String>,
    pub created_at: i64,
}

impl RecordRow {
    pub fn to_record(&self) -> Result<Record> {
        Ok(Record {
            name: self.name.clone(),
            rtype: RecordType::parse(&self.rtype)?,
            content: self.content.clone(),
            ttl: u32::try_from(self.ttl).map_err(|_| Error::Internal("stored TTL out of range".into()))?,
            priority: self.priority.and_then(|p| u16::try_from(p).ok()),
        })
    }
}

macro_rules! zone_cols {
    () => {
        "id, name, kind, remote_id, serial, created_at"
    };
}
macro_rules! record_cols {
    () => {
        "id, zone_id, name, rtype, content, ttl, priority, proxied, remote_id, auto_site, created_at"
    };
}

impl Store {
    pub async fn create_zone(&self, name: &str, kind: &str, remote_id: Option<&str>) -> Result<ZoneRow> {
        let id = new_id();
        sqlx::query("INSERT INTO dns_zones (id, name, kind, remote_id, serial, created_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(name)
            .bind(kind)
            .bind(remote_id)
            .bind(now_ts())
            .bind(now_ts())
            .execute(&self.pool)
            .await
            .map_err(|e| match e {
                sqlx::Error::Database(d) if d.is_unique_violation() => Error::Conflict(format!("the zone {name} already exists")),
                other => db(other),
            })?;
        self.zone(&id).await?.ok_or_else(|| Error::Internal("zone vanished".into()))
    }

    pub async fn zone(&self, id: &str) -> Result<Option<ZoneRow>> {
        sqlx::query_as(concat!("SELECT ", zone_cols!(), " FROM dns_zones WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn list_zones(&self) -> Result<Vec<ZoneRow>> {
        sqlx::query_as(concat!("SELECT ", zone_cols!(), " FROM dns_zones ORDER BY name")).fetch_all(&self.pool).await.map_err(db)
    }

    pub async fn delete_zone(&self, id: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM dns_zones WHERE id = ?").bind(id).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected() > 0)
    }

    /// The next serial: the clock, but always higher than the last one handed out.
    pub async fn next_serial(&self, zone_id: &str) -> Result<u32> {
        let prev: i64 =
            sqlx::query_scalar("SELECT serial FROM dns_zones WHERE id = ?").bind(zone_id).fetch_one(&self.pool).await.map_err(db)?;
        let next = now_ts().max(prev + 1);
        sqlx::query("UPDATE dns_zones SET serial = ? WHERE id = ?").bind(next).bind(zone_id).execute(&self.pool).await.map_err(db)?;
        u32::try_from(next).map_err(|_| Error::Internal("zone serial overflow".into()))
    }

    pub async fn zone_records(&self, zone_id: &str) -> Result<Vec<RecordRow>> {
        sqlx::query_as(concat!(
            "SELECT ",
            record_cols!(),
            " FROM dns_records WHERE zone_id = ? ORDER BY rtype != 'NS', name != '@', name, rtype, content"
        ))
        .bind(zone_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    pub async fn record(&self, id: &str) -> Result<Option<RecordRow>> {
        sqlx::query_as(concat!("SELECT ", record_cols!(), " FROM dns_records WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn record_count(&self, zone_id: &str) -> Result<i64> {
        sqlx::query_scalar("SELECT COUNT(*) FROM dns_records WHERE zone_id = ?").bind(zone_id).fetch_one(&self.pool).await.map_err(db)
    }

    pub async fn add_record(
        &self,
        zone_id: &str,
        r: &Record,
        proxied: bool,
        remote_id: Option<&str>,
        auto_site: Option<&str>,
    ) -> Result<RecordRow> {
        let id = new_id();
        sqlx::query(
            "INSERT INTO dns_records (id, zone_id, name, rtype, content, ttl, priority, proxied, remote_id, auto_site, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(zone_id)
        .bind(&r.name)
        .bind(r.rtype.as_str())
        .bind(&r.content)
        .bind(i64::from(r.ttl))
        .bind(r.priority.map(i64::from))
        .bind(proxied)
        .bind(remote_id)
        .bind(auto_site)
        .bind(now_ts())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        self.record(&id).await?.ok_or_else(|| Error::Internal("record vanished".into()))
    }

    pub async fn update_record(&self, id: &str, r: &Record, proxied: bool) -> Result<bool> {
        let res = sqlx::query("UPDATE dns_records SET name = ?, rtype = ?, content = ?, ttl = ?, priority = ?, proxied = ? WHERE id = ?")
            .bind(&r.name)
            .bind(r.rtype.as_str())
            .bind(&r.content)
            .bind(i64::from(r.ttl))
            .bind(r.priority.map(i64::from))
            .bind(proxied)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_record(&self, id: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM dns_records WHERE id = ?").bind(id).execute(&self.pool).await.map_err(db)?;
        Ok(r.rows_affected() > 0)
    }

    /// Removes the records a site's creation added and returns the zones that changed.
    pub async fn delete_site_records(&self, site_id: &str) -> Result<Vec<String>> {
        let zones: Vec<String> = sqlx::query_scalar("SELECT DISTINCT zone_id FROM dns_records WHERE auto_site = ?")
            .bind(site_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        sqlx::query("DELETE FROM dns_records WHERE auto_site = ?").bind(site_id).execute(&self.pool).await.map_err(db)?;
        Ok(zones)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, ip: &str) -> Record {
        Record { name: name.into(), rtype: RecordType::A, content: ip.into(), ttl: 3600, priority: None }
    }

    #[tokio::test]
    async fn zones_hold_records_and_serials_only_grow() {
        let store = Store::open_in_memory().await.unwrap();
        let z = store.create_zone("example.com", "local", None).await.unwrap();
        assert!(matches!(store.create_zone("example.com", "local", None).await, Err(Error::Conflict(_))));

        let r = store.add_record(&z.id, &a("www", "203.0.113.7"), false, None, Some("site-1")).await.unwrap();
        store.add_record(&z.id, &a("@", "203.0.113.7"), false, None, None).await.unwrap();
        assert_eq!(store.record_count(&z.id).await.unwrap(), 2);
        assert_eq!(store.zone_records(&z.id).await.unwrap()[0].name, "@", "the apex sorts first");
        assert_eq!(r.to_record().unwrap(), a("www", "203.0.113.7"));

        let s1 = store.next_serial(&z.id).await.unwrap();
        let s2 = store.next_serial(&z.id).await.unwrap();
        assert!(s2 > s1, "{s1} {s2}");

        assert!(store.update_record(&r.id, &a("www", "203.0.113.8"), false).await.unwrap());
        assert_eq!(store.record(&r.id).await.unwrap().unwrap().content, "203.0.113.8");

        // a site's records can be removed without touching the rest
        assert_eq!(store.delete_site_records("site-1").await.unwrap(), vec![z.id.clone()]);
        assert_eq!(store.record_count(&z.id).await.unwrap(), 1);

        // deleting a zone takes its records along
        assert!(store.delete_zone(&z.id).await.unwrap());
        assert_eq!(store.record_count(&z.id).await.unwrap(), 0);
    }
}
