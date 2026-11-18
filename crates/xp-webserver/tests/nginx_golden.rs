//! Golden-file tests for the nginx driver. Each scenario renders a site and
//! compares the complete output with `tests/golden/<name>.golden`.
//!
//! Regenerate after an intentional change with `UPDATE_GOLDEN=1 cargo test`
//! and review the diff like any other code change.

use std::path::Path;

use xp_core::site::fixtures::static_site;
use xp_core::site::*;
use xp_webserver::nginx::NginxDriver;
use xp_webserver::{ConfigFile, Layout, WebServerDriver};

fn driver() -> NginxDriver {
    NginxDriver::new(Layout::under(Path::new("/srv/xp")))
}

fn render(site: &Site) -> Vec<ConfigFile> {
    driver().render(site).expect("site renders")
}

/// Cheap structural lint for nginx syntax: every directive ends in `;`, `{` or `}`
/// and braces balance. (Real `nginx -t` runs in the VM contract tests.)
fn lint(path: &str, content: &str) {
    // the firewall rule sets are ModSecurity files, not nginx syntax
    if !path.ends_with(".conf") || path.starts_with("waf/") {
        return;
    }
    let mut depth: i32 = 0;
    for (n, line) in content.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        assert!(t.ends_with(';') || t.ends_with('{') || t.ends_with('}'), "{path}:{}: not a complete directive: {t}", n + 1);
        // braces inside quoted strings do not count
        let mut in_quote: Option<char> = None;
        for c in t.chars() {
            match (in_quote, c) {
                (None, '\'' | '"') => in_quote = Some(c),
                (Some(q), c) if c == q => in_quote = None,
                (None, '{') => depth += 1,
                (None, '}') => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0, "{path}:{}: unbalanced '}}'", n + 1);
        }
    }
    assert_eq!(depth, 0, "{path}: unbalanced braces");
}

fn check(name: &str, files: &[ConfigFile]) {
    let mut out = String::new();
    for f in files {
        let path = f.path.to_string_lossy().replace('\\', "/");
        lint(&path, &f.content);
        out.push_str(&format!("### {path} (mode {:o})\n{}\n", f.mode, f.content));
    }
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.golden"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        std::fs::write(&golden, &out).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&golden).unwrap_or_else(|_| panic!("missing {} — run with UPDATE_GOLDEN=1", golden.display()));
    assert_eq!(out.replace("\r\n", "\n"), expected.replace("\r\n", "\n"), "rendered output differs from {name}.golden");
}

fn with_ssl(mode: SslMode) -> SslConfig {
    SslConfig { mode, ..Default::default() }
}

const BCRYPT: &str = "$2y$10$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ01234";

#[test]
fn static_plain_http() {
    check("static_plain_http", &render(&static_site()));
}

#[test]
fn static_spa_lets_encrypt_hsts_www() {
    let mut s = static_site();
    s.domains =
        Domains { primary: "example.com".into(), aliases: vec!["example.org".into(), "*.cdn.example.com".into()], www: WwwMode::ToApex };
    s.backend = Backend::Static { spa_fallback: true, autoindex: false };
    s.ssl = SslConfig {
        mode: SslMode::LetsEncrypt,
        hsts: Some(Hsts { max_age: 31_536_000, include_subdomains: true, preload: true }),
        ..Default::default()
    };
    s.cache.static_assets_days = 30;
    check("static_spa_lets_encrypt_hsts_www", &render(&s));
}

#[test]
fn php_fastcgi_cache_http3_modern() {
    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "8.3".into(), front_controller: true };
    s.ssl = SslConfig { mode: SslMode::Custom, http3: true, ocsp_stapling: true, profile: TlsProfile::Modern, ..Default::default() };
    s.cache = CacheConfig { mode: CacheMode::Fastcgi, ttl_secs: 300, static_assets_days: 7 };
    s.error_pages = vec![ErrorPage { code: 404, page: "/404.html".into() }, ErrorPage { code: 503, page: "/errors/503.html".into() }];
    s.max_body_mb = 256;
    check("php_fastcgi_cache_http3_modern", &render(&s));
}

#[test]
fn php_without_front_controller_ssl_no_redirect() {
    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "7.4".into(), front_controller: false };
    s.ssl = SslConfig { mode: SslMode::SelfSigned, redirect_http: false, ..Default::default() };
    check("php_without_front_controller_ssl_no_redirect", &render(&s));
}

#[test]
fn node_proxy_websocket_proxy_cache() {
    let mut s = static_site();
    s.kind = SiteKind::Node;
    s.backend = Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: 3000, websocket: true, preserve_host: true };
    s.ssl = with_ssl(SslMode::LetsEncrypt);
    s.cache = CacheConfig { mode: CacheMode::Proxy, ttl_secs: 60, static_assets_days: 0 };
    check("node_proxy_websocket_proxy_cache", &render(&s));
}

#[test]
fn proxy_to_https_upstream_over_ipv6() {
    let mut s = static_site();
    s.kind = SiteKind::Proxy;
    s.backend = Backend::Proxy { scheme: Scheme::Https, host: "::1".into(), port: 8443, websocket: false, preserve_host: false };
    check("proxy_to_https_upstream_over_ipv6", &render(&s));
}

#[test]
fn cloudflare_locked_down() {
    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "8.4".into(), front_controller: true };
    s.ssl = with_ssl(SslMode::Cloudflare);
    s.cloudflare = CloudflareOptions { only_cloudflare_ips: true, restore_real_ip: true, authenticated_origin_pulls: true };
    s.access.block_bots = true;
    check("cloudflare_locked_down", &render(&s));
}

#[test]
fn access_rules_basic_auth_redirects() {
    let mut s = static_site();
    s.access.allow = vec!["203.0.113.0/24".parse().unwrap(), "2001:db8::/32".parse().unwrap()];
    s.access.deny = vec!["203.0.113.66/32".parse().unwrap()];
    s.access.basic_auth = Some(BasicAuth {
        realm: "Staging area".into(),
        users: vec![BasicAuthUser { name: "alice".into(), hash: BCRYPT.into() }, BasicAuthUser { name: "bob".into(), hash: BCRYPT.into() }],
    });
    s.redirects = vec![
        Redirect { from: "/old-page".into(), to: "/new-page".into(), r#match: RedirectMatch::Exact, code: 301 },
        Redirect { from: "/blog/".into(), to: "https://blog.example.com{uri}".into(), r#match: RedirectMatch::Prefix, code: 308 },
    ];
    check("access_rules_basic_auth_redirects", &render(&s));
}

#[test]
fn maintenance_mode_keeps_acme_reachable() {
    let mut s = static_site();
    s.ssl = with_ssl(SslMode::LetsEncrypt);
    s.maintenance = true;
    check("maintenance_mode_keeps_acme_reachable", &render(&s));
}

#[test]
fn redirect_only_site() {
    let mut s = static_site();
    s.kind = SiteKind::Redirect;
    s.backend = Backend::Redirect { to: "https://new.example.com{uri}".into(), code: 301 };
    check("redirect_only_site", &render(&s));
}

#[test]
fn global_files() {
    check("global_files", &driver().global_files().unwrap());
}

#[test]
fn invalid_sites_never_render() {
    let mut s = static_site();
    s.docroot = "/home/example/htdocs/a; } server { listen 1; return 200 \"pwned".into();
    assert!(driver().render(&s).is_err());
}

#[test]
fn render_is_deterministic() {
    let mut s = static_site();
    s.domains.aliases = vec!["b.example.com".into(), "a.example.com".into()];
    assert_eq!(render(&s), render(&s));
}
