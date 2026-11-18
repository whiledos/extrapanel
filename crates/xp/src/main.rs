//! `xp` — ExtraPanel command-line tool, run on the server as root.
//!
//! It brings a fresh install up (`setup-token`), gets people back into their accounts
//! (`user reset-password`, `user disable-2fa`) and mirrors the everyday parts of the panel: sites, jobs,
//! services, software, DNS and backups. Changes to the host go through the same agent the panel uses.

mod admin;
mod privileges;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use xp_auth::token;
use xp_core::Paths;
use xp_core::config::PanelConfig;
use xp_rpc::{
    BackupRequest, BackupResponse, Client, Endpoint, ServiceAction, ServiceUnit, StackRequest, StackResponse, UpdateRequest, UpdateResponse,
};
use xp_store::Store;

#[derive(Parser)]
#[command(name = "xp", version, about = "ExtraPanel command-line tool")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the installed version.
    Version,
    /// Show panel, database and agent state.
    Status,
    /// Check that everything the panel needs is in place; exits with an error if not.
    Doctor,
    /// Issue a new one-time setup link (invalidates any previous unused one).
    SetupToken {
        /// How long the link stays valid.
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(i64).range(1..=1440))]
        minutes: i64,
        /// Print only the token (for scripts), not the URL.
        #[arg(long)]
        token_only: bool,
    },
    /// Accounts: list them, recover access.
    #[command(subcommand)]
    User(UserCommand),
    /// Sites known to the panel.
    #[command(subcommand)]
    Site(SiteCommand),
    /// Recent tasks.
    Jobs {
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(i64).range(1..=500))]
        limit: i64,
    },
    /// Services of the stack: list them or control one.
    Service {
        /// `list` (default), or an action: status, start, stop, restart, reload.
        action: Option<String>,
        /// The unit, such as nginx or php8.3-fpm.
        unit: Option<String>,
    },
    /// Software on this server.
    #[command(subcommand)]
    Stack(StackCommand),
    /// DNS zones served by this server.
    #[command(subcommand)]
    Dns(DnsCommand),
    /// Site backups.
    #[command(subcommand)]
    Backup(BackupCommand),
    /// Update ExtraPanel from the signed releases of the chosen channel.
    Update {
        /// Only report whether a newer version exists.
        #[arg(long)]
        check: bool,
        /// Install this version instead of the latest.
        #[arg(long)]
        version: Option<String>,
    },
    /// Switch back to the release that ran before the last update.
    Rollback,
}

#[derive(Subcommand)]
enum UserCommand {
    List,
    /// Set a new password (a random one is printed unless --stdin) and end the account's sessions.
    ResetPassword {
        username: String,
        /// Read the new password from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Turn two-factor authentication off for an account that lost its device.
    Disable2fa {
        username: String,
    },
    /// Block an account from signing in.
    Disable {
        username: String,
    },
    Enable {
        username: String,
    },
}

#[derive(Subcommand)]
enum SiteCommand {
    List,
}

#[derive(Subcommand)]
enum StackCommand {
    /// Which components can be installed.
    List,
    /// Install a component (for example `nginx`, `php8.3`, `powerdns`).
    Install { component: String },
}

#[derive(Subcommand)]
enum DnsCommand {
    Zones,
    Records { zone: String },
}

#[derive(Subcommand)]
enum BackupCommand {
    List,
    /// Back up a site's files, by its domain.
    Create {
        domain: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::from_env();
    match cli.command {
        Command::Version => {
            println!("xp {}", xp_core::VERSION);
            Ok(())
        }
        Command::Status => status(&paths).await,
        Command::Doctor => doctor(&paths).await,
        Command::SetupToken { minutes, token_only } => {
            // The database belongs to the panel's account; never create or
            // touch its files as root (see `privileges`).
            privileges::ensure_db_owner(&paths.db_file())?;
            setup_token(&paths, minutes, token_only).await
        }
        Command::User(cmd) => {
            let store = open_store(&paths).await?;
            user(&store, cmd).await
        }
        Command::Site(SiteCommand::List) => {
            print!("{}", admin::sites(&open_store(&paths).await?).await?);
            Ok(())
        }
        Command::Jobs { limit } => {
            print!("{}", admin::jobs(&open_store(&paths).await?, limit).await?);
            Ok(())
        }
        Command::Service { action, unit } => service(&paths, action, unit).await,
        Command::Stack(StackCommand::List) => {
            println!("{}", admin::COMPONENT_IDS.join("\n"));
            Ok(())
        }
        Command::Stack(StackCommand::Install { component }) => {
            let component = admin::component(&component)?;
            println!("Installing {} (this can take a few minutes)...", component.id());
            match agent(&paths)?.slow(1800).stack(StackRequest::Install { component }).await? {
                StackResponse::Installed { output, .. } => println!("{}", output.trim()),
                other => bail!("unexpected answer from the agent: {other:?}"),
            }
            Ok(())
        }
        Command::Dns(cmd) => {
            let store = open_store(&paths).await?;
            match cmd {
                DnsCommand::Zones => print!("{}", admin::dns_zones(&store).await?),
                DnsCommand::Records { zone } => print!("{}", admin::dns_records(&store, &zone).await?),
            }
            Ok(())
        }
        Command::Backup(cmd) => backup(&paths, cmd).await,
        Command::Update { check, version } => update(&paths, check, version).await,
        Command::Rollback => {
            match agent(&paths)?.update(UpdateRequest::Rollback).await? {
                UpdateResponse::RolledBack { to } => println!("Switched back to {to}. The services restart in a few seconds."),
                other => bail!("unexpected answer from the agent: {other:?}"),
            }
            Ok(())
        }
    }
}

/// Opens the panel database as its owner (re-running this process as that account when needed).
async fn open_store(paths: &Paths) -> Result<Store> {
    let db = paths.db_file();
    privileges::ensure_db_owner(&db)?;
    if !db.exists() {
        bail!("{} does not exist: start the panel once (systemctl start extrapanel) so it creates its database", db.display());
    }
    Store::open(&db).await.context("opening the panel database")
}

fn agent(paths: &Paths) -> Result<Client> {
    let config = PanelConfig::load(&paths.config_file())?;
    let endpoint = match &config.agent {
        Some(s) => s.parse::<Endpoint>()?,
        None => Endpoint::Unix(paths.agent_socket()),
    };
    Ok(Client::new(endpoint).with_timeout(std::time::Duration::from_secs(30)))
}

async fn user(store: &Store, cmd: UserCommand) -> Result<()> {
    match cmd {
        UserCommand::List => print!("{}", admin::users(store).await?),
        UserCommand::ResetPassword { username, stdin } => {
            let chosen = if stdin {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                let line = line.trim_end_matches(['\r', '\n']).to_string();
                if line.is_empty() {
                    bail!("no password on standard input");
                }
                Some(line)
            } else {
                None
            };
            let shown = chosen.is_none();
            let password = admin::reset_password(store, &username, chosen).await?;
            println!("The password of '{username}' was changed and every session of that account ended.");
            if shown {
                println!("New password: {password}\nSign in and change it under Settings.");
            }
        }
        UserCommand::Disable2fa { username } => {
            admin::disable_two_factor(store, &username).await?;
            println!("Two-factor authentication is off for '{username}'. Turn it on again after signing in.");
        }
        UserCommand::Disable { username } => {
            admin::set_disabled(store, &username, true).await?;
            println!("'{username}' can no longer sign in.");
        }
        UserCommand::Enable { username } => {
            admin::set_disabled(store, &username, false).await?;
            println!("'{username}' can sign in again.");
        }
    }
    Ok(())
}

/// Units `xp service` lists; the agent accepts the same names and no others.
const UNITS: &[&str] = &[
    "nginx",
    "apache2",
    "caddy",
    "lshttpd",
    "php8.4-fpm",
    "php8.3-fpm",
    "php8.2-fpm",
    "php8.1-fpm",
    "mariadb",
    "postgresql",
    "redis-server",
    "docker",
    "fail2ban",
    "pdns",
];

async fn service(paths: &Paths, action: Option<String>, unit: Option<String>) -> Result<()> {
    let agent = agent(paths)?;
    match (action.as_deref().unwrap_or("list"), unit) {
        ("list", _) => {
            let mut rows = vec![vec!["UNIT".to_string(), "STATE".into(), "BOOT".into()]];
            for name in UNITS {
                if let Ok(s) = agent.service(ServiceUnit::parse(name).map_err(|e| anyhow!(e))?, ServiceAction::Status).await {
                    if s.active || s.enabled || s.state == "failed" {
                        rows.push(vec![name.to_string(), s.state, if s.enabled { "enabled" } else { "disabled" }.into()]);
                    }
                }
            }
            print!("{}", admin::table(&rows));
        }
        (verb, Some(unit)) => {
            let action: ServiceAction = serde_json::from_value(serde_json::Value::String(verb.to_string()))
                .map_err(|_| anyhow!("unknown action '{verb}': use status, start, stop, restart or reload"))?;
            let s = agent.service(ServiceUnit::parse(&unit).map_err(|e| anyhow!(e))?, action).await?;
            println!("{}  {}  {}", unit, s.state, if s.enabled { "enabled" } else { "disabled" });
        }
        (verb, None) => bail!("which unit should '{verb}' act on?"),
    }
    Ok(())
}

async fn backup(paths: &Paths, cmd: BackupCommand) -> Result<()> {
    let agent = agent(paths)?;
    match cmd {
        BackupCommand::List => {
            let BackupResponse::List { backups } = agent.backup(BackupRequest::List).await? else {
                bail!("unexpected answer from the agent")
            };
            let mut rows = vec![vec!["FILE".to_string(), "SIZE".into()]];
            rows.extend(backups.into_iter().map(|b| vec![b.file, format!("{} KB", b.size / 1024)]));
            print!("{}", admin::table(&rows));
        }
        BackupCommand::Create { domain } => {
            let store = open_store(paths).await?;
            let site = store
                .list_sites()
                .await?
                .into_iter()
                .find(|r| r.site.domains.primary.eq_ignore_ascii_case(&domain))
                .ok_or_else(|| anyhow!("no site with the domain '{domain}'"))?;
            let BackupResponse::Created { info } =
                agent.slow(1800).backup(BackupRequest::Create { slug: site.site.slug.clone(), owner: site.site.owner.clone() }).await?
            else {
                bail!("unexpected answer from the agent")
            };
            println!("Created {} ({} KB)", info.file, info.size / 1024);
        }
    }
    Ok(())
}

async fn doctor(paths: &Paths) -> Result<()> {
    let mut problems = 0;
    let mut check = |ok: bool, what: String| {
        println!("{}  {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            problems += 1;
        }
    };
    let config = PanelConfig::load(&paths.config_file());
    check(config.is_ok(), format!("configuration {}", paths.config_file().display()));
    let db = paths.db_file();
    let store = if db.exists() { Store::open(&db).await.ok() } else { None };
    check(store.is_some(), format!("database {}", db.display()));
    if let Some(store) = &store {
        let users = store.user_count().await.unwrap_or(0);
        check(users > 0, format!("an administrator exists ({users} account{})", if users == 1 { "" } else { "s" }));
        let failed = store.list_jobs(50).await.map(|j| j.iter().filter(|j| j.state == xp_store::JobState::Failed).count()).unwrap_or(0);
        check(failed == 0, format!("no failed tasks among the last 50 ({failed} failed)"));
    }
    match agent(paths) {
        Ok(agent) => match agent.ping().await {
            Ok((protocol, version)) => {
                check(protocol == xp_rpc::PROTOCOL_VERSION, format!("agent answers (version {version}, protocol {protocol})"));
                for name in ["nginx", "apache2", "caddy", "mariadb", "postgresql", "php8.3-fpm", "pdns"] {
                    if let Ok(s) = agent.service(ServiceUnit::parse(name).map_err(|e| anyhow!(e))?, ServiceAction::Status).await {
                        if s.state == "failed" {
                            check(false, format!("service {name} has failed"));
                        }
                    }
                }
            }
            Err(e) => check(false, format!("agent is not reachable: {}", e.detail())),
        },
        Err(e) => check(false, format!("agent endpoint: {e}")),
    }
    if problems > 0 {
        bail!("{problems} problem{} found", if problems == 1 { "" } else { "s" });
    }
    println!("\nEverything looks fine.");
    Ok(())
}

async fn setup_token(paths: &Paths, minutes: i64, token_only: bool) -> Result<()> {
    let db = paths.db_file();
    if !db.exists() {
        bail!("{} does not exist: start the panel once (systemctl start extrapanel) so it creates its database", db.display());
    }
    let store = Store::open(&db).await.context("opening the panel database")?;
    if store.user_count().await? > 0 {
        bail!("an administrator already exists, so the setup link is disabled");
    }
    let raw = token::random_token()?;
    store.issue_setup_token(&token::hash_token(&raw), minutes * 60).await?;

    if token_only {
        println!("{raw}");
    } else {
        let config = PanelConfig::load(&paths.config_file())?;
        println!("Open this link to finish the setup (valid for {minutes} minutes, works once):\n");
        println!("  {}/setup?token={raw}\n", config.public_url());
    }
    Ok(())
}

async fn status(paths: &Paths) -> Result<()> {
    let config = PanelConfig::load(&paths.config_file())?;
    println!("xp {}", xp_core::VERSION);
    println!("panel url   {}", config.public_url());

    let db = paths.db_file();
    if db.exists() {
        // read-only information; do not run migrations or write as the wrong user
        match Store::open(&db).await {
            Ok(store) => {
                let users = store.user_count().await.unwrap_or(0);
                println!("database    {} ({} user{})", db.display(), users, if users == 1 { "" } else { "s" });
                if users == 0 {
                    println!("setup       not completed — run `xp setup-token`");
                }
            }
            Err(e) => println!("database    {} — cannot open: {e}", db.display()),
        }
    } else {
        println!("database    not created yet (the panel has not been started)");
    }

    let endpoint = match &config.agent {
        Some(s) => s.parse::<Endpoint>()?,
        None => Endpoint::Unix(paths.agent_socket()),
    };
    match Client::new(endpoint).with_timeout(std::time::Duration::from_secs(5)).host_info().await {
        Ok(info) => println!(
            "agent       running, version {}{} — {} on {} ({})",
            info.agent_version,
            if info.dry_run { ", DRY-RUN" } else { "" },
            info.os,
            info.hostname,
            info.arch
        ),
        Err(e) => println!("agent       not reachable: {}", e.detail()),
    }
    Ok(())
}

async fn update(paths: &Paths, check: bool, version: Option<String>) -> Result<()> {
    let store = open_store(paths).await?;
    let channel = store.setting(xp_store::setting_keys::UPDATE_CHANNEL).await?.filter(|c| !c.is_empty()).unwrap_or_else(|| "stable".into());
    let base_url = store
        .setting(xp_store::setting_keys::UPDATE_URL)
        .await?
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| xp_rpc::DEFAULT_UPDATE_URL.into());
    let agent = agent(paths)?;
    let UpdateResponse::Check { current, latest, newer } =
        agent.slow(120).update(UpdateRequest::Check { channel: channel.clone(), base_url: base_url.clone() }).await?
    else {
        bail!("unexpected answer from the agent")
    };
    println!("installed {current}, latest on the {channel} channel {latest}");
    if check {
        return Ok(());
    }
    let target = version.unwrap_or(latest);
    if !newer && !xp_rpc::is_newer(&target, &current) {
        println!("Nothing to do: {current} is already the newest version.");
        return Ok(());
    }
    // a copy of the database first, as the panel itself does
    let dir = paths.data_dir.join("backups");
    std::fs::create_dir_all(&dir)?;
    store.backup_to(&dir.join(format!("panel-{}-before-{target}.db", xp_core::now_ts()))).await?;
    println!("Installing {target}...");
    match agent.slow(1200).update(UpdateRequest::Apply { channel, base_url, version: target }).await? {
        UpdateResponse::Scheduled { from, to } => println!(
            "Switched from {from} to {to}. The services restart in a few seconds; if the panel does not come back, the previous version returns by itself."
        ),
        other => bail!("unexpected answer from the agent: {other:?}"),
    }
    Ok(())
}
