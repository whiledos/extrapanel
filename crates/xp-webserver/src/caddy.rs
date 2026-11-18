//! Caddy (2.x, Debian/Ubuntu package layout) driver.
//!
//! Layout under `<etc>/caddy/extrapanel`:
//!
//! ```text
//! main.conf             imported once from /etc/caddy/Caddyfile: global options + the sites
//! sites/<slug>.conf     one file per site (an HTTP block, plus an HTTPS block when TLS is on)
//! htpasswd/<slug>       basic-auth users in Caddy syntax (`name hash`), imported into the site
//! ```
//!
//! Certificates are the panel's own (Let's Encrypt through certbot, uploads, self-signed), so Caddy's
//! automatic HTTPS is switched off globally and every HTTPS block names its certificate files.
//! Caddy has no response cache, so those settings are rejected instead of ignored.

use std::collections::BTreeSet;
use std::path::PathBuf;

use xp_core::site::{Backend, CacheMode, RedirectMatch, Scheme, Site, TlsProfile, WwwMode};
use xp_core::webserver::WebServerKind;
use xp_core::{Error, Result};

use crate::driver::{Command, ConfigFile, Layout, WebServerDriver};
use crate::nginx::{fwd, tidy};

const CLOUDFLARE_IPS: &str = include_str!("../../../templates/webserver/cloudflare-ips.txt");
const BAD_BOTS: &str = "(?i)(AhrefsBot|SemrushBot|MJ12bot|DotBot|BLEXBot|DataForSeoBot|PetalBot|Bytespider|zgrab|masscan|sqlmap|nikto)";

pub struct CaddyDriver {
    layout: Layout,
}

impl CaddyDriver {
    /// `layout` is the shared layout (its `conf_root` points at nginx's tree); Caddy's tree is `<etc>/caddy/extrapanel`.
    pub fn new(mut layout: Layout) -> Self {
        let etc = layout.conf_root.parent().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("/etc"));
        layout.conf_root = etc.join("caddy").join("extrapanel");
        Self { layout }
    }

    fn ranges() -> Vec<String> {
        CLOUDFLARE_IPS.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
    }
}

/// Indented lines of a Caddyfile block.
struct Block(Vec<String>);

impl Block {
    fn line(&mut self, depth: usize, text: impl AsRef<str>) {
        self.0.push(format!("{}{}", "    ".repeat(depth), text.as_ref()));
    }
}

impl CaddyDriver {
    /// The directives shared by the HTTP and HTTPS blocks of a site.
    fn body(&self, site: &Site, https: bool) -> Result<Vec<String>> {
        let l = &self.layout;
        let slug = &site.slug;
        let mut b = Block(Vec::new());

        b.line(0, "log {");
        b.line(1, format!("output file {}/access.log", fwd(&l.site_log_dir(slug))));
        b.line(0, "}");
        b.line(0, format!("request_body {{\n    max_size {}MB\n}}", site.max_body_mb));
        if https {
            if let Some(h) = &site.ssl.hsts {
                let mut v = format!("max-age={}", h.max_age);
                if h.include_subdomains {
                    v.push_str("; includeSubDomains");
                }
                if h.preload {
                    v.push_str("; preload");
                }
                b.line(0, format!("header Strict-Transport-Security \"{v}\""));
            }
        }

        // the ACME challenge must stay reachable in every mode
        b.line(0, "handle /.well-known/acme-challenge/* {");
        b.line(1, format!("root * {}", fwd(&l.acme_root)));
        b.line(1, "file_server");
        b.line(0, "}");

        if site.maintenance {
            b.line(0, "handle {");
            b.line(1, "header Retry-After 3600");
            b.line(1, "respond \"Service temporarily unavailable\" 503");
            b.line(0, "}");
            return Ok(b.0);
        }

        b.line(0, "handle {");
        let d = 1;
        if site.cloudflare.only_cloudflare_ips {
            b.line(d, format!("@xp_not_cloudflare not remote_ip {}", Self::ranges().join(" ")));
            b.line(d, "respond @xp_not_cloudflare 403");
        }
        if site.access.block_bots {
            b.line(d, format!("@xp_bad_bot header_regexp User-Agent {BAD_BOTS}"));
            b.line(d, "respond @xp_bad_bot 403");
        }
        if !site.access.allow.is_empty() {
            let allow: Vec<String> = site.access.allow.iter().map(|n| n.to_string()).collect();
            b.line(d, format!("@xp_not_allowed not remote_ip {}", allow.join(" ")));
            b.line(d, "respond @xp_not_allowed 403");
        }
        if !site.access.deny.is_empty() {
            let deny: Vec<String> = site.access.deny.iter().map(|n| n.to_string()).collect();
            b.line(d, format!("@xp_denied remote_ip {}", deny.join(" ")));
            b.line(d, "respond @xp_denied 403");
        }
        if let Some(ba) = &site.access.basic_auth {
            if ba.users.iter().any(|u| !u.hash.starts_with("$2")) {
                return Err(Error::invalid("Caddy basic auth needs bcrypt password hashes"));
            }
            b.line(d, format!("basic_auth \"{}\" {{", ba.realm));
            b.line(d + 1, format!("import {}", fwd(&l.conf_root.join("htpasswd").join(slug))));
            b.line(d, "}");
        }
        for (i, r) in site.redirects.iter().enumerate() {
            let matcher = if r.r#match == RedirectMatch::Prefix { format!("{}*", r.from) } else { r.from.clone() };
            b.line(d, format!("@xp_redirect{i} path {matcher}"));
            b.line(d, format!("redir @xp_redirect{i} {} {}", r.to, r.code));
        }
        if site.cache.static_assets_days > 0 && matches!(site.backend, Backend::Static { .. } | Backend::Php { .. }) {
            b.line(d, "@xp_assets path *.css *.js *.mjs *.png *.jpg *.jpeg *.gif *.webp *.avif *.svg *.ico *.woff *.woff2");
            b.line(d, format!("header @xp_assets Cache-Control \"public, max-age={}\"", u32::from(site.cache.static_assets_days) * 86_400));
        }

        match &site.backend {
            Backend::Static { spa_fallback, autoindex } => {
                b.line(d, format!("root * {}", site.docroot));
                b.line(d, "encode zstd gzip");
                if *spa_fallback {
                    b.line(d, "try_files {path} /index.html");
                }
                b.line(d, if *autoindex { "file_server browse" } else { "file_server" });
            }
            Backend::Php { version, front_controller } => {
                let socket = fwd(&l.php_run.join(format!("php{version}-fpm-{slug}.sock")));
                b.line(d, format!("root * {}", site.docroot));
                b.line(d, "encode zstd gzip");
                b.line(d, format!("php_fastcgi unix/{socket} {{"));
                b.line(
                    d + 1,
                    if *front_controller { "try_files {path} {path}/index.php /index.php" } else { "try_files {path} {path}/index.php" },
                );
                b.line(d, "}");
                b.line(d, "file_server");
            }
            Backend::Proxy { scheme, host, port, preserve_host, .. } => {
                let hp = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
                let target = if *scheme == Scheme::Https { format!("https://{hp}") } else { hp };
                b.line(d, format!("reverse_proxy {target} {{"));
                if !*preserve_host {
                    b.line(d + 1, "header_up Host {upstream_hostport}");
                }
                b.line(d, "}");
            }
            Backend::Redirect { to, code } => b.line(d, format!("redir {to} {code}")),
        }
        b.line(0, "}");

        if !site.error_pages.is_empty() && matches!(site.backend, Backend::Static { .. } | Backend::Php { .. }) {
            b.line(0, "handle_errors {");
            for p in &site.error_pages {
                b.line(1, format!("@xp_error{} expression {{err.status_code}} == {}", p.code, p.code));
                b.line(1, format!("handle @xp_error{} {{", p.code));
                b.line(2, format!("root * {}", site.docroot));
                b.line(2, format!("rewrite * {}", p.page));
                b.line(2, "file_server");
                b.line(1, "}");
            }
            b.line(0, "}");
        }
        Ok(b.0)
    }

    fn tls(&self, site: &Site) -> Vec<String> {
        let dir = self.layout.site_ssl_dir(&site.slug);
        let mut out = vec![format!("tls {} {} {{", fwd(&dir.join("fullchain.pem")), fwd(&dir.join("privkey.pem")))];
        if site.ssl.profile == TlsProfile::Modern {
            out.push("    protocols tls1.3".into());
        }
        if site.cloudflare.authenticated_origin_pulls {
            out.push("    client_auth {".into());
            out.push("        mode require_and_verify".into());
            out.push(format!("        trusted_ca_cert_file {}", fwd(&self.layout.cloudflare_pull_ca)));
            out.push("    }".into());
        }
        out.push("}".into());
        out
    }
}

fn block(address: &str, lines: &[String]) -> String {
    let mut out = format!("{address} {{\n");
    for line in lines {
        for sub in line.lines() {
            out.push_str(&format!("    {sub}\n"));
        }
    }
    out.push_str("}\n");
    out
}

impl WebServerDriver for CaddyDriver {
    fn kind(&self) -> WebServerKind {
        WebServerKind::Caddy
    }

    fn layout(&self) -> &Layout {
        &self.layout
    }

    fn global_files(&self) -> Result<Vec<ConfigFile>> {
        let root = fwd(&self.layout.conf_root);
        let ranges = Self::ranges().join(" ");
        let main = format!(
            "# Managed by ExtraPanel. Import this file from /etc/caddy/Caddyfile.\n\
             {{\n    auto_https off\n    servers {{\n        trusted_proxies static {ranges}\n        client_ip_headers Cf-Connecting-Ip X-Forwarded-For\n    }}\n}}\n\n\
             import {root}/sites/*.conf\n"
        );
        Ok(vec![ConfigFile { path: PathBuf::from("main.conf"), content: main, mode: 0o644 }])
    }

    fn render(&self, site: &Site) -> Result<Vec<ConfigFile>> {
        site.validate()?;
        if site.cache.mode != CacheMode::Off {
            return Err(Error::invalid("response caching is not available for Caddy sites"));
        }
        if !site.advanced.is_empty() {
            return Err(Error::invalid("advanced nginx directives only apply to nginx and nginx + Apache sites"));
        }
        if site.protection != Default::default() {
            return Err(Error::invalid("the firewall and request rate limits are not available for Caddy sites"));
        }
        let names = site.domains.server_names();
        let https = site.ssl.enabled();
        let scheme = if https { "https" } else { "http" };
        let list = |scheme: &str| names.iter().map(|n| format!("{scheme}://{n}")).collect::<Vec<_>>().join(", ");

        let mut conf = format!("# Managed by ExtraPanel (site {}). Do not edit: changes are overwritten.\n", site.id);

        // www handling: a separate block that only redirects
        let apex = site.domains.primary.strip_prefix("www.").unwrap_or(&site.domains.primary).to_string();
        let redirect = match site.domains.www {
            WwwMode::ToApex => Some((format!("www.{apex}"), apex.clone())),
            WwwMode::ToWww => Some((apex.clone(), format!("www.{apex}"))),
            _ => None,
        };

        let http_body = if https && site.ssl.redirect_http {
            vec![
                "handle /.well-known/acme-challenge/* {".to_string(),
                format!("    root * {}", fwd(&self.layout.acme_root)),
                "    file_server".to_string(),
                "}".to_string(),
                "handle {\n    redir https://{host}{uri} permanent\n}".to_string(),
            ]
        } else {
            self.body(site, false)?
        };
        conf.push_str(&block(&list("http"), &http_body));
        if https {
            conf.push('\n');
            let mut lines = self.tls(site);
            lines.extend(self.body(site, true)?);
            conf.push_str(&block(&list("https"), &lines));
        }
        if let Some((from, to)) = redirect {
            for s in if https { vec!["http", "https"] } else { vec!["http"] } {
                conf.push('\n');
                let mut lines = if s == "https" { self.tls(site) } else { Vec::new() };
                lines.push(format!("redir {scheme}://{to}{{uri}} permanent"));
                conf.push_str(&block(&format!("{s}://{from}"), &lines));
            }
        }

        let mut files = vec![ConfigFile { path: PathBuf::from(format!("sites/{}.conf", site.slug)), content: tidy(&conf), mode: 0o644 }];
        if let Some(ba) = &site.access.basic_auth {
            let users: String = ba.users.iter().map(|u| format!("{} {}\n", u.name, u.hash)).collect();
            files.push(ConfigFile { path: PathBuf::from(format!("htpasswd/{}", site.slug)), content: users, mode: 0o640 });
        }
        Ok(files)
    }

    fn site_files(&self, slug: &str) -> Vec<PathBuf> {
        vec![PathBuf::from(format!("sites/{slug}.conf")), PathBuf::from(format!("htpasswd/{slug}"))]
    }

    fn required_files(&self, site: &Site) -> Vec<PathBuf> {
        let mut files = Vec::new();
        if site.ssl.enabled() {
            let dir = self.layout.site_ssl_dir(&site.slug);
            files.push(dir.join("fullchain.pem"));
            files.push(dir.join("privkey.pem"));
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
        Command::new("caddy", &["validate", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile"])
    }

    fn reload_command(&self) -> Command {
        Command::new("systemctl", &["reload", "caddy"])
    }
}
