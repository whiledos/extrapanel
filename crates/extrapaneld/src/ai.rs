//! The AI helper: one call to the Anthropic Messages API. The key arrives per request and goes to curl on
//! standard input, so it is never in an argument list, a log or an audit line.

use xp_core::{Error, Result};
use xp_rpc::{AiRequest, AiResponse};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::tail;

const ENDPOINT: &str = "https://api.anthropic.com/v1/messages";

/// A value inside double quotes in a curl config file.
fn quote(s: &str) -> String {
    s.chars().fold(String::with_capacity(s.len() + 8), |mut out, c| {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
        out
    })
}

fn config(req: &AiRequest) -> String {
    let body = serde_json::json!({
        "model": req.model,
        "max_tokens": req.max_tokens,
        "system": req.system,
        "messages": [{ "role": "user", "content": req.prompt }],
    })
    .to_string();
    format!(
        "url = \"{ENDPOINT}\"\nrequest = \"POST\"\nheader = \"x-api-key: {}\"\nheader = \"anthropic-version: 2023-06-01\"\nheader = \"content-type: application/json\"\ndata = \"{}\"\n",
        req.api_key,
        quote(&body)
    )
}

/// The text of a Messages API answer, or the reason it is an error.
fn answer(status: u16, body: &str) -> Result<String> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|_| Error::Unavailable(format!("the AI service answered with HTTP {status} and no JSON")))?;
    if status != 200 {
        let message = json.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("the request was refused");
        return Err(match status {
            401 | 403 => Error::Forbidden(format!("the AI service rejected the API key: {message}")),
            429 => Error::RateLimited(format!("the AI service is limiting requests: {message}")),
            400 => Error::invalid(format!("the AI service: {message}")),
            _ => Error::Unavailable(format!("the AI service: {message}")),
        });
    }
    let text: String = json
        .get("content")
        .and_then(|c| c.as_array())
        .map(|parts| parts.iter().filter_map(|p| p.get("text").and_then(|t| t.as_str())).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    if text.trim().is_empty() { Err(Error::Unavailable("the AI service returned no text".into())) } else { Ok(text) }
}

impl AgentHandler {
    pub(crate) async fn ai(&self, req: AiRequest) -> Result<AiResponse> {
        req.validate()?;
        let out = self
            .runner
            .run(
                &Command::new("curl", &["-sS", "--max-time", "120", "-w", "\n%{http_code}", "--config", "-"])
                    .stdin(config(&req))
                    .timeout(130),
            )
            .await?;
        if !out.success {
            return Err(Error::Unavailable(format!("could not reach the AI service: {}", tail(&out.stderr, 200))));
        }
        let (body, status) = out.stdout.rsplit_once('\n').unwrap_or(("", out.stdout.trim()));
        let status = status.trim().parse::<u16>().unwrap_or(0);
        if status == 0 {
            return Err(Error::Unavailable("the AI service did not answer".into()));
        }
        Ok(AiResponse { text: answer(status, body)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_and_errors_are_read_from_the_api_shape() {
        let ok = r#"{"content":[{"type":"text","text":"The pool ran out of children."},{"type":"text","text":"Raise pm.max_children."}]}"#;
        assert_eq!(answer(200, ok).unwrap(), "The pool ran out of children.\nRaise pm.max_children.");
        assert!(matches!(answer(401, r#"{"error":{"message":"invalid x-api-key"}}"#), Err(Error::Forbidden(_))));
        assert!(matches!(answer(429, r#"{"error":{"message":"slow down"}}"#), Err(Error::RateLimited(_))));
        assert!(answer(200, r#"{"content":[]}"#).is_err() && answer(500, "<html>").is_err());
    }

    #[test]
    fn the_request_is_one_config_line_per_setting() {
        let req = AiRequest {
            api_key: "sk-ant-0123456789abcdefghij".into(),
            model: "claude-sonnet-5-5".into(),
            system: "s".into(),
            prompt: "line one\nline \"two\"".into(),
            max_tokens: 100,
        };
        let cfg = config(&req);
        assert_eq!(cfg.lines().count(), 6, "{cfg}");
        assert!(cfg.contains("x-api-key: sk-ant-0123456789abcdefghij") && cfg.contains("\"model\\\":\\\"claude-sonnet-5-5\\\""));
    }
}
