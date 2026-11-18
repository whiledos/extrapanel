//! `extrapaneld` — the root-privileged agent.
//!
//! It accepts connections only from root and the panel's own account on a
//! unix socket, and implements the closed set of operations in `xp-rpc`.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use extrapaneld::{audit, handler, host};
use xp_core::Paths;
use xp_rpc::{Endpoint, ServerOptions};
use xp_webserver::{CommandRunner, DryRunRunner, Layout, SystemRunner};

#[derive(Parser, Debug)]
#[command(name = "extrapaneld", version, about = "ExtraPanel root agent")]
struct Args {
    /// Unix socket to listen on (default: <run dir>/agent.sock).
    #[arg(long, env = "EXTRAPANELD_SOCKET")]
    socket: Option<PathBuf>,

    /// Development only: listen on loopback TCP instead of a unix socket.
    #[cfg(feature = "dev-tcp")]
    #[arg(long)]
    dev_tcp: Option<std::net::SocketAddr>,

    /// Log the commands that would run instead of running them.
    #[arg(long)]
    dry_run: bool,

    /// Account of the panel process; it may use the socket besides root.
    #[arg(long, default_value = "extrapanel")]
    panel_user: String,

    /// Group that owns the socket.
    #[arg(long, default_value = "extrapanel")]
    panel_group: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();

    let paths = Paths::from_env();
    let layout = Layout::from_paths(&paths);

    #[cfg(feature = "dev-tcp")]
    let tcp = args.dev_tcp;
    #[cfg(not(feature = "dev-tcp"))]
    let tcp: Option<std::net::SocketAddr> = None;

    let (endpoint, options) = match tcp {
        #[cfg(feature = "dev-tcp")]
        Some(addr) => (Endpoint::Tcp(addr), ServerOptions::default()),
        _ => {
            let socket = args.socket.clone().unwrap_or_else(|| paths.agent_socket());
            // A missing panel account is fatal in production: running with an
            // empty allow-list would silently make the agent root-only.
            let uid = host::lookup_uid(&args.panel_user);
            let dev = std::env::var_os(Paths::DEV_ROOT_ENV).is_some();
            if uid.is_none() && !dev {
                anyhow::bail!("panel account '{}' does not exist (create it first or pass --panel-user)", args.panel_user);
            }
            (
                Endpoint::Unix(socket),
                ServerOptions { allowed_uids: uid.into_iter().collect(), socket_group: (!dev).then(|| args.panel_group.clone()) },
            )
        }
    };

    let runner: Arc<dyn CommandRunner> = if args.dry_run {
        tracing::warn!("dry-run mode: no commands will be executed");
        Arc::new(DryRunRunner::new())
    } else {
        Arc::new(SystemRunner::default())
    };

    let audit = audit::AuditLog::new(paths.agent_audit_log());
    let handler = Arc::new(handler::AgentHandler::new(layout, runner, args.dry_run, audit));

    // right after an update: confirm that the panel came up with the new release, or go back to the old one
    {
        let h = handler.clone();
        tokio::spawn(async move {
            h.watch_update(std::time::Duration::from_secs(5), std::time::Duration::from_secs(30), std::time::Duration::from_secs(150))
                .await;
        });
    }

    tracing::info!(version = xp_core::VERSION, "extrapaneld starting");
    xp_rpc::serve(&endpoint, handler, options, shutdown_signal()).await.context("agent server failed")?;
    tracing::info!("extrapaneld stopped");
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
