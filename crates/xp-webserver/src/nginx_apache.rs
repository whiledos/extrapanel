//! nginx in front, Apache behind it (for `.htaccess`).
//!
//! nginx owns ports 80/443: TLS, redirects, access rules, bot blocking, basic auth, caching and
//! maintenance mode are rendered by the regular [`NginxDriver`]. For static and PHP sites the
//! backend it proxies to is Apache on `127.0.0.1:8080`, which serves the files, runs PHP through
//! the site's own FPM pool and honours `.htaccess`. Proxy and redirect sites never touch Apache.
//!
//! Everything lives in nginx's panel tree (`/etc/nginx/extrapanel`), the Apache part under
//! `apache/`, so one transaction covers both servers:
//!
//! ```text
//! sites/<slug>.conf          nginx server blocks (proxy_pass to the backend)
//! apache/main.conf           included once from Apache's configuration
//! apache/sites/<slug>.conf   the backend virtual host
//! ```

use std::path::PathBuf;

use xp_core::Result;
use xp_core::site::{Backend, CacheMode, Scheme, Site, SiteKind};
use xp_core::webserver::WebServerKind;

use crate::driver::{Command, ConfigFile, Layout, WebServerDriver};
use crate::nginx::{NginxDriver, fwd, tidy};

/// Where Apache listens. Loopback only: nothing outside the host can reach it.
pub const BACKEND_PORT: u16 = 8080;

pub struct NginxApacheDriver {
    nginx: NginxDriver,
}

impl NginxApacheDriver {
    pub fn new(layout: Layout) -> Self {
        Self { nginx: NginxDriver::new(layout) }
    }

    fn layout_ref(&self) -> &Layout {
        self.nginx.layout()
    }

    /// Whether Apache serves this site (otherwise nginx handles it alone).
    fn uses_backend(site: &Site) -> bool {
        matches!(site.backend, Backend::Static { .. } | Backend::Php { .. })
    }

    /// The site as nginx sees it: a reverse proxy to the Apache backend.
    fn front(site: &Site) -> Site {
        if !Self::uses_backend(site) {
            return site.clone();
        }
        let mut front = site.clone();
        front.kind = SiteKind::Proxy;
        front.backend =
            Backend::Proxy { scheme: Scheme::Http, host: "127.0.0.1".into(), port: BACKEND_PORT, websocket: true, preserve_host: true };
        // the FastCGI cache belongs to nginx talking to FPM; in front of Apache the same
        // setting becomes a plain proxy cache
        if front.cache.mode == CacheMode::Fastcgi {
            front.cache.mode = CacheMode::Proxy;
        }
        front
    }

    fn backend_vhost(&self, site: &Site) -> String {
        let l = self.layout_ref();
        let names = site.domains.server_names();
        let mut out = format!("# Managed by ExtraPanel (site {}, Apache backend behind nginx). Do not edit.\n", site.id);
        out.push_str("# Needs: mod_rewrite, mod_headers, mod_expires, mod_proxy_fcgi, mod_remoteip.\n");
        out.push_str(&format!("<VirtualHost 127.0.0.1:{BACKEND_PORT}>\n"));
        out.push_str(&format!("    ServerName {}\n", names[0]));
        if names.len() > 1 {
            out.push_str(&format!("    ServerAlias {}\n", names[1..].join(" ")));
        }
        out.push_str(&format!("    DocumentRoot {}\n", site.docroot));
        let log = fwd(&l.site_log_dir(&site.slug));
        out.push_str(&format!("    CustomLog {log}/backend-access.log combined\n    ErrorLog {log}/backend-error.log\n"));
        // nginx is the only client: trust its forwarded address and scheme
        out.push_str("    RemoteIPHeader X-Forwarded-For\n    RemoteIPInternalProxy 127.0.0.1\n");
        out.push_str("    SetEnvIf X-Forwarded-Proto \"^https$\" HTTPS=on\n");
        out.push_str(&format!("    LimitRequestBody {}\n", u64::from(site.max_body_mb) * 1024 * 1024));
        for p in &site.error_pages {
            out.push_str(&format!("    ErrorDocument {} {}\n", p.code, p.page));
        }

        out.push_str(&format!("\n    <Directory {}>\n        AllowOverride All\n", site.docroot));
        match &site.backend {
            Backend::Static { spa_fallback, autoindex } => {
                out.push_str(if *autoindex {
                    "        Options +FollowSymLinks +Indexes\n"
                } else {
                    "        Options +FollowSymLinks -Indexes\n"
                });
                if *spa_fallback {
                    out.push_str("        FallbackResource /index.html\n");
                }
            }
            Backend::Php { front_controller, .. } => {
                out.push_str("        Options +FollowSymLinks -Indexes\n        DirectoryIndex index.php index.html\n");
                if *front_controller {
                    out.push_str("        FallbackResource /index.php\n");
                }
            }
            _ => {}
        }
        out.push_str("        Require all granted\n    </Directory>\n");

        if let Backend::Php { version, .. } = &site.backend {
            let socket = fwd(&l.php_run.join(format!("php{version}-fpm-{}.sock", site.slug)));
            out.push_str(&format!(
                "\n    <FilesMatch \"\\.php$\">\n        SetHandler \"proxy:unix:{socket}|fcgi://localhost\"\n    </FilesMatch>\n"
            ));
        }
        if site.cache.static_assets_days > 0 {
            out.push_str(&format!(
                "\n    <IfModule mod_expires.c>\n        <FilesMatch \"\\.(css|js|mjs|png|jpe?g|gif|webp|avif|svg|ico|woff2?)$\">\n            ExpiresActive On\n            ExpiresDefault \"access plus {} days\"\n        </FilesMatch>\n    </IfModule>\n",
                site.cache.static_assets_days
            ));
        }
        out.push_str("</VirtualHost>\n");
        out
    }
}

impl WebServerDriver for NginxApacheDriver {
    fn kind(&self) -> WebServerKind {
        WebServerKind::NginxApache
    }

    fn layout(&self) -> &Layout {
        self.layout_ref()
    }

    fn global_files(&self) -> Result<Vec<ConfigFile>> {
        let root = fwd(&self.layout_ref().conf_root);
        let mut files = self.nginx.global_files()?;
        files.push(ConfigFile {
            path: PathBuf::from("apache/main.conf"),
            content: format!(
                "# Managed by ExtraPanel. Include this file once from apache2.conf.\n\
                 ServerTokens Prod\nServerSignature Off\nTraceEnable Off\n\
                 IncludeOptional {root}/apache/sites/*.conf\n"
            ),
            mode: 0o644,
        });
        Ok(files)
    }

    fn render(&self, site: &Site) -> Result<Vec<ConfigFile>> {
        site.validate()?;
        let mut files = self.nginx.render(&Self::front(site))?;
        if Self::uses_backend(site) {
            files.push(ConfigFile {
                path: PathBuf::from(format!("apache/sites/{}.conf", site.slug)),
                content: tidy(&self.backend_vhost(site)),
                mode: 0o644,
            });
        }
        Ok(files)
    }

    fn site_files(&self, slug: &str) -> Vec<PathBuf> {
        let mut files = self.nginx.site_files(slug);
        files.push(PathBuf::from(format!("apache/sites/{slug}.conf")));
        files
    }

    fn required_files(&self, site: &Site) -> Vec<PathBuf> {
        self.nginx.required_files(&Self::front(site))
    }

    fn required_dirs(&self, site: &Site) -> Vec<PathBuf> {
        self.nginx.required_dirs(&Self::front(site))
    }

    fn validate_command(&self) -> Command {
        self.nginx.validate_command()
    }

    fn reload_command(&self) -> Command {
        self.nginx.reload_command()
    }

    fn validate_commands(&self) -> Vec<Command> {
        vec![Command::new("apache2ctl", &["configtest"]), self.nginx.validate_command()]
    }

    fn reload_commands(&self) -> Vec<Command> {
        // the backend first, so nginx never proxies to a server that is still reloading
        vec![Command::new("systemctl", &["reload", "apache2"]), self.nginx.reload_command()]
    }
}
