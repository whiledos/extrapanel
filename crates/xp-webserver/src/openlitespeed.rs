//! OpenLiteSpeed driver.
//!
//! The panel's tree is `<lsws>/conf/extrapanel`:
//!
//! ```text
//! main.conf                 included once from httpd_config.conf: the two shared listeners + the site list
//! sites/<slug>.conf         a virtual host template instance that maps the site's domains to the listeners
//! templates/<slug>.conf     the virtual host configuration itself
//! htpasswd/<slug>           basic-auth users
//! ```
//!
//! Sites are declared as `vhTemplate` members: OpenLiteSpeed then maps their domains to the shared
//! listeners by itself, so no site ever edits the listener blocks of `httpd_config.conf`. PHP runs in
//! the site's own PHP-FPM pool through a FastCGI external application on its unix socket.
//!
//! Not supported (rejected, not ignored): response caching, per-site visitor-IP restoration behind
//! Cloudflare, and combining an IP allow-list with "Cloudflare only" (OpenLiteSpeed merges allow
//! lists, nginx intersects them). The per-request body limit is the server-wide one.
//!
//! The directive spelling follows the OpenLiteSpeed documentation; it has not been run against a
//! live server yet (see docs/architecture.md).

use std::collections::BTreeSet;
use std::path::PathBuf;

use xp_core::site::{Backend, CacheMode, RedirectMatch, Scheme, Site, TlsProfile, WwwMode};
use xp_core::webserver::WebServerKind;
use xp_core::{Error, Result};

use crate::driver::{Command, ConfigFile, Layout, WebServerDriver};
use crate::nginx::{fwd, tidy};

const CLOUDFLARE_IPS: &str = include_str!("../../../templates/webserver/cloudflare-ips.txt");
const BAD_BOTS: &str = "AhrefsBot|SemrushBot|MJ12bot|DotBot|BLEXBot|DataForSeoBot|PetalBot|Bytespider|zgrab|masscan|sqlmap|nikto";

pub struct OpenLiteSpeedDriver {
    layout: Layout,
}

impl OpenLiteSpeedDriver {
    /// `layout` is the shared layout (its `conf_root` points at nginx's tree); this driver's tree is
    /// `<root>/usr/local/lsws/conf/extrapanel`.
    pub fn new(mut layout: Layout) -> Self {
        let root = layout
            .conf_root
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        layout.conf_root = root.join("usr/local/lsws/conf/extrapanel");
        Self { layout }
    }

    fn ranges() -> Vec<String> {
        CLOUDFLARE_IPS.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
    }

    fn default_cert_dir(&self) -> PathBuf {
        self.layout.ssl_root.join("default")
    }

    fn root(&self) -> String {
        fwd(&self.layout.conf_root)
    }
}

/// A `key  value` line, aligned the way OpenLiteSpeed's own files are.
fn kv(out: &mut String, depth: usize, key: &str, value: impl AsRef<str>) {
    out.push_str(&format!("{}{:<24}{}\n", "  ".repeat(depth), key, value.as_ref()));
}

fn open(out: &mut String, depth: usize, head: &str) {
    out.push_str(&format!("{}{head} {{\n", "  ".repeat(depth)));
}

fn close(out: &mut String, depth: usize) {
    out.push_str(&format!("{}}}\n", "  ".repeat(depth)));
}

fn escape_regex(path: &str) -> String {
    path.chars().fold(String::new(), |mut out, c| {
        if matches!(c, '.' | '+') {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

/// `{uri}` in a redirect target: the captured request path.
fn target(to: &str) -> String {
    to.replace("{uri}", "$1")
}

impl OpenLiteSpeedDriver {
    fn rewrite_rules(&self, site: &Site) -> Vec<String> {
        let mut r: Vec<String> = Vec::new();
        let acme = "RewriteCond %{REQUEST_URI} !^/\\.well-known/acme-challenge/";
        if site.maintenance {
            r.push(acme.into());
            r.push("RewriteRule ^ - [R=503,L]".into());
            return r;
        }
        if site.ssl.enabled() && site.ssl.redirect_http {
            r.push("RewriteCond %{HTTPS} !on".into());
            r.push(acme.into());
            r.push("RewriteRule ^ https://%{HTTP_HOST}%{REQUEST_URI} [R=301,L]".into());
        }
        let scheme = if site.ssl.enabled() { "https" } else { "http" };
        let apex = site.domains.primary.strip_prefix("www.").unwrap_or(&site.domains.primary).to_string();
        let www = match site.domains.www {
            WwwMode::ToApex => Some((format!("www.{apex}"), apex.clone())),
            WwwMode::ToWww => Some((apex.clone(), format!("www.{apex}"))),
            _ => None,
        };
        if let Some((from, to)) = www {
            r.push(format!("RewriteCond %{{HTTP_HOST}} ^{}$ [NC]", from.replace('.', "\\.")));
            r.push(format!("RewriteRule ^ {scheme}://{to}%{{REQUEST_URI}} [R=301,L]"));
        }
        if site.access.block_bots {
            r.push(format!("RewriteCond %{{HTTP_USER_AGENT}} ({BAD_BOTS}) [NC]"));
            r.push("RewriteRule ^ - [F,L]".into());
        }
        for red in &site.redirects {
            let from = escape_regex(&red.from);
            let pattern = if red.r#match == RedirectMatch::Prefix { format!("^({from}.*)$") } else { format!("^({from})$") };
            r.push(format!("RewriteRule {pattern} {} [R={},L]", target(&red.to), red.code));
        }
        match &site.backend {
            Backend::Redirect { to, code } => r.push(format!("RewriteRule ^(.*)$ {} [R={code},L]", target(to))),
            Backend::Static { spa_fallback: true, .. } => {
                r.push("RewriteCond %{REQUEST_FILENAME} !-f".into());
                r.push("RewriteCond %{REQUEST_FILENAME} !-d".into());
                r.push("RewriteRule ^ /index.html [L]".into());
            }
            Backend::Php { front_controller: true, .. } => {
                r.push("RewriteCond %{REQUEST_FILENAME} !-f".into());
                r.push("RewriteCond %{REQUEST_FILENAME} !-d".into());
                r.push("RewriteRule ^ /index.php [L]".into());
            }
            _ => {}
        }
        r
    }

    /// The virtual host body (the file a `vhTemplate` points at).
    fn vhost(&self, site: &Site) -> Result<String> {
        let l = &self.layout;
        let slug = &site.slug;
        let mut o = format!("# Managed by ExtraPanel (site {}). Do not edit: changes are overwritten.\n", site.id);

        kv(&mut o, 0, "docRoot", &site.docroot);
        kv(&mut o, 0, "enableGzip", "1");
        kv(&mut o, 0, "enableBr", "1");
        o.push('\n');

        let log = fwd(&l.site_log_dir(slug));
        open(&mut o, 0, &format!("errorlog {log}/error.log"));
        kv(&mut o, 1, "useServer", "0");
        kv(&mut o, 1, "logLevel", "WARN");
        kv(&mut o, 1, "rollingSize", "10M");
        close(&mut o, 0);
        open(&mut o, 0, &format!("accesslog {log}/access.log"));
        kv(&mut o, 1, "useServer", "0");
        kv(&mut o, 1, "logFormat", "\"%h %l %u %t \\\"%r\\\" %>s %b \\\"%{Referer}i\\\" \\\"%{User-Agent}i\\\"\"");
        kv(&mut o, 1, "keepDays", "30");
        kv(&mut o, 1, "compressArchive", "1");
        close(&mut o, 0);
        o.push('\n');

        open(&mut o, 0, "index");
        kv(&mut o, 1, "useServer", "0");
        kv(&mut o, 1, "indexFiles", "index.php, index.html");
        kv(&mut o, 1, "autoIndex", if matches!(site.backend, Backend::Static { autoindex: true, .. }) { "1" } else { "0" });
        close(&mut o, 0);
        for p in &site.error_pages {
            open(&mut o, 0, &format!("errorpage {}", p.code));
            kv(&mut o, 1, "url", &p.page);
            close(&mut o, 0);
        }

        // access rules
        if site.cloudflare.only_cloudflare_ips {
            if !site.access.allow.is_empty() {
                return Err(Error::invalid("OpenLiteSpeed cannot combine an IP allow-list with 'Cloudflare only'; remove one of them"));
            }
            open(&mut o, 0, "accessControl");
            kv(&mut o, 1, "allow", Self::ranges().join(", "));
            close(&mut o, 0);
        } else if !site.access.allow.is_empty() || !site.access.deny.is_empty() {
            open(&mut o, 0, "accessControl");
            if !site.access.allow.is_empty() {
                kv(&mut o, 1, "allow", site.access.allow.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", "));
            }
            if !site.access.deny.is_empty() {
                kv(&mut o, 1, "deny", site.access.deny.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", "));
            }
            close(&mut o, 0);
        }
        if site.access.basic_auth.is_some() {
            open(&mut o, 0, &format!("realm xp-{slug}"));
            open(&mut o, 1, "userDB");
            kv(&mut o, 2, "location", fwd(&l.conf_root.join("htpasswd").join(slug)));
            kv(&mut o, 2, "maxCacheSize", "200");
            kv(&mut o, 2, "cacheTimeout", "60");
            close(&mut o, 1);
            close(&mut o, 0);
        }
        o.push('\n');

        // ACME challenges stay reachable whatever else is configured
        open(&mut o, 0, "context /.well-known/acme-challenge/");
        kv(&mut o, 1, "location", format!("{}/.well-known/acme-challenge/", fwd(&l.acme_root)));
        kv(&mut o, 1, "allowBrowse", "1");
        close(&mut o, 0);

        // PHP, proxy and the root context
        let hsts = site.ssl.hsts.as_ref().filter(|_| site.ssl.enabled()).map(|h| {
            let mut v = format!("max-age={}", h.max_age);
            if h.include_subdomains {
                v.push_str("; includeSubDomains");
            }
            if h.preload {
                v.push_str("; preload");
            }
            v
        });
        let root_ctx = |o: &mut String, head: &str, lines: &[(&str, String)]| {
            open(o, 0, head);
            for (k, v) in lines {
                kv(o, 1, k, v);
            }
            if site.access.basic_auth.is_some() {
                kv(o, 1, "realm", format!("xp-{slug}"));
                kv(o, 1, "authName", site.access.basic_auth.as_ref().map(|b| b.realm.as_str()).unwrap_or_default());
                kv(o, 1, "required", "valid-user");
            }
            if let Some(h) = &hsts {
                kv(o, 1, "extraHeaders", "<<<END_extraHeaders");
                o.push_str(&format!("Header always set Strict-Transport-Security \"{h}\"\nEND_extraHeaders\n"));
            }
            close(o, 0);
        };
        match &site.backend {
            Backend::Static { .. } | Backend::Php { .. } => {
                if let Backend::Php { version, .. } = &site.backend {
                    let socket = fwd(&l.php_run.join(format!("php{version}-fpm-{slug}.sock")));
                    open(&mut o, 0, &format!("extprocessor xp-php-{slug}"));
                    kv(&mut o, 1, "type", "fcgi");
                    kv(&mut o, 1, "address", format!("uds:/{socket}"));
                    kv(&mut o, 1, "maxConns", "20");
                    kv(&mut o, 1, "initTimeout", "60");
                    kv(&mut o, 1, "retryTimeout", "0");
                    kv(&mut o, 1, "respBuffer", "0");
                    kv(&mut o, 1, "autoStart", "0");
                    close(&mut o, 0);
                    open(&mut o, 0, "scripthandler");
                    kv(&mut o, 1, "add", format!("fcgi:xp-php-{slug} php"));
                    close(&mut o, 0);
                }
                root_ctx(&mut o, "context /", &[("location", "$DOC_ROOT/".into()), ("allowBrowse", "1".into())]);
            }
            Backend::Proxy { scheme, host, port, websocket, preserve_host } => {
                let hp = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
                let address = if *scheme == Scheme::Https { format!("https://{hp}") } else { hp.clone() };
                open(&mut o, 0, &format!("extprocessor xp-proxy-{slug}"));
                kv(&mut o, 1, "type", "proxy");
                kv(&mut o, 1, "address", address);
                kv(&mut o, 1, "maxConns", "100");
                kv(&mut o, 1, "pcKeepAliveTimeout", "60");
                kv(&mut o, 1, "initTimeout", "60");
                kv(&mut o, 1, "retryTimeout", "0");
                kv(&mut o, 1, "respBuffer", "0");
                close(&mut o, 0);
                if *websocket {
                    open(&mut o, 0, "websocket /");
                    kv(&mut o, 1, "uri", "/");
                    kv(&mut o, 1, "address", hp);
                    close(&mut o, 0);
                }
                let _ = preserve_host; // OpenLiteSpeed forwards the original Host header
                root_ctx(
                    &mut o,
                    "context /",
                    &[("type", "proxy".into()), ("handler", format!("xp-proxy-{slug}")), ("addDefaultCharset", "off".into())],
                );
            }
            Backend::Redirect { .. } => {}
        }
        o.push('\n');

        // static asset caching
        if site.cache.static_assets_days > 0 && matches!(site.backend, Backend::Static { .. } | Backend::Php { .. }) {
            open(&mut o, 0, "expires");
            kv(&mut o, 1, "enableExpires", "1");
            kv(
                &mut o,
                1,
                "expiresByType",
                format!(
                    "image/*=A{0}, text/css=A{0}, application/javascript=A{0}, font/*=A{0}",
                    u32::from(site.cache.static_assets_days) * 86_400
                ),
            );
            close(&mut o, 0);
        }

        // rewrite rules (also read from .htaccess files)
        open(&mut o, 0, "rewrite");
        kv(&mut o, 1, "enable", "1");
        kv(&mut o, 1, "autoLoadHtaccess", "1");
        let rules = self.rewrite_rules(site);
        if !rules.is_empty() {
            kv(&mut o, 1, "rules", "<<<END_rules");
            for rule in rules {
                o.push_str(&rule);
                o.push('\n');
            }
            o.push_str("END_rules\n");
        }
        close(&mut o, 0);

        if site.ssl.enabled() {
            let dir = l.site_ssl_dir(slug);
            o.push('\n');
            open(&mut o, 0, "vhssl");
            kv(&mut o, 1, "keyFile", fwd(&dir.join("privkey.pem")));
            kv(&mut o, 1, "certFile", fwd(&dir.join("fullchain.pem")));
            kv(&mut o, 1, "certChain", "1");
            // protocol bit flags: TLS 1.2 = 8, TLS 1.3 = 16
            kv(&mut o, 1, "sslProtocol", if site.ssl.profile == TlsProfile::Modern { "16" } else { "24" });
            kv(&mut o, 1, "enableECDHE", "1");
            kv(&mut o, 1, "renegProtection", "1");
            kv(&mut o, 1, "sslSessionCache", "1");
            kv(&mut o, 1, "sslSessionTickets", "0");
            kv(&mut o, 1, "enableSpdy", "15");
            kv(&mut o, 1, "enableQuic", if site.ssl.http3 { "1" } else { "0" });
            if site.ssl.ocsp_stapling {
                kv(&mut o, 1, "enableStapling", "1");
            }
            if site.cloudflare.authenticated_origin_pulls {
                kv(&mut o, 1, "clientVerify", "2");
                kv(&mut o, 1, "CACertFile", fwd(&l.cloudflare_pull_ca));
            }
            close(&mut o, 0);
        }
        Ok(o)
    }

    /// The `vhTemplate` instance that maps the site's domains to the shared listeners.
    fn instance(&self, site: &Site) -> String {
        let names = site.domains.server_names();
        let mut o = format!("# Managed by ExtraPanel (site {}). Do not edit.\n", site.id);
        open(&mut o, 0, &format!("vhTemplate xp-{}", site.slug));
        kv(&mut o, 1, "templateFile", format!("{}/templates/{}.conf", self.root(), site.slug));
        kv(&mut o, 1, "listeners", if site.ssl.enabled() { "xp-http, xp-https" } else { "xp-http" });
        open(&mut o, 1, &format!("member {}", site.slug));
        kv(&mut o, 2, "vhDomain", names.join(", "));
        kv(&mut o, 2, "vhRoot", &site.docroot);
        close(&mut o, 1);
        close(&mut o, 0);
        o
    }
}

impl WebServerDriver for OpenLiteSpeedDriver {
    fn kind(&self) -> WebServerKind {
        WebServerKind::OpenLiteSpeed
    }

    fn layout(&self) -> &Layout {
        &self.layout
    }

    fn global_files(&self) -> Result<Vec<ConfigFile>> {
        let root = self.root();
        let cert = self.default_cert_dir();
        let mut main = String::from("# Managed by ExtraPanel. Include this file once from httpd_config.conf.\n");
        open(&mut main, 0, "listener xp-http");
        kv(&mut main, 1, "address", "*:80");
        kv(&mut main, 1, "secure", "0");
        close(&mut main, 0);
        open(&mut main, 0, "listener xp-https");
        kv(&mut main, 1, "address", "*:443");
        kv(&mut main, 1, "secure", "1");
        kv(&mut main, 1, "keyFile", fwd(&cert.join("privkey.pem")));
        kv(&mut main, 1, "certFile", fwd(&cert.join("fullchain.pem")));
        kv(&mut main, 1, "enableQuic", "1");
        close(&mut main, 0);
        main.push_str(&format!("\ninclude {root}/sites/*.conf\n"));
        Ok(vec![ConfigFile { path: PathBuf::from("main.conf"), content: main, mode: 0o644 }])
    }

    fn render(&self, site: &Site) -> Result<Vec<ConfigFile>> {
        site.validate()?;
        if site.cache.mode != CacheMode::Off {
            return Err(Error::invalid("response caching is not available for OpenLiteSpeed sites"));
        }
        if !site.advanced.is_empty() {
            return Err(Error::invalid("advanced nginx directives only apply to nginx and nginx + Apache sites"));
        }
        if site.protection != Default::default() {
            return Err(Error::invalid("the firewall and request rate limits are not available for OpenLiteSpeed sites"));
        }
        if site.cloudflare.restore_real_ip {
            return Err(Error::invalid("OpenLiteSpeed cannot restore the visitor IP per site; turn that option off"));
        }
        let file = |p: String, content: String, mode| ConfigFile { path: PathBuf::from(p), content, mode };
        let mut files = vec![
            file(format!("sites/{}.conf", site.slug), tidy(&self.instance(site)), 0o644),
            file(format!("templates/{}.conf", site.slug), tidy(&self.vhost(site)?), 0o644),
        ];
        if let Some(ba) = &site.access.basic_auth {
            let users: String = ba.users.iter().map(|u| format!("{}:{}\n", u.name, u.hash)).collect();
            files.push(file(format!("htpasswd/{}", site.slug), users, 0o640));
        }
        Ok(files)
    }

    fn site_files(&self, slug: &str) -> Vec<PathBuf> {
        vec![
            PathBuf::from(format!("sites/{slug}.conf")),
            PathBuf::from(format!("templates/{slug}.conf")),
            PathBuf::from(format!("htpasswd/{slug}")),
        ]
    }

    fn required_files(&self, site: &Site) -> Vec<PathBuf> {
        let mut files = Vec::new();
        if site.ssl.enabled() {
            let dir = self.layout.site_ssl_dir(&site.slug);
            files.push(dir.join("fullchain.pem"));
            files.push(dir.join("privkey.pem"));
            // the shared HTTPS listener needs a certificate of its own to start (made by the installer)
            files.push(self.default_cert_dir().join("fullchain.pem"));
            files.push(self.default_cert_dir().join("privkey.pem"));
            if site.cloudflare.authenticated_origin_pulls {
                files.push(self.layout.cloudflare_pull_ca.clone());
            }
        }
        files
    }

    fn required_dirs(&self, site: &Site) -> Vec<PathBuf> {
        let dirs: BTreeSet<PathBuf> =
            [self.layout.site_log_dir(&site.slug), self.layout.acme_root.join(".well-known").join("acme-challenge")].into();
        dirs.into_iter().collect()
    }

    fn validate_command(&self) -> Command {
        Command::new("/usr/local/lsws/bin/openlitespeed", &["-t"])
    }

    fn reload_command(&self) -> Command {
        // OpenLiteSpeed restarts gracefully: running requests finish on the old workers
        Command::new("systemctl", &["restart", "lshttpd"])
    }
}
