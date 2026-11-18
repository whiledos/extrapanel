//! Calls to the Cloudflare API. The agent makes them because it is the process that talks to the
//! internet; the token reaches `curl` on standard input (as a config file), not in its arguments, so
//! it never shows up in a process list or in the audit log.

use xp_core::{Error, Result};
use xp_rpc::{CloudflareRequest, CloudflareResponse};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::tail;

const API: &str = "https://api.cloudflare.com/client/v4";

/// A value inside double quotes in a curl config file.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// The config curl reads from standard input.
fn curl_config(method: &str, path: &str, token: &str, body: Option<&str>) -> String {
    let mut cfg = format!(
        "url = \"{API}{path}\"\nrequest = \"{method}\"\nheader = \"Authorization: Bearer {token}\"\nheader = \"Content-Type: application/json\"\n"
    );
    if let Some(b) = body {
        cfg.push_str(&format!("data = \"{}\"\n", quote(b)));
    }
    cfg
}

impl AgentHandler {
    pub(crate) async fn cloudflare(&self, req: CloudflareRequest) -> Result<CloudflareResponse> {
        req.validate()?;
        let CloudflareRequest::Api { method, path, token, body } = req;
        let cfg = curl_config(&method, &path, &token, body.as_deref());
        let out = self
            .runner
            .run(&Command::new("curl", &["-sS", "--max-time", "30", "-w", "\n%{http_code}", "--config", "-"]).stdin(cfg))
            .await?;
        if !out.success {
            return Err(Error::Unavailable(format!("could not reach Cloudflare: {}", tail(&out.stderr, 200))));
        }
        // the body, then the status code on the last line
        let (body, status) = out.stdout.rsplit_once('\n').unwrap_or(("", out.stdout.trim()));
        let status = status.trim().parse::<u16>().unwrap_or(if self.dry_run { 200 } else { 0 });
        if status == 0 {
            return Err(Error::Unavailable("Cloudflare did not answer".into()));
        }
        Ok(CloudflareResponse::Api { status, body: body.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_quotes_what_it_must() {
        let cfg = curl_config("POST", "/zones/abc/dns_records", "tok_0123456789abcdefghij", Some("{\"a\":\"x\\\"y\",\n\"b\":1}"));
        assert!(cfg.starts_with("url = \"https://api.cloudflare.com/client/v4/zones/abc/dns_records\"\nrequest = \"POST\"\n"));
        assert!(cfg.contains("header = \"Authorization: Bearer tok_0123456789abcdefghij\""));
        assert!(cfg.contains("data = \"{\\\"a\\\":\\\"x\\\\\\\"y\\\",\\n\\\"b\\\":1}\"\n"), "{cfg}");
        // one logical line per setting: a newline in the body cannot start a new setting
        assert_eq!(cfg.lines().count(), 5);
    }
}
