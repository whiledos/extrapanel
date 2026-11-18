//! Live system metrics. One background sampler feeds both the HTTP snapshot
//! endpoint and the WebSocket stream, so cost does not grow with viewers.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use sysinfo::{Disks, Networks, System};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Metrics {
    pub cpu_percent: f32,
    pub cpu_count: usize,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub load: [f64; 3],
    pub uptime_secs: u64,
    pub disks: Vec<DiskUsage>,
    /// Bytes per second across all non-loopback interfaces.
    pub net_rx_bps: u64,
    pub net_tx_bps: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskUsage {
    pub mount: String,
    pub total: u64,
    pub used: u64,
}

pub struct MetricsHub {
    latest: RwLock<Metrics>,
    tx: broadcast::Sender<Metrics>,
}

const INTERVAL: Duration = Duration::from_secs(2);

impl MetricsHub {
    /// Starts the sampler task (needs a running tokio runtime).
    pub fn start() -> Arc<Self> {
        let (tx, _) = broadcast::channel(16);
        let hub = Arc::new(Self { latest: RwLock::new(Metrics::default()), tx });
        let sampler = hub.clone();
        tokio::spawn(async move {
            let (Ok(mut sys), Ok(mut nets)) = (System::new(), Networks::new_with_refreshed_list()) else {
                tracing::warn!("system metrics are not available on this platform");
                return;
            };
            let mut last = Instant::now();
            sys.refresh_cpu_usage();
            loop {
                tokio::time::sleep(INTERVAL).await;
                let elapsed = last.elapsed().as_secs_f64().max(0.001);
                last = Instant::now();
                let m = sample(&mut sys, &mut nets, elapsed);
                *sampler.latest.write().unwrap_or_else(|e| e.into_inner()) = m.clone();
                let _ = sampler.tx.send(m);
            }
        });
        hub
    }

    pub fn latest(&self) -> Metrics {
        self.latest.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Metrics> {
        self.tx.subscribe()
    }
}

fn sample(sys: &mut System, nets: &mut Networks, elapsed_secs: f64) -> Metrics {
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    nets.refresh(true);

    let (mut rx, mut tx) = (0u64, 0u64);
    for (name, data) in nets.iter() {
        let name = name.to_string_lossy();
        if name == "lo" || name.starts_with("Loopback") {
            continue;
        }
        rx += data.received();
        tx += data.transmitted();
    }

    let load = System::load_average().ok();
    Metrics {
        cpu_percent: (sys.global_cpu_usage() * 10.0).round() / 10.0,
        cpu_count: sys.cpus().len(),
        mem_total: sys.total_memory(),
        mem_used: sys.used_memory(),
        swap_total: sys.total_swap(),
        swap_used: sys.used_swap(),
        load: load.map(|l| [l.one, l.five, l.fifteen]).unwrap_or_default(),
        uptime_secs: System::uptime().unwrap_or_default(),
        disks: disks(),
        net_rx_bps: (rx as f64 / elapsed_secs) as u64,
        net_tx_bps: (tx as f64 / elapsed_secs) as u64,
    }
}

fn disks() -> Vec<DiskUsage> {
    const PSEUDO: [&str; 9] = ["tmpfs", "devtmpfs", "overlay", "squashfs", "ramfs", "proc", "sysfs", "cgroup2", "efivarfs"];
    let Ok(list) = Disks::new_with_refreshed_list() else { return Vec::new() };
    let mut out: Vec<DiskUsage> = Vec::new();
    for d in list.iter() {
        let fs = d.file_system().to_string_lossy().to_lowercase();
        let mount = d.mount_point().to_string_lossy().to_string();
        if d.total_space() == 0 || PSEUDO.contains(&fs.as_str()) || out.iter().any(|o| o.mount == mount) {
            continue;
        }
        out.push(DiskUsage { mount, total: d.total_space(), used: d.total_space().saturating_sub(d.available_space()) });
    }
    out.truncate(8);
    out
}
