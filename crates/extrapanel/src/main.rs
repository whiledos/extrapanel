use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use extrapanel::{AppState, tls};
use xp_core::Paths;
use xp_core::config::PanelConfig;

#[derive(Parser, Debug)]
#[command(name = "extrapanel", version, about = "ExtraPanel web panel")]
struct Args {
    /// Address to listen on (overrides config.toml).
    #[arg(long, env = "EXTRAPANEL_LISTEN")]
    listen: Option<SocketAddr>,

    /// Serve plain HTTP instead of HTTPS (development, or behind a trusted proxy).
    #[arg(long)]
    http: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()))
        .init();
    let args = Args::parse();

    let paths = Paths::from_env();
    let mut config = PanelConfig::load(&paths.config_file()).context("reading config")?;
    if let Some(addr) = args.listen {
        config.listen = addr;
    }
    if args.http {
        config.tls = false;
    }
    std::fs::create_dir_all(&paths.data_dir).with_context(|| format!("creating {}", paths.data_dir.display()))?;

    let state = AppState::open(paths.clone(), config.clone()).await.context("starting panel")?;
    extrapanel::monitor::start(state.clone());
    if state.store.user_count().await? == 0 {
        tracing::warn!("no administrator yet — run `xp setup-token` to get the setup link");
    }
    spawn_housekeeping(state.clone());

    let app = extrapanel::router(state).into_make_service_with_connect_info::<SocketAddr>();
    tracing::info!(version = xp_core::VERSION, url = %config.public_url(), "extrapanel listening");

    if config.tls {
        rustls::crypto::ring::default_provider()
            .install_default()
            .map_err(|_| anyhow::anyhow!("a TLS crypto provider is already installed"))?;
        let (cert, key) = tls::ensure_cert(&paths, &config)?;
        let rustls_config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await.context("loading TLS certificate")?;
        let handle = axum_server::Handle::new();
        let shutdown = handle.clone();
        tokio::spawn(async move {
            shutdown_signal().await;
            shutdown.graceful_shutdown(Some(Duration::from_secs(10)));
        });
        axum_server::bind_rustls(config.listen, rustls_config).handle(handle).serve(app).await.context("server error")?;
    } else {
        let listener = tokio::net::TcpListener::bind(config.listen).await.with_context(|| format!("binding {}", config.listen))?;
        axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await.context("server error")?;
    }
    tracing::info!("extrapanel stopped");
    Ok(())
}

/// Hourly cleanup of expired sessions and old finished jobs.
fn spawn_housekeeping(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if let Err(e) = state.store.purge_expired_sessions().await {
                tracing::warn!(error = %e, "session cleanup failed");
            }
            let cutoff = xp_core::now_ts() - 30 * 24 * 3600;
            if let Err(e) = state.store.purge_jobs_finished_before(cutoff).await {
                tracing::warn!(error = %e, "job cleanup failed");
            }
        }
    });
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
