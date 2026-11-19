//! Self-update from signed releases.
//!
//! A release is a tarball listed in `SHA256SUMS`, which carries an Ed25519 signature (`SHA256SUMS.sig`).
//! The agent verifies that signature with the public key the installer stored in `/etc/extrapanel`,
//! then the tarball's checksum, and only then unpacks it next to the running release and flips the
//! `current` symlink, exactly like the installer does. The services restart a few seconds later.
//!
//! A marker file records the switch. After the restart the *new* agent watches the panel; if the panel does
//! not stay up, it switches back by itself.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use xp_core::{Error, Result, now_ts};
use xp_rpc::{LEGACY_UPDATE_URL, UpdateRequest, UpdateResponse, is_newer, parse_version};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::{system_root, tail};

fn arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("amd64"),
        "aarch64" => Ok("arm64"),
        other => Err(Error::Unavailable(format!("no releases are built for {other}"))),
    }
}

/// The project's old Forgejo release source (`https://host/owner/repo`) as `(api url, repository url)`.
/// Any other address, the default included, is a mirror with the `releases/<channel>/latest` layout.
fn forgejo(base_url: &str) -> Option<(String, String)> {
    let repo = base_url.trim_end_matches('/');
    if repo != LEGACY_UPDATE_URL {
        return None;
    }
    let rest = repo.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    Some((format!("https://{host}/api/v1/repos/{path}"), repo.to_string()))
}

/// `v0.1.2` of the first release in a Forgejo release list, as `0.1.2`.
fn latest_tag(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let tag = v.get(0)?.get("tag_name")?.as_str()?;
    Some(tag.strip_prefix('v').unwrap_or(tag).to_string())
}

impl AgentHandler {
    fn opt(&self) -> PathBuf {
        system_root(self).join("opt/extrapanel")
    }

    fn marker(&self) -> PathBuf {
        system_root(self).join("var/lib/extrapanel/update-pending")
    }

    async fn fetch(&self, url: &str, dest: &Path) -> Result<()> {
        let args = [
            "-fsSL",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--retry",
            "3",
            "--connect-timeout",
            "15",
            "--max-time",
            "900",
            "-o",
            &dest.display().to_string(),
            url,
        ];
        let out = self.runner.run(&Command::new("curl", &args).timeout(1000)).await?;
        if out.success { Ok(()) } else { Err(Error::Unavailable(format!("download failed ({url}): {}", tail(&out.stderr, 200)))) }
    }

    /// Makes `current` point at `version` and restarts the services a few seconds from now, so the
    /// answer to the request that asked for it can still be sent.
    async fn switch_to(&self, version: &str) -> Result<()> {
        let opt = self.opt();
        let release = opt.join("releases").join(version);
        self.run_ok(Command::new("ln", &["-sfn", &release.display().to_string(), &opt.join("current.new").display().to_string()])).await?;
        self.run_ok(Command::new(
            "mv",
            &["-T", &opt.join("current.new").display().to_string(), &opt.join("current").display().to_string()],
        ))
        .await?;
        let unit = format!("xp-restart-{}", now_ts());
        self.run_ok(Command::new(
            "systemd-run",
            &["--on-active=3", &format!("--unit={unit}"), "systemctl", "restart", "extrapaneld.service", "extrapanel.service"],
        ))
        .await
    }

    pub(crate) async fn update(&self, req: UpdateRequest) -> Result<UpdateResponse> {
        req.validate()?;
        let current = xp_core::VERSION.to_string();
        match req {
            UpdateRequest::Check { channel, base_url } => {
                let dir = system_root(self).join("var/lib/extrapanel/update");
                std::fs::create_dir_all(&dir)?;
                let file = dir.join("latest");
                let latest = if let Some((api, _)) = forgejo(&base_url) {
                    // newest published release; the stable channel skips pre-releases
                    let filter = if channel == "stable" { "draft=false&pre-release=false" } else { "draft=false" };
                    self.fetch(&format!("{api}/releases?limit=1&{filter}"), &file).await?;
                    let text = std::fs::read_to_string(&file).unwrap_or_default();
                    let _ = std::fs::remove_file(&file);
                    latest_tag(&text).unwrap_or_default()
                } else {
                    self.fetch(&format!("{}/releases/{channel}/latest", base_url.trim_end_matches('/')), &file).await?;
                    let v = std::fs::read_to_string(&file).map(|s| s.trim().to_string()).unwrap_or_default();
                    let _ = std::fs::remove_file(&file);
                    v
                };
                if latest.is_empty() && self.dry_run {
                    return Ok(UpdateResponse::Check { current: current.clone(), latest: current, newer: false });
                }
                if parse_version(&latest).is_none() {
                    return Err(Error::Unavailable("the update server answered with something that is not a version".into()));
                }
                let newer = is_newer(&latest, &current);
                Ok(UpdateResponse::Check { current, latest, newer })
            }
            UpdateRequest::Apply { channel, base_url, version } => {
                if self.marker().exists() {
                    return Err(Error::Conflict("the previous update has not been confirmed yet; wait for it to finish".into()));
                }
                if !is_newer(&version, &current) {
                    return Err(Error::invalid(format!("{version} is not newer than the running {current}; use rollback to go back")));
                }
                let _ = channel;
                let base = match forgejo(&base_url) {
                    Some((_, repo)) => format!("{repo}/releases/download/v{version}"),
                    None => format!("{}/releases/{version}", base_url.trim_end_matches('/')),
                };
                let tarball = format!("extrapanel-{version}-linux-{}.tar.gz", arch()?);
                let work = system_root(self).join("var/lib/extrapanel/update").join(&version);
                let _ = std::fs::remove_dir_all(&work);
                std::fs::create_dir_all(&work)?;
                let result = self.apply_in(&work, &base, &tarball, &version, &current).await;
                let _ = std::fs::remove_dir_all(&work);
                result?;
                Ok(UpdateResponse::Scheduled { from: current, to: version })
            }
            UpdateRequest::Rollback => {
                let to = self.previous_release(&current)?;
                self.switch_to(&to).await?;
                let _ = std::fs::remove_file(self.marker());
                Ok(UpdateResponse::RolledBack { to })
            }
        }
    }

    async fn apply_in(&self, work: &Path, base: &str, tarball: &str, version: &str, current: &str) -> Result<()> {
        let (sums, sig, archive) = (work.join("SHA256SUMS"), work.join("SHA256SUMS.sig"), work.join(tarball));
        self.fetch(&format!("{base}/SHA256SUMS"), &sums).await?;
        self.fetch(&format!("{base}/SHA256SUMS.sig"), &sig).await?;
        self.fetch(&format!("{base}/{tarball}"), &archive).await?;

        // 1. the checksum list must be signed by the release key
        let pubkey = system_root(self).join("etc/extrapanel/release.pub");
        if !pubkey.exists() && !self.dry_run {
            return Err(Error::Unavailable(
                "this installation has no release public key (/etc/extrapanel/release.pub); reinstall with the current installer".into(),
            ));
        }
        let verify = self
            .runner
            .run(&Command::new(
                "openssl",
                &[
                    "pkeyutl",
                    "-verify",
                    "-pubin",
                    "-inkey",
                    &pubkey.display().to_string(),
                    "-rawin",
                    "-in",
                    &sums.display().to_string(),
                    "-sigfile",
                    &sig.display().to_string(),
                ],
            ))
            .await?;
        if !verify.success {
            return Err(Error::Forbidden("the signature of this release does not verify; it was not installed".into()));
        }
        // 2. the signed list must vouch for exactly this tarball
        let listed = std::fs::read_to_string(&sums).unwrap_or_default().lines().find_map(|l| {
            let mut p = l.split_whitespace();
            let (hash, name) = (p.next()?, p.next()?.trim_start_matches('*'));
            (name == tarball).then(|| hash.to_ascii_lowercase())
        });
        match listed {
            Some(expected) => {
                let actual = hex::encode(Sha256::digest(std::fs::read(&archive)?));
                if actual != expected {
                    return Err(Error::Forbidden("the download does not match the signed checksum; it was not installed".into()));
                }
            }
            None if self.dry_run => {}
            None => return Err(Error::Forbidden(format!("{tarball} is not in the signed checksum list"))),
        }

        // 3. unpack next to the running release
        let opt = self.opt();
        let staging = opt.join("releases").join(format!("{version}.new"));
        let release = opt.join("releases").join(version);
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        self.run_ok(Command::new("tar", &["-xzf", &archive.display().to_string(), "-C", &staging.display().to_string()]).timeout(300))
            .await?;
        if !self.dry_run {
            for f in ["extrapanel", "extrapaneld", "xp", "systemd/extrapanel.service", "systemd/extrapaneld.service"] {
                if !staging.join(f).is_file() {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(Error::invalid(format!("the release archive is incomplete: {f} is missing")));
                }
            }
        }
        // the archive's top directory may carry mode 0700 (a temporary directory at packaging time); the panel runs as
        // another user and has to traverse it
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))?;
        }
        let _ = std::fs::remove_dir_all(&release);
        std::fs::rename(&staging, &release)?;

        // 4. unit files, then the switch; the marker lets the new agent confirm or undo it
        for unit in ["extrapaneld.service", "extrapanel.service"] {
            let from = release.join("systemd").join(unit);
            if from.exists() || self.dry_run {
                self.run_ok(Command::new(
                    "install",
                    &[
                        "-m",
                        "0644",
                        &from.display().to_string(),
                        &system_root(self).join("etc/systemd/system").join(unit).display().to_string(),
                    ],
                ))
                .await?;
            }
        }
        self.run_ok(Command::new("systemctl", &["daemon-reload"])).await?;
        let marker = self.marker();
        if let Some(dir) = marker.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&marker, serde_json::json!({ "from": current, "to": version, "at": now_ts() }).to_string())?;
        if let Err(e) = self.switch_to(version).await {
            let _ = std::fs::remove_file(&marker);
            return Err(e);
        }
        Ok(())
    }

    /// The newest installed release that is older than the running one.
    fn previous_release(&self, current: &str) -> Result<String> {
        let mut older: Vec<String> = std::fs::read_dir(self.opt().join("releases"))
            .map(|d| {
                d.flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| parse_version(n).is_some() && is_newer(current, n))
                    .collect()
            })
            .unwrap_or_default();
        older.sort_by(|a, b| if is_newer(a, b) { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less });
        older.pop().ok_or_else(|| Error::not_found("an earlier release to go back to"))
    }

    /// After an update restarted the services: confirm it once the panel has stayed up, or switch back.
    pub async fn watch_update(&self, poll: Duration, healthy_for: Duration, give_up: Duration) {
        let marker = self.marker();
        let Ok(text) = std::fs::read_to_string(&marker) else { return };
        let to = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.get("to").and_then(|t| t.as_str().map(String::from)));
        if to.as_deref() != Some(xp_core::VERSION) {
            // the restart never happened (or this is an old marker): nothing to watch
            tracing::warn!("ignoring a stale update marker");
            let _ = std::fs::remove_file(&marker);
            return;
        }
        let started = tokio::time::Instant::now();
        let mut healthy_since: Option<tokio::time::Instant> = None;
        loop {
            let up = self.runner.run(&Command::new("systemctl", &["is-active", "extrapanel.service"])).await.is_ok_and(|o| o.success);
            if up {
                let since = *healthy_since.get_or_insert_with(tokio::time::Instant::now);
                if since.elapsed() >= healthy_for {
                    tracing::info!(version = xp_core::VERSION, "update confirmed: the panel is up");
                    let _ = std::fs::remove_file(&marker);
                    return;
                }
            } else {
                healthy_since = None;
            }
            if started.elapsed() >= give_up {
                tracing::error!("the panel did not stay up after the update; going back to the previous release");
                if let Err(e) = self.update(UpdateRequest::Rollback).await {
                    tracing::error!(error = %e, "automatic rollback failed");
                }
                return;
            }
            tokio::time::sleep(poll).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_architecture_names_match_the_release_files() {
        // the build machine's own architecture must be one that releases exist for
        assert!(matches!(arch(), Ok("amd64" | "arm64")) || cfg!(not(any(target_arch = "x86_64", target_arch = "aarch64"))));
    }
}
