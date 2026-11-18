//! Input validation. Everything that can end up inside a generated web-server
//! config, a systemd unit or a command argument passes through here first, so
//! config injection is impossible by construction rather than by escaping.

use std::net::IpAddr;

use crate::error::{Error, Result};

fn bad<T>(what: &str, why: &str) -> Result<T> {
    Err(Error::invalid(format!("{what}: {why}")))
}

/// DNS name (lower-cased on success). IDNs must be given as punycode.
/// A single leading `*.` is accepted when `allow_wildcard` is set.
pub fn domain(input: &str, allow_wildcard: bool) -> Result<String> {
    let s = input.trim().to_ascii_lowercase();
    let body = match s.strip_prefix("*.") {
        Some(rest) if allow_wildcard => rest,
        Some(_) => return bad("domain", "wildcards are not allowed here"),
        None => s.as_str(),
    };
    if body.is_empty() || body.len() > 253 {
        return bad("domain", "length must be 1..=253");
    }
    if !body.contains('.') {
        return bad("domain", "must contain a dot (e.g. example.com)");
    }
    for label in body.split('.') {
        if label.is_empty() || label.len() > 63 {
            return bad("domain", "labels must be 1..=63 characters");
        }
        if label.starts_with('-') || label.ends_with('-') {
            return bad("domain", "labels must not start or end with '-'");
        }
        if !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return bad("domain", "only a-z, 0-9 and '-' are allowed (use punycode for IDN)");
        }
    }
    Ok(s)
}

/// Hostname or IP literal (used for proxy upstreams).
pub fn host(input: &str) -> Result<String> {
    let s = input.trim();
    if s.parse::<IpAddr>().is_ok() {
        return Ok(s.to_string());
    }
    // single-label names (`localhost`, docker service names) are fine for upstreams
    let s = s.to_ascii_lowercase();
    if !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
    {
        return Ok(s);
    }
    bad("host", "must be a hostname or IP address")
}

/// Identifier used in file names, unit names and pool names.
pub fn slug(s: &str) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= 64
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { bad("slug", "must match [a-z0-9][a-z0-9-]{0,63}") }
}

/// Linux account name (also what `useradd` would accept).
pub fn unix_user(s: &str) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= 32
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !ok {
        return bad("user", "must match [a-z_][a-z0-9_-]{0,31}");
    }
    if matches!(s, "root" | "daemon" | "bin" | "sys" | "www-data" | "nginx" | "nobody" | "extrapanel") {
        return bad("user", "reserved system account");
    }
    Ok(())
}

/// `8.3`, `8.4`, ...
pub fn php_version(s: &str) -> Result<()> {
    let mut parts = s.split('.');
    let ok = matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None)
        if !a.is_empty() && a.len() <= 2 && a.bytes().all(|c| c.is_ascii_digit())
        && !b.is_empty() && b.len() <= 2 && b.bytes().all(|c| c.is_ascii_digit()));
    if ok { Ok(()) } else { bad("php version", "expected MAJOR.MINOR, e.g. 8.3") }
}

pub fn port(p: u16) -> Result<()> {
    if p == 0 { bad("port", "must be 1..=65535") } else { Ok(()) }
}

/// Absolute POSIX path made only of conservative characters, without `..`.
pub fn abs_path(s: &str) -> Result<()> {
    if !s.starts_with('/') || s.len() > 1024 {
        return bad("path", "must be absolute (and shorter than 1024 bytes)");
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'+' | b'@')) {
        return bad("path", "contains characters outside [A-Za-z0-9/._+@-]");
    }
    if s.split('/').any(|c| c == "..") {
        return bad("path", "must not contain '..'");
    }
    Ok(())
}

/// Like [`abs_path`], and the path must be `base` itself or inside it.
pub fn path_within(s: &str, base: &str) -> Result<()> {
    abs_path(s)?;
    let base = base.trim_end_matches('/');
    if s == base || s.starts_with(&format!("{base}/")) { Ok(()) } else { bad("path", &format!("must be inside {base}")) }
}

/// URL path used in redirects / error pages: starts with `/`, no spaces, no
/// characters that are special to nginx/Apache/Caddy config syntax.
pub fn url_path(s: &str) -> Result<()> {
    if !s.starts_with('/') || s.len() > 2048 {
        return bad("url path", "must start with '/'");
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~' | b'%' | b':' | b'@' | b'+' | b',' | b'='))
    {
        return bad("url path", "contains unsupported characters");
    }
    Ok(())
}

/// Redirect destination: a URL path, or an absolute http(s) URL. `{uri}` may
/// be used as a placeholder for the original request URI.
pub fn redirect_target(s: &str) -> Result<()> {
    let stripped = s.replace("{uri}", "");
    if let Some(rest) = stripped.strip_prefix("https://").or_else(|| stripped.strip_prefix("http://")) {
        if rest.is_empty() || rest.starts_with('/') {
            return bad("redirect target", "missing host");
        }
        if !rest.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~' | b'%' | b':' | b'@' | b'+' | b',' | b'=' | b'?' | b'&' | b'#')
        }) {
            return bad("redirect target", "contains unsupported characters");
        }
        Ok(())
    } else {
        url_path(if stripped.is_empty() { "/" } else { &stripped })
    }
}

/// Free text that is rendered inside a quoted string (e.g. basic-auth realm).
pub fn quoted_text(s: &str, max: usize) -> Result<()> {
    if s.is_empty() || s.len() > max {
        return bad("text", &format!("length must be 1..={max}"));
    }
    if !s.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | ',' | ':' | '!' | '?')) {
        return bad("text", "contains unsupported characters");
    }
    Ok(())
}

/// Database or database-user name: safe to place inside SQL identifiers without quoting tricks.
pub fn db_ident(s: &str) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= 32
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if ok { Ok(()) } else { bad("database name", "must match [a-z][a-z0-9_]{0,31}") }
}

/// Database password: long enough to be useful and limited to characters that need no escaping in SQL.
pub fn db_password(s: &str) -> Result<()> {
    if s.len() < 12 || s.len() > 64 {
        return bad("password", "must be 12 to 64 characters");
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'=' | b'-')) {
        return bad("password", "may contain only letters, digits and _ . + = -");
    }
    Ok(())
}

/// Five cron fields (`*/5`, `1,15`, `0-6`) or one of the `@` macros.
pub fn cron_schedule(s: &str) -> Result<()> {
    if matches!(s, "@hourly" | "@daily" | "@weekly" | "@monthly" | "@yearly" | "@reboot") {
        return Ok(());
    }
    let fields: Vec<&str> = s.split(' ').collect();
    let ok = fields.len() == 5
        && fields
            .iter()
            .all(|f| !f.is_empty() && f.len() <= 32 && f.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'*' | b'/' | b',' | b'-')));
    if ok { Ok(()) } else { bad("schedule", "expected five cron fields such as '*/5 * * * *'") }
}

/// A cron command runs as the site's own account, so it may be any single printable line.
pub fn cron_command(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.len() > 1000 {
        return bad("command", "length must be 1..=1000");
    }
    if s.chars().any(|c| c.is_control()) || s.contains('%') {
        return bad("command", "must be a single line without control characters or '%'");
    }
    Ok(())
}

/// `site-20260101-120000.tar.gz`
pub fn backup_file(s: &str) -> Result<()> {
    let ok = s.len() <= 120
        && s.ends_with(".tar.gz")
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
        && !s.starts_with('.');
    if ok { Ok(()) } else { bad("backup file", "unexpected file name") }
}

/// A git remote: `https://host/path.git` or `git@host:path.git`. Nothing else (no `file:`, no `ext::`).
pub fn git_url(s: &str) -> Result<()> {
    if s.len() > 300 || s.starts_with('-') {
        return bad("repository", "invalid address");
    }
    let (host, path) = if let Some(rest) = s.strip_prefix("https://") {
        rest.split_once('/').unwrap_or((rest, ""))
    } else if let Some(rest) = s.strip_prefix("git@") {
        rest.split_once(':').unwrap_or((rest, ""))
    } else {
        return bad("repository", "use an https:// or git@host:path address");
    };
    host_ok(host)?;
    let path_ok = !path.is_empty()
        && !path.starts_with('-')
        && !path.contains("..")
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~'));
    if path_ok { Ok(()) } else { bad("repository", "invalid repository path") }
}

fn host_ok(host: &str) -> Result<()> {
    if host.is_empty()
        || host.len() > 253
        || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || host.starts_with('-')
    {
        return bad("repository", "invalid host");
    }
    Ok(())
}

/// An https webhook address that does not point into the server's own network.
pub fn webhook_url(s: &str) -> Result<()> {
    let Some(rest) = s.strip_prefix("https://") else { return bad("webhook", "must start with https://") };
    if s.len() > 500 {
        return bad("webhook", "address is too long");
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.split(':').next().unwrap_or_default();
    host_ok(host)?;
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".internal") {
        return bad("webhook", "must not point at this machine or its network");
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let private = match ip {
            std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
        };
        if private {
            return bad("webhook", "must not point at this machine or its network");
        }
    }
    if !path.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~' | b'%' | b'?' | b'&' | b'=' | b'+' | b':' | b'@')
    }) {
        return bad("webhook", "contains unsupported characters");
    }
    Ok(())
}

/// Branch or tag name for `git fetch`.
pub fn git_ref(s: &str) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= 100
        && !s.starts_with(['-', '/', '.'])
        && !s.ends_with(['/', '.'])
        && !s.contains("..")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'));
    if ok { Ok(()) } else { bad("branch", "invalid branch name") }
}

/// A full or abbreviated commit id.
pub fn git_sha(s: &str) -> Result<()> {
    if (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()) { Ok(()) } else { bad("commit", "expected a commit id") }
}

/// A build step: a program name (looked up in PATH) or a path inside the site, then plain arguments.
pub fn build_argv(argv: &[String], home: &str) -> Result<()> {
    let Some(program) = argv.first() else { return bad("command", "empty command") };
    if argv.len() > 24 {
        return bad("command", "too many arguments");
    }
    let program_ok = if program.contains('/') {
        path_within(program, home).is_ok()
    } else {
        !program.is_empty()
            && !program.starts_with('-')
            && program.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if !program_ok {
        return bad("command", "the program must be a plain name or a path inside the site");
    }
    let arg_ok = |a: &String| {
        !a.is_empty()
            && a.len() <= 300
            && a.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b':' | b'@' | b',' | b'+' | b'=' | b'-' | b'~' | b'%')
            })
    };
    if argv[1..].iter().all(arg_ok) { Ok(()) } else { bad("command", "arguments may use only letters, digits and / . _ : @ , + = - ~ %") }
}

/// IPv4/IPv6 address with an optional `/prefix`.
pub fn ip_or_cidr(s: &str) -> Result<()> {
    let (ip, prefix) = match s.split_once('/') {
        Some((ip, p)) => (ip, Some(p)),
        None => (s, None),
    };
    let Ok(addr) = ip.parse::<std::net::IpAddr>() else {
        return bad("address", "expected an IP address or CIDR");
    };
    if let Some(p) = prefix {
        let max = if addr.is_ipv4() { 32 } else { 128 };
        if !p.parse::<u8>().is_ok_and(|n| n <= max) {
            return bad("address", "invalid prefix length");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_and_cron_inputs() {
        assert!(db_ident("shop_db1").is_ok());
        for bad in ["", "1db", "a-b", "a b", "a`b", "DROP;", &"a".repeat(33)] {
            assert!(db_ident(bad).is_err(), "{bad:?}");
        }
        assert!(db_password("abcdEFGH1234.-_+=").is_ok());
        for bad in ["short", "has space 12345", "quote'12345678", "back\\slash12345", "semi;colon12345"] {
            assert!(db_password(bad).is_err(), "{bad:?}");
        }
        assert!(cron_schedule("*/5 0 1,15 * 1-5").is_ok());
        assert!(cron_schedule("@daily").is_ok());
        for bad in ["* * * *", "* * * * * *", "a b c d e", "*/5 0 1;2 * *", "@sometimes"] {
            assert!(cron_schedule(bad).is_err(), "{bad:?}");
        }
        assert!(cron_command("php /home/a/artisan schedule:run").is_ok());
        assert!(cron_command("a\nb").is_err() && cron_command("date +%s").is_err() && cron_command("").is_err());
        assert!(backup_file("shop-20260101-120000.tar.gz").is_ok());
        for bad in ["../x.tar.gz", "a/b.tar.gz", ".hidden.tar.gz", "x.zip", "A.tar.gz"] {
            assert!(backup_file(bad).is_err(), "{bad:?}");
        }
        assert!(ip_or_cidr("10.0.0.0/8").is_ok() && ip_or_cidr("2001:db8::1").is_ok());
        for bad in ["10.0.0.0/33", "x", "10.0.0.1; reboot", "1.2.3.4/"] {
            assert!(ip_or_cidr(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn domains() {
        assert_eq!(domain(" Example.COM ", false).unwrap(), "example.com");
        assert_eq!(domain("*.example.com", true).unwrap(), "*.example.com");
        for bad in ["", "localhost", "exa mple.com", "a..b.com", "-a.com", "a-.com", "ex\nample.com", "пример.рф", "*.example.com;"]
        {
            assert!(domain(bad, false).is_err(), "{bad:?} should be rejected");
        }
        assert!(domain("*.example.com", false).is_err());
        assert!(domain(&format!("{}.com", "a".repeat(64)), false).is_err());
    }

    #[test]
    fn users_and_slugs() {
        assert!(unix_user("site_1").is_ok());
        for bad in ["", "Root", "root", "1abc", "a b", "a;b", &"x".repeat(33)] {
            assert!(unix_user(bad).is_err(), "{bad:?}");
        }
        assert!(slug("example-com").is_ok());
        assert!(slug("-x").is_err());
        assert!(slug("a_b").is_err());
    }

    #[test]
    fn paths() {
        assert!(abs_path("/home/u/htdocs/example.com").is_ok());
        for bad in ["relative", "/a/../b", "/a b", "/a;b", "/a\nb", "/a{b}"] {
            assert!(abs_path(bad).is_err(), "{bad:?}");
        }
        assert!(path_within("/home/u/htdocs/x", "/home/u/htdocs").is_ok());
        assert!(path_within("/home/u/htdocs", "/home/u/htdocs/").is_ok());
        assert!(path_within("/home/u/htdocs-evil", "/home/u/htdocs").is_err());
        assert!(path_within("/etc/passwd", "/home/u").is_err());
    }

    #[test]
    fn urls() {
        assert!(url_path("/old/page.html").is_ok());
        for bad in ["old", "/a b", "/a;b", "/a{b}", "/a\"b", "/a$b"] {
            assert!(url_path(bad).is_err(), "{bad:?}");
        }
        assert!(redirect_target("https://example.com{uri}").is_ok());
        assert!(redirect_target("/new").is_ok());
        assert!(redirect_target("https://").is_err());
        assert!(redirect_target("https://a.com/x;y").is_err());
    }

    #[test]
    fn misc() {
        assert!(php_version("8.3").is_ok());
        assert!(php_version("8").is_err());
        assert!(php_version("8.3.1").is_err());
        assert!(host("127.0.0.1").is_ok());
        assert!(host("::1").is_ok());
        assert!(host("localhost").is_ok());
        assert!(host("a b").is_err());
        assert!(quoted_text("Restricted area", 64).is_ok());
        assert!(quoted_text("a\"; return 200; #", 64).is_err());
    }
}
