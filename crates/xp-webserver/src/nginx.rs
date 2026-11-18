//! nginx driver — the reference implementation the neutral site model is
//! tuned against.
//!
//! Layout under `Layout::conf_root` (`/etc/nginx/extrapanel`):
//!
//! ```text
//! main.conf                  include once from nginx.conf's http {} block
//! http.d/00-extrapanel.conf  maps/geo shared by all sites
//! snippets/cloudflare-realip.conf
//! sites/<slug>.conf          one file per site
//! htpasswd/<slug>            basic-auth users (only when used)
//! ```

use std::path::{Path, PathBuf};

use minijinja::Environment;
use minijinja::syntax::SyntaxConfig;
use minijinja::value::Serde;
use serde::Serialize;
use xp_core::site::{Backend, CacheMode, RedirectMatch, Scheme, Site, TlsProfile, WafMode, WwwMode};
use xp_core::webserver::WebServerKind;
use xp_core::{Error, Result};

use crate::driver::{Command, ConfigFile, Layout, WebServerDriver};

const CLOUDFLARE_IPS: &str = include_str!("../../../templates/webserver/cloudflare-ips.txt");

pub struct NginxDriver {
    layout: Layout,
    env: Environment<'static>,
}

impl NginxDriver {
    pub fn new(layout: Layout) -> Self {
        let mut env = Environment::new();
        env.set_syntax(SyntaxConfig::builder().trim_blocks(true).lstrip_blocks(true).build().expect("valid syntax config"));
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
        env.add_template("vhost.conf.j2", include_str!("../../../templates/webserver/nginx/vhost.conf.j2"))
            .expect("vhost template is valid");
        env.add_template("body.conf.j2", include_str!("../../../templates/webserver/nginx/body.conf.j2")).expect("body template is valid");
        Self { layout, env }
    }

    /// `listen` arguments for `port`: every address (IPv4 and IPv6), or the one configured address.
    fn listen(&self, port: u16, flags: &str) -> Vec<String> {
        match self.layout.listen_ip.as_deref() {
            Some(ip) if ip.contains(':') => vec![format!("[{ip}]:{port}{flags}")],
            Some(ip) => vec![format!("{ip}:{port}{flags}")],
            None => vec![format!("{port}{flags}"), format!("[::]:{port}{flags}")],
        }
    }

    fn snippets_dir(&self) -> String {
        fwd(&self.layout.conf_root.join("snippets"))
    }

    fn context(&self, site: &Site) -> SiteCtx {
        let l = &self.layout;
        let slug = &site.slug;
        let d = &site.domains;

        let apex = d.primary.strip_prefix("www.").unwrap_or(&d.primary).to_string();
        let www_redirect = match d.www {
            WwwMode::ToApex => Some(WwwRedirect { from: format!("www.{apex}"), to: apex.clone() }),
            WwwMode::ToWww => Some(WwwRedirect { from: apex.clone(), to: format!("www.{apex}") }),
            _ => None,
        };

        let ssl = site.ssl.enabled().then(|| SslCtx {
            cert: fwd(&l.site_ssl_dir(slug).join("fullchain.pem")),
            key: fwd(&l.site_ssl_dir(slug).join("privkey.pem")),
            modern: site.ssl.profile == TlsProfile::Modern,
            ocsp: site.ssl.ocsp_stapling,
            http3: site.ssl.http3,
            redirect_http: site.ssl.redirect_http,
            hsts: site.ssl.hsts.as_ref().map(|h| {
                let mut v = format!("max-age={}", h.max_age);
                if h.include_subdomains {
                    v.push_str("; includeSubDomains");
                }
                if h.preload {
                    v.push_str("; preload");
                }
                v
            }),
            aop_ca: site.cloudflare.authenticated_origin_pulls.then(|| fwd(&l.cloudflare_pull_ca)),
        });

        let cache = match site.cache.mode {
            CacheMode::Off => None,
            mode => Some(CacheCtx {
                kind: if mode == CacheMode::Fastcgi { "fastcgi" } else { "proxy" },
                zone: format!("xp_{}", slug.replace('-', "_")),
                path: fwd(&l.cache_root.join(slug)),
                ttl: site.cache.ttl_secs,
            }),
        };

        let backend = match &site.backend {
            Backend::Static { spa_fallback, autoindex } => {
                BackendCtx { kind: "static", spa: *spa_fallback, autoindex: *autoindex, ..Default::default() }
            }
            Backend::Php { version, front_controller } => BackendCtx {
                kind: "php",
                front_controller: *front_controller,
                socket: fwd(&l.php_run.join(format!("php{version}-fpm-{slug}.sock"))),
                ..Default::default()
            },
            Backend::Proxy { scheme, host, port, websocket, preserve_host } => {
                let host_port = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
                BackendCtx {
                    kind: "proxy",
                    upstream: format!("{}://{host_port}", if *scheme == Scheme::Https { "https" } else { "http" }),
                    host_header: if *preserve_host { "$host" } else { "$proxy_host" }.into(),
                    websocket: *websocket,
                    tls: *scheme == Scheme::Https,
                    ..Default::default()
                }
            }
            Backend::Redirect { to, code } => BackendCtx { kind: "redirect", code: *code, to: nginx_target(to), ..Default::default() },
        };

        SiteCtx {
            id: site.id.clone(),
            slug: slug.clone(),
            names: d.server_names().join(" "),
            docroot: site.docroot.clone(),
            log_dir: fwd(&l.site_log_dir(slug)),
            acme_root: fwd(&l.acme_root),
            snippets_dir: self.snippets_dir(),
            max_body: site.max_body_mb,
            ssl,
            www_redirect,
            cf_only: site.cloudflare.only_cloudflare_ips,
            cf_realip: site.cloudflare.restore_real_ip,
            block_bots: site.access.block_bots,
            deny: site.access.deny.iter().map(|n| n.to_string()).collect(),
            allow: site.access.allow.iter().map(|n| n.to_string()).collect(),
            basic_auth: site
                .access
                .basic_auth
                .as_ref()
                .map(|b| BasicAuthCtx { realm: b.realm.clone(), file: fwd(&l.conf_root.join("htpasswd").join(slug)) }),
            maintenance: site.maintenance,
            error_pages: site.error_pages.iter().map(|p| ErrorPageCtx { code: p.code, page: p.page.clone() }).collect(),
            redirects: site
                .redirects
                .iter()
                .map(|r| RedirectCtx {
                    from: r.from.clone(),
                    to: nginx_target(&r.to),
                    code: r.code,
                    prefix: r.r#match == RedirectMatch::Prefix,
                })
                .collect(),
            assets_days: site.cache.static_assets_days,
            cache,
            backend,
            listen_http: self.listen(80, ""),
            listen_https: self.listen(443, " ssl http2"),
            listen_quic: self.listen(443, " quic"),
            advanced_server: site.advanced.server.trim_end().to_string(),
            advanced_location: site.advanced.location.trim_end().to_string(),
            // an explicit timeout in the advanced directives replaces the default one
            default_timeout: !site.advanced.location.contains("proxy_read_timeout"),
            waf: match site.protection.waf {
                WafMode::Off => None,
                WafMode::Detect => Some(fwd(&l.conf_root.join("waf/detect.conf"))),
                WafMode::Block => Some(fwd(&l.conf_root.join("waf/block.conf"))),
            },
            rate: site.protection.rate_limit_per_minute.map(|rpm| RateCtx {
                zone: format!("xp_rl_{}", slug.replace('-', "_")),
                rpm,
                // a short burst is normal browsing; a sustained flood is not
                burst: (rpm / 6).clamp(5, 200),
            }),
        }
    }
}

impl WebServerDriver for NginxDriver {
    fn kind(&self) -> WebServerKind {
        WebServerKind::Nginx
    }

    fn layout(&self) -> &Layout {
        &self.layout
    }

    fn global_files(&self) -> Result<Vec<ConfigFile>> {
        let root = fwd(&self.layout.conf_root);
        let ranges: Vec<&str> = CLOUDFLARE_IPS.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();

        let main = format!(
            "# Managed by ExtraPanel. Include this file once from the http {{}} block of nginx.conf.\n\
             include {root}/http.d/*.conf;\n\
             include {root}/sites/*.conf;\n"
        );

        let mut http = String::from(
            "# Managed by ExtraPanel: http-level helpers shared by all sites.\n\
             map $http_upgrade $xp_connection_upgrade {\n    default upgrade;\n    ''      close;\n}\n\n\
             map $http_user_agent $xp_bad_bot {\n    default 0;\n    \
             ~*(?:AhrefsBot|SemrushBot|MJ12bot|DotBot|BLEXBot|DataForSeoBot|PetalBot|Bytespider|zgrab|masscan|sqlmap|nikto) 1;\n}\n\n\
             geo $realip_remote_addr $xp_from_cloudflare {\n    default 0;\n",
        );
        for r in &ranges {
            http.push_str(&format!("    {r} 1;\n"));
        }
        http.push_str("}\n");

        let mut realip = String::from("# Managed by ExtraPanel: restore the visitor IP behind Cloudflare.\n");
        for r in &ranges {
            realip.push_str(&format!("set_real_ip_from {r};\n"));
        }
        realip.push_str("real_ip_header CF-Connecting-IP;\nreal_ip_recursive on;\n");

        // ModSecurity rule sets, one per mode; sites point at the one they use. The files only matter
        // (and the module only needs to exist) for sites that turn the firewall on.
        let waf = |engine: &str| {
            format!(
                "# Managed by ExtraPanel: OWASP Core Rule Set in {engine} mode.\nInclude /etc/modsecurity/modsecurity.conf\nSecRuleEngine {engine}\nInclude /etc/modsecurity/crs/crs-setup.conf\nInclude /usr/share/modsecurity-crs/rules/*.conf\n"
            )
        };
        let file = |p: &str, content: String| ConfigFile { path: PathBuf::from(p), content, mode: 0o644 };
        Ok(vec![
            file("main.conf", main),
            file("http.d/00-extrapanel.conf", http),
            file("snippets/cloudflare-realip.conf", realip),
            file("waf/detect.conf", waf("DetectionOnly")),
            file("waf/block.conf", waf("On")),
        ])
    }

    fn render(&self, site: &Site) -> Result<Vec<ConfigFile>> {
        site.validate()?;
        let ctx = self.context(site);
        let conf = self
            .env
            .get_template("vhost.conf.j2")
            .and_then(|t| t.render(Serde(&ctx)))
            .map_err(|e| Error::Internal(format!("nginx template: {e}")))?;

        let mut files = vec![ConfigFile { path: PathBuf::from(format!("sites/{}.conf", site.slug)), content: tidy(&conf), mode: 0o644 }];
        if let Some(ba) = &site.access.basic_auth {
            let users: String = ba.users.iter().map(|u| format!("{}:{}\n", u.name, u.hash)).collect();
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
        }
        if site.ssl.enabled() && site.cloudflare.authenticated_origin_pulls {
            files.push(self.layout.cloudflare_pull_ca.clone());
        }
        files
    }

    fn required_dirs(&self, site: &Site) -> Vec<PathBuf> {
        let mut dirs = vec![self.layout.site_log_dir(&site.slug), self.layout.acme_root.clone()];
        if site.cache.mode != CacheMode::Off {
            dirs.push(self.layout.cache_root.join(&site.slug));
        }
        dirs
    }

    fn validate_command(&self) -> Command {
        Command::new("nginx", &["-t"])
    }

    fn reload_command(&self) -> Command {
        Command::new("systemctl", &["reload", "nginx"])
    }
}

/// Forward-slash path string (nginx config is POSIX even when developing on Windows).
pub(crate) fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// `{uri}` placeholder -> nginx's `$request_uri`.
fn nginx_target(to: &str) -> String {
    to.replace("{uri}", "$request_uri")
}

/// Collapse runs of blank lines and guarantee a single trailing newline.
pub(crate) fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            if !blank && !out.is_empty() {
                out.push('\n');
            }
            blank = true;
        } else {
            out.push_str(line);
            out.push('\n');
            blank = false;
        }
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

// ---- template context -----------------------------------------------------

#[derive(Serialize)]
struct SiteCtx {
    id: String,
    slug: String,
    names: String,
    docroot: String,
    log_dir: String,
    acme_root: String,
    snippets_dir: String,
    max_body: u32,
    ssl: Option<SslCtx>,
    www_redirect: Option<WwwRedirect>,
    cf_only: bool,
    cf_realip: bool,
    block_bots: bool,
    deny: Vec<String>,
    allow: Vec<String>,
    basic_auth: Option<BasicAuthCtx>,
    maintenance: bool,
    error_pages: Vec<ErrorPageCtx>,
    redirects: Vec<RedirectCtx>,
    assets_days: u16,
    cache: Option<CacheCtx>,
    backend: BackendCtx,
    /// The ModSecurity rules file for this site, when the firewall is on.
    waf: Option<String>,
    rate: Option<RateCtx>,
    listen_http: Vec<String>,
    listen_https: Vec<String>,
    listen_quic: Vec<String>,
    advanced_server: String,
    advanced_location: String,
    default_timeout: bool,
}

#[derive(Serialize)]
struct RateCtx {
    zone: String,
    rpm: u32,
    burst: u32,
}

#[derive(Serialize)]
struct SslCtx {
    cert: String,
    key: String,
    modern: bool,
    ocsp: bool,
    http3: bool,
    redirect_http: bool,
    hsts: Option<String>,
    aop_ca: Option<String>,
}

#[derive(Serialize)]
struct WwwRedirect {
    from: String,
    to: String,
}

#[derive(Serialize)]
struct BasicAuthCtx {
    realm: String,
    file: String,
}

#[derive(Serialize)]
struct ErrorPageCtx {
    code: u16,
    page: String,
}

#[derive(Serialize)]
struct RedirectCtx {
    from: String,
    to: String,
    code: u16,
    prefix: bool,
}

#[derive(Serialize)]
struct CacheCtx {
    kind: &'static str,
    zone: String,
    path: String,
    ttl: u32,
}

#[derive(Serialize, Default)]
struct BackendCtx {
    kind: &'static str,
    spa: bool,
    autoindex: bool,
    front_controller: bool,
    socket: String,
    upstream: String,
    host_header: String,
    websocket: bool,
    tls: bool,
    code: u16,
    to: String,
}
