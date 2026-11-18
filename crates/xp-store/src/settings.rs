use xp_core::{Result, now_ts};

use crate::{Store, db};

/// Well-known setting keys.
pub mod keys {
    pub const LOCALE: &str = "locale";
    /// `simple` or `full`
    pub const USER_MODE: &str = "user_mode";
    pub const SETUP_COMPLETED_AT: &str = "setup_completed_at";
    /// Web server used for new sites (`WebServerKind::as_str`).
    pub const WEBSERVER: &str = "webserver";
    /// Public addresses of this server, used for the records a new site needs.
    pub const DNS_IPV4: &str = "dns_ipv4";
    pub const DNS_IPV6: &str = "dns_ipv6";
    /// Comma-separated name server host names for new zones (default `ns1.<zone>`).
    pub const DNS_NS: &str = "dns_ns";
    /// Cloudflare API token, sealed with the master key.
    pub const CLOUDFLARE_TOKEN: &str = "cloudflare_token";
    /// White-label name and accent colour.
    /// `stable` or `beta`, and the server releases come from.
    pub const UPDATE_CHANNEL: &str = "update_channel";
    pub const UPDATE_URL: &str = "update_url";
    /// Anthropic API key (sealed) and model for the AI helper.
    pub const AI_KEY: &str = "ai_key";
    pub const AI_MODEL: &str = "ai_model";
    /// The panel's own domain: JSON `{"domain": ..., "site_id": ...}` of the proxy site in front of it.
    pub const PANEL_DOMAIN: &str = "panel_domain";
    pub const BRAND_NAME: &str = "brand_name";
    pub const BRAND_ACCENT: &str = "brand_accent";
}

impl Store {
    pub async fn setting(&self, key: &str) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT value FROM settings WHERE key = ?").bind(key).fetch_optional(&self.pool).await.map_err(db)
    }

    pub async fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now_ts())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }
}
