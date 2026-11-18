//! Apache (2.4, Debian/Ubuntu layout) driver.
//!
//! Layout under `<etc>/apache2/extrapanel`:
//!
//! ```text
//! main.conf                  include once from apache2.conf (IncludeOptional)
//! http.d/00-extrapanel.conf  server-wide hardening
//! sites/<slug>.conf          one file (two vhosts when HTTPS is on) per site
//! htpasswd/<slug>            basic-auth users (only when used)
//! ```
//!
//! Required modules are listed in the header of every generated site file; the
//! stack installer enables them. Features Apache lacks in this driver (HTTP/3,
//! response caching) are rejected with a clear message instead of ignored.

use std::collections::BTreeSet;
use std::path::PathBuf;

use minijinja::Environment;
use minijinja::syntax::SyntaxConfig;
use minijinja::value::Serde;
use serde::Serialize;
use xp_core::site::{Backend, CacheMode, RedirectMatch, Scheme, Site, TlsProfile, WafMode, WwwMode};
use xp_core::webserver::WebServerKind;
use xp_core::{Error, Result};

use crate::driver::{Command, ConfigFile, Layout, WebServerDriver};
use crate::nginx::{fwd, tidy};

const CLOUDFLARE_IPS: &str = include_str!("../../../templates/webserver/cloudflare-ips.txt");

pub struct ApacheDriver {
    layout: Layout,
    env: Environment<'static>,
}

impl ApacheDriver {
    /// `layout` is the shared layout (its `conf_root` points at nginx's tree);
    /// the Apache tree is its sibling `<etc>/apache2/extrapanel`.
    pub fn new(mut layout: Layout) -> Self {
        let etc = layout.conf_root.parent().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("/etc"));
        layout.conf_root = etc.join("apache2").join("extrapanel");
        let mut env = Environment::new();
        env.set_syntax(SyntaxConfig::builder().trim_blocks(true).lstrip_blocks(true).build().expect("valid syntax config"));
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
        env.add_template("vhost.conf.j2", include_str!("../../../templates/webserver/apache/vhost.conf.j2"))
            .expect("vhost template is valid");
        env.add_template("body.conf.j2", include_str!("../../../templates/webserver/apache/body.conf.j2")).expect("body template is valid");
        Self { layout, env }
    }

    fn ranges() -> Vec<String> {
        CLOUDFLARE_IPS.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
    }

    fn context(&self, site: &Site) -> Ctx {
        let l = &self.layout;
        let slug = &site.slug;
        let names = site.domains.server_names();
        let apex = site.domains.primary.strip_prefix("www.").unwrap_or(&site.domains.primary).to_string();
        let www_redirect = match site.domains.www {
            WwwMode::ToApex => Some(WwwRedirect { from: format!("www.{apex}"), to: apex.clone() }),
            WwwMode::ToWww => Some(WwwRedirect { from: apex.clone(), to: format!("www.{apex}") }),
            _ => None,
        };

        let ssl = site.ssl.enabled().then(|| SslCtx {
            cert: fwd(&l.site_ssl_dir(slug).join("fullchain.pem")),
            key: fwd(&l.site_ssl_dir(slug).join("privkey.pem")),
            modern: site.ssl.profile == TlsProfile::Modern,
            ocsp: site.ssl.ocsp_stapling,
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

        let backend = match &site.backend {
            Backend::Static { spa_fallback, autoindex } => BackendCtx {
                kind: "static",
                autoindex: *autoindex,
                fallback: spa_fallback.then(|| "/index.html".to_string()),
                ..Default::default()
            },
            Backend::Php { version, front_controller } => BackendCtx {
                kind: "php",
                fallback: front_controller.then(|| "/index.php".to_string()),
                socket: fwd(&l.php_run.join(format!("php{version}-fpm-{slug}.sock"))),
                ..Default::default()
            },
            Backend::Proxy { scheme, host, port, websocket, preserve_host } => {
                let hp = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
                let (http, ws) = if *scheme == Scheme::Https { ("https", "wss") } else { ("http", "ws") };
                BackendCtx {
                    kind: "proxy",
                    upstream: format!("{http}://{hp}"),
                    ws_upstream: format!("{ws}://{hp}"),
                    tls: *scheme == Scheme::Https,
                    websocket: *websocket,
                    preserve_host: *preserve_host,
                    ..Default::default()
                }
            }
            Backend::Redirect { to, code } => BackendCtx { kind: "redirect", code: *code, to: uri_ref(to), ..Default::default() },
        };

        let allow: Vec<String> = site.access.allow.iter().map(|n| n.to_string()).collect();
        let deny: Vec<String> = site.access.deny.iter().map(|n| n.to_string()).collect();
        let basic_auth = site
            .access
            .basic_auth
            .as_ref()
            .map(|b| BasicCtx { realm: b.realm.clone(), file: fwd(&l.conf_root.join("htpasswd").join(slug)) });
        let cf_only = site.cloudflare.only_cloudflare_ips;
        let positive = !allow.is_empty() || cf_only || basic_auth.is_some();
        let has_access = positive || !deny.is_empty() || site.access.block_bots;

        let waf = match site.protection.waf {
            WafMode::Off => None,
            WafMode::Detect => Some("DetectionOnly"),
            WafMode::Block => Some("On"),
        };
        Ctx {
            waf,
            id: site.id.clone(),
            slug: slug.clone(),
            primary: names[0].clone(),
            alias_line: names[1..].join(" "),
            docroot: site.docroot.clone(),
            log_dir: fwd(&l.site_log_dir(slug)),
            acme_root: fwd(&l.acme_root),
            max_body_bytes: u64::from(site.max_body_mb) * 1024 * 1024,
            ssl,
            rewrite: www_redirect.is_some() || site.maintenance || (backend.kind == "proxy" && backend.websocket),
            www_redirect,
            cf_realip: site.cloudflare.restore_real_ip,
            cf_only,
            cf_ranges: Self::ranges(),
            block_bots: site.access.block_bots,
            allow,
            deny,
            basic_auth,
            has_access,
            positive,
            maintenance: site.maintenance,
            error_pages: site.error_pages.iter().map(|p| ErrorPageCtx { code: p.code, page: p.page.clone() }).collect(),
            redirects: site
                .redirects
                .iter()
                .map(|r| {
                    let from = escape_regex(&r.from);
                    let pattern = if r.r#match == RedirectMatch::Prefix { format!("^({from}.*)$") } else { format!("^({from})$") };
                    RedirectCtx { code: r.code, pattern, to: uri_ref(&r.to) }
                })
                .collect(),
            assets_days: site.cache.static_assets_days,
            backend,
        }
    }
}

impl WebServerDriver for ApacheDriver {
    fn kind(&self) -> WebServerKind {
        WebServerKind::Apache
    }

    fn layout(&self) -> &Layout {
        &self.layout
    }

    fn global_files(&self) -> Result<Vec<ConfigFile>> {
        let root = fwd(&self.layout.conf_root);
        let main = format!(
            "# Managed by ExtraPanel. Include this file once from apache2.conf.\n\
             IncludeOptional {root}/http.d/*.conf\n\
             IncludeOptional {root}/sites/*.conf\n"
        );
        let http = "# Managed by ExtraPanel: server-wide hardening.\nServerTokens Prod\nServerSignature Off\nTraceEnable Off\n".to_string();
        let file = |p: &str, content: String| ConfigFile { path: PathBuf::from(p), content, mode: 0o644 };
        Ok(vec![file("main.conf", main), file("http.d/00-extrapanel.conf", http)])
    }

    fn render(&self, site: &Site) -> Result<Vec<ConfigFile>> {
        site.validate()?;
        if site.ssl.http3 {
            return Err(Error::invalid("HTTP/3 is not supported by Apache"));
        }
        if site.cache.mode != CacheMode::Off {
            return Err(Error::invalid("response caching is not available for Apache sites yet"));
        }
        if !site.advanced.is_empty() {
            return Err(Error::invalid("advanced nginx directives only apply to nginx and nginx + Apache sites"));
        }
        if site.protection.rate_limit_per_minute.is_some() {
            return Err(Error::invalid("request rate limiting is not available for Apache sites; nginx or nginx + Apache provide it"));
        }
        let ctx = self.context(site);
        let conf = self
            .env
            .get_template("vhost.conf.j2")
            .and_then(|t| t.render(Serde(&ctx)))
            .map_err(|e| Error::Internal(format!("apache template: {e}")))?;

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
        Command::new("apache2ctl", &["configtest"])
    }

    fn reload_command(&self) -> Command {
        Command::new("systemctl", &["reload", "apache2"])
    }
}

/// `{uri}` placeholder -> the first capture group of the generated RedirectMatch.
fn uri_ref(to: &str) -> String {
    to.replace("{uri}", "$1")
}

/// Escapes the regex metacharacters that can occur in a validated URL path.
fn escape_regex(path: &str) -> String {
    path.chars().fold(String::new(), |mut out, c| {
        if matches!(c, '.' | '+') {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

// ---- template context -----------------------------------------------------

#[derive(Serialize)]
struct Ctx {
    /// ModSecurity engine setting, when the firewall is on.
    waf: Option<&'static str>,
    id: String,
    slug: String,
    primary: String,
    alias_line: String,
    docroot: String,
    log_dir: String,
    acme_root: String,
    max_body_bytes: u64,
    ssl: Option<SslCtx>,
    www_redirect: Option<WwwRedirect>,
    rewrite: bool,
    cf_realip: bool,
    cf_only: bool,
    cf_ranges: Vec<String>,
    block_bots: bool,
    allow: Vec<String>,
    deny: Vec<String>,
    basic_auth: Option<BasicCtx>,
    has_access: bool,
    positive: bool,
    maintenance: bool,
    error_pages: Vec<ErrorPageCtx>,
    redirects: Vec<RedirectCtx>,
    assets_days: u16,
    backend: BackendCtx,
}

#[derive(Serialize)]
struct SslCtx {
    cert: String,
    key: String,
    modern: bool,
    ocsp: bool,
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
struct BasicCtx {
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
    code: u16,
    pattern: String,
    to: String,
}

#[derive(Serialize, Default)]
struct BackendCtx {
    kind: &'static str,
    autoindex: bool,
    fallback: Option<String>,
    socket: String,
    upstream: String,
    ws_upstream: String,
    tls: bool,
    websocket: bool,
    preserve_host: bool,
    code: u16,
    to: String,
}
