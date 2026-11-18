//! Site planning: turning a user's request (template + values, or a settings
//! change) into a validated neutral `Site`. Nothing here touches the system;
//! the jobs in `site_jobs` do that.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use xp_core::site::*;
use xp_core::{Error, Result, new_id, validate};
use xp_store::Store;
use xp_templates::Templates;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSite {
    pub domain: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub www: WwwMode,
    pub template: String,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    /// Linux account; derived from the domain when absent.
    #[serde(default)]
    pub owner: Option<String>,
}

#[derive(Debug)]
pub struct CreatePlan {
    pub site: Site,
    pub template: String,
    pub values: BTreeMap<String, String>,
    pub app_port: Option<u16>,
}

/// Editable settings; every field that is present replaces the current value.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteSettings {
    pub aliases: Option<Vec<String>>,
    pub www: Option<WwwMode>,
    pub maintenance: Option<bool>,
    pub max_body_mb: Option<u32>,
    pub php_version: Option<String>,
    pub php: Option<xp_core::site::PhpSettings>,
    /// HTTPS options. `mode` cannot be changed here (use the certificate endpoint).
    pub ssl: Option<SslConfig>,
    pub cloudflare: Option<CloudflareOptions>,
    pub redirects: Option<Vec<Redirect>>,
    pub error_pages: Option<Vec<ErrorPage>>,
    pub cache: Option<CacheConfig>,
    pub access: Option<AccessRules>,
    pub protection: Option<xp_core::site::Protection>,
    pub advanced: Option<xp_core::site::Advanced>,
}

pub fn slug_for(domain: &str) -> String {
    let mut slug: String = domain.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    slug = slug.trim_matches('-').to_string();
    slug.truncate(64);
    slug.trim_end_matches('-').to_string()
}

fn default_owner(slug: &str) -> String {
    let mut owner = format!("s{}", slug.replace('-', "_"));
    owner.truncate(32);
    owner
}

/// All hostnames a site answers for.
pub fn names(site: &Site) -> BTreeSet<String> {
    site.domains.server_names().into_iter().collect()
}

pub async fn plan_create(store: &Store, templates: &Templates, req: CreateSite, driver_ok: bool) -> Result<CreatePlan> {
    if !driver_ok {
        return Err(Error::Unavailable("no web server driver is available yet".into()));
    }
    let manifest = templates.get(&req.template).ok_or_else(|| Error::invalid(format!("unknown template '{}'", req.template)))?;

    let primary = validate::domain(&req.domain, false)?;
    let aliases = req.aliases.iter().map(|a| validate::domain(a, true)).collect::<Result<Vec<_>>>()?;
    let slug = slug_for(&primary);
    validate::slug(&slug)?;
    let owner = match req.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
        Some(o) => o.to_string(),
        None => default_owner(&slug),
    };

    let mut values = req.values.clone();
    let mut app_port = None;
    for key in manifest.auto_inputs() {
        let port = allocate_port(store).await?;
        values.insert(key.to_string(), port.to_string());
        app_port = Some(port);
    }
    let resolved = manifest.resolve(&values)?;

    let mut docroot = format!("/home/{owner}/htdocs/{primary}");
    if let Some(sub) = &resolved.docroot_subdir {
        docroot = format!("{docroot}/{}", sub.trim_matches('/'));
    }

    let mut cache = CacheConfig::default();
    if matches!(resolved.kind, SiteKind::Static | SiteKind::Php) {
        cache.static_assets_days = 7;
    }
    let site = Site {
        id: new_id(),
        slug,
        owner,
        kind: resolved.kind,
        domains: Domains { primary, aliases, www: req.www },
        docroot,
        backend: resolved.backend,
        ssl: SslConfig::default(),
        cloudflare: CloudflareOptions::default(),
        redirects: vec![],
        cache,
        access: AccessRules::default(),
        error_pages: vec![],
        maintenance: false,
        max_body_mb: 64,
        php: Default::default(),
        protection: Default::default(),
        advanced: Default::default(),
    };
    site.validate()?;

    // no hostname may belong to two sites
    let mine = names(&site);
    for other in store.list_sites().await? {
        if other.site.slug == site.slug {
            return Err(Error::Conflict(format!("a site for {} already exists", site.domains.primary)));
        }
        if let Some(clash) = names(&other.site).intersection(&mine).next() {
            return Err(Error::Conflict(format!("{clash} already belongs to the site {}", other.site.domains.primary)));
        }
    }
    Ok(CreatePlan { site, template: req.template, values, app_port })
}

/// First free port in 3000..4000 that no site uses and nothing listens on.
pub async fn allocate_port(store: &Store) -> Result<u16> {
    let used: BTreeSet<u16> = store.used_app_ports().await?.into_iter().collect();
    for port in 3000..4000u16 {
        if used.contains(&port) {
            continue;
        }
        if tokio::net::TcpListener::bind(("127.0.0.1", port)).await.is_ok() {
            return Ok(port);
        }
    }
    Err(Error::Unavailable("no free application port in 3000-3999".into()))
}

/// Applies `settings` to a copy of `current` and validates the result.
pub async fn apply_settings(store: &Store, current: &Site, settings: SiteSettings) -> Result<Site> {
    let mut site = current.clone();
    if let Some(aliases) = settings.aliases {
        site.domains.aliases = aliases.iter().map(|a| validate::domain(a, true)).collect::<Result<_>>()?;
    }
    if let Some(www) = settings.www {
        site.domains.www = www;
    }
    if let Some(m) = settings.maintenance {
        site.maintenance = m;
    }
    if let Some(mb) = settings.max_body_mb {
        site.max_body_mb = mb;
    }
    if let Some(v) = settings.php_version {
        match &mut site.backend {
            Backend::Php { version, .. } => *version = v,
            _ => return Err(Error::invalid("PHP version only applies to PHP sites")),
        }
    }
    if let Some(php) = settings.php {
        if !matches!(site.backend, Backend::Php { .. }) {
            return Err(Error::invalid("PHP settings only apply to PHP sites"));
        }
        site.php = php;
    }
    if let Some(ssl) = settings.ssl {
        if ssl.mode != current.ssl.mode {
            return Err(Error::invalid("the certificate type is changed with the certificate endpoint, not here"));
        }
        site.ssl = ssl;
    }
    if let Some(cf) = settings.cloudflare {
        site.cloudflare = cf;
    }
    if let Some(r) = settings.redirects {
        site.redirects = r;
    }
    if let Some(p) = settings.error_pages {
        site.error_pages = p;
    }
    if let Some(c) = settings.cache {
        site.cache = c;
    }
    if let Some(a) = settings.access {
        // changing credentials is a separate feature; keep what is stored
        site.access = AccessRules { basic_auth: current.access.basic_auth.clone(), ..a };
    }
    if let Some(p) = settings.protection {
        site.protection = p;
    }
    if let Some(a) = settings.advanced {
        site.advanced = a;
    }
    site.validate()?;

    let mine = names(&site);
    for other in store.list_sites().await? {
        if other.site.id != site.id {
            if let Some(clash) = names(&other.site).intersection(&mine).next() {
                return Err(Error::Conflict(format!("{clash} already belongs to the site {}", other.site.domains.primary)));
            }
        }
    }
    Ok(site)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xp_core::webserver::WebServerKind;

    fn req(domain: &str, template: &str) -> CreateSite {
        CreateSite {
            domain: domain.into(),
            aliases: vec![],
            www: WwwMode::Off,
            template: template.into(),
            values: BTreeMap::new(),
            owner: None,
        }
    }

    #[test]
    fn slugs_and_owners_are_safe_identifiers() {
        assert_eq!(slug_for("Example.COM"), "example-com");
        assert_eq!(slug_for("a.b.c.example.org"), "a-b-c-example-org");
        assert!(validate::unix_user(&default_owner(&slug_for("example.com"))).is_ok());
        assert!(
            validate::unix_user(&default_owner(&slug_for(&format!("{}.com", "a".repeat(60))))).is_ok(),
            "long names are truncated to 32"
        );
    }

    #[tokio::test]
    async fn create_plans_a_valid_site_from_a_template() {
        let store = Store::open_in_memory().await.unwrap();
        let t = Templates::builtin();
        let plan = plan_create(&store, &t, req("Shop.Example.com", "laravel"), true).await.unwrap();
        assert_eq!(plan.site.domains.primary, "shop.example.com");
        assert_eq!(plan.site.docroot, "/home/sshop_example_com/htdocs/shop.example.com/public");
        assert!(matches!(plan.site.backend, Backend::Php { .. }));
        assert_eq!(plan.app_port, None);

        let node = plan_create(&store, &t, req("app.example.com", "nextjs"), true).await.unwrap();
        let port = node.app_port.expect("app templates get a port");
        assert!((3000..4000).contains(&port));
        assert!(matches!(node.site.backend, Backend::Proxy { port: p, .. } if p == port));
    }

    #[tokio::test]
    async fn unknown_templates_bad_domains_and_bad_owners_are_rejected() {
        let store = Store::open_in_memory().await.unwrap();
        let t = Templates::builtin();
        assert!(plan_create(&store, &t, req("example.com", "nope"), true).await.is_err());
        assert!(plan_create(&store, &t, req("exa mple.com", "spa"), true).await.is_err());
        assert!(plan_create(&store, &t, req("*.example.com", "spa"), true).await.is_err());
        let mut r = req("example.com", "spa");
        r.owner = Some("root".into());
        assert!(plan_create(&store, &t, r, true).await.is_err());
        assert!(plan_create(&store, &t, req("example.com", "spa"), false).await.is_err());
    }

    #[tokio::test]
    async fn hostnames_cannot_be_shared_between_sites() {
        let store = Store::open_in_memory().await.unwrap();
        let t = Templates::builtin();
        let first = plan_create(&store, &t, req("example.com", "spa"), true).await.unwrap();
        store.upsert_site(&first.site, WebServerKind::Nginx).await.unwrap();

        let err = plan_create(&store, &t, req("example.com", "static-html"), true).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));
        let mut alias_clash = req("other.org", "spa");
        alias_clash.aliases = vec!["example.com".into()];
        assert!(matches!(plan_create(&store, &t, alias_clash, true).await, Err(Error::Conflict(_))));
        let mut www_clash = req("www.example.com", "spa");
        www_clash.www = WwwMode::Serve;
        assert!(matches!(plan_create(&store, &t, www_clash, true).await, Err(Error::Conflict(_))));
    }

    #[tokio::test]
    async fn app_ports_are_not_reused() {
        let store = Store::open_in_memory().await.unwrap();
        let t = Templates::builtin();
        let a = plan_create(&store, &t, req("a.example.com", "nextjs"), true).await.unwrap();
        store.upsert_site(&a.site, WebServerKind::Nginx).await.unwrap();
        store.set_site_meta(&a.site.id, Some("nextjs"), &serde_json::json!({}), a.app_port).await.unwrap();
        let b = plan_create(&store, &t, req("b.example.com", "nextjs"), true).await.unwrap();
        assert_ne!(a.app_port, b.app_port);
    }

    #[tokio::test]
    async fn settings_are_validated_and_cannot_change_the_certificate_type() {
        let store = Store::open_in_memory().await.unwrap();
        let t = Templates::builtin();
        let site = plan_create(&store, &t, req("example.com", "wordpress"), true).await.unwrap().site;

        let s =
            apply_settings(&store, &site, SiteSettings { maintenance: Some(true), php_version: Some("8.4".into()), ..Default::default() })
                .await
                .unwrap();
        assert!(s.maintenance && matches!(s.backend, Backend::Php { ref version, .. } if version == "8.4"));

        let bad_php = apply_settings(&store, &site, SiteSettings { php_version: Some("eight".into()), ..Default::default() }).await;
        assert!(bad_php.is_err());
        let mode_change = SiteSettings { ssl: Some(SslConfig { mode: SslMode::LetsEncrypt, ..Default::default() }), ..Default::default() };
        assert!(apply_settings(&store, &site, mode_change).await.is_err());
        let evil = SiteSettings {
            redirects: Some(vec![Redirect { from: "/a".into(), to: "/b;return 200".into(), r#match: RedirectMatch::Exact, code: 301 }]),
            ..Default::default()
        };
        assert!(apply_settings(&store, &site, evil).await.is_err());
        let static_site = plan_create(&store, &t, req("static.example.com", "spa"), true).await.unwrap().site;
        assert!(
            apply_settings(&store, &static_site, SiteSettings { php_version: Some("8.3".into()), ..Default::default() }).await.is_err()
        );
    }
}
