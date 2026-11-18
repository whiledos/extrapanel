//! Authoritative DNS through PowerDNS. The panel sends complete zones; the agent validates them,
//! renders the master file itself and loads it with `pdnsutil`, which replaces the zone atomically.

use xp_core::{Error, Result, dns};
use xp_rpc::{DnsRequest, DnsResponse};
use xp_webserver::Command;
use xp_webserver::pipeline::write_atomic;

use crate::handler::AgentHandler;
use crate::ops::{system_root, tail};

/// `src 203.0.113.7` in `ip route get` output.
fn route_source(out: &str) -> Option<String> {
    let mut words = out.split_whitespace();
    words.by_ref().find(|w| *w == "src")?;
    words.next().map(str::to_string)
}

impl AgentHandler {
    pub(crate) async fn dns(&self, req: DnsRequest) -> Result<DnsResponse> {
        match req {
            DnsRequest::Status => {
                let pkg = self.runner.run(&Command::new("dpkg-query", &["-W", "-f=${Status}", "pdns-server"])).await?;
                let installed = pkg.success && pkg.stdout.contains("install ok installed");
                let running = self.runner.run(&Command::new("systemctl", &["is-active", "pdns.service"])).await?.success;
                let mut zones = Vec::new();
                if installed || self.dry_run {
                    let list = self.runner.run(&Command::new("pdnsutil", &["list-all-zones"])).await?;
                    if list.success {
                        zones = list.stdout.lines().map(|l| l.trim().trim_end_matches('.').to_string()).filter(|l| !l.is_empty()).collect();
                    }
                }
                Ok(DnsResponse::Status { installed: installed || self.dry_run, running: running || self.dry_run, zones })
            }
            DnsRequest::SetZone { zone, serial, primary_ns, records } => {
                let zone = dns::zone_name(&zone)?;
                if records.len() > 5000 {
                    return Err(Error::invalid("a zone can hold at most 5000 records"));
                }
                // the same rendering code the panel validated with; nothing is trusted from the wire
                let text = dns::render_zone(&zone, serial, &primary_ns, &records)?;
                let file = system_root(self).join("var/lib/extrapanel/dns").join(format!("{zone}.zone"));
                write_atomic(&file, text.as_bytes(), 0o640)?;
                let out = self.runner.run(&Command::new("pdnsutil", &["load-zone", &zone, &file.display().to_string()])).await?;
                if !out.success {
                    return Err(Error::invalid(format!("the name server rejected the zone: {}", tail(&out.combined(), 800))));
                }
                Ok(DnsResponse::Done)
            }
            DnsRequest::DeleteZone { zone } => {
                let zone = dns::zone_name(&zone)?;
                let out = self.runner.run(&Command::new("pdnsutil", &["delete-zone", &zone])).await?;
                // a zone the server never had is already gone
                if !out.success
                    && !out.combined().to_lowercase().contains("not found")
                    && !out.combined().to_lowercase().contains("no such")
                {
                    return Err(Error::Internal(format!("could not delete the zone: {}", tail(&out.combined(), 800))));
                }
                let _ = std::fs::remove_file(system_root(self).join("var/lib/extrapanel/dns").join(format!("{zone}.zone")));
                Ok(DnsResponse::Done)
            }
            DnsRequest::DetectAddresses => {
                let v4 = self.runner.run(&Command::new("ip", &["-4", "route", "get", "1.1.1.1"])).await?;
                let v6 = self.runner.run(&Command::new("ip", &["-6", "route", "get", "2606:4700:4700::1111"])).await?;
                Ok(DnsResponse::Addresses {
                    ipv4: v4.success.then(|| route_source(&v4.stdout)).flatten(),
                    ipv6: v6.success.then(|| route_source(&v6.stdout)).flatten(),
                })
            }
        }
    }

    /// systemd-resolved listens on port 53 of localhost; PowerDNS needs the port, so the stub goes.
    pub(crate) async fn free_dns_port(&self) -> Result<()> {
        let active = self.runner.run(&Command::new("systemctl", &["is-active", "systemd-resolved.service"])).await?;
        if !active.success {
            return Ok(());
        }
        let conf = system_root(self).join("etc/systemd/resolved.conf.d/extrapanel-dns.conf");
        write_atomic(&conf, b"# Managed by ExtraPanel: port 53 belongs to the DNS server.\n[Resolve]\nDNSStubListener=no\n", 0o644)?;
        self.run_ok(Command::new("systemctl", &["restart", "systemd-resolved.service"])).await
    }

    /// Points PowerDNS at its own SQLite database (the package ships a file-based `bind` backend).
    pub(crate) async fn configure_powerdns(&self) -> Result<()> {
        let root = system_root(self);
        let conf_dir = root.join("etc/powerdns/pdns.d");
        std::fs::create_dir_all(&conf_dir)?;
        let bind = conf_dir.join("bind.conf");
        if bind.exists() {
            std::fs::rename(&bind, conf_dir.join("bind.conf.xp-disabled"))?;
        }
        let db = root.join("var/lib/powerdns/pdns.sqlite3");
        let conf = format!("# Managed by ExtraPanel\nlaunch=gsqlite3\ngsqlite3-database={}\ngsqlite3-dnssec=yes\n", db.display());
        write_atomic(&conf_dir.join("extrapanel.conf"), conf.as_bytes(), 0o640)?;
        if !db.exists() {
            let schema = root.join("usr/share/doc/pdns-backend-sqlite3/schema.sqlite3.sql");
            let sql = std::fs::read(&schema)
                .map_err(|e| Error::Unavailable(format!("PowerDNS SQLite schema not found ({}): {e}", schema.display())))?;
            if let Some(dir) = db.parent() {
                std::fs::create_dir_all(dir)?;
            }
            self.run_ok(Command::new("sqlite3", &[&db.display().to_string()]).stdin(sql)).await?;
            self.run_ok(Command::new("chown", &["pdns:pdns", &db.display().to_string()])).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_address_is_read_from_the_route() {
        assert_eq!(route_source("1.1.1.1 via 10.0.0.1 dev eth0 src 203.0.113.7 uid 0\n    cache"), Some("203.0.113.7".into()));
        assert_eq!(
            route_source("2606:4700:4700::1111 from :: via fe80::1 dev eth0 src 2001:db8::5 metric 1024"),
            Some("2001:db8::5".into())
        );
        assert_eq!(route_source("RTNETLINK answers: Network is unreachable"), None);
    }
}
