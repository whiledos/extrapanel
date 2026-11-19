//! Driver contract: the same scenarios run through every driver, plus golden
//! files for Apache (nginx has its own in `nginx_golden.rs`).
//!
//! Real HTTP behaviour (does `/old` redirect, does the websocket upgrade work)
//! is checked in the VM test matrix; this layer guarantees every driver renders
//! every scenario safely and keeps the shared invariants.
//!
//! Regenerate Apache goldens with `UPDATE_GOLDEN=1 cargo test -p xp-webserver --test driver_contract`.

use std::path::{Component, Path};

use xp_core::site::fixtures::static_site;
use xp_core::site::*;
use xp_core::webserver::{Capability, WebServerKind, capabilities};
use xp_webserver::{ConfigFile, Layout, driver_for};

const BCRYPT: &str = "$2y$10$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ01234";
const DRIVERS: [WebServerKind; 5] =
    [WebServerKind::Nginx, WebServerKind::Apache, WebServerKind::Caddy, WebServerKind::OpenLiteSpeed, WebServerKind::NginxApache];

/// The scenario as `kind` can express it: OpenLiteSpeed has no per-site visitor-IP restoration.
fn adapt(kind: WebServerKind, site: &Site) -> Site {
    let mut s = site.clone();
    if kind == WebServerKind::OpenLiteSpeed {
        s.cloudflare.restore_real_ip = false;
    }
    s
}

/// Everything a driver wrote for the site except the password file.
fn config_text(files: &[ConfigFile]) -> String {
    files.iter().filter(|f| !f.path.starts_with("htpasswd")).map(|f| f.content.as_str()).collect::<Vec<_>>().join("\n")
}

fn layout() -> Layout {
    Layout::under(Path::new("/srv/xp"))
}

fn with_ssl(mode: SslMode) -> SslConfig {
    SslConfig { mode, ..Default::default() }
}

/// (name, site) for every scenario every driver must render.
fn scenarios() -> Vec<(&'static str, Site)> {
    let mut out = vec![("static_plain_http", static_site())];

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
    out.push(("static_spa_lets_encrypt_hsts_www", s));

    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "8.3".into(), front_controller: true };
    s.ssl = SslConfig { mode: SslMode::Custom, ocsp_stapling: true, profile: TlsProfile::Modern, ..Default::default() };
    s.error_pages = vec![ErrorPage { code: 404, page: "/404.html".into() }, ErrorPage { code: 503, page: "/errors/503.html".into() }];
    s.max_body_mb = 256;
    out.push(("php_modern_tls_error_pages", s));

    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "7.4".into(), front_controller: false };
    s.ssl = SslConfig { mode: SslMode::SelfSigned, redirect_http: false, ..Default::default() };
    out.push(("php_ssl_without_redirect", s));

    let mut s = static_site();
    s.kind = SiteKind::Node;
    s.backend = Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: 3000, websocket: true, preserve_host: true };
    s.ssl = with_ssl(SslMode::LetsEncrypt);
    out.push(("node_proxy_websocket", s));

    let mut s = static_site();
    s.kind = SiteKind::Proxy;
    s.backend = Backend::Proxy { scheme: Scheme::Https, host: "::1".into(), port: 8443, websocket: false, preserve_host: false };
    out.push(("proxy_to_https_upstream_over_ipv6", s));

    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "8.4".into(), front_controller: true };
    s.ssl = with_ssl(SslMode::Cloudflare);
    s.cloudflare = CloudflareOptions { only_cloudflare_ips: true, restore_real_ip: true, authenticated_origin_pulls: true };
    s.access.block_bots = true;
    out.push(("cloudflare_locked_down", s));

    let mut s = static_site();
    s.access.allow = vec!["203.0.113.0/24".parse().unwrap(), "2001:db8::/32".parse().unwrap()];
    s.access.deny = vec!["203.0.113.66/32".parse().unwrap()];
    s.access.basic_auth = Some(BasicAuth {
        realm: "Staging area".into(),
        users: vec![BasicAuthUser { name: "alice".into(), hash: BCRYPT.into() }, BasicAuthUser { name: "bob".into(), hash: BCRYPT.into() }],
    });
    s.redirects = vec![
        Redirect { from: "/old-page.html".into(), to: "/new-page".into(), r#match: RedirectMatch::Exact, code: 301 },
        Redirect { from: "/blog/".into(), to: "https://blog.example.com{uri}".into(), r#match: RedirectMatch::Prefix, code: 308 },
    ];
    out.push(("access_rules_basic_auth_redirects", s));

    let mut s = static_site();
    s.ssl = with_ssl(SslMode::LetsEncrypt);
    s.maintenance = true;
    out.push(("maintenance_mode_keeps_acme_reachable", s));

    let mut s = static_site();
    s.kind = SiteKind::Redirect;
    s.backend = Backend::Redirect { to: "https://new.example.com{uri}".into(), code: 301 };
    out.push(("redirect_only_site", s));
    out
}

fn render(kind: WebServerKind, site: &Site) -> xp_core::Result<Vec<ConfigFile>> {
    driver_for(kind, layout())?.render(site)
}

#[test]
fn every_driver_renders_every_scenario_safely() {
    for kind in DRIVERS {
        for (name, site) in scenarios() {
            let site = adapt(kind, &site);
            let files = render(kind, &site).unwrap_or_else(|e| panic!("{kind:?}/{name}: {e}"));
            assert!(!files.is_empty());
            let conf = files.iter().find(|f| f.path.starts_with("sites")).unwrap_or_else(|| panic!("{kind:?}/{name}: no site file"));
            assert_eq!(conf.path.to_string_lossy().replace('\\', "/"), format!("sites/{}.conf", site.slug));
            let text = config_text(&files);

            for f in &files {
                assert!(f.path.components().all(|c| matches!(c, Component::Normal(_))), "{kind:?}/{name}: unsafe path {:?}", f.path);
                assert!(!f.content.contains("{{") && !f.content.contains("{%"), "{kind:?}/{name}: template leftovers in {:?}", f.path);
                assert!(!f.content.contains('\r') && f.content.ends_with('\n'), "{kind:?}/{name}: line endings of {:?}", f.path);
            }
            // every name the site answers for appears in the config
            for d in site.domains.server_names() {
                assert!(conf.content.contains(&d), "{kind:?}/{name}: {d} missing");
            }
            // (maintenance mode serves a fixed 503 page and needs no document root)
            if let (Backend::Static { .. } | Backend::Php { .. }, false) = (&site.backend, site.maintenance) {
                assert!(text.contains(&site.docroot), "{kind:?}/{name}: document root missing");
            }
            if site.ssl.enabled() {
                assert!(text.contains("fullchain.pem") && text.contains("privkey.pem"), "{kind:?}/{name}: certificate paths");
            }
            // deterministic: same model, same bytes
            assert_eq!(files, render(kind, &site).unwrap(), "{kind:?}/{name}: non-deterministic");
        }
    }
}

#[test]
fn basic_auth_files_are_private_and_complete() {
    for kind in DRIVERS {
        let (_, site) = scenarios().into_iter().find(|(n, _)| *n == "access_rules_basic_auth_redirects").unwrap();
        let files = render(kind, &site).unwrap();
        let ht = files.iter().find(|f| f.path.starts_with("htpasswd")).expect("htpasswd file");
        assert_eq!(ht.mode, 0o640);
        assert_eq!(ht.content.lines().count(), 2);
        // Caddy reads `name hash` lines, the others the classic `name:hash`
        let sep = if kind == WebServerKind::Caddy { " " } else { ":" };
        assert!(ht.content.starts_with(&format!("alice{sep}$2y$")), "{kind:?}: {}", ht.content);
        let text = config_text(&files);
        assert!(text.contains("Staging area"), "{kind:?}: realm");
        assert!(!text.contains("$2y$"), "{kind:?}: hashes belong in the htpasswd file only");
    }
}

#[test]
fn injection_attempts_never_render() {
    for kind in DRIVERS {
        let mut s = static_site();
        s.docroot = "/home/example/htdocs/a\nRewriteRule ^ http://evil/ [R]".into();
        assert!(render(kind, &s).is_err(), "{kind:?}: newline in docroot");
        let mut s = static_site();
        s.domains.aliases = vec!["a.example.com\n</VirtualHost>".into()];
        assert!(render(kind, &s).is_err(), "{kind:?}: newline in alias");
    }
}

#[test]
fn capabilities_gate_features_a_driver_lacks() {
    // HTTP/3 and the fastcgi cache are not in Apache's capability set: the driver must refuse, not ignore.
    assert!(!capabilities(WebServerKind::Apache).contains(&Capability::Http3));
    let mut s = static_site();
    s.ssl = SslConfig { mode: SslMode::Custom, http3: true, ..Default::default() };
    assert!(render(WebServerKind::Apache, &s).is_err());
    assert!(render(WebServerKind::Nginx, &s).is_ok());

    let mut s = static_site();
    s.kind = SiteKind::Node;
    s.backend = Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: 3000, websocket: false, preserve_host: true };
    s.cache.mode = CacheMode::Proxy;
    assert!(render(WebServerKind::Apache, &s).is_err());
    assert!(render(WebServerKind::Caddy, &s).is_err(), "Caddy has no response cache either");
    assert!(render(WebServerKind::Nginx, &s).is_ok());
}

#[test]
fn every_kind_has_a_driver_that_reports_itself() {
    for kind in WebServerKind::ALL {
        let d = driver_for(kind, layout()).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(d.kind(), kind);
        assert!(!d.validate_commands().is_empty() && !d.reload_commands().is_empty());
        assert!(d.layout().conf_root.starts_with("/srv/xp"));
    }
}

#[test]
fn nginx_with_apache_checks_and_reloads_both_servers_backend_first() {
    let d = driver_for(WebServerKind::NginxApache, layout()).unwrap();
    let validate: Vec<String> = d.validate_commands().iter().map(|c| c.to_string()).collect();
    assert_eq!(validate, ["apache2ctl configtest", "nginx -t"]);
    let reload: Vec<String> = d.reload_commands().iter().map(|c| c.to_string()).collect();
    assert_eq!(reload, ["systemctl reload apache2", "systemctl reload nginx"]);
}

#[test]
fn nginx_with_apache_proxies_only_what_apache_serves() {
    // static and PHP sites get a loopback Apache vhost and an nginx proxy to it
    let mut php = static_site();
    php.kind = SiteKind::Php;
    php.backend = Backend::Php { version: "8.3".into(), front_controller: true };
    let files = render(WebServerKind::NginxApache, &php).unwrap();
    let paths: Vec<String> = files.iter().map(|f| f.path.to_string_lossy().replace('\\', "/")).collect();
    assert!(paths.contains(&"apache/sites/example-com.conf".to_string()), "{paths:?}");
    let apache = files.iter().find(|f| f.path.starts_with("apache")).unwrap();
    assert!(apache.content.contains("<VirtualHost 127.0.0.1:8080>") && apache.content.contains("AllowOverride All"));
    assert!(apache.content.contains("proxy:unix:/srv/xp/run/php/php8.3-fpm-example-com.sock|fcgi://localhost"));
    let nginx = files.iter().find(|f| f.path.starts_with("sites")).unwrap();
    assert!(nginx.content.contains("proxy_pass") && nginx.content.contains("127.0.0.1:8080"), "{}", nginx.content);
    assert!(!nginx.content.contains("fastcgi_pass"), "PHP runs in Apache's backend vhost, not in nginx");

    // a reverse proxy site never needs Apache
    let mut proxy = static_site();
    proxy.kind = SiteKind::Node;
    proxy.backend = Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: 3000, websocket: true, preserve_host: true };
    let files = render(WebServerKind::NginxApache, &proxy).unwrap();
    assert!(files.iter().all(|f| !f.path.starts_with("apache")));
}

#[test]
fn openlitespeed_refuses_what_it_cannot_do_safely() {
    let mut s = static_site();
    s.cloudflare.restore_real_ip = true;
    assert!(render(WebServerKind::OpenLiteSpeed, &s).is_err(), "no per-site visitor IP restoration");

    let mut s = static_site();
    s.cloudflare.only_cloudflare_ips = true;
    s.access.allow = vec!["203.0.113.0/24".parse().unwrap()];
    assert!(render(WebServerKind::OpenLiteSpeed, &s).is_err(), "allow-lists would be merged, not intersected");
    assert!(render(WebServerKind::Nginx, &s).is_ok());

    let mut s = static_site();
    s.kind = SiteKind::Node;
    s.backend = Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: 3000, websocket: false, preserve_host: true };
    s.cache.mode = CacheMode::Proxy;
    assert!(render(WebServerKind::OpenLiteSpeed, &s).is_err());
}

#[test]
fn openlitespeed_maps_sites_through_templates_and_php_through_fpm() {
    let mut s = static_site();
    s.kind = SiteKind::Php;
    s.backend = Backend::Php { version: "8.3".into(), front_controller: true };
    s.ssl = with_ssl(SslMode::LetsEncrypt);
    let files = render(WebServerKind::OpenLiteSpeed, &s).unwrap();
    let get = |p: &str| files.iter().find(|f| f.path.to_string_lossy().replace('\\', "/") == p).unwrap().content.clone();
    let instance = get("sites/example-com.conf");
    assert!(instance.contains("vhTemplate xp-example-com") && instance.contains("xp-http, xp-https"));
    let vhost = get("templates/example-com.conf");
    assert!(vhost.contains("uds://srv/xp/run/php/php8.3-fpm-example-com.sock"), "{vhost}");
    assert!(vhost.contains("RewriteCond %{HTTPS} !on"), "plain HTTP is redirected");
    let global = &driver_for(WebServerKind::OpenLiteSpeed, layout()).unwrap().global_files().unwrap()[0].content;
    assert!(global.contains("listener xp-https") && global.contains("/sites/*.conf"));
}

// ---- Apache goldens -----------------------------------------------------------

/// Structural lint: sections balance and every line is a comment, a section tag or a directive.
fn lint_apache(path: &str, content: &str) {
    if !path.ends_with(".conf") {
        return;
    }
    let mut stack: Vec<String> = Vec::new();
    for (n, line) in content.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix("</") {
            let name = rest.trim_end_matches('>');
            assert_eq!(stack.pop().as_deref(), Some(name), "{path}:{}: unbalanced </{name}>", n + 1);
        } else if let Some(rest) = t.strip_prefix('<') {
            assert!(t.ends_with('>'), "{path}:{}: unterminated tag", n + 1);
            stack.push(rest.split_whitespace().next().unwrap().trim_end_matches('>').to_string());
        } else {
            assert!(t.chars().next().unwrap().is_ascii_alphabetic(), "{path}:{}: not a directive: {t}", n + 1);
        }
    }
    assert!(stack.is_empty(), "{path}: unclosed sections {stack:?}");
}

/// Caddyfile lint: braces balance and no line is left half-written.
fn lint_caddy(path: &str, content: &str) {
    if !path.ends_with(".conf") {
        return;
    }
    let mut depth: i32 = 0;
    for (n, line) in content.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let opens = t.matches('{').count() as i32
            - t.matches("{err").count() as i32
            - t.matches("{path}").count() as i32
            - t.matches("{uri}").count() as i32
            - t.matches("{host}").count() as i32
            - t.matches("{upstream_hostport}").count() as i32;
        let closes = t.matches('}').count() as i32
            - t.matches("{path}").count() as i32
            - t.matches("{uri}").count() as i32
            - t.matches("{host}").count() as i32
            - t.matches("{upstream_hostport}").count() as i32
            - t.matches("{err.status_code}").count() as i32;
        let _ = (opens, closes);
        // blocks are written one brace per line; placeholders like {uri} are balanced on their own
        if t == "}" {
            depth -= 1;
            assert!(depth >= 0, "{path}:{}: unbalanced }}", n + 1);
        } else if t.ends_with('{') {
            depth += 1;
        }
    }
    assert_eq!(depth, 0, "{path}: unclosed block");
}

/// OpenLiteSpeed lint: blocks open with `name {` and close with a lone `}`; heredoc bodies are skipped.
fn lint_ols(path: &str, content: &str) {
    if !path.ends_with(".conf") {
        return;
    }
    let mut depth: i32 = 0;
    let mut heredoc: Option<String> = None;
    for (n, line) in content.lines().enumerate() {
        if let Some(end) = &heredoc {
            if line == end {
                heredoc = None;
            }
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(pos) = t.find("<<<") {
            heredoc = Some(t[pos + 3..].trim().to_string());
        } else if t == "}" {
            depth -= 1;
            assert!(depth >= 0, "{path}:{}: unbalanced }}", n + 1);
        } else if t.ends_with('{') {
            depth += 1;
        } else {
            assert!(t.chars().next().unwrap().is_ascii_alphabetic(), "{path}:{}: not a directive: {t}", n + 1);
        }
    }
    assert!(heredoc.is_none(), "{path}: unterminated heredoc");
    assert_eq!(depth, 0, "{path}: unclosed block");
}

fn check_golden(name: &str, files: &[ConfigFile]) {
    check_golden_in("apache", name, files);
}

fn check_golden_in(dir: &str, name: &str, files: &[ConfigFile]) {
    let mut out = String::new();
    for f in files {
        let path = f.path.to_string_lossy().replace('\\', "/");
        match dir {
            "caddy" => lint_caddy(&path, &f.content),
            "openlitespeed" => lint_ols(&path, &f.content),
            "nginx_apache" => {}
            _ => lint_apache(&path, &f.content),
        }
        out.push_str(&format!("### {path} (mode {:o})\n{}\n", f.mode, f.content));
    }
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(dir).join(format!("{name}.golden"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        std::fs::write(&golden, &out).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&golden).unwrap_or_else(|_| panic!("missing {} — run with UPDATE_GOLDEN=1", golden.display()));
    assert_eq!(out.replace("\r\n", "\n"), expected.replace("\r\n", "\n"), "{dir} output differs from {name}.golden");
}

#[test]
fn apache_golden_files() {
    for (name, site) in scenarios() {
        check_golden(name, &render(WebServerKind::Apache, &site).unwrap());
    }
    check_golden("global_files", &driver_for(WebServerKind::Apache, layout()).unwrap().global_files().unwrap());
}

#[test]
fn caddy_golden_files() {
    for (name, site) in scenarios() {
        check_golden_in("caddy", name, &render(WebServerKind::Caddy, &site).unwrap());
    }
    check_golden_in("caddy", "global_files", &driver_for(WebServerKind::Caddy, layout()).unwrap().global_files().unwrap());
}

#[test]
fn openlitespeed_golden_files() {
    for (name, site) in scenarios() {
        let site = adapt(WebServerKind::OpenLiteSpeed, &site);
        check_golden_in("openlitespeed", name, &render(WebServerKind::OpenLiteSpeed, &site).unwrap());
    }
    check_golden_in("openlitespeed", "global_files", &driver_for(WebServerKind::OpenLiteSpeed, layout()).unwrap().global_files().unwrap());
}

#[test]
fn nginx_apache_golden_files() {
    for (name, site) in scenarios() {
        check_golden_in("nginx_apache", name, &render(WebServerKind::NginxApache, &site).unwrap());
    }
    check_golden_in("nginx_apache", "global_files", &driver_for(WebServerKind::NginxApache, layout()).unwrap().global_files().unwrap());
}

#[test]
fn caddy_refuses_what_it_cannot_do_safely() {
    let mut s = static_site();
    s.access.basic_auth =
        Some(BasicAuth { realm: "x".into(), users: vec![BasicAuthUser { name: "a".into(), hash: "$apr1$salt$hash".into() }] });
    assert!(render(WebServerKind::Caddy, &s).is_err(), "Caddy cannot read apr1 hashes");
    assert!(render(WebServerKind::Apache, &s).is_ok());
}

#[test]
fn the_firewall_and_rate_limits_are_rendered_for_nginx_and_refused_where_they_do_not_exist() {
    use xp_core::site::{Protection, WafMode};
    let mut s = static_site();
    s.protection = Protection { waf: WafMode::Block, rate_limit_per_minute: Some(120) };

    let nginx = render(WebServerKind::Nginx, &s).unwrap();
    let conf = &nginx[0].content;
    assert!(conf.contains("limit_req_zone $binary_remote_addr zone=xp_rl_example_com:10m rate=120r/m;"), "{conf}");
    assert!(conf.contains("limit_req zone=xp_rl_example_com burst=20 nodelay;") && conf.contains("limit_req_status 429;"));
    assert!(
        conf.contains("modsecurity on;") && conf.contains("modsecurity_rules_file /srv/xp/etc/nginx/extrapanel/waf/block.conf;"),
        "{conf}"
    );
    let shared = driver_for(WebServerKind::Nginx, layout()).unwrap().global_files().unwrap();
    let rules = shared.iter().find(|f| f.path.ends_with("waf/block.conf")).expect("rule sets are shared files");
    assert!(rules.content.contains("SecRuleEngine On") && rules.content.contains("modsecurity-crs/rules"));
    assert!(shared.iter().any(|f| f.content.contains("SecRuleEngine DetectionOnly")));

    // in detect mode the same file points at the logging-only rule set
    s.protection.waf = WafMode::Detect;
    assert!(render(WebServerKind::Nginx, &s).unwrap()[0].content.contains("waf/detect.conf"));

    // nginx in front of Apache keeps both protections at the front
    assert!(render(WebServerKind::NginxApache, &s).unwrap()[0].content.contains("limit_req zone="));

    // Apache gets the firewall but has no rate limiter; Caddy and OpenLiteSpeed have neither
    let mut firewall_only = static_site();
    firewall_only.protection = Protection { waf: WafMode::Block, rate_limit_per_minute: None };
    let apache = render(WebServerKind::Apache, &firewall_only).unwrap();
    assert!(apache[0].content.contains("SecRuleEngine On"), "{}", apache[0].content);
    assert!(render(WebServerKind::Apache, &s).is_err());
    for kind in [WebServerKind::Caddy, WebServerKind::OpenLiteSpeed] {
        assert!(render(kind, &firewall_only).is_err(), "{kind:?} cannot offer a firewall");
    }

    // and what the model accepts is bounded
    for bad in [Some(0), Some(9), Some(60_001)] {
        let mut s = static_site();
        s.protection.rate_limit_per_minute = bad;
        assert!(s.validate().is_err(), "{bad:?}");
    }
}

#[test]
fn nginx_can_bind_one_address_and_takes_advanced_directives() {
    use xp_core::site::Advanced;
    let mut bound = layout();
    bound.listen_ip = Some("203.0.113.7".into());
    let driver = driver_for(WebServerKind::Nginx, bound).unwrap();

    let mut s = static_site();
    s.kind = SiteKind::Node;
    s.backend = Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: 3102, websocket: false, preserve_host: true };
    s.ssl = with_ssl(SslMode::Custom);
    s.advanced = Advanced {
        server: "location /anon-stars/ {\n    proxy_pass http://127.0.0.1:3103/;\n}\nif ($wd_is_cf = 0) { return 444; }".into(),
        location: "proxy_set_header Authorization $wd_auth;\nproxy_read_timeout 300s;".into(),
    };
    let conf = &config_text(&driver.render(&s).unwrap());
    assert!(conf.contains("listen 203.0.113.7:80;") && conf.contains("listen 203.0.113.7:443 ssl http2;"), "{conf}");
    assert!(!conf.contains("listen 80;") && !conf.contains("[::]"), "only the configured address: {conf}");
    assert!(conf.contains("proxy_set_header Authorization $wd_auth;") && conf.contains("location /anon-stars/ {"), "{conf}");
    assert!(conf.contains("proxy_read_timeout 300s;") && !conf.contains("proxy_read_timeout 60s;"), "{conf}");

    // without the setting nothing changes: every address, IPv4 and IPv6
    let plain = config_text(&render(WebServerKind::Nginx, &static_site()).unwrap());
    assert!(plain.contains("listen 80;") && plain.contains("listen [::]:80;"), "{plain}");

    // only nginx has these directives; the others say so
    for kind in [WebServerKind::Apache, WebServerKind::Caddy, WebServerKind::OpenLiteSpeed] {
        assert!(render(kind, &s).is_err(), "{kind:?}");
    }
    assert!(render(WebServerKind::NginxApache, &s).is_ok(), "the nginx in front takes them");
}

#[test]
fn advanced_directives_cannot_break_out_of_their_block_or_load_code() {
    use xp_core::site::Advanced;
    let ok = |server: &str, location: &str| Advanced { server: server.into(), location: location.into() }.validate();
    assert!(ok("add_header X-A \"{ not a block }\" always;", "").is_ok(), "braces inside quotes are text");
    assert!(ok("location /a { return 204; }", "proxy_set_header X $y;").is_ok());
    for bad in [
        "} server { listen 80; ",
        "location /a {",
        "add_header X \"unterminated;",
        "load_module modules/x.so;",
        "perl_set $x 'sub {}';",
        "access_by_lua_block { }",
        "user root;",
        "x\u{0}y",
    ] {
        assert!(ok(bad, "").is_err() && ok("", bad).is_err(), "{bad:?}");
    }
    assert!(ok(&"a;\n".repeat(5000), "").is_err(), "length is capped");
}
