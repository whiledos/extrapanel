//! DNS zones and records: the model shared by the panel (validation, storage) and the agent
//! (writing a zone for the name server).
//!
//! A record's `name` is relative to its zone (`@` is the apex). Targets of CNAME, NS, MX and SRV
//! records are fully qualified names (`mail.example.com`), `@` for the apex, or a single label that
//! is relative to the zone (`mail`). Nothing here reaches a shell or a file: the rendered text is
//! handed to the name server's loader by the agent.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RecordType {
    A,
    #[serde(rename = "AAAA")]
    Aaaa,
    #[serde(rename = "CNAME")]
    Cname,
    #[serde(rename = "MX")]
    Mx,
    #[serde(rename = "TXT")]
    Txt,
    #[serde(rename = "NS")]
    Ns,
    #[serde(rename = "SRV")]
    Srv,
    #[serde(rename = "CAA")]
    Caa,
}

impl RecordType {
    pub const ALL: [RecordType; 8] = [Self::A, Self::Aaaa, Self::Cname, Self::Mx, Self::Txt, Self::Ns, Self::Srv, Self::Caa];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Aaaa => "AAAA",
            Self::Cname => "CNAME",
            Self::Mx => "MX",
            Self::Txt => "TXT",
            Self::Ns => "NS",
            Self::Srv => "SRV",
            Self::Caa => "CAA",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.as_str().eq_ignore_ascii_case(s))
            .ok_or_else(|| Error::invalid(format!("unsupported record type '{s}'")))
    }
}

pub const DEFAULT_TTL: u32 = 3600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Relative to the zone; `@` is the apex.
    pub name: String,
    pub rtype: RecordType,
    pub content: String,
    pub ttl: u32,
    /// MX and SRV preference.
    pub priority: Option<u16>,
}

fn label_ok(label: &str, allow_wildcard: bool) -> bool {
    if allow_wildcard && label == "*" {
        return true;
    }
    (1..=63).contains(&label.len())
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// A zone name: at least two labels, lowercase, no wildcard.
pub fn zone_name(raw: &str) -> Result<String> {
    let name = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    if name.len() > 253 || labels.len() < 2 || !labels.iter().all(|l| label_ok(l, false) && !l.contains('_')) {
        return Err(Error::invalid("the zone must be a domain name such as example.com"));
    }
    Ok(name)
}

/// A record name relative to its zone, lowercased: `@`, `www`, `_dmarc`, `*.cdn`, `a.b`.
pub fn record_name(raw: &str) -> Result<String> {
    let name = raw.trim().to_ascii_lowercase();
    if name == "@" {
        return Ok(name);
    }
    let labels: Vec<&str> = name.split('.').collect();
    let ok = !name.is_empty() && name.len() <= 253 && labels.iter().enumerate().all(|(i, l)| label_ok(l, i == 0));
    if ok { Ok(name) } else { Err(Error::invalid(format!("'{raw}' is not a valid record name"))) }
}

/// A target name: `@`, a relative label, or a fully qualified name (a trailing dot is optional).
fn target(raw: &str) -> Result<String> {
    let t = raw.trim().to_ascii_lowercase();
    if t == "@" {
        return Ok(t);
    }
    let bare = t.trim_end_matches('.');
    let ok = !bare.is_empty() && bare.len() <= 253 && bare.split('.').all(|l| label_ok(l, false));
    if ok { Ok(bare.to_string()) } else { Err(Error::invalid(format!("'{raw}' is not a valid host name"))) }
}

/// A target as written in a zone file: relative labels stay relative, qualified names get a final dot.
fn render_target(t: &str) -> String {
    if t == "@" || !t.contains('.') { t.to_string() } else { format!("{t}.") }
}

impl Record {
    /// Normalises the record and rejects what a name server could not serve. Returns the clean copy.
    pub fn checked(&self) -> Result<Record> {
        let name = record_name(&self.name)?;
        if !(60..=86_400).contains(&self.ttl) {
            return Err(Error::invalid("the TTL must be between 60 seconds and one day"));
        }
        let content = self.content.trim();
        let (content, priority) = match self.rtype {
            RecordType::A => {
                content.parse::<Ipv4Addr>().map_err(|_| Error::invalid("an A record needs an IPv4 address"))?;
                (content.to_string(), None)
            }
            RecordType::Aaaa => {
                let ip: Ipv6Addr = content.parse().map_err(|_| Error::invalid("an AAAA record needs an IPv6 address"))?;
                (ip.to_string(), None)
            }
            RecordType::Cname | RecordType::Ns => {
                if self.rtype == RecordType::Cname && name == "@" {
                    return Err(Error::invalid("the zone apex cannot be a CNAME; use A/AAAA records there"));
                }
                (target(content)?, None)
            }
            RecordType::Mx => {
                let p = self.priority.ok_or_else(|| Error::invalid("an MX record needs a priority"))?;
                (target(content)?, Some(p))
            }
            RecordType::Srv => {
                let p = self.priority.ok_or_else(|| Error::invalid("an SRV record needs a priority"))?;
                let parts: Vec<&str> = content.split_whitespace().collect();
                let [weight, port, host] = parts[..] else {
                    return Err(Error::invalid("an SRV record's content is: weight port target"));
                };
                weight.parse::<u16>().map_err(|_| Error::invalid("SRV weight must be 0-65535"))?;
                port.parse::<u16>().map_err(|_| Error::invalid("SRV port must be 0-65535"))?;
                (format!("{weight} {port} {}", target(host)?), Some(p))
            }
            RecordType::Txt => {
                if content.is_empty() || content.len() > 2048 || content.chars().any(char::is_control) {
                    return Err(Error::invalid("a TXT record is 1-2048 characters of plain text"));
                }
                (content.to_string(), None)
            }
            RecordType::Caa => {
                let parts: Vec<&str> = content.splitn(3, char::is_whitespace).collect();
                let [flags, tag, value] = parts[..] else {
                    return Err(Error::invalid("a CAA record's content is: flags tag value, e.g. 0 issue letsencrypt.org"));
                };
                let value = value.trim().trim_matches('"');
                if !matches!(flags, "0" | "128")
                    || !matches!(tag, "issue" | "issuewild" | "iodef")
                    || value.is_empty()
                    || value.len() > 255
                    || value.chars().any(|c| c.is_control() || c == '"' || c == '\\')
                {
                    return Err(Error::invalid("a CAA record is: flags (0 or 128), tag (issue, issuewild, iodef), value"));
                }
                (format!("{flags} {tag} {value}"), None)
            }
        };
        Ok(Record { name, rtype: self.rtype, content, ttl: self.ttl, priority })
    }
}

/// Checks the zone as a whole: duplicates, and names a CNAME cannot share with other records.
pub fn check_zone(records: &[Record]) -> Result<()> {
    let mut by_name: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
    for r in records {
        by_name.entry(r.name.as_str()).or_default().push(r);
    }
    for (name, rs) in &by_name {
        if rs.iter().any(|r| r.rtype == RecordType::Cname) && rs.len() > 1 {
            return Err(Error::Conflict(format!("'{name}' has a CNAME, which cannot share its name with other records")));
        }
        for (i, a) in rs.iter().enumerate() {
            if rs[..i].iter().any(|b| b.rtype == a.rtype && b.content == a.content && b.priority == a.priority) {
                return Err(Error::Conflict(format!("{} {name} {} exists twice", a.rtype.as_str(), a.content)));
            }
        }
    }
    Ok(())
}

fn txt_chunks(content: &str) -> String {
    // a TXT string holds at most 255 bytes; longer values are several strings that readers join
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in content.chars() {
        if cur.len() + c.len_utf8() > 255 {
            parts.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    parts.push(cur);
    parts.iter().map(|p| format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))).collect::<Vec<_>>().join(" ")
}

/// The zone as master-file text, with a SOA record in front. `primary_ns` is the name server named
/// in the SOA (fully qualified, no trailing dot needed).
pub fn render_zone(zone: &str, serial: u32, primary_ns: &str, records: &[Record]) -> Result<String> {
    let zone = zone_name(zone)?;
    let ns = target(primary_ns)?;
    let mut out = format!("$ORIGIN {zone}.\n$TTL {DEFAULT_TTL}\n");
    out.push_str(&format!("@ IN SOA {} hostmaster.{zone}. {serial} 10800 3600 604800 3600\n", render_target(&ns)));
    let mut clean = Vec::with_capacity(records.len());
    for r in records {
        clean.push(r.checked()?);
    }
    check_zone(&clean)?;
    for r in &clean {
        let data = match r.rtype {
            RecordType::A | RecordType::Aaaa => r.content.clone(),
            RecordType::Cname | RecordType::Ns => render_target(&r.content),
            RecordType::Mx => format!("{} {}", r.priority.unwrap_or(10), render_target(&r.content)),
            RecordType::Srv => {
                let (head, host) = r.content.rsplit_once(' ').unwrap_or((&r.content, "@"));
                format!("{} {head} {}", r.priority.unwrap_or(0), render_target(host))
            }
            RecordType::Txt => txt_chunks(&r.content),
            RecordType::Caa => {
                let mut p = r.content.splitn(3, ' ');
                let (flags, tag, value) = (p.next().unwrap_or("0"), p.next().unwrap_or("issue"), p.next().unwrap_or(""));
                format!("{flags} {tag} \"{value}\"")
            }
        };
        out.push_str(&format!("{} {} IN {} {data}\n", r.name, r.ttl, r.rtype.as_str()));
    }
    Ok(out)
}

/// The zone whose name is the longest suffix of `host`, and `host` relative to it.
pub fn find_zone<'a>(host: &str, zones: impl IntoIterator<Item = &'a str>) -> Option<(&'a str, String)> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    zones.into_iter().filter(|z| host == *z || host.strip_suffix(*z).is_some_and(|rest| rest.ends_with('.'))).max_by_key(|z| z.len()).map(
        |z| {
            let rel = host.strip_suffix(z).unwrap_or("").trim_end_matches('.');
            (z, if rel.is_empty() { "@".to_string() } else { rel.to_string() })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(name: &str, rtype: RecordType, content: &str, priority: Option<u16>) -> Record {
        Record { name: name.into(), rtype, content: content.into(), ttl: 3600, priority }
    }

    #[test]
    fn zone_and_record_names_are_validated_and_lowercased() {
        assert_eq!(zone_name("Example.COM.").unwrap(), "example.com");
        for bad in ["com", "exa mple.com", "-a.com", "a..com", "_x.example.com", "*.example.com", ""] {
            assert!(zone_name(bad).is_err(), "{bad}");
        }
        assert_eq!(record_name("WWW").unwrap(), "www");
        assert_eq!(record_name("*.cdn").unwrap(), "*.cdn");
        assert_eq!(record_name("_dmarc").unwrap(), "_dmarc");
        for bad in ["a.*", "a b", "a\nb", "", ".a", "a;b"] {
            assert!(record_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn each_type_checks_its_content() {
        let ok = |r: Record| r.checked().unwrap();
        assert_eq!(ok(rec("@", RecordType::A, "203.0.113.7", None)).content, "203.0.113.7");
        assert_eq!(ok(rec("@", RecordType::Aaaa, "2001:DB8::1", None)).content, "2001:db8::1");
        assert_eq!(ok(rec("www", RecordType::Cname, "Example.COM.", None)).content, "example.com");
        assert_eq!(ok(rec("@", RecordType::Mx, "mail", Some(10))).priority, Some(10));
        assert_eq!(ok(rec("_sip._tcp", RecordType::Srv, "5 5060 sip.example.com", Some(10))).content, "5 5060 sip.example.com");
        assert_eq!(ok(rec("@", RecordType::Caa, "0 issue \"letsencrypt.org\"", None)).content, "0 issue letsencrypt.org");

        for bad in [
            rec("@", RecordType::A, "2001:db8::1", None),
            rec("@", RecordType::A, "999.1.1.1", None),
            rec("@", RecordType::Aaaa, "1.2.3.4", None),
            rec("@", RecordType::Cname, "x.example.com", None),
            rec("@", RecordType::Mx, "mail.example.com", None),
            rec("@", RecordType::Srv, "5060 sip.example.com", Some(1)),
            rec("@", RecordType::Txt, "line\nbreak", None),
            rec("@", RecordType::Caa, "0 issue", None),
            rec("@", RecordType::Caa, "0 bogus x", None),
            rec("a", RecordType::Ns, "bad host", None),
            Record { ttl: 5, ..rec("a", RecordType::A, "1.2.3.4", None) },
        ] {
            assert!(bad.checked().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_cname_cannot_share_its_name_and_duplicates_are_refused() {
        let a = rec("www", RecordType::A, "1.2.3.4", None);
        let c = rec("www", RecordType::Cname, "example.com", None);
        assert!(matches!(check_zone(&[a.clone(), c]), Err(Error::Conflict(_))));
        assert!(matches!(check_zone(&[a.clone(), a.clone()]), Err(Error::Conflict(_))));
        let a2 = rec("www", RecordType::A, "1.2.3.5", None);
        assert!(check_zone(&[a, a2]).is_ok(), "round robin is fine");
    }

    #[test]
    fn zones_render_as_master_files() {
        let records = vec![
            rec("@", RecordType::Ns, "ns1.example.com", None),
            rec("ns1", RecordType::A, "203.0.113.7", None),
            rec("@", RecordType::Mx, "mail", Some(10)),
            rec("www", RecordType::Cname, "example.com", None),
            rec("@", RecordType::Txt, "v=spf1 a mx -all", None),
            rec("_sip._tcp", RecordType::Srv, "5 5060 sip.example.com", Some(10)),
            rec("@", RecordType::Caa, "0 issue letsencrypt.org", None),
        ];
        let text = render_zone("Example.com", 2026111801, "ns1.example.com", &records).unwrap();
        assert_eq!(
            text,
            "$ORIGIN example.com.\n$TTL 3600\n\
             @ IN SOA ns1.example.com. hostmaster.example.com. 2026111801 10800 3600 604800 3600\n\
             @ 3600 IN NS ns1.example.com.\n\
             ns1 3600 IN A 203.0.113.7\n\
             @ 3600 IN MX 10 mail\n\
             www 3600 IN CNAME example.com.\n\
             @ 3600 IN TXT \"v=spf1 a mx -all\"\n\
             _sip._tcp 3600 IN SRV 10 5 5060 sip.example.com.\n\
             @ 3600 IN CAA 0 issue \"letsencrypt.org\"\n"
        );
    }

    #[test]
    fn long_and_quoted_text_cannot_break_out_of_its_string() {
        let long = "a".repeat(300);
        let text = render_zone("example.com", 1, "ns1", &[rec("@", RecordType::Txt, &long, None)]).unwrap();
        let line = text.lines().last().unwrap();
        assert_eq!(line.matches('"').count(), 4, "two strings: {line}");
        let tricky = render_zone("example.com", 1, "ns1", &[rec("@", RecordType::Txt, "say \"hi\" \\ bye", None)]).unwrap();
        assert!(tricky.contains(r#""say \"hi\" \\ bye""#), "{tricky}");
        assert!(render_zone("example.com", 1, "ns1; evil", &[]).is_err());
    }

    #[test]
    fn the_longest_matching_zone_wins() {
        let zones = ["example.com", "shop.example.com", "example.org"];
        assert_eq!(find_zone("www.shop.example.com", zones), Some(("shop.example.com", "www".into())));
        assert_eq!(find_zone("example.com", zones), Some(("example.com", "@".into())));
        assert_eq!(find_zone("a.b.example.com", zones), Some(("example.com", "a.b".into())));
        assert_eq!(find_zone("badexample.com", zones), None);
        assert_eq!(find_zone("other.net", zones), None);
    }
}
