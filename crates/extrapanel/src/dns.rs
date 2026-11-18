//! DNS zones kept by the panel and served by the PowerDNS on this host.
//!
//! The panel is the source of truth: every change is stored, then the complete zone is pushed to the
//! agent, which validates and loads it. If the name server refuses, the change is undone, so what the
//! panel shows is what the name server answers.

use std::net::{Ipv4Addr, Ipv6Addr};

use xp_core::dns::{self, DEFAULT_TTL, Record, RecordType};
use xp_core::{Error, Result};
use xp_rpc::{Client, DnsRequest};
use xp_store::{Store, ZoneRow, setting_keys};

/// Addresses of this server, as configured (or detected) in the DNS settings.
pub struct Addresses {
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
}

pub async fn addresses(store: &Store) -> Result<Addresses> {
    let get = |key: &'static str| async move { store.setting(key).await };
    Ok(Addresses {
        ipv4: get(setting_keys::DNS_IPV4).await?.and_then(|v| v.parse().ok()),
        ipv6: get(setting_keys::DNS_IPV6).await?.and_then(|v| v.parse().ok()),
    })
}

/// Name servers new zones use: the configured list, or `ns1.<zone>`.
pub async fn name_servers(store: &Store, zone: &str) -> Result<Vec<String>> {
    let configured: Vec<String> = store
        .setting(setting_keys::DNS_NS)
        .await?
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    Ok(if configured.is_empty() { vec![format!("ns1.{zone}")] } else { configured })
}

/// Validates a comma-separated list of name server host names.
pub fn parse_name_servers(raw: &str) -> Result<Vec<String>> {
    let list: Vec<String> = raw.split(',').map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
    if list.len() > 4 {
        return Err(Error::invalid("at most four name servers"));
    }
    for ns in &list {
        // a full host name with at least two labels
        dns::zone_name(ns).map_err(|_| Error::invalid(format!("'{ns}' is not a host name such as ns1.example.com")))?;
    }
    Ok(list)
}

/// Stores everything a zone currently has and sends it to the name server.
pub async fn push_zone(store: &Store, agent: &Client, zone: &ZoneRow) -> Result<()> {
    if zone.kind != "local" {
        return Err(Error::Unavailable(format!("zones of kind '{}' are not served from this host", zone.kind)));
    }
    let rows = store.zone_records(&zone.id).await?;
    let records = rows.iter().map(|r| r.to_record()).collect::<Result<Vec<Record>>>()?;
    let serial = store.next_serial(&zone.id).await?;
    let primary = name_servers(store, &zone.name).await?.remove(0);
    agent.dns(DnsRequest::SetZone { zone: zone.name.clone(), serial, primary_ns: primary, records }).await?;
    Ok(())
}

/// The records a fresh zone starts with: its name servers, glue for them, and the apex pointing at this server.
pub async fn default_records(store: &Store, zone: &str) -> Result<Vec<Record>> {
    let rec = |name: &str, rtype, content: String| Record { name: name.into(), rtype, content, ttl: DEFAULT_TTL, priority: None };
    let addr = addresses(store).await?;
    let mut out = Vec::new();
    for ns in name_servers(store, zone).await? {
        out.push(rec("@", RecordType::Ns, ns.clone()));
        // glue only for name servers inside this zone
        if let Some(label) = ns.strip_suffix(&format!(".{zone}")) {
            if let Some(v4) = addr.ipv4 {
                out.push(rec(label, RecordType::A, v4.to_string()));
            }
            if let Some(v6) = addr.ipv6 {
                out.push(rec(label, RecordType::Aaaa, v6.to_string()));
            }
        }
    }
    if let Some(v4) = addr.ipv4 {
        out.push(rec("@", RecordType::A, v4.to_string()));
    }
    if let Some(v6) = addr.ipv6 {
        out.push(rec("@", RecordType::Aaaa, v6.to_string()));
    }
    if addr.ipv4.is_some() || addr.ipv6.is_some() {
        out.push(rec("www", RecordType::Cname, "@".into()));
    }
    Ok(out)
}

/// Adds address records for a site's host names to the local zones that cover them.
/// Names that already have a record are left alone. Returns what was added, for the job log.
pub async fn add_site_records(store: &Store, agent: &Client, site_id: &str, names: &[String]) -> Result<Vec<String>> {
    let addr = addresses(store).await?;
    if addr.ipv4.is_none() && addr.ipv6.is_none() {
        return Ok(Vec::new());
    }
    let zones: Vec<ZoneRow> = store.list_zones().await?.into_iter().filter(|z| z.kind == "local").collect();
    let mut changed: Vec<&ZoneRow> = Vec::new();
    let mut added = Vec::new();
    for host in names {
        let Some((zone_name, rel)) = dns::find_zone(host, zones.iter().map(|z| z.name.as_str())) else { continue };
        let zone = zones.iter().find(|z| z.name == zone_name).expect("found above");
        let existing = store.zone_records(&zone.id).await?;
        if existing.iter().any(|r| r.name == rel && matches!(r.rtype.as_str(), "A" | "AAAA" | "CNAME")) {
            continue;
        }
        let mut wanted = Vec::new();
        if let Some(v4) = addr.ipv4 {
            wanted.push((RecordType::A, v4.to_string()));
        }
        if let Some(v6) = addr.ipv6 {
            wanted.push((RecordType::Aaaa, v6.to_string()));
        }
        for (rtype, content) in wanted {
            let record = Record { name: rel.clone(), rtype, content, ttl: DEFAULT_TTL, priority: None }.checked()?;
            store.add_record(&zone.id, &record, false, None, Some(site_id)).await?;
        }
        added.push(host.clone());
        if !changed.iter().any(|z| z.id == zone.id) {
            changed.push(zone);
        }
    }
    for zone in changed {
        push_zone(store, agent, zone).await?;
    }
    Ok(added)
}

/// Removes the records [`add_site_records`] created and pushes the affected zones.
pub async fn remove_site_records(store: &Store, agent: &Client, site_id: &str) -> Result<usize> {
    let zone_ids = store.delete_site_records(site_id).await?;
    for id in &zone_ids {
        if let Some(zone) = store.zone(id).await? {
            push_zone(store, agent, &zone).await?;
        }
    }
    Ok(zone_ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_server_lists_are_checked() {
        assert_eq!(parse_name_servers("NS1.Example.com., ns2.example.net").unwrap(), ["ns1.example.com", "ns2.example.net"]);
        assert!(parse_name_servers("ns1").is_err());
        assert!(parse_name_servers("ns1.example.com; reboot").is_err());
        assert!(parse_name_servers("a.example.com,b.example.com,c.example.com,d.example.com,e.example.com").is_err());
        assert!(parse_name_servers("").unwrap().is_empty());
    }
}
