//! Embedded SQLite storage. The panel keeps its own state in SQLite so it keeps
//! working even when the MySQL/PostgreSQL servers it manages are down.

mod audit;
mod databases;
mod deploy;
mod dns;
mod jobs;
mod monitoring;
mod sessions;
mod settings;
mod sites;
mod tokens;
mod users;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous};
use xp_core::{Error, Result};

pub use audit::{AuditEntry, AuditRow};
pub use databases::{DatabaseRecord, ProcessRecord};
pub use deploy::{DeployConfig, DeploymentRow};
pub use dns::{RecordRow, ZoneRow};
pub use jobs::{JobLogRow, JobRow, JobState, NewJob, StepRow, StepState};
pub use monitoring::{AlertRow, Sample};
pub use sessions::{NewSession, Session};
pub use settings::keys as setting_keys;
pub use sites::{ConfigVersionRow, SiteCertRow, SiteRecord};
pub use tokens::ApiToken;
pub use users::{NewUser, User};

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens (creating if needed) the database at `path` and applies migrations.
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        Self::connect(options).await
    }

    async fn connect(options: SqliteConnectOptions) -> Result<Self> {
        let pool = SqlitePoolOptions::new().max_connections(4).connect_with(options).await.map_err(db)?;
        sqlx::migrate!("./migrations").run(&pool).await.map_err(|e| Error::Internal(format!("migration failed: {e}")))?;
        Ok(Self { pool })
    }

    /// For tests of other crates that want a throw-away database.
    pub async fn open_in_memory() -> Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:").map_err(db)?.foreign_keys(true);
        // A private in-memory database exists per connection, so use exactly one.
        let pool =
            SqlitePoolOptions::new().max_connections(1).idle_timeout(None).max_lifetime(None).connect_with(options).await.map_err(db)?;
        sqlx::migrate!("./migrations").run(&pool).await.map_err(|e| Error::Internal(format!("migration failed: {e}")))?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Consistent online copy of the database (used before migrations on update).
    pub async fn backup_to(&self, dest: &Path) -> Result<()> {
        if dest.exists() {
            std::fs::remove_file(dest)?;
        }
        let dest = dest.to_str().ok_or_else(|| Error::invalid("backup path is not valid UTF-8"))?;
        sqlx::query("VACUUM INTO ?").bind(dest).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
}

/// Maps a driver error to the shared error type; unique violations become
/// `Conflict` so callers can report "already exists".
pub(crate) fn db(e: sqlx::Error) -> Error {
    if let Some(d) = e.as_database_error() {
        if d.is_unique_violation() {
            return Error::Conflict("already exists".into());
        }
    }
    Error::Internal(format!("database: {e}"))
}
