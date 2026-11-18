//! Traffic summaries from a site's access log, with nothing added to the site itself: top pages,
//! response codes, visitors and crawlers. Reads the common/combined log format that nginx, Apache and
//! OpenLiteSpeed write, and the JSON lines Caddy writes.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Report {
    pub requests: u64,
    pub bytes: u64,
    /// "2xx", "3xx", "4xx", "5xx" -> count
    pub statuses: BTreeMap<String, u64>,
    pub top_paths: Vec<(String, u64)>,
    pub top_visitors: Vec<(String, u64)>,
    pub top_referrers: Vec<(String, u64)>,
    /// Requests that identify themselves as crawlers or scripts.
    pub bot_requests: u64,
    pub top_bots: Vec<(String, u64)>,
    /// Requests that ended in an error worth a look (5xx), with the path.
    pub errors: Vec<(String, u64)>,
}

struct Entry {
    ip: String,
    path: String,
    status: u16,
    bytes: u64,
    referer: String,
    agent: String,
}

/// Splits a combined-format line into its bracketed, quoted and bare fields.
fn fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            ' ' => {
                chars.next();
            }
            '"' | '[' => {
                chars.next();
                let close = if c == '"' { '"' } else { ']' };
                let mut s = String::new();
                while let Some(d) = chars.next() {
                    if d == '\\' && c == '"' {
                        if let Some(e) = chars.next() {
                            s.push(e);
                        }
                    } else if d == close {
                        break;
                    } else {
                        s.push(d);
                    }
                }
                out.push(s);
            }
            _ => {
                let mut s = String::new();
                while let Some(&d) = chars.peek() {
                    if d == ' ' {
                        break;
                    }
                    s.push(d);
                    chars.next();
                }
                out.push(s);
            }
        }
    }
    out
}

fn parse_combined(line: &str) -> Option<Entry> {
    let f = fields(line);
    // ip ident user [time] "request" status bytes "referer" "agent"
    let request = f.get(4)?;
    let mut parts = request.split_whitespace();
    let (_method, target) = (parts.next()?, parts.next()?);
    Some(Entry {
        ip: f.first()?.clone(),
        path: target.split('?').next().unwrap_or(target).to_string(),
        status: f.get(5)?.parse().ok()?,
        bytes: f.get(6).and_then(|b| b.parse().ok()).unwrap_or(0),
        referer: f.get(7).cloned().unwrap_or_default(),
        agent: f.get(8).cloned().unwrap_or_default(),
    })
}

fn parse_json(line: &str) -> Option<Entry> {
    let v: Value = serde_json::from_str(line).ok()?;
    let req = v.get("request")?;
    let header = |name: &str| {
        req.get("headers").and_then(|h| h.get(name)).and_then(|a| a.get(0)).and_then(Value::as_str).unwrap_or_default().to_string()
    };
    let uri = req.get("uri").and_then(Value::as_str)?;
    Some(Entry {
        ip: req.get("remote_ip").or_else(|| req.get("client_ip")).and_then(Value::as_str).unwrap_or_default().to_string(),
        path: uri.split('?').next().unwrap_or(uri).to_string(),
        status: u16::try_from(v.get("status").and_then(Value::as_u64)?).ok()?,
        bytes: v.get("size").and_then(Value::as_u64).unwrap_or(0),
        referer: header("Referer"),
        agent: header("User-Agent"),
    })
}

const BOT_WORDS: &[&str] =
    &["bot", "crawl", "spider", "slurp", "curl/", "wget/", "python-requests", "go-http-client", "scrapy", "headless", "monitor", "uptime"];

/// The crawler's name: the token of the user agent that carries "bot" or similar.
fn bot_name(agent: &str) -> Option<String> {
    let lower = agent.to_ascii_lowercase();
    if !BOT_WORDS.iter().any(|w| lower.contains(w)) {
        return None;
    }
    let name = agent
        .split([' ', ';', '(', ')', ','])
        .find(|t| {
            let l = t.to_ascii_lowercase();
            BOT_WORDS.iter().any(|w| l.contains(w.trim_end_matches('/')))
        })
        .unwrap_or("bot");
    let name = name.split('/').next().unwrap_or(name).trim_start_matches('+');
    Some(name.chars().take(40).collect())
}

fn referrer_host(r: &str) -> Option<String> {
    let rest = r.strip_prefix("https://").or_else(|| r.strip_prefix("http://"))?;
    let host = rest.split('/').next()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn top(map: HashMap<String, u64>, n: usize) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = map.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

pub fn analyze(log: &str) -> Report {
    let mut r = Report::default();
    type Counts = HashMap<String, u64>;
    let (mut paths, mut visitors, mut referrers, mut bots, mut errors) =
        (Counts::new(), Counts::new(), Counts::new(), Counts::new(), Counts::new());
    for line in log.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Some(e) = (if line.starts_with('{') { parse_json(line) } else { parse_combined(line) }) else { continue };
        r.requests += 1;
        r.bytes += e.bytes;
        *r.statuses.entry(format!("{}xx", e.status / 100)).or_default() += 1;
        let bot = bot_name(&e.agent);
        match bot {
            Some(name) => {
                r.bot_requests += 1;
                *bots.entry(name).or_default() += 1;
            }
            // people, not machines, are who a "top pages" list is about
            None => {
                *paths.entry(e.path.clone()).or_default() += 1;
                *visitors.entry(e.ip.clone()).or_default() += 1;
                if let Some(host) = referrer_host(&e.referer) {
                    *referrers.entry(host).or_default() += 1;
                }
            }
        }
        if e.status >= 500 {
            *errors.entry(e.path).or_default() += 1;
        }
    }
    r.top_paths = top(paths, 10);
    r.top_visitors = top(visitors, 10);
    r.top_referrers = top(referrers, 10);
    r.top_bots = top(bots, 10);
    r.errors = top(errors, 10);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = r#"203.0.113.5 - - [18/Nov/2026:10:00:01 +0000] "GET /index.html?utm=x HTTP/1.1" 200 1500 "https://news.example.org/story" "Mozilla/5.0 (X11; Linux)"
203.0.113.5 - - [18/Nov/2026:10:00:02 +0000] "GET /style.css HTTP/1.1" 200 500 "-" "Mozilla/5.0"
198.51.100.9 - - [18/Nov/2026:10:00:03 +0000] "GET /index.html HTTP/1.1" 200 1500 "-" "Mozilla/5.0"
66.249.66.1 - - [18/Nov/2026:10:00:04 +0000] "GET /robots.txt HTTP/1.1" 404 10 "-" "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"
66.249.66.1 - - [18/Nov/2026:10:00:05 +0000] "GET /a HTTP/1.1" 200 10 "-" "curl/8.5.0"
198.51.100.9 - - [18/Nov/2026:10:00:06 +0000] "POST /api \"quoted\" HTTP/1.1" 500 0 "-" "Mozilla/5.0"
not a log line
{"level":"info","status":502,"size":0,"request":{"remote_ip":"192.0.2.1","uri":"/shop?x=1","headers":{"User-Agent":["Mozilla/5.0"],"Referer":["https://search.example.net/q"]}}}
"#;

    #[test]
    fn a_log_becomes_a_summary() {
        let r = analyze(LOG);
        assert_eq!(r.requests, 7, "the junk line is skipped");
        assert_eq!(r.statuses.get("2xx"), Some(&4));
        assert_eq!(r.statuses.get("4xx"), Some(&1));
        assert_eq!(r.statuses.get("5xx"), Some(&2));
        assert_eq!(r.bytes, 1500 + 500 + 1500 + 10 + 10);
        // pages are counted for people only, without query strings
        assert_eq!(r.top_paths[0], ("/index.html".to_string(), 2));
        assert!(!r.top_paths.iter().any(|(p, _)| p == "/robots.txt"));
        assert_eq!(r.top_visitors[0].1, 2);
        assert_eq!(r.bot_requests, 2);
        assert_eq!(r.top_bots, [("Googlebot".to_string(), 1), ("curl".to_string(), 1)]);
        assert_eq!(r.top_referrers, [("news.example.org".to_string(), 1), ("search.example.net".to_string(), 1)]);
        assert_eq!(r.errors.len(), 2);
        assert!(r.errors.contains(&("/shop".to_string(), 1)), "Caddy's JSON lines count too");
    }

    #[test]
    fn empty_and_hostile_input_is_harmless() {
        assert_eq!(analyze(""), Report::default());
        let r = analyze("\"\"\"\" [[[[ ]]]] \\\\\n[\n\"\n-\n");
        assert_eq!(r.requests, 0);
        let long = format!("1.1.1.1 - - [t] \"GET /{} HTTP/1.1\" 200 1 \"-\" \"x\"", "a".repeat(100_000));
        assert_eq!(analyze(&long).requests, 1);
    }
}
