//! Background monitoring: one sample a minute into the database, threshold alerts, optional chat webhook.

use serde::{Deserialize, Serialize};
use xp_core::{Result, now_ts};
use xp_rpc::SecurityRequest;
use xp_store::Sample;

use crate::state::AppState;

pub const SETTING: &str = "alerts";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertConfig {
    pub enabled: bool,
    pub cpu: u8,
    pub mem: u8,
    pub disk: u8,
    pub webhook: Option<String>,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self { enabled: true, cpu: 90, mem: 90, disk: 90, webhook: None }
    }
}

impl AlertConfig {
    pub fn validate(&self) -> Result<()> {
        for (name, v) in [("cpu", self.cpu), ("memory", self.mem), ("disk", self.disk)] {
            if !(10..=100).contains(&v) {
                return Err(xp_core::Error::invalid(format!("{name} threshold must be 10..=100")));
            }
        }
        if let Some(url) = self.webhook.as_deref().filter(|u| !u.is_empty()) {
            xp_core::validate::webhook_url(url)?;
        }
        Ok(())
    }
}

/// `(kind, Some(message))` when the reading is over its limit, `(kind, None)` when it is fine.
/// CPU looks at the average of the last five samples so one spike does not page anybody.
pub fn evaluate(cfg: &AlertConfig, recent: &[Sample]) -> Vec<(&'static str, Option<String>)> {
    let Some(last) = recent.last() else { return Vec::new() };
    let tail = &recent[recent.len().saturating_sub(5)..];
    let cpu_avg = tail.iter().map(|s| s.cpu).sum::<f64>() / tail.len() as f64;
    let over = |kind: &'static str, value: f64, limit: u8, label: &str, enough: bool| {
        let message = (enough && value >= f64::from(limit)).then(|| format!("{label} is at {value:.0}% (limit {limit}%)"));
        (kind, message)
    };
    vec![
        over("cpu", cpu_avg, cfg.cpu, "CPU, averaged over 5 minutes,", tail.len() >= 5),
        over("mem", last.mem, cfg.mem, "Memory", true),
        over("disk", last.disk, cfg.disk, "The fullest disk", true),
    ]
}

pub async fn load_config(state: &AppState) -> Result<AlertConfig> {
    Ok(state.store.setting(SETTING).await?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

async fn notify(state: &AppState, cfg: &AlertConfig, text: String) {
    if let Some(url) = cfg.webhook.as_deref().filter(|u| !u.is_empty()) {
        if let Err(e) = state.agent.security(SecurityRequest::Notify { url: url.into(), text }).await {
            tracing::warn!(error = %e, "alert webhook failed");
        }
    }
}

/// Takes one sample and updates alerts. Public so tests and the "check now" button can run it.
pub async fn tick(state: &AppState) -> Result<()> {
    let m = state.metrics.latest();
    if m.mem_total == 0 {
        return Ok(());
    }
    let disk = m.disks.iter().filter(|d| d.total > 0).map(|d| d.used as f64 / d.total as f64 * 100.0).fold(0.0, f64::max);
    let sample = Sample {
        ts: now_ts(),
        cpu: f64::from(m.cpu_percent),
        mem: m.mem_used as f64 / m.mem_total as f64 * 100.0,
        disk,
        load1: m.load[0],
        rx: m.net_rx_bps as f64,
        tx: m.net_tx_bps as f64,
    };
    state.store.add_sample(&sample).await?;

    let cfg = load_config(state).await?;
    if !cfg.enabled {
        return Ok(());
    }
    let host = hostname();
    for (kind, message) in evaluate(&cfg, &state.store.recent_samples(5).await?) {
        match message {
            Some(msg) => {
                if state.store.open_alert(kind, &msg).await? {
                    notify(state, &cfg, format!("[{host}] {msg}")).await;
                }
            }
            None => {
                if state.store.resolve_alert(kind).await? {
                    notify(state, &cfg, format!("[{host}] {kind} is back to normal")).await;
                }
            }
        }
    }
    Ok(())
}

fn hostname() -> String {
    sysinfo::System::host_name().unwrap_or_else(|_| "server".into())
}

/// Starts the once-a-minute loop. History older than two weeks is dropped every hour.
pub fn start(state: AppState) {
    tokio::spawn(async move {
        let mut n: u64 = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            if let Err(e) = tick(&state).await {
                tracing::warn!(error = %e, "monitoring tick failed");
            }
            if let Err(e) = crate::offsite::scheduled(&state).await {
                tracing::warn!(error = %e, "scheduled offsite backup failed to start");
            }
            n += 1;
            if n % 60 == 0 {
                let _ = state.store.prune_samples(now_ts() - 14 * 86_400).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(cpu: f64, mem: f64, disk: f64) -> Sample {
        Sample { ts: 0, cpu, mem, disk, load1: 0.0, rx: 0.0, tx: 0.0 }
    }

    #[test]
    fn cpu_needs_five_minutes_of_load_but_memory_and_disk_alert_at_once() {
        let cfg = AlertConfig::default();
        let spike = [s(10.0, 10.0, 10.0), s(10.0, 10.0, 10.0), s(10.0, 10.0, 10.0), s(10.0, 10.0, 10.0), s(100.0, 10.0, 10.0)];
        assert!(evaluate(&cfg, &spike).iter().all(|(_, m)| m.is_none()), "one spike is not an alert");
        let busy = [s(95.0, 10.0, 10.0); 5];
        assert!(evaluate(&cfg, &busy).iter().any(|(k, m)| *k == "cpu" && m.is_some()));
        assert!(evaluate(&cfg, &busy[..2]).iter().all(|(_, m)| m.is_none()), "not enough history for CPU yet");
        let full = [s(1.0, 95.0, 99.0)];
        let r = evaluate(&cfg, &full);
        assert!(
            r.iter().any(|(k, m)| *k == "mem" && m.is_some())
                && r.iter().any(|(k, m)| *k == "disk" && m.as_deref().unwrap().contains("99"))
        );
        assert!(evaluate(&cfg, &[]).is_empty());
    }

    #[test]
    fn config_is_validated() {
        assert!(AlertConfig::default().validate().is_ok());
        assert!(AlertConfig { cpu: 5, ..Default::default() }.validate().is_err());
        for url in [
            "http://hooks.example.com/x",
            "https://localhost/x",
            "https://10.0.0.5/x",
            "https://127.0.0.1/x",
            "https://a b/x",
            "https://hooks.example.com/x;rm",
        ] {
            assert!(AlertConfig { webhook: Some(url.into()), ..Default::default() }.validate().is_err(), "{url}");
        }
        assert!(
            AlertConfig { webhook: Some("https://hooks.slack.com/services/T000/B000/XXXX".into()), ..Default::default() }
                .validate()
                .is_ok()
        );
    }
}
