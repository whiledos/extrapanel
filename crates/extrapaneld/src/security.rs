//! Read-only hardening checks and fail2ban status.

use std::path::Path;

use xp_core::{Result, validate};
use xp_rpc::{CheckStatus, Jail, ScanFinding, SecurityCheck, SecurityRequest, SecurityResponse};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::system_root;

/// Added to a quarantined file's name.
pub(crate) const QUARANTINE_SUFFIX: &str = ".xp-quarantine";
const MAX_FINDINGS: usize = 200;

/// Code shapes that web shells and droppers share. Plain `grep -E` patterns, matched against PHP files.
const WEBSHELL_PATTERNS: &[(&str, &str)] = &[
    ("Heuristic.PHP.EvalDecode", r"eval[[:space:]]*\([[:space:]]*(base64_decode|gzinflate|gzuncompress|str_rot13)[[:space:]]*\("),
    (
        "Heuristic.PHP.RequestToShell",
        r"(system|shell_exec|passthru|exec|popen|proc_open)[[:space:]]*\([[:space:]]*\$_(GET|POST|REQUEST|COOKIE)",
    ),
    ("Heuristic.PHP.AssertRequest", r"assert[[:space:]]*\([[:space:]]*\$_(GET|POST|REQUEST|COOKIE)"),
    ("Heuristic.PHP.PregEval", r"preg_replace[[:space:]]*\([[:space:]]*.[^,]*/e.[[:space:]]*,"),
    ("Heuristic.PHP.RequestCall", r"\$_(GET|POST|REQUEST|COOKIE)\[[^]]+\][[:space:]]*\([[:space:]]*\$_(GET|POST|REQUEST|COOKIE)"),
];

/// `(home, path)` when `path` is inside the owner's home (and is not the home itself).
fn site_file(owner: &str, path: &str) -> Result<(String, String)> {
    validate::unix_user(owner)?;
    let home = format!("/home/{owner}");
    validate::path_within(path, &home)?;
    if path.trim_end_matches('/') == home || path.contains('\n') || path.contains('\0') {
        return Err(xp_core::Error::invalid("choose a file inside the site's directory"));
    }
    Ok((home, path.to_string()))
}

fn check(id: &str, status: CheckStatus, detail: impl Into<String>) -> SecurityCheck {
    SecurityCheck { id: id.into(), status, detail: detail.into() }
}

/// The last value of an `sshd_config` keyword across the main file and its drop-ins. sshd uses the *first*
/// occurrence, so drop-ins (read first through `Include`) win over the main file.
pub(crate) fn sshd_value(root: &Path, key: &str) -> Option<String> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("etc/ssh/sshd_config.d"))
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "conf")).collect())
        .unwrap_or_default();
    files.sort();
    files.push(root.join("etc/ssh/sshd_config"));
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
            let mut parts = line.split_whitespace();
            if parts.next().is_some_and(|k| k.eq_ignore_ascii_case(key)) {
                return parts.next().map(|v| v.to_ascii_lowercase());
            }
        }
    }
    None
}

/// Ports listening on every interface, from `ss -H -ltn` output.
pub(crate) fn public_ports(ss: &str) -> Vec<u16> {
    let mut ports: Vec<u16> = ss
        .lines()
        .filter_map(|l| l.split_whitespace().nth(3))
        .filter(|addr| addr.starts_with("0.0.0.0:") || addr.starts_with("*:") || addr.starts_with("[::]:"))
        .filter_map(|addr| addr.rsplit(':').next()?.parse().ok())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

fn parse_jail(name: &str, text: &str) -> Jail {
    let num = |label: &str| text.lines().find_map(|l| l.split_once(label).and_then(|(_, v)| v.trim().parse::<u32>().ok())).unwrap_or(0);
    let ips = text
        .lines()
        .find_map(|l| l.split_once("Banned IP list:").map(|(_, v)| v.split_whitespace().map(String::from).collect::<Vec<_>>()))
        .unwrap_or_default();
    Jail { name: name.into(), currently_banned: num("Currently banned:"), total_banned: num("Total banned:"), banned_ips: ips }
}

impl AgentHandler {
    pub(crate) async fn security(&self, req: SecurityRequest) -> Result<SecurityResponse> {
        match req {
            SecurityRequest::Audit => Ok(SecurityResponse::Audit { checks: self.audit().await? }),
            SecurityRequest::Fail2banStatus => {
                let status = self.runner.run(&Command::new("fail2ban-client", &["status"])).await?;
                if !status.success && !self.dry_run {
                    return Ok(SecurityResponse::Fail2ban { running: false, jails: Vec::new() });
                }
                let names: Vec<String> = status
                    .stdout
                    .lines()
                    .find_map(|l| {
                        l.split_once("Jail list:")
                            .map(|(_, v)| v.split(',').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect())
                    })
                    .unwrap_or_default();
                let mut jails = Vec::new();
                for name in names.iter().filter(|n| validate::slug(n).is_ok()) {
                    let out = self.runner.run(&Command::new("fail2ban-client", &["status", name])).await?;
                    jails.push(parse_jail(name, &out.stdout));
                }
                Ok(SecurityResponse::Fail2ban { running: true, jails })
            }
            SecurityRequest::Notify { url, text } => {
                validate::webhook_url(&url)?;
                if text.len() > 2000 {
                    return Err(xp_core::Error::invalid("the message is too long"));
                }
                let body = serde_json::json!({ "text": text, "content": text }).to_string();
                let out = self
                    .runner
                    .run(
                        &Command::new(
                            "curl",
                            &[
                                "-fsS",
                                "--max-time",
                                "15",
                                "-X",
                                "POST",
                                "-H",
                                "content-type: application/json",
                                "--data-binary",
                                "@-",
                                &url,
                            ],
                        )
                        .stdin(body),
                    )
                    .await?;
                if !out.success {
                    return Err(xp_core::Error::Unavailable(format!(
                        "the webhook did not accept the message: {}",
                        crate::ops::tail(&out.stderr, 200)
                    )));
                }
                Ok(SecurityResponse::Done)
            }
            SecurityRequest::Unban { ip } => {
                validate::ip_or_cidr(&ip)?;
                self.run_ok(Command::new("fail2ban-client", &["unban", &ip])).await?;
                Ok(SecurityResponse::Done)
            }
            SecurityRequest::Scan { owner } => self.scan(&owner).await,
            SecurityRequest::Quarantine { owner, path } => {
                let (_, path) = site_file(&owner, &path)?;
                if path.ends_with(QUARANTINE_SUFFIX) {
                    return Err(xp_core::Error::Conflict("that file is already in quarantine".into()));
                }
                let target = format!("{path}{QUARANTINE_SUFFIX}");
                self.as_owner(&owner, &["mv", "--", &path, &target]).await?;
                self.as_owner(&owner, &["chmod", "000", "--", &target]).await?;
                Ok(SecurityResponse::Done)
            }
            SecurityRequest::Unquarantine { owner, path } => {
                let (_, path) = site_file(&owner, &path)?;
                let Some(original) = path.strip_suffix(QUARANTINE_SUFFIX) else {
                    return Err(xp_core::Error::invalid("that file is not in quarantine"));
                };
                self.as_owner(&owner, &["chmod", "644", "--", &path]).await?;
                self.as_owner(&owner, &["mv", "--", &path, original]).await?;
                Ok(SecurityResponse::Done)
            }
        }
    }

    /// Runs `argv` as the site's own account, so it can only touch what that account can.
    async fn as_owner(&self, owner: &str, argv: &[&str]) -> Result<()> {
        let mut args = vec!["-u", owner, "--"];
        args.extend_from_slice(argv);
        self.run_ok(Command::new("runuser", &args)).await
    }

    async fn scan(&self, owner: &str) -> Result<SecurityResponse> {
        validate::unix_user(owner)?;
        let home = format!("/home/{owner}");
        let mut findings: Vec<ScanFinding> = Vec::new();
        let mut engine = String::from("heuristics");

        let clam = self.runner.run(&Command::new("clamscan", &["--version"])).await?;
        if clam.success {
            engine = "clamav + heuristics".into();
            let out = self
                .runner
                .run(
                    &Command::new(
                        "clamscan",
                        &[
                            "-r",
                            "-i",
                            "--no-summary",
                            "--max-filesize=25M",
                            "--max-scansize=200M",
                            "--exclude-dir=node_modules",
                            "--",
                            &home,
                        ],
                    )
                    .timeout(3600),
                )
                .await?;
            // exit status 1 means "found something"; only >1 is a failure
            for line in out.stdout.lines() {
                if let Some((path, rest)) = line.rsplit_once(": ") {
                    if let Some(sig) = rest.strip_suffix(" FOUND") {
                        findings.push(ScanFinding { path: path.to_string(), signature: sig.to_string() });
                    }
                }
            }
        }

        for (signature, pattern) in WEBSHELL_PATTERNS {
            let out = self
                .runner
                .run(
                    &Command::new(
                        "grep",
                        &[
                            "-rIlE",
                            "--include=*.php",
                            "--include=*.phtml",
                            "--include=*.php5",
                            "--include=*.phar",
                            "--exclude-dir=node_modules",
                            "--exclude-dir=.git",
                            "-e",
                            pattern,
                            "--",
                            &home,
                        ],
                    )
                    .timeout(900),
                )
                .await?;
            for path in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty() && !l.ends_with(QUARANTINE_SUFFIX)) {
                findings.push(ScanFinding { path: path.to_string(), signature: (*signature).to_string() });
            }
        }
        findings.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.signature.cmp(&b.signature)));
        findings.dedup();
        let truncated = findings.len() > MAX_FINDINGS;
        findings.truncate(MAX_FINDINGS);
        Ok(SecurityResponse::Scan { engine, findings, truncated })
    }

    async fn audit(&self) -> Result<Vec<SecurityCheck>> {
        let root = system_root(self);
        let mut out = Vec::new();

        match sshd_value(&root, "permitrootlogin").as_deref() {
            Some("yes") => out.push(check("ssh_root", CheckStatus::Fail, "root can log in over SSH with a password")),
            Some(v) => out.push(check("ssh_root", CheckStatus::Ok, format!("PermitRootLogin {v}"))),
            None => out.push(check("ssh_root", CheckStatus::Ok, "PermitRootLogin keeps the safe default (keys only)")),
        }
        match sshd_value(&root, "passwordauthentication").as_deref() {
            Some("no") => out.push(check("ssh_password", CheckStatus::Ok, "SSH logins need a key")),
            _ => out.push(check("ssh_password", CheckStatus::Warn, "SSH accepts passwords; keys only is safer")),
        }

        let ufw = self.runner.run(&Command::new("ufw", &["status"])).await?;
        let active = ufw.stdout.contains("Status: active");
        out.push(check(
            "firewall",
            if active { CheckStatus::Ok } else { CheckStatus::Warn },
            if active { "ufw is active" } else { "no firewall is active" },
        ));

        let f2b = self.runner.run(&Command::new("systemctl", &["is-active", "fail2ban.service"])).await?;
        let running = f2b.stdout.trim() == "active";
        out.push(check(
            "fail2ban",
            if running { CheckStatus::Ok } else { CheckStatus::Warn },
            if running { "fail2ban is running" } else { "fail2ban is not running: repeated login attempts are not blocked" },
        ));

        let upg = self.runner.run(&Command::new("apt-get", &["-s", "-q", "upgrade"]).timeout(120)).await?;
        let pending = upg.stdout.lines().filter(|l| l.starts_with("Inst ")).count();
        out.push(check(
            "updates",
            if pending == 0 { CheckStatus::Ok } else { CheckStatus::Warn },
            format!("{pending} package update(s) waiting"),
        ));

        let auto = self.runner.run(&Command::new("dpkg-query", &["-W", "-f=${Status}", "unattended-upgrades"])).await?;
        let has_auto = auto.stdout.contains("install ok installed");
        out.push(check(
            "auto_updates",
            if has_auto { CheckStatus::Ok } else { CheckStatus::Warn },
            if has_auto { "security updates install themselves" } else { "unattended-upgrades is not installed" },
        ));

        let ss = self.runner.run(&Command::new("ss", &["-H", "-ltn"])).await?;
        let ports = public_ports(&ss.stdout);
        let exposed: Vec<String> = ports.iter().filter(|p| matches!(p, 3306 | 5432 | 6379 | 27017 | 11211)).map(u16::to_string).collect();
        if exposed.is_empty() {
            out.push(check(
                "open_ports",
                CheckStatus::Info,
                format!("listening on all interfaces: {}", ports.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")),
            ));
        } else {
            out.push(check(
                "open_ports",
                CheckStatus::Fail,
                format!("database or cache ports reachable from outside: {}", exposed.join(", ")),
            ));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sshd_dropins_win_over_the_main_file() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("etc/ssh");
        std::fs::create_dir_all(ssh.join("sshd_config.d")).unwrap();
        std::fs::write(ssh.join("sshd_config"), "# comment\nPermitRootLogin yes\nPasswordAuthentication yes\n").unwrap();
        assert_eq!(sshd_value(dir.path(), "permitrootlogin").as_deref(), Some("yes"));
        std::fs::write(ssh.join("sshd_config.d/10-hardening.conf"), "PermitRootLogin no\n").unwrap();
        assert_eq!(sshd_value(dir.path(), "PermitRootLogin").as_deref(), Some("no"));
        assert_eq!(sshd_value(dir.path(), "x11forwarding"), None);
    }

    #[test]
    fn only_wildcard_listeners_count_as_public() {
        let ss = "LISTEN 0 128 0.0.0.0:22 0.0.0.0:*\nLISTEN 0 80 127.0.0.1:3306 0.0.0.0:*\nLISTEN 0 511 *:80 *:*\nLISTEN 0 128 [::]:22 [::]:*\nLISTEN 0 1 0.0.0.0:6379 0.0.0.0:*\n";
        assert_eq!(public_ports(ss), [22, 80, 6379]);
    }

    #[test]
    fn jail_output_is_parsed() {
        let text = "Status for the jail: sshd\n|- Filter\n|  |- Currently failed:\t0\n`- Actions\n   |- Currently banned:\t2\n   |- Total banned:\t9\n   `- Banned IP list:\t1.2.3.4 5.6.7.8\n";
        let j = parse_jail("sshd", text);
        assert_eq!((j.currently_banned, j.total_banned, j.banned_ips.len()), (2, 9, 2));
    }
}
