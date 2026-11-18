use std::time::{SystemTime, UNIX_EPOCH};

/// Time-ordered unique id (UUIDv7), used for every database row.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Current unix time in seconds. All timestamps in the database use this.
pub fn now_ts() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
