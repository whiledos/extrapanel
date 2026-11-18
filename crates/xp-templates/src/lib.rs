//! Site templates.
//!
//! A template is a YAML manifest: runtime, inputs the user fills in, build
//! steps, start command and proxy rules. It is independent of the web server:
//! [`Manifest::resolve`] turns it plus the user's values into a neutral
//! `Backend`/`SiteKind`, and the selected driver builds the config from that.
//!
//! Commands are never run through a shell. After substitution every command is
//! split into arguments and each argument must be made of safe characters, so a
//! template input can never inject `;`, `$()` or redirections.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use xp_core::site::{Backend, Scheme, SiteKind};
use xp_core::{Error, Result, validate};

const BUILTIN: &[(&str, &str)] = &[
    ("static-html", include_str!("../../../templates/sites/static-html.yaml")),
    ("spa", include_str!("../../../templates/sites/spa.yaml")),
    ("php-generic", include_str!("../../../templates/sites/php-generic.yaml")),
    ("laravel", include_str!("../../../templates/sites/laravel.yaml")),
    ("wordpress", include_str!("../../../templates/sites/wordpress.yaml")),
    ("node-generic", include_str!("../../../templates/sites/node-generic.yaml")),
    ("nextjs", include_str!("../../../templates/sites/nextjs.yaml")),
    ("python-generic", include_str!("../../../templates/sites/python-generic.yaml")),
    ("reverse-proxy", include_str!("../../../templates/sites/reverse-proxy.yaml")),
    ("redirect", include_str!("../../../templates/sites/redirect.yaml")),
    ("symfony", include_str!("../../../templates/sites/symfony.yaml")),
    ("drupal", include_str!("../../../templates/sites/drupal.yaml")),
    ("joomla", include_str!("../../../templates/sites/joomla.yaml")),
    ("nuxt", include_str!("../../../templates/sites/nuxt.yaml")),
    ("django", include_str!("../../../templates/sites/django.yaml")),
    ("fastapi", include_str!("../../../templates/sites/fastapi.yaml")),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub category: String,
    #[serde(default)]
    pub description: String,
    pub runtime: Runtime,
    /// Sub-directory of the site root that is served (e.g. `public`).
    #[serde(default)]
    pub docroot: Option<String>,
    #[serde(default)]
    pub inputs: Vec<Input>,
    #[serde(default)]
    pub build: Vec<String>,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub proxy: Option<ProxySpec>,
    #[serde(default)]
    pub healthcheck: Option<Health>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Runtime {
    Static {
        #[serde(default)]
        spa_fallback: bool,
        #[serde(default)]
        autoindex: bool,
    },
    Php {
        version: String,
        #[serde(default = "yes")]
        front_controller: bool,
    },
    Node {
        version: String,
    },
    Python {
        version: String,
    },
    Proxy,
    Redirect,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    Port,
    String,
    Bool,
    Select,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: InputType,
    #[serde(default)]
    pub label: Option<String>,
    /// The panel allocates a free port; the user is not asked.
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxySpec {
    /// `host:port`, may contain `{{key}}` placeholders.
    pub upstream: String,
    #[serde(default)]
    pub websocket: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub path: String,
    #[serde(default)]
    pub timeout: Option<String>,
}

/// What a template and a set of values produce.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub kind: SiteKind,
    pub backend: Backend,
    pub docroot_subdir: Option<String>,
    /// Build steps as argument vectors, run in order as the site user.
    pub build: Vec<Vec<String>>,
    pub start: Option<Vec<String>>,
    /// Runtime for app sites: `("node", "22")`.
    pub runtime: Option<(String, String)>,
    pub port: Option<u16>,
    pub health_path: Option<String>,
}

impl Manifest {
    pub fn from_yaml(text: &str) -> Result<Self> {
        if text.len() > 64 * 1024 {
            return Err(Error::invalid("template is too large"));
        }
        let m: Manifest = serde_yaml_ng::from_str(text).map_err(|e| Error::invalid(format!("template: {e}")))?;
        m.validate()?;
        Ok(m)
    }

    pub fn to_yaml(&self) -> Result<String> {
        serde_yaml_ng::to_string(self).map_err(Error::internal)
    }

    pub fn validate(&self) -> Result<()> {
        validate::slug(&self.id)?;
        if self.name.trim().is_empty() || self.name.len() > 80 {
            return Err(Error::invalid("template name must be 1..=80 characters"));
        }
        if let Some(sub) = &self.docroot {
            validate::abs_path(&format!("/{sub}"))?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for i in &self.inputs {
            let ok = !i.key.is_empty()
                && i.key.len() <= 40
                && i.key.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
                && i.key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !ok {
                return Err(Error::invalid(format!("input key '{}' must match [a-z_][a-z0-9_]*", i.key)));
            }
            if !seen.insert(i.key.as_str()) {
                return Err(Error::invalid(format!("input '{}' is declared twice", i.key)));
            }
            if i.kind == InputType::Select && i.options.is_empty() {
                return Err(Error::invalid(format!("select input '{}' needs options", i.key)));
            }
            if i.auto && i.kind != InputType::Port {
                return Err(Error::invalid(format!("only port inputs can be auto ('{}')", i.key)));
            }
        }
        let texts = self
            .build
            .iter()
            .chain(self.start.iter())
            .chain(self.proxy.iter().map(|p| &p.upstream))
            .chain(self.inputs.iter().filter_map(|i| i.default.as_ref()));
        for t in texts {
            for key in placeholders(t) {
                if !seen.contains(key.as_str()) {
                    return Err(Error::invalid(format!("placeholder {{{{{key}}}}} is not a declared input")));
                }
            }
        }
        match &self.runtime {
            Runtime::Node { .. } | Runtime::Python { .. } => {
                if self.start.is_none() || self.proxy.is_none() {
                    return Err(Error::invalid("app templates need `start` and `proxy`"));
                }
            }
            _ if self.start.is_some() || self.proxy.is_some() => {
                return Err(Error::invalid("`start` and `proxy` only apply to node and python templates"));
            }
            _ => {}
        }
        Ok(())
    }

    /// Input keys the panel must fill in itself (ports).
    pub fn auto_inputs(&self) -> Vec<&str> {
        self.inputs.iter().filter(|i| i.auto).map(|i| i.key.as_str()).collect()
    }

    pub fn resolve(&self, values: &BTreeMap<String, String>) -> Result<Resolved> {
        for k in values.keys() {
            if !self.inputs.iter().any(|i| &i.key == k) {
                return Err(Error::invalid(format!("unknown input '{k}'")));
            }
        }
        // value per input: given > default; validated by type
        let mut vals: BTreeMap<String, String> = BTreeMap::new();
        for i in &self.inputs {
            let raw = values.get(&i.key).cloned().or_else(|| i.default.clone());
            let Some(raw) = raw else {
                let why = if i.auto { "must be allocated by the panel" } else { "is required" };
                return Err(Error::invalid(format!("input '{}' {why}", i.label.as_deref().unwrap_or(&i.key))));
            };
            vals.insert(i.key.clone(), check_value(i, raw.trim())?);
        }
        // defaults may mention other inputs (`-b 127.0.0.1:{{port}}`)
        for _ in 0..2 {
            let snapshot = vals.clone();
            for v in vals.values_mut() {
                *v = substitute(v, &snapshot);
            }
        }

        let port = self.inputs.iter().find(|i| i.key == "port").and_then(|i| vals.get(&i.key)).and_then(|v| v.parse::<u16>().ok());
        let build = self.build.iter().map(|c| command(&substitute(c, &vals))).collect::<Result<Vec<_>>>()?;
        let start = self.start.as_ref().map(|s| command(&substitute(s, &vals))).transpose()?;

        let (kind, backend, runtime) = match &self.runtime {
            Runtime::Static { spa_fallback, autoindex } => {
                (SiteKind::Static, Backend::Static { spa_fallback: *spa_fallback, autoindex: *autoindex }, None)
            }
            Runtime::Php { version, front_controller } => {
                let v = vals.get("php_version").unwrap_or(version).clone();
                validate::php_version(&v)?;
                (SiteKind::Php, Backend::Php { version: v, front_controller: *front_controller }, None)
            }
            Runtime::Node { version } | Runtime::Python { version } => {
                let spec = self.proxy.as_ref().expect("validated");
                let (host, p) = split_upstream(&substitute(&spec.upstream, &vals))?;
                let (kind, name) =
                    if matches!(self.runtime, Runtime::Node { .. }) { (SiteKind::Node, "node") } else { (SiteKind::Python, "python") };
                (
                    kind,
                    Backend::Proxy { scheme: Scheme::Http, host, port: p, websocket: spec.websocket, preserve_host: true },
                    Some((name.to_string(), version.clone())),
                )
            }
            Runtime::Proxy => {
                let host = vals.get("upstream_host").ok_or_else(|| Error::invalid("proxy template needs an upstream_host input"))?;
                let p: u16 = vals
                    .get("upstream_port")
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| Error::invalid("proxy template needs an upstream_port input"))?;
                validate::host(host)?;
                let ws = vals.get("websocket").is_none_or(|v| v == "true");
                (
                    SiteKind::Proxy,
                    Backend::Proxy { scheme: Scheme::Http, host: host.clone(), port: p, websocket: ws, preserve_host: true },
                    None,
                )
            }
            Runtime::Redirect => {
                let to = vals.get("target").ok_or_else(|| Error::invalid("redirect template needs a target input"))?.clone();
                validate::redirect_target(&to)?;
                let code: u16 = vals.get("code").and_then(|c| c.parse().ok()).unwrap_or(301);
                (SiteKind::Redirect, Backend::Redirect { to, code }, None)
            }
        };

        Ok(Resolved {
            kind,
            backend,
            docroot_subdir: self.docroot.clone(),
            build,
            start,
            runtime,
            port,
            health_path: self.healthcheck.as_ref().map(|h| h.path.clone()),
        })
    }
}

fn check_value(input: &Input, v: &str) -> Result<String> {
    let name = input.label.as_deref().unwrap_or(&input.key);
    match input.kind {
        InputType::Port => {
            let p: u16 = v.parse().map_err(|_| Error::invalid(format!("{name}: not a port number")))?;
            validate::port(p)?;
            Ok(p.to_string())
        }
        InputType::Bool => match v {
            "true" | "false" => Ok(v.to_string()),
            _ => Err(Error::invalid(format!("{name}: expected true or false"))),
        },
        InputType::Select => {
            if input.options.iter().any(|o| o == v) {
                Ok(v.to_string())
            } else {
                Err(Error::invalid(format!("{name}: '{v}' is not one of the options")))
            }
        }
        InputType::String => {
            if v.is_empty() || v.len() > 200 || v.chars().any(char::is_control) {
                return Err(Error::invalid(format!("{name}: must be 1..=200 printable characters")));
            }
            Ok(v.to_string())
        }
    }
}

/// `{{key}}` names in `text`.
fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        out.push(after[..end].trim().to_string());
        rest = &after[end + 2..];
    }
    out
}

fn substitute(text: &str, vals: &BTreeMap<String, String>) -> String {
    let mut out = text.to_string();
    for (k, v) in vals {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

/// Splits a command into arguments, refusing anything a shell would interpret.
fn command(line: &str) -> Result<Vec<String>> {
    let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    if args.is_empty() {
        return Err(Error::invalid("empty command"));
    }
    for a in &args {
        if !a.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b':' | b'@' | b'=' | b'+' | b',' | b'%' | b'-'))
        {
            return Err(Error::invalid(format!(
                "command argument '{a}' contains characters that are not allowed (no quotes, pipes, redirects or substitutions)"
            )));
        }
    }
    Ok(args)
}

fn split_upstream(s: &str) -> Result<(String, u16)> {
    let (host, port) = s.rsplit_once(':').ok_or_else(|| Error::invalid("upstream must be host:port"))?;
    let port: u16 = port.parse().map_err(|_| Error::invalid("upstream port is not a number"))?;
    validate::port(port)?;
    Ok((validate::host(host)?, port))
}

/// The templates shipped with the panel, plus any imported ones.
#[derive(Debug, Clone)]
pub struct Templates {
    items: BTreeMap<String, Manifest>,
}

impl Templates {
    pub fn builtin() -> Self {
        let mut items = BTreeMap::new();
        for (id, text) in BUILTIN {
            let m = Manifest::from_yaml(text).unwrap_or_else(|e| panic!("built-in template {id} is invalid: {e}"));
            assert_eq!(m.id, *id, "built-in template file name and id differ");
            items.insert(m.id.clone(), m);
        }
        Self { items }
    }

    pub fn get(&self, id: &str) -> Option<&Manifest> {
        self.items.get(id)
    }

    pub fn list(&self) -> impl Iterator<Item = &Manifest> {
        self.items.values()
    }

    /// Adds (or replaces) a user-supplied template after validating it.
    pub fn import(&mut self, yaml: &str) -> Result<&Manifest> {
        let m = Manifest::from_yaml(yaml)?;
        if BUILTIN.iter().any(|(id, _)| *id == m.id) {
            return Err(Error::Conflict(format!("'{}' is a built-in template id", m.id)));
        }
        let id = m.id.clone();
        self.items.insert(id.clone(), m);
        Ok(&self.items[&id])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn every_builtin_loads_and_resolves_with_defaults() {
        let t = Templates::builtin();
        assert_eq!(t.list().count(), 16);
        for m in t.list() {
            let mut v = BTreeMap::new();
            for key in m.auto_inputs() {
                v.insert(key.to_string(), "3000".to_string());
            }
            // inputs without defaults need a value
            match m.id.as_str() {
                "reverse-proxy" => v.insert("upstream_port".into(), "8080".into()),
                "redirect" => v.insert("target".into(), "https://example.com{uri}".into()),
                _ => None,
            };
            let r = m.resolve(&v).unwrap_or_else(|e| panic!("{}: {e}", m.id));
            assert!(r.backend.matches_kind(r.kind), "{}", m.id);
        }
    }

    #[test]
    fn nextjs_resolves_to_a_websocket_proxy_with_build_and_start() {
        let t = Templates::builtin();
        let r = t.get("nextjs").unwrap().resolve(&vals(&[("port", "3001")])).unwrap();
        assert_eq!(r.kind, SiteKind::Node);
        assert_eq!(r.port, Some(3001));
        assert_eq!(r.build, [vec!["npm", "ci"], vec!["npm", "run", "build"]]);
        assert_eq!(r.start.unwrap(), ["npm", "run", "start", "--", "-p", "3001"]);
        assert!(matches!(r.backend, Backend::Proxy { port: 3001, websocket: true, .. }));
        assert_eq!(r.runtime, Some(("node".into(), "22".into())));
    }

    #[test]
    fn defaults_can_reference_other_inputs() {
        let r = Templates::builtin().get("python-generic").unwrap().resolve(&vals(&[("port", "8001")])).unwrap();
        assert_eq!(r.start.unwrap(), ["gunicorn", "app:app", "-b", "127.0.0.1:8001"]);
    }

    #[test]
    fn php_version_is_chosen_from_the_options_only() {
        let t = Templates::builtin();
        let r = t.get("laravel").unwrap().resolve(&vals(&[("php_version", "8.4")])).unwrap();
        assert!(matches!(r.backend, Backend::Php { ref version, .. } if version == "8.4"));
        assert_eq!(r.docroot_subdir.as_deref(), Some("public"));
        assert!(t.get("laravel").unwrap().resolve(&vals(&[("php_version", "5.6")])).is_err());
    }

    #[test]
    fn shell_metacharacters_cannot_reach_commands() {
        let t = Templates::builtin();
        for evil in ["npm start; rm -rf /", "node a.js && id", "node $(id)", "node `id`", "node a.js > /etc/x", "node \"a\"", "a | b"] {
            let err = t.get("node-generic").unwrap().resolve(&vals(&[("port", "3000"), ("start_command", evil)])).unwrap_err();
            assert!(matches!(err, Error::Invalid(_)), "{evil}: {err:?}");
        }
    }

    #[test]
    fn missing_unknown_and_malformed_inputs_are_rejected() {
        let t = Templates::builtin();
        let node = t.get("nextjs").unwrap();
        assert!(node.resolve(&BTreeMap::new()).is_err(), "auto port must be supplied");
        assert!(node.resolve(&vals(&[("port", "3000"), ("bogus", "1")])).is_err());
        assert!(node.resolve(&vals(&[("port", "99999")])).is_err());
        assert!(t.get("reverse-proxy").unwrap().resolve(&vals(&[("upstream_port", "80"), ("upstream_host", "a;b")])).is_err());
        assert!(t.get("redirect").unwrap().resolve(&vals(&[("target", "https://x.com/a;b")])).is_err());
    }

    #[test]
    fn user_templates_are_validated_on_import() {
        let mut t = Templates::builtin();
        let ok = "id: my-app\nname: My app\ncategory: nodejs\nruntime: { type: node, version: \"22\" }\ninputs:\n  - { key: port, type: port, auto: true }\nstart: \"node server.js -p {{port}}\"\nproxy: { upstream: \"127.0.0.1:{{port}}\" }\n";
        assert_eq!(t.import(ok).unwrap().id, "my-app");
        assert!(t.get("my-app").is_some());

        let undeclared = ok.replace("{{port}}\"\nproxy", "{{nope}}\"\nproxy");
        assert!(Manifest::from_yaml(&undeclared).is_err(), "undeclared placeholder");
        assert!(
            Manifest::from_yaml("id: x\nname: X\ncategory: c\nruntime: { type: static }\nstart: node a.js\n").is_err(),
            "start on a static template"
        );
        assert!(Manifest::from_yaml("id: x\nname: X\ncategory: c\nruntime: { type: static }\nsurprise: 1\n").is_err(), "unknown field");
        assert!(matches!(t.import(&ok.replace("my-app", "nextjs")), Err(Error::Conflict(_))), "cannot shadow a built-in");
    }

    #[test]
    fn manifests_round_trip_through_yaml() {
        let t = Templates::builtin();
        for m in t.list() {
            assert_eq!(&Manifest::from_yaml(&m.to_yaml().unwrap()).unwrap(), m, "{}", m.id);
        }
    }
}
