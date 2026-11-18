//! The Cloudflare integration: DNS records, cache purge and Origin CA certificates through the API.
//!
//! The API token is stored sealed with the master key. Calls go through the agent (the one process that
//! reaches the internet), which keeps the token out of argument lists and logs.

use serde::Serialize;
use serde_json::{Value, json};
use xp_auth::MasterKey;
use xp_core::dns::{Record, RecordType};
use xp_core::{Error, Result};
use xp_rpc::{Client, CloudflareRequest, CloudflareResponse};
use xp_store::{Store, setting_keys};

/// Context for sealing the token in the settings table.
pub const SEAL_CONTEXT: &str = "cloudflare-token";

pub struct Cloudflare {
    agent: Client,
    token: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CfZone {
    pub id: String,
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CfRecord {
    pub id: String,
    /// Relative to the zone (`@` for the apex).
    pub name: String,
    pub rtype: String,
    pub content: String,
    /// `1` means "automatic" at Cloudflare.
    pub ttl: i64,
    pub priority: Option<i64>,
    pub proxied: bool,
}

/// Records Cloudflare can hold through plain fields. SRV and CAA need structured data that the panel
/// does not build yet, so they are refused instead of being sent half-right.
fn supported(rtype: RecordType) -> Result<()> {
    match rtype {
        RecordType::Srv | RecordType::Caa => {
            Err(Error::invalid(format!("{} records of Cloudflare zones are managed in the Cloudflare dashboard", rtype.as_str())))
        }
        _ => Ok(()),
    }
}

/// The record name Cloudflare wants: relative names are accepted as they are.
fn relative(fqdn: &str, zone: &str) -> String {
    let n = fqdn.trim_end_matches('.').to_ascii_lowercase();
    if n == zone { "@".into() } else { n.strip_suffix(&format!(".{zone}")).map(str::to_string).unwrap_or(n) }
}

fn parse_record(v: &Value, zone: &str) -> Option<CfRecord> {
    Some(CfRecord {
        id: v.get("id")?.as_str()?.to_string(),
        name: relative(v.get("name")?.as_str()?, zone),
        rtype: v.get("type")?.as_str()?.to_string(),
        content: v.get("content").and_then(Value::as_str).unwrap_or_default().to_string(),
        ttl: v.get("ttl").and_then(Value::as_i64).unwrap_or(1),
        priority: v.get("priority").and_then(Value::as_i64),
        proxied: v.get("proxied").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn payload(r: &Record, proxied: bool) -> Result<Value> {
    supported(r.rtype)?;
    if proxied && !matches!(r.rtype, RecordType::A | RecordType::Aaaa | RecordType::Cname) {
        return Err(Error::invalid("only A, AAAA and CNAME records can go through the Cloudflare proxy"));
    }
    let mut body = json!({
        "type": r.rtype.as_str(),
        "name": r.name,
        "content": r.content,
        // proxied records always use Cloudflare's automatic TTL
        "ttl": if proxied { 1 } else { i64::from(r.ttl) },
        "proxied": proxied,
    });
    if let Some(p) = r.priority {
        body["priority"] = json!(p);
    }
    Ok(body)
}

impl Cloudflare {
    /// The connected account, or an error that says to connect one.
    pub async fn load(store: &Store, agent: &Client, key: &MasterKey) -> Result<Self> {
        let sealed = store
            .setting(setting_keys::CLOUDFLARE_TOKEN)
            .await?
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Conflict("Cloudflare is not connected; add an API token in the DNS section".into()))?;
        Ok(Self { agent: agent.clone(), token: key.open_str(&sealed, SEAL_CONTEXT)? })
    }

    pub fn with_token(agent: &Client, token: &str) -> Self {
        Self { agent: agent.clone(), token: token.to_string() }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let req = CloudflareRequest::Api {
            method: method.into(),
            path: path.into(),
            token: self.token.clone(),
            body: body.map(|b| b.to_string()),
        };
        let CloudflareResponse::Api { status, body } = self.agent.cloudflare(req).await?;
        let json: Value =
            serde_json::from_str(&body).map_err(|_| Error::Unavailable(format!("Cloudflare answered with HTTP {status} and no JSON")))?;
        if json.get("success").and_then(Value::as_bool) == Some(true) {
            return Ok(json.get("result").cloned().unwrap_or(Value::Null));
        }
        let message = json
            .get("errors")
            .and_then(Value::as_array)
            .and_then(|e| e.first())
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("the request was refused")
            .to_string();
        Err(match status {
            401 | 403 => Error::Forbidden(format!("Cloudflare: {message} (does the token have the permission for this?)")),
            400 | 404 | 409 | 422 => Error::invalid(format!("Cloudflare: {message}")),
            _ => Error::Unavailable(format!("Cloudflare: {message}")),
        })
    }

    /// The token is accepted and active.
    pub async fn verify(&self) -> Result<()> {
        let r = self.call("GET", "/user/tokens/verify", None).await?;
        if r.get("status").and_then(Value::as_str) == Some("active") {
            Ok(())
        } else {
            Err(Error::invalid("that Cloudflare token is not active"))
        }
    }

    pub async fn zones(&self) -> Result<Vec<CfZone>> {
        let r = self.call("GET", "/zones?per_page=50&status=active", None).await?;
        Ok(r.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|z| {
                        Some(CfZone {
                            id: z.get("id")?.as_str()?.to_string(),
                            name: z.get("name")?.as_str()?.to_ascii_lowercase(),
                            status: z.get("status").and_then(Value::as_str).unwrap_or_default().to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn records(&self, zone_id: &str, zone: &str) -> Result<Vec<CfRecord>> {
        let r = self.call("GET", &format!("/zones/{zone_id}/dns_records?per_page=500"), None).await?;
        let mut out: Vec<CfRecord> = r.as_array().map(|a| a.iter().filter_map(|v| parse_record(v, zone)).collect()).unwrap_or_default();
        out.sort_by(|a, b| (a.name != "@", &a.name, &a.rtype).cmp(&(b.name != "@", &b.name, &b.rtype)));
        Ok(out)
    }

    pub async fn create_record(&self, zone_id: &str, zone: &str, r: &Record, proxied: bool) -> Result<CfRecord> {
        let v = self.call("POST", &format!("/zones/{zone_id}/dns_records"), Some(payload(r, proxied)?)).await?;
        parse_record(&v, zone).ok_or_else(|| Error::Unavailable("Cloudflare returned a record the panel cannot read".into()))
    }

    pub async fn update_record(&self, zone_id: &str, zone: &str, id: &str, r: &Record, proxied: bool) -> Result<CfRecord> {
        let v = self.call("PUT", &format!("/zones/{zone_id}/dns_records/{id}"), Some(payload(r, proxied)?)).await?;
        parse_record(&v, zone).ok_or_else(|| Error::Unavailable("Cloudflare returned a record the panel cannot read".into()))
    }

    pub async fn delete_record(&self, zone_id: &str, id: &str) -> Result<()> {
        self.call("DELETE", &format!("/zones/{zone_id}/dns_records/{id}"), None).await.map(|_| ())
    }

    /// Drops everything Cloudflare has cached for the zone.
    pub async fn purge_cache(&self, zone_id: &str) -> Result<()> {
        self.call("POST", &format!("/zones/{zone_id}/purge_cache"), Some(json!({ "purge_everything": true }))).await.map(|_| ())
    }

    /// A certificate signed by Cloudflare's Origin CA for `hostnames`, valid 15 years.
    pub async fn origin_certificate(&self, hostnames: &[String], csr_pem: &str) -> Result<String> {
        let body = json!({ "hostnames": hostnames, "requested_validity": 5475, "request_type": "origin-ecc", "csr": csr_pem });
        let v = self.call("POST", "/certificates", Some(body)).await?;
        v.get("certificate")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Unavailable("Cloudflare did not return a certificate".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(rtype: RecordType, content: &str) -> Record {
        Record { name: "www".into(), rtype, content: content.into(), ttl: 3600, priority: None }
    }

    #[test]
    fn names_come_back_relative_to_the_zone() {
        assert_eq!(relative("example.com", "example.com"), "@");
        assert_eq!(relative("WWW.example.com.", "example.com"), "www");
        assert_eq!(relative("a.b.example.com", "example.com"), "a.b");
        assert_eq!(relative("other.net", "example.com"), "other.net");
    }

    #[test]
    fn records_are_parsed_from_the_api_shape() {
        let v = json!({ "id": "abc", "type": "MX", "name": "example.com", "content": "mail.example.com", "ttl": 1, "priority": 10, "proxied": false });
        assert_eq!(
            parse_record(&v, "example.com"),
            Some(CfRecord {
                id: "abc".into(),
                name: "@".into(),
                rtype: "MX".into(),
                content: "mail.example.com".into(),
                ttl: 1,
                priority: Some(10),
                proxied: false
            })
        );
        assert_eq!(parse_record(&json!({ "type": "A" }), "example.com"), None);
    }

    #[test]
    fn payloads_respect_what_cloudflare_allows() {
        let a = payload(&rec(RecordType::A, "203.0.113.7"), true).unwrap();
        assert_eq!((a["ttl"].clone(), a["proxied"].clone()), (json!(1), json!(true)), "proxied records use automatic TTL");
        let plain = payload(&rec(RecordType::A, "203.0.113.7"), false).unwrap();
        assert_eq!(plain["ttl"], 3600);
        assert!(payload(&rec(RecordType::Txt, "v=spf1 -all"), true).is_err(), "only address-like records can be proxied");
        assert!(payload(&rec(RecordType::Srv, "5 5060 sip.example.com"), false).is_err());
        assert!(payload(&rec(RecordType::Caa, "0 issue letsencrypt.org"), false).is_err());
        let mx = payload(&Record { priority: Some(10), ..rec(RecordType::Mx, "mail.example.com") }, false).unwrap();
        assert_eq!(mx["priority"], 10);
    }
}
