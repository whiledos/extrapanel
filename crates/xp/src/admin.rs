//! What `xp` does on the server itself, as root: recovery of accounts, a look at sites, jobs and DNS,
//! service control and package installs through the agent. The pieces that only touch the database
//! live here as plain functions so they can be tested against an in-memory store.

use anyhow::{Result, bail};
use xp_auth::{password, token};
use xp_core::dns::Record;
use xp_rpc::Component;
use xp_store::{JobState, Store};

/// A table with aligned columns; empty input prints nothing.
pub fn table(rows: &[Vec<String>]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> =
        (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|s| s.chars().count()).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for row in rows {
        let line: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(i, cell)| if i + 1 == row.len() { cell.clone() } else { format!("{cell:<w$}", w = widths[i]) })
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out
}

pub async fn users(store: &Store) -> Result<String> {
    let mut rows = vec![vec!["USER".to_string(), "ROLE".into(), "2FA".into(), "STATE".into(), "EMAIL".into()]];
    for u in store.list_users().await? {
        rows.push(vec![
            u.username,
            u.role,
            if u.totp_enabled { "on" } else { "off" }.into(),
            if u.disabled { "disabled" } else { "active" }.into(),
            u.email.unwrap_or_else(|| "-".into()),
        ]);
    }
    Ok(table(&rows))
}

/// Sets a new password and ends every session of the account. Returns the password in use.
pub async fn reset_password(store: &Store, username: &str, chosen: Option<String>) -> Result<String> {
    let Some(user) = store.user_by_username(username).await? else { bail!("there is no account named '{username}'") };
    let new = match chosen {
        Some(p) => p,
        // letters, digits, '-' and '_': easy to type and always accepted by the policy
        None => token::random_token()?.chars().take(20).collect(),
    };
    password::validate_new(&new, username)?;
    store.set_password_hash(&user.id, &password::hash(&new)?).await?;
    store.delete_user_sessions(&user.id).await?;
    Ok(new)
}

/// Turns two-factor authentication off for an account that lost its device.
pub async fn disable_two_factor(store: &Store, username: &str) -> Result<()> {
    let Some(user) = store.user_by_username(username).await? else { bail!("there is no account named '{username}'") };
    store.set_totp(&user.id, None, false).await?;
    store.delete_user_sessions(&user.id).await?;
    Ok(())
}

pub async fn set_disabled(store: &Store, username: &str, disabled: bool) -> Result<()> {
    let Some(user) = store.user_by_username(username).await? else { bail!("there is no account named '{username}'") };
    if disabled && user.role == "owner" && store.active_owner_count().await? <= 1 && !user.disabled {
        bail!("'{username}' is the last active owner; disabling it would lock everyone out");
    }
    store.set_user_disabled(&user.id, disabled).await?;
    if disabled {
        store.delete_user_sessions(&user.id).await?;
    }
    Ok(())
}

pub async fn sites(store: &Store) -> Result<String> {
    let mut rows = vec![vec!["DOMAIN".to_string(), "TYPE".into(), "SERVER".into(), "HTTPS".into(), "STATUS".into()]];
    for r in store.list_sites().await? {
        let kind = serde_json::to_value(r.site.kind)?.as_str().unwrap_or_default().to_string();
        let https = serde_json::to_value(r.site.ssl.mode)?.as_str().unwrap_or_default().to_string();
        rows.push(vec![r.site.domains.primary, kind, r.driver.as_str().into(), https, r.status]);
    }
    Ok(table(&rows))
}

pub async fn jobs(store: &Store, limit: i64) -> Result<String> {
    let mut rows = vec![vec!["ID".to_string(), "STATE".into(), "TITLE".into()]];
    for j in store.list_jobs(limit).await? {
        let state = match j.state {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Succeeded => "ok",
            JobState::Failed => "FAILED",
            JobState::RolledBack => "rolled back",
            JobState::Interrupted => "interrupted",
        };
        rows.push(vec![j.id.chars().take(8).collect(), state.into(), j.title]);
    }
    Ok(table(&rows))
}

pub async fn dns_zones(store: &Store) -> Result<String> {
    let mut rows = vec![vec!["ZONE".to_string(), "KIND".into(), "RECORDS".into()]];
    for z in store.list_zones().await? {
        let n = store.record_count(&z.id).await?;
        rows.push(vec![z.name, z.kind, n.to_string()]);
    }
    Ok(table(&rows))
}

pub async fn dns_records(store: &Store, zone: &str) -> Result<String> {
    let Some(z) = store.list_zones().await?.into_iter().find(|z| z.name.eq_ignore_ascii_case(zone.trim_end_matches('.'))) else {
        bail!("there is no zone named '{zone}'")
    };
    if z.kind != "local" {
        bail!("{} is managed at {}; its records are in the panel", z.name, z.kind);
    }
    let mut rows = vec![vec!["NAME".to_string(), "TYPE".into(), "TTL".into(), "VALUE".into()]];
    for row in store.zone_records(&z.id).await? {
        let r: Record = row.to_record()?;
        let value = match r.priority {
            Some(p) => format!("{p} {}", r.content),
            None => r.content,
        };
        rows.push(vec![r.name, r.rtype.as_str().into(), r.ttl.to_string(), value]);
    }
    Ok(table(&rows))
}

/// `nginx`, `php8.3`, `nginx_apache`, ... as a component.
pub fn component(id: &str) -> Result<Component> {
    let c = match id.strip_prefix("php") {
        Some(version) if !version.is_empty() => Component::Php(version.to_string()),
        _ => serde_json::from_value(serde_json::json!({ "component": id }))
            .map_err(|_| anyhow::anyhow!("unknown component '{id}'; try one of: {}", COMPONENT_IDS.join(", ")))?,
    };
    c.validate()?;
    Ok(c)
}

pub const COMPONENT_IDS: &[&str] = &[
    "nginx",
    "apache",
    "caddy",
    "openlitespeed",
    "nginx_apache",
    "php8.4",
    "php8.3",
    "php8.2",
    "php8.1",
    "mariadb",
    "postgresql",
    "redis",
    "nodejs",
    "python",
    "docker",
    "wp_cli",
    "certbot",
    "certbot_cloudflare",
    "ufw",
    "fail2ban",
    "powerdns",
    "bind",
    "restic",
    "waf_nginx",
    "waf_apache",
];

#[cfg(test)]
mod tests {
    use super::*;
    use xp_store::NewUser;

    async fn store_with(username: &str, role: &str) -> Store {
        let store = Store::open_in_memory().await.unwrap();
        let user = NewUser {
            username: username.into(),
            email: Some("a@example.com".into()),
            password_hash: password::hash("an old long passphrase").unwrap(),
            role: role.into(),
            locale: "en".into(),
            totp_secret: Some("sealed".into()),
        };
        store.create_user(user).await.unwrap();
        store
    }

    #[tokio::test]
    async fn a_reset_changes_the_password_and_ends_sessions() {
        let store = store_with("alice", "owner").await;
        let id = store.user_by_username("alice").await.unwrap().unwrap().id;
        let generated = reset_password(&store, "alice", None).await.unwrap();
        assert_eq!(generated.len(), 20);
        let hash = store.user_by_username("alice").await.unwrap().unwrap().password_hash;
        assert!(password::verify(&generated, &hash) && !password::verify("an old long passphrase", &hash));
        assert!(store.list_user_sessions(&id).await.unwrap().is_empty());

        let chosen = reset_password(&store, "alice", Some("a brand new long passphrase".into())).await.unwrap();
        let hash = store.user_by_username("alice").await.unwrap().unwrap().password_hash;
        assert!(password::verify(&chosen, &hash));
        // the password policy applies on the command line too
        assert!(reset_password(&store, "alice", Some("short".into())).await.is_err());
        assert!(reset_password(&store, "nobody", None).await.is_err());
    }

    #[tokio::test]
    async fn two_factor_can_be_removed_and_the_last_owner_cannot_be_locked_out() {
        let store = store_with("alice", "owner").await;
        store.set_totp(&store.user_by_username("alice").await.unwrap().unwrap().id, Some("sealed"), true).await.unwrap();
        assert!(users(&store).await.unwrap().contains("alice  owner  on"), "{}", users(&store).await.unwrap());
        disable_two_factor(&store, "alice").await.unwrap();
        let u = store.user_by_username("alice").await.unwrap().unwrap();
        assert!(!u.totp_enabled && u.totp_secret.is_none());

        let err = set_disabled(&store, "alice", true).await.unwrap_err();
        assert!(err.to_string().contains("last active owner"), "{err}");
        let other = store_with("bob", "viewer").await;
        set_disabled(&other, "bob", true).await.unwrap();
        assert!(other.user_by_username("bob").await.unwrap().unwrap().disabled);
        set_disabled(&other, "bob", false).await.unwrap();
    }

    #[test]
    fn tables_align_and_components_parse() {
        let t = table(&[vec!["A".into(), "BBB".into(), "C".into()], vec!["longer".into(), "x".into(), "tail value".into()]]);
        assert_eq!(t, "A       BBB  C\nlonger  x    tail value\n");
        assert_eq!(component("php8.3").unwrap(), Component::Php("8.3".into()));
        assert_eq!(component("nginx_apache").unwrap(), Component::NginxApache);
        assert_eq!(component("openlitespeed").unwrap(), Component::OpenLiteSpeed);
        assert_eq!(component("powerdns").unwrap(), Component::PowerDns);
        assert!(component("php8.3;x").is_err() && component("rm -rf").is_err() && component("php").is_err());
        for id in COMPONENT_IDS {
            assert!(component(id).is_ok(), "{id}");
        }
    }
}
