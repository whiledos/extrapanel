//! Authoritative DNS through PowerDNS or BIND. The panel sends complete zones; the agent validates
//! them, renders the master file itself and loads it into whichever server is installed. Only one of
//! the two can own port 53, so installing the second is refused.

use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Server {
    PowerDns,
    Bind,
}

impl Server {
    fn name(self) -> &'static str {
        match self {
            Server::PowerDns => "powerdns",
            Server::Bind => "bind",
        }
    }
}

const BIND_OPTIONS: &str = "// Managed by ExtraPanel: an authoritative name server, never a resolver.\n\
options {\n    directory \"/var/cache/bind\";\n    recursion no;\n    allow-recursion { none; };\n    allow-transfer { none; };\n    \
dnssec-validation no;\n    version \"none\";\n    listen-on { any; };\n    listen-on-v6 { any; };\n};\n";

/// `zones.conf` for BIND: one entry per zone file in `dir`.
fn bind_zones_conf(dir: &Path, zones: &[String]) -> String {
    let mut out = String::from("// Managed by ExtraPanel. Zones are edited in the panel.\n");
    for z in zones {
        out.push_str(&format!(
            "zone \"{z}\" {{ type master; file \"{}\"; allow-transfer {{ none; }}; notify no; }};\n",
            dir.join(format!("{z}.zone")).display().to_string().replace('\\', "/")
        ));
    }
    out
}

/// Zone names that have a file in `dir`, sorted.
fn zone_files(dir: &Path) -> Vec<String> {
    let mut zones: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".zone").map(str::to_string)).collect())
        .unwrap_or_default();
    zones.sort();
    zones
}

impl AgentHandler {
    async fn package_installed(&self, package: &str) -> Result<bool> {
        let out = self.runner.run(&Command::new("dpkg-query", &["-W", "-f=${Status}", package])).await?;
        Ok(out.success && out.stdout.contains("install ok installed"))
    }

    /// The installed name server. A development agent without either behaves like PowerDNS.
    pub(crate) async fn dns_server(&self) -> Result<Option<Server>> {
        if self.package_installed("pdns-server").await? {
            return Ok(Some(Server::PowerDns));
        }
        if self.package_installed("bind9").await? {
            return Ok(Some(Server::Bind));
        }
        Ok(self.dry_run.then_some(Server::PowerDns))
    }

    fn bind_dir(&self) -> PathBuf {
        system_root(self).join("var/lib/bind/extrapanel")
    }

    /// Rewrites `zones.conf` from the zone files, checks the configuration and tells BIND.
    async fn bind_apply(&self, zone: Option<&str>) -> Result<()> {
        let dir = self.bind_dir();
        let conf = system_root(self).join("etc/bind/extrapanel/zones.conf");
        write_atomic(&conf, bind_zones_conf(&dir, &zone_files(&dir)).as_bytes(), 0o644)?;
        let check = self.runner.run(&Command::new("named-checkconf", &[])).await?;
        if !check.success {
            return Err(Error::Internal(format!("BIND rejected its configuration: {}", tail(&check.combined(), 600))));
        }
        self.run_ok(Command::new("rndc", &["reconfig"])).await?;
        if let Some(zone) = zone {
            self.run_ok(Command::new("rndc", &["reload", zone])).await?;
        }
        Ok(())
    }

    pub(crate) async fn dns(&self, req: DnsRequest) -> Result<DnsResponse> {
        match req {
            DnsRequest::Status => {
                let server = self.dns_server().await?;
                let Some(server) = server else {
                    return Ok(DnsResponse::Status { installed: false, running: false, zones: Vec::new(), server: None });
                };
                let unit = if server == Server::Bind { "named.service" } else { "pdns.service" };
                let running = self.runner.run(&Command::new("systemctl", &["is-active", unit])).await?.success;
                let zones = match server {
                    Server::PowerDns => {
                        let list = self.runner.run(&Command::new("pdnsutil", &["list-all-zones"])).await?;
                        if list.success {
                            list.stdout.lines().map(|l| l.trim().trim_end_matches('.').to_string()).filter(|l| !l.is_empty()).collect()
                        } else {
                            Vec::new()
                        }
                    }
                    Server::Bind => zone_files(&self.bind_dir()),
                };
                Ok(DnsResponse::Status { installed: true, running: running || self.dry_run, zones, server: Some(server.name().into()) })
            }
            DnsRequest::SetZone { zone, serial, primary_ns, records } => {
                let zone = dns::zone_name(&zone)?;
                if records.len() > 5000 {
                    return Err(Error::invalid("a zone can hold at most 5000 records"));
                }
                // the same rendering code the panel validated with; nothing is trusted from the wire
                let text = dns::render_zone(&zone, serial, &primary_ns, &records)?;
                let server = self.dns_server().await?.ok_or_else(|| Error::Unavailable("no DNS server is installed".into()))?;
                match server {
                    Server::PowerDns => {
                        let file = system_root(self).join("var/lib/extrapanel/dns").join(format!("{zone}.zone"));
                        write_atomic(&file, text.as_bytes(), 0o640)?;
                        let out = self.runner.run(&Command::new("pdnsutil", &["load-zone", &zone, &file.display().to_string()])).await?;
                        if !out.success {
                            return Err(Error::invalid(format!("the name server rejected the zone: {}", tail(&out.combined(), 800))));
                        }
                    }
                    Server::Bind => {
                        let dir = self.bind_dir();
                        let (file, staged) = (dir.join(format!("{zone}.zone")), dir.join(format!("{zone}.zone.new")));
                        write_atomic(&staged, text.as_bytes(), 0o644)?;
                        let check = self.runner.run(&Command::new("named-checkzone", &[&zone, &staged.display().to_string()])).await?;
                        if !check.success {
                            let _ = std::fs::remove_file(&staged);
                            return Err(Error::invalid(format!("the name server rejected the zone: {}", tail(&check.combined(), 800))));
                        }
                        std::fs::rename(&staged, &file)?;
                        self.bind_apply(Some(&zone)).await?;
                    }
                }
                Ok(DnsResponse::Done)
            }
            DnsRequest::DeleteZone { zone } => {
                let zone = dns::zone_name(&zone)?;
                match self.dns_server().await?.ok_or_else(|| Error::Unavailable("no DNS server is installed".into()))? {
                    Server::PowerDns => {
                        let out = self.runner.run(&Command::new("pdnsutil", &["delete-zone", &zone])).await?;
                        // a zone the server never had is already gone
                        if !out.success
                            && !out.combined().to_lowercase().contains("not found")
                            && !out.combined().to_lowercase().contains("no such")
                        {
                            return Err(Error::Internal(format!("could not delete the zone: {}", tail(&out.combined(), 800))));
                        }
                        let _ = std::fs::remove_file(system_root(self).join("var/lib/extrapanel/dns").join(format!("{zone}.zone")));
                    }
                    Server::Bind => {
                        let _ = std::fs::remove_file(self.bind_dir().join(format!("{zone}.zone")));
                        self.bind_apply(None).await?;
                    }
                }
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

    /// Port 53 belongs to one DNS server: installing the second one is refused with a clear reason.
    pub(crate) async fn ensure_one_dns_server(&self, installing: Server) -> Result<()> {
        let (other, label) = match installing {
            Server::Bind => ("pdns-server", "PowerDNS"),
            Server::PowerDns => ("bind9", "BIND"),
        };
        if self.package_installed(other).await? {
            return Err(Error::Conflict(format!(
                "{label} is already installed and owns port 53; remove it before installing the other DNS server"
            )));
        }
        Ok(())
    }

    /// Uninstalls PowerDNS or BIND: stops it, purges its packages and the files the panel wrote, and gives
    /// port 53 back to systemd-resolved. Zones live in the panel's database and are not touched.
    pub(crate) async fn remove_dns_server(&self, component: &xp_rpc::Component) -> Result<String> {
        use xp_rpc::Component;
        let (unit, packages): (&str, Vec<String>) = match component {
            Component::PowerDns => ("pdns.service", component.packages().into_iter().filter(|p| p != "sqlite3").collect()),
            Component::Bind => ("named.service", component.packages()),
            _ => return Err(Error::invalid("only the DNS servers can be removed here")),
        };
        // the service may already be stopped or missing; the purge below is what counts
        let _ = self.runner.run(&Command::new("systemctl", &["disable", "--now", unit])).await?;
        let mut args: Vec<&str> = vec!["remove", "-y", "-q", "--purge"];
        args.extend(packages.iter().map(String::as_str));
        let out = self.runner.run(&crate::ops::apt(&args).timeout(600)).await?;
        if !out.success {
            return Err(Error::Internal(format!("apt-get remove failed: {}", tail(&out.combined(), 1200))));
        }
        let root = system_root(self);
        let _ = std::fs::remove_file(root.join("var/lib/powerdns/pdns.sqlite3"));
        let _ = std::fs::remove_dir_all(root.join("var/lib/extrapanel/dns"));
        let _ = std::fs::remove_dir_all(root.join("etc/bind/extrapanel"));
        let _ = std::fs::remove_dir_all(root.join("var/lib/bind/extrapanel"));
        let stub = root.join("etc/systemd/resolved.conf.d/extrapanel-dns.conf");
        if stub.exists() {
            std::fs::remove_file(&stub)?;
            let active = self.runner.run(&Command::new("systemctl", &["is-active", "systemd-resolved.service"])).await?;
            if active.success {
                self.run_ok(Command::new("systemctl", &["restart", "systemd-resolved.service"])).await?;
            }
        }
        Ok(format!("removed: {}", packages.join(" ")))
    }
    /// systemd-resolved listens on port 53 of localhost; a DNS server needs the port, so the stub goes.
    pub(crate) async fn free_dns_port(&self) -> Result<()> {
        let active = self.runner.run(&Command::new("systemctl", &["is-active", "systemd-resolved.service"])).await?;
        if !active.success {
            return Ok(());
        }
        let conf = system_root(self).join("etc/systemd/resolved.conf.d/extrapanel-dns.conf");
        write_atomic(&conf, b"# Managed by ExtraPanel: port 53 belongs to the DNS server.\n[Resolve]\nDNSStubListener=no\n", 0o644)?;
        self.run_ok(Command::new("systemctl", &["restart", "systemd-resolved.service"])).await
    }

    /// An authoritative-only BIND that reads the zones the panel writes.
    pub(crate) async fn configure_bind(&self) -> Result<()> {
        let root = system_root(self);
        std::fs::create_dir_all(self.bind_dir())?;
        write_atomic(
            &root.join("etc/bind/extrapanel/zones.conf"),
            bind_zones_conf(&self.bind_dir(), &zone_files(&self.bind_dir())).as_bytes(),
            0o644,
        )?;

        let local = root.join("etc/bind/named.conf.local");
        let include = format!("include \"{}\";", root.join("etc/bind/extrapanel/zones.conf").display().to_string().replace('\\', "/"));
        let current = std::fs::read_to_string(&local).unwrap_or_default();
        if !current.contains(&include) {
            write_atomic(&local, format!("{current}\n// Managed by ExtraPanel\n{include}\n").as_bytes(), 0o644)?;
        }

        let options = root.join("etc/bind/named.conf.options");
        let stock = std::fs::read_to_string(&options).unwrap_or_default();
        if !stock.contains("Managed by ExtraPanel") {
            if options.exists() {
                std::fs::copy(&options, options.with_extension("options.dist"))?;
            }
            write_atomic(&options, BIND_OPTIONS.as_bytes(), 0o644)?;
        }
        let check = self.runner.run(&Command::new("named-checkconf", &[])).await?;
        if !check.success {
            return Err(Error::Internal(format!("BIND rejected its configuration: {}", tail(&check.combined(), 600))));
        }
        self.run_ok(Command::new("systemctl", &["restart", "named.service"])).await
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

    #[test]
    fn bind_zone_list_is_generated_from_the_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.example.zone"), "x").unwrap();
        std::fs::write(dir.path().join("a.example.zone"), "x").unwrap();
        std::fs::write(dir.path().join("a.example.zone.new"), "staged").unwrap();
        let zones = zone_files(dir.path());
        assert_eq!(zones, ["a.example", "b.example"], "staged files are not zones");
        let conf = bind_zones_conf(dir.path(), &zones);
        assert!(conf.contains("zone \"a.example\" { type master;") && conf.contains("allow-transfer { none; }"));
        assert!(conf.find("a.example").unwrap() < conf.find("b.example").unwrap());
    }
}
