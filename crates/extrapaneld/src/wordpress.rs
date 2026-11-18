//! WordPress through wp-cli, always as the site's own account. Secrets reach wp-cli on stdin
//! (`--prompt=`), never as arguments, so other accounts cannot read them from the process list.

use xp_core::{Error, Result, validate};
use xp_rpc::{WpPlugin, WpRequest, WpResponse};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::tail;

const WP_PHAR: &str = "https://raw.githubusercontent.com/wp-cli/builds/gh-pages/phar/wp-cli.phar";
const WP_BIN: &str = "/usr/local/bin/wp";

fn user_ok(s: &str) -> bool {
    (3..=30).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn locale_ok(s: &str) -> bool {
    let (lang, region) = s.split_once('_').unwrap_or((s, ""));
    (2..=3).contains(&lang.len())
        && lang.bytes().all(|b| b.is_ascii_lowercase())
        && (region.is_empty() || (region.len() == 2 && region.bytes().all(|b| b.is_ascii_uppercase())))
}

fn site_url_ok(s: &str) -> bool {
    s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).is_some_and(|host| validate::domain(host, false).is_ok())
}

fn email_ok(s: &str) -> bool {
    s.len() <= 254 && s.contains('@') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'+' | b'-'))
}

/// `[{"version":"6.7.2",...}]` from `wp core check-update --format=json`.
pub(crate) fn parse_core_update(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    v.as_array()?.first()?.get("version")?.as_str().map(String::from)
}

pub(crate) fn parse_plugins(json: &str) -> Vec<WpPlugin> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(json.trim()) else { return Vec::new() };
    let field = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    items
        .iter()
        .map(|p| WpPlugin { name: field(p, "name"), status: field(p, "status"), version: field(p, "version"), update: field(p, "update") })
        .collect()
}

impl AgentHandler {
    pub(crate) async fn install_wp_cli(&self) -> Result<String> {
        let tmp = std::env::temp_dir().join("xp-wpcli");
        std::fs::create_dir_all(&tmp)?;
        let phar = tmp.join("wp-cli.phar");
        let sum = tmp.join("wp-cli.phar.sha512");
        let phar_s = phar.display().to_string();
        let sum_s = sum.display().to_string();
        self.run_ok(Command::new("curl", &["-fsSL", "--max-time", "120", "-o", &phar_s, WP_PHAR]).timeout(180)).await?;
        self.run_ok(Command::new("curl", &["-fsSL", "--max-time", "60", "-o", &sum_s, &format!("{WP_PHAR}.sha512")]).timeout(90)).await?;
        let published = std::fs::read_to_string(&sum).unwrap_or_default();
        let hash = published.split_whitespace().next().unwrap_or_default().to_string();
        if !self.dry_run && !(hash.len() == 128 && hash.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(Error::Unavailable("the published checksum of wp-cli could not be read".into()));
        }
        self.run_ok(Command::new("sha512sum", &["-c", "-"]).stdin(format!("{hash}  {phar_s}\n"))).await?;
        self.run_ok(Command::new("install", &["-m", "0755", &phar_s, WP_BIN])).await?;
        let _ = std::fs::remove_dir_all(&tmp);
        Ok("wp-cli installed and its checksum verified".into())
    }

    fn wp(owner: &str, dir: &str, args: &[&str]) -> Command {
        let mut full = vec!["-u", owner, "--", WP_BIN, "--no-color"];
        let path = format!("--path={dir}");
        full.push(&path);
        full.extend_from_slice(args);
        Command::new("runuser", &full).env("HOME", &format!("/home/{owner}")).timeout(900)
    }

    pub(crate) async fn wordpress(&self, req: WpRequest) -> Result<WpResponse> {
        match req {
            WpRequest::Install {
                owner,
                dir,
                url,
                title,
                admin_user,
                admin_email,
                admin_password,
                db_name,
                db_user,
                db_password,
                locale,
            } => {
                validate::unix_user(&owner)?;
                validate::path_within(&dir, &format!("/home/{owner}"))?;
                validate::quoted_text(&title, 100)?;
                validate::db_ident(&db_name)?;
                validate::db_ident(&db_user)?;
                validate::db_password(&db_password)?;
                validate::db_password(&admin_password)?;
                if !site_url_ok(&url) || !user_ok(&admin_user) || !email_ok(&admin_email) || !locale_ok(&locale) {
                    return Err(Error::invalid("the address, administrator or language is not valid"));
                }
                let mut log = String::new();
                for cmd in [Self::wp(&owner, &dir, &["core", "download", &format!("--locale={locale}"), "--skip-content"])] {
                    let out = self.runner.run(&cmd).await?;
                    if !out.success {
                        return Err(Error::Unavailable(format!("wp core download failed: {}", tail(&out.combined(), 500))));
                    }
                    log.push_str(&out.combined());
                }
                // the database password is read from stdin, not given as an argument
                let config = Self::wp(
                    &owner,
                    &dir,
                    &[
                        "config",
                        "create",
                        &format!("--dbname={db_name}"),
                        &format!("--dbuser={db_user}"),
                        "--prompt=dbpass",
                        "--skip-check",
                    ],
                )
                .stdin(format!("{db_password}\n"));
                let out = self.runner.run(&config).await?;
                if !out.success {
                    return Err(Error::Internal(format!("wp config create failed: {}", tail(&out.stderr, 400))));
                }
                let install = Self::wp(
                    &owner,
                    &dir,
                    &[
                        "core",
                        "install",
                        &format!("--url={url}"),
                        &format!("--title={title}"),
                        &format!("--admin_user={admin_user}"),
                        &format!("--admin_email={admin_email}"),
                        "--prompt=admin_password",
                        "--skip-email",
                    ],
                )
                .stdin(format!("{admin_password}\n"));
                let out = self.runner.run(&install).await?;
                if !out.success {
                    return Err(Error::Internal(format!("wp core install failed: {}", tail(&out.stderr, 400))));
                }
                log.push_str(&out.stdout);
                Ok(WpResponse::Done { output: tail(&log, 1500) })
            }
            WpRequest::Status { owner, dir } => {
                validate::unix_user(&owner)?;
                validate::path_within(&dir, &format!("/home/{owner}"))?;
                let installed = self.runner.run(&Self::wp(&owner, &dir, &["core", "is-installed"])).await?.success;
                if !installed && !self.dry_run {
                    return Ok(WpResponse::Status { installed: false, version: None, core_update: None, plugins: Vec::new() });
                }
                let version = self.runner.run(&Self::wp(&owner, &dir, &["core", "version"])).await?;
                let update = self.runner.run(&Self::wp(&owner, &dir, &["core", "check-update", "--format=json"])).await?;
                let plugins = self
                    .runner
                    .run(&Self::wp(&owner, &dir, &["plugin", "list", "--fields=name,status,version,update", "--format=json"]))
                    .await?;
                Ok(WpResponse::Status {
                    installed: true,
                    version: Some(version.stdout.trim().to_string()).filter(|v| !v.is_empty()),
                    core_update: parse_core_update(&update.stdout),
                    plugins: parse_plugins(&plugins.stdout),
                })
            }
            WpRequest::Update { owner, dir } => {
                validate::unix_user(&owner)?;
                validate::path_within(&dir, &format!("/home/{owner}"))?;
                let mut log = String::new();
                for args in
                    [vec!["core", "update"], vec!["plugin", "update", "--all"], vec!["theme", "update", "--all"], vec!["core", "update-db"]]
                {
                    let out = self.runner.run(&Self::wp(&owner, &dir, &args)).await?;
                    if !out.success {
                        return Err(Error::Internal(format!("wp {} failed: {}", args.join(" "), tail(&out.combined(), 400))));
                    }
                    log.push_str(&out.stdout);
                }
                Ok(WpResponse::Done { output: tail(&log, 1500) })
            }
            WpRequest::ResetPassword { owner, dir, user, password } => {
                validate::unix_user(&owner)?;
                validate::path_within(&dir, &format!("/home/{owner}"))?;
                validate::db_password(&password)?;
                if !user_ok(&user) {
                    return Err(Error::invalid("the user name is not valid"));
                }
                self.run_ok(Self::wp(&owner, &dir, &["user", "update", &user, "--prompt=user_pass"]).stdin(format!("{password}\n")))
                    .await?;
                Ok(WpResponse::Done { output: String::new() })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wp_cli_json_is_parsed() {
        assert_eq!(parse_core_update(r#"[{"version":"6.7.2","update_type":"minor"}]"#).as_deref(), Some("6.7.2"));
        assert_eq!(parse_core_update("[]"), None);
        assert_eq!(parse_core_update("Success: WordPress is at the latest version."), None);
        let p = parse_plugins(r#"[{"name":"akismet","status":"active","version":"5.3","update":"available"}]"#);
        assert_eq!((p[0].name.as_str(), p[0].update.as_str()), ("akismet", "available"));
        assert!(parse_plugins("not json").is_empty());
    }

    #[test]
    fn inputs_are_checked() {
        assert!(user_ok("admin") && !user_ok("a") && !user_ok("ad min") && !user_ok("a;b;c"));
        assert!(locale_ok("en_US") && locale_ok("ru_RU") && locale_ok("de") && !locale_ok("EN_us") && !locale_ok("en_US; id"));
        assert!(site_url_ok("https://blog.example.com") && !site_url_ok("javascript:alert(1)") && !site_url_ok("https://a b.com"));
    }
}
