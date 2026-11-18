use serde::Serialize;
use xp_core::{Result, new_id, now_ts};

use crate::{Store, db};

#[derive(Debug, Clone, Copy, sqlx::FromRow, Serialize, PartialEq)]
pub struct Sample {
    pub ts: i64,
    pub cpu: f64,
    pub mem: f64,
    pub disk: f64,
    pub load1: f64,
    pub rx: f64,
    pub tx: f64,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct AlertRow {
    pub id: String,
    pub kind: String,
    pub message: String,
    pub opened_at: i64,
    pub resolved_at: Option<i64>,
}

impl Store {
    pub async fn add_sample(&self, s: &Sample) -> Result<()> {
        sqlx::query("INSERT OR REPLACE INTO metric_samples (ts, cpu, mem, disk, load1, rx, tx) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(s.ts)
            .bind(s.cpu)
            .bind(s.mem)
            .bind(s.disk)
            .bind(s.load1)
            .bind(s.rx)
            .bind(s.tx)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Samples since `since`, averaged into buckets of `bucket` seconds (1 keeps every row).
    pub async fn samples(&self, since: i64, bucket: i64) -> Result<Vec<Sample>> {
        let bucket = bucket.max(1);
        sqlx::query_as(
            "SELECT (ts / ?1) * ?1 AS ts, AVG(cpu) AS cpu, AVG(mem) AS mem, AVG(disk) AS disk, AVG(load1) AS load1, AVG(rx) AS rx, AVG(tx) AS tx \
             FROM metric_samples WHERE ts >= ?2 GROUP BY ts / ?1 ORDER BY 1",
        )
        .bind(bucket)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    /// The newest `n` samples, oldest first.
    pub async fn recent_samples(&self, n: i64) -> Result<Vec<Sample>> {
        let mut rows: Vec<Sample> = sqlx::query_as("SELECT ts, cpu, mem, disk, load1, rx, tx FROM metric_samples ORDER BY ts DESC LIMIT ?")
            .bind(n)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.reverse();
        Ok(rows)
    }

    pub async fn prune_samples(&self, before: i64) -> Result<u64> {
        Ok(sqlx::query("DELETE FROM metric_samples WHERE ts < ?").bind(before).execute(&self.pool).await.map_err(db)?.rows_affected())
    }

    /// Opens an alert unless one of this kind is already open. True if a new one was opened.
    pub async fn open_alert(&self, kind: &str, message: &str) -> Result<bool> {
        let open: Option<String> = sqlx::query_scalar("SELECT id FROM alerts WHERE kind = ? AND resolved_at IS NULL")
            .bind(kind)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        if open.is_some() {
            return Ok(false);
        }
        sqlx::query("INSERT INTO alerts (id, kind, message, opened_at) VALUES (?, ?, ?, ?)")
            .bind(new_id())
            .bind(kind)
            .bind(message)
            .bind(now_ts())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(true)
    }

    /// Closes the open alert of this kind. True if there was one.
    pub async fn resolve_alert(&self, kind: &str) -> Result<bool> {
        let r = sqlx::query("UPDATE alerts SET resolved_at = ? WHERE kind = ? AND resolved_at IS NULL")
            .bind(now_ts())
            .bind(kind)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(r.rows_affected() > 0)
    }

    pub async fn alerts(&self, limit: i64) -> Result<Vec<AlertRow>> {
        sqlx::query_as("SELECT id, kind, message, opened_at, resolved_at FROM alerts ORDER BY opened_at DESC, rowid DESC LIMIT ?")
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ts: i64, cpu: f64) -> Sample {
        Sample { ts, cpu, mem: 50.0, disk: 40.0, load1: 0.5, rx: 10.0, tx: 5.0 }
    }

    #[tokio::test]
    async fn samples_are_bucketed_and_pruned() {
        let store = Store::open_in_memory().await.unwrap();
        for (i, cpu) in [10.0, 20.0, 30.0, 40.0].into_iter().enumerate() {
            store.add_sample(&sample(1000 + i as i64 * 60, cpu)).await.unwrap();
        }
        assert_eq!(store.samples(0, 1).await.unwrap().len(), 4);
        let coarse = store.samples(0, 120).await.unwrap();
        assert_eq!(coarse.len(), 2, "1000/1060 share a bucket, 1120/1180 the next one: {coarse:?}");
        assert_eq!(store.recent_samples(2).await.unwrap().iter().map(|s| s.cpu).collect::<Vec<_>>(), [30.0, 40.0]);
        assert_eq!(store.prune_samples(1100).await.unwrap(), 2);
        assert_eq!(store.samples(0, 1).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_alert_opens_once_until_it_is_resolved() {
        let store = Store::open_in_memory().await.unwrap();
        assert!(store.open_alert("cpu", "CPU is at 95%").await.unwrap());
        assert!(!store.open_alert("cpu", "CPU is at 96%").await.unwrap());
        assert!(store.open_alert("disk", "disk full").await.unwrap());
        assert!(store.resolve_alert("cpu").await.unwrap());
        assert!(!store.resolve_alert("cpu").await.unwrap());
        assert!(store.open_alert("cpu", "again").await.unwrap(), "a new alert after the old one closed");
        let all = store.alerts(10).await.unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().filter(|a| a.resolved_at.is_none()).count(), 2);
    }
}
