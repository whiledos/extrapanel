//! Offsite backups with restic: encrypted, deduplicated snapshots of the sites' home directories and
//! database dumps, in a local directory, over SFTP or in S3-compatible storage.
//!
//! The repository password and storage keys arrive per request and are handed to restic in its
//! environment, never in arguments, so they stay out of process lists, the audit log and job output.

use std::path::PathBuf;

use xp_core::{Error, Result, validate};
use xp_rpc::{DbEngine, ResticAccess, ResticRepo, ResticRequest, ResticResponse, ResticSnapshot};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::{system_root, tail};

fn engine_label(e: DbEngine) -> &'static str {
    match e {
        DbEngine::Mysql => "mysql",
        DbEngine::Postgres => "postgres",
    }
}

/// `latest` or a snapshot id.
fn snapshot_ok(s: &str) -> bool {
    s == "latest" || ((8..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// restic's `snapshots --json` output.
fn parse_snapshots(json: &str) -> Vec<ResticSnapshot> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    let mut out: Vec<ResticSnapshot> = items
        .iter()
        .map(|v| ResticSnapshot {
            id: v
                .get("short_id")
                .and_then(|x| x.as_str())
                .unwrap_or_else(|| v.get("id").and_then(|x| x.as_str()).unwrap_or_default())
                .to_string(),
            time: text(v, "time"),
            hostname: text(v, "hostname"),
            paths: v
                .get("paths")
                .and_then(|p| p.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        })
        .collect();
    out.sort_by(|a, b| b.time.cmp(&a.time));
    out
}

impl AgentHandler {
    fn restic_key(&self) -> PathBuf {
        system_root(self).join("etc/extrapanel/restic_ed25519")
    }

    /// `restic -r <repo> <args>` with the secrets in the environment.
    fn restic(&self, access: &ResticAccess, args: &[&str], timeout: u64) -> Result<Command> {
        access.repo.validate()?;
        if access.password.len() < 8 || access.password.len() > 200 || access.password.chars().any(char::is_control) {
            return Err(Error::invalid("the repository password must be 8-200 characters"));
        }
        let mut full: Vec<String> = vec!["-r".into(), access.repo.url(), "--no-lock".into()];
        if let ResticRepo::Sftp { port, .. } = &access.repo {
            let key = self.restic_key();
            full.push("-o".into());
            full.push(format!("sftp.args=-p {port} -i {} -o StrictHostKeyChecking=accept-new -o BatchMode=yes", key.display()));
        }
        // `--no-lock` is only for read-only commands
        if args.first().is_some_and(|a| matches!(*a, "init" | "backup" | "forget" | "restore")) {
            full.retain(|a| a != "--no-lock");
        }
        full.extend(args.iter().map(|s| s.to_string()));
        let mut cmd = Command::with_args("restic", full).timeout(timeout).env("RESTIC_PASSWORD", &access.password);
        if let ResticRepo::S3 { .. } = &access.repo {
            let (Some(id), Some(secret)) = (&access.s3_key_id, &access.s3_secret) else {
                return Err(Error::invalid("S3 storage needs an access key ID and a secret key"));
            };
            let ok = |s: &str| !s.is_empty() && s.len() <= 200 && s.bytes().all(|b| b.is_ascii_graphic());
            if !ok(id) || !ok(secret) {
                return Err(Error::invalid("the storage keys contain characters that are not allowed"));
            }
            cmd = cmd.env("AWS_ACCESS_KEY_ID", id).env("AWS_SECRET_ACCESS_KEY", secret);
        }
        // restic's cache belongs with the panel's state, not in root's home
        Ok(cmd.env("RESTIC_CACHE_DIR", &system_root(self).join("var/cache/extrapanel/restic").display().to_string()))
    }

    pub(crate) async fn restic_op(&self, req: ResticRequest) -> Result<ResticResponse> {
        match req {
            ResticRequest::Init { access } => {
                let out = self.runner.run(&self.restic(&access, &["init"], 300)?).await?;
                let text = out.combined();
                if !out.success && !text.contains("already") {
                    return Err(Error::Unavailable(format!("could not create the repository: {}", tail(&text, 600))));
                }
                Ok(ResticResponse::Done { output: tail(&text, 600) })
            }
            ResticRequest::PublicKey => {
                let key = self.restic_key();
                if !key.exists() {
                    if let Some(dir) = key.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    self.run_ok(Command::new(
                        "ssh-keygen",
                        &["-q", "-t", "ed25519", "-N", "", "-C", "extrapanel-restic", "-f", &key.display().to_string()],
                    ))
                    .await?;
                }
                let public_key = std::fs::read_to_string(key.with_extension("pub"))
                    .unwrap_or_else(|_| if self.dry_run { "ssh-ed25519 AAAA dry-run".into() } else { String::new() });
                if public_key.is_empty() {
                    return Err(Error::Unavailable("the SSH key could not be read".into()));
                }
                Ok(ResticResponse::Key { public_key: public_key.trim().to_string() })
            }
            ResticRequest::Backup { access, owners, databases } => {
                if owners.is_empty() && databases.is_empty() {
                    return Err(Error::invalid("nothing to back up"));
                }
                if owners.len() > 500 || databases.len() > 500 {
                    return Err(Error::invalid("too many items"));
                }
                let mut targets: Vec<String> = Vec::new();
                for o in &owners {
                    validate::unix_user(o)?;
                    targets.push(format!("/home/{o}"));
                }
                let dumps = self.dump_databases(&databases).await?;
                if !databases.is_empty() {
                    targets.push(dumps.display().to_string());
                }
                let mut args: Vec<&str> = vec!["backup", "--tag", "extrapanel", "--exclude-caches", "--one-file-system"];
                args.extend(targets.iter().map(String::as_str));
                let out = self.runner.run(&self.restic(&access, &args, 14_400)?).await;
                // dumps are plain text copies of the databases: they never outlive the run
                let _ = std::fs::remove_dir_all(&dumps);
                let out = out?;
                if !out.success {
                    return Err(Error::Internal(format!("restic backup failed: {}", tail(&out.combined(), 800))));
                }
                Ok(ResticResponse::Done { output: tail(&out.combined(), 600) })
            }
            ResticRequest::Snapshots { access } => {
                let out = self.runner.run(&self.restic(&access, &["snapshots", "--json"], 300)?).await?;
                if !out.success {
                    return Err(Error::Unavailable(format!("could not read the repository: {}", tail(&out.combined(), 600))));
                }
                Ok(ResticResponse::Snapshots { snapshots: parse_snapshots(&out.stdout) })
            }
            ResticRequest::Forget { access, keep_daily, keep_weekly, keep_monthly } => {
                if keep_daily.max(keep_weekly).max(keep_monthly) == 0 || keep_daily > 3650 || keep_weekly > 520 || keep_monthly > 120 {
                    return Err(Error::invalid("keep at least one snapshot (up to 3650 daily, 520 weekly, 120 monthly)"));
                }
                let (d, w, m) = (keep_daily.to_string(), keep_weekly.to_string(), keep_monthly.to_string());
                let args = ["forget", "--tag", "extrapanel", "--keep-daily", &d, "--keep-weekly", &w, "--keep-monthly", &m, "--prune"];
                let out = self.runner.run(&self.restic(&access, &args, 7200)?).await?;
                if !out.success {
                    return Err(Error::Internal(format!("restic forget failed: {}", tail(&out.combined(), 800))));
                }
                Ok(ResticResponse::Done { output: tail(&out.combined(), 600) })
            }
            ResticRequest::Check { access } => {
                let out = self.runner.run(&self.restic(&access, &["check", "--read-data-subset=5%"], 7200)?).await?;
                if !out.success {
                    return Err(Error::Internal(format!("the repository check found problems: {}", tail(&out.combined(), 800))));
                }
                Ok(ResticResponse::Done { output: tail(&out.combined(), 600) })
            }
            ResticRequest::Restore { access, snapshot, owner } => {
                validate::unix_user(&owner)?;
                if !snapshot_ok(&snapshot) {
                    return Err(Error::invalid("not a snapshot id"));
                }
                let include = format!("/home/{owner}");
                let args = ["restore", snapshot.as_str(), "--target", "/", "--include", include.as_str(), "--verify"];
                let out = self.runner.run(&self.restic(&access, &args, 14_400)?).await?;
                if !out.success {
                    return Err(Error::Internal(format!("restic restore failed: {}", tail(&out.combined(), 800))));
                }
                Ok(ResticResponse::Done { output: tail(&out.combined(), 600) })
            }
        }
    }

    /// Writes a dump of each database into a private directory and returns it.
    async fn dump_databases(&self, databases: &[(DbEngine, String)]) -> Result<PathBuf> {
        let dir = system_root(self).join("var/backups/extrapanel/dumps");
        if databases.is_empty() {
            return Ok(dir);
        }
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        if databases.iter().any(|(e, _)| *e == DbEngine::Postgres) {
            // pg_dump runs as the postgres account and writes here
            self.run_ok(Command::new("chgrp", &["postgres", &dir.display().to_string()])).await?;
            self.run_ok(Command::new("chmod", &["0770", &dir.display().to_string()])).await?;
        }
        for (engine, name) in databases {
            validate::db_ident(name)?;
            let file = dir.join(format!("{}-{name}.sql", engine_label(*engine))).display().to_string();
            match engine {
                DbEngine::Mysql => {
                    self.run_ok(
                        Command::new(
                            "mysqldump",
                            &["--single-transaction", "--quick", "--routines", "--events", &format!("--result-file={file}"), name],
                        )
                        .timeout(7200),
                    )
                    .await?
                }
                DbEngine::Postgres => {
                    self.run_ok(
                        Command::new("runuser", &["-u", "postgres", "--", "pg_dump", "--no-owner", "-f", &file, name]).timeout(7200),
                    )
                    .await?
                }
            }
        }
        Ok(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_are_read_newest_first() {
        let json = r#"[{"id":"aaaaaaaaaaaa","short_id":"aaaaaaaa","time":"2026-11-17T03:00:01Z","hostname":"srv","paths":["/home/shop"]},
                       {"short_id":"bbbbbbbb","time":"2026-11-18T03:00:01Z","hostname":"srv","paths":["/home/shop","/var/backups/extrapanel/dumps"]}]"#;
        let s = parse_snapshots(json);
        assert_eq!((s[0].id.as_str(), s[1].id.as_str()), ("bbbbbbbb", "aaaaaaaa"));
        assert_eq!(s[0].paths.len(), 2);
        assert!(parse_snapshots("not json").is_empty());
    }

    #[test]
    fn snapshot_ids_are_hex_or_latest() {
        assert!(snapshot_ok("latest") && snapshot_ok("0123abcd") && snapshot_ok(&"f".repeat(64)));
        for bad in ["", "abc", "../x", "latest; reboot", "zzzzzzzz", "--help"] {
            assert!(!snapshot_ok(bad), "{bad}");
        }
    }
}
