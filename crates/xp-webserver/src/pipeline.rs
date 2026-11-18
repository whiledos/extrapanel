//! Safe application of rendered web-server configuration.
//!
//! `apply`: render -> snapshot current files -> atomic write -> validate with
//! the web server's own checker -> reload. If validation or reload fails,
//! every file is restored to its previous content (or removed when it did not
//! exist) so a bad edit can never leave the server with a broken config.
//!
//! nginx validates the whole include tree, so the new files have to be in place
//! when the checker runs; the snapshot/restore step is what provides the
//! "staging" guarantee.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use xp_core::site::Site;
use xp_core::{Error, Result};

use crate::driver::{ConfigFile, WebServerDriver};
use crate::runner::CommandRunner;

/// A file as written (or found) on disk, with its content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedFile {
    /// Relative to the driver's `conf_root`, forward slashes.
    pub path: String,
    pub sha256: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The site's own files (shared global files are not part of a site version).
    pub files: Vec<AppliedFile>,
    /// Hash over all site files; equal checksum means identical configuration.
    pub checksum: String,
}

pub struct ConfigApplier<'a> {
    driver: &'a dyn WebServerDriver,
    runner: &'a dyn CommandRunner,
}

impl<'a> ConfigApplier<'a> {
    pub fn new(driver: &'a dyn WebServerDriver, runner: &'a dyn CommandRunner) -> Self {
        Self { driver, runner }
    }

    pub async fn apply(&self, site: &Site) -> Result<Applied> {
        site.validate()?;
        for required in self.driver.required_files(site) {
            if !required.exists() {
                return Err(Error::invalid(format!("{} does not exist yet (issue or upload the certificate first)", required.display())));
            }
        }
        for dir in self.driver.required_dirs(site) {
            std::fs::create_dir_all(&dir)?;
        }

        let site_files = self.driver.render(site)?;
        let mut all = self.driver.global_files()?;
        all.extend(site_files.iter().cloned());

        let wanted: BTreeSet<PathBuf> = all.iter().map(|f| f.path.clone()).collect();
        let stale: Vec<PathBuf> = self.driver.site_files(&site.slug).into_iter().filter(|p| !wanted.contains(p)).collect();

        let tx = Transaction::plan(&self.driver.layout().conf_root, &all, &stale)?;
        let applied = describe(&site_files);
        if tx.is_empty() {
            return Ok(applied);
        }

        tx.write()?;
        self.verify_and_reload(&tx).await?;
        Ok(applied)
    }

    pub async fn remove(&self, slug: &str) -> Result<()> {
        xp_core::validate::slug(slug)?;
        let stale = self.driver.site_files(slug);
        let tx = Transaction::plan(&self.driver.layout().conf_root, &[], &stale)?;
        if tx.is_empty() {
            return Ok(());
        }
        tx.write()?;
        self.verify_and_reload(&tx).await
    }

    /// Files currently on disk for `slug` (input for drift detection).
    pub fn read_site(&self, slug: &str) -> Result<Vec<AppliedFile>> {
        xp_core::validate::slug(slug)?;
        let root = &self.driver.layout().conf_root;
        let mut out = Vec::new();
        for rel in self.driver.site_files(slug) {
            match std::fs::read_to_string(root.join(&rel)) {
                Ok(content) => out.push(applied_file(&rel, content)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    /// Runs the web server's config check. Returns its output on success.
    pub async fn validate(&self) -> Result<String> {
        let mut combined = String::new();
        for command in self.driver.validate_commands() {
            let out = self.runner.run(&command).await?;
            if !out.success {
                return Err(Error::invalid(format!("the web server rejected the configuration:\n{}", out.combined())));
            }
            combined.push_str(&out.combined());
        }
        Ok(combined)
    }

    pub async fn reload(&self) -> Result<()> {
        for command in self.driver.reload_commands() {
            let out = self.runner.run(&command).await?;
            if !out.success {
                return Err(Error::Internal(format!("reload failed:\n{}", out.combined())));
            }
        }
        Ok(())
    }

    async fn verify_and_reload(&self, tx: &Transaction) -> Result<()> {
        if let Err(e) = self.validate().await {
            tx.restore();
            return Err(e);
        }
        if let Err(e) = self.reload().await {
            tx.restore();
            // Make the server pick the old config up again; best effort.
            if let Err(e2) = self.reload().await {
                tracing::error!(error = %e2, "reload after rollback failed");
            }
            return Err(e);
        }
        Ok(())
    }
}

// ---- drift detection ------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriftReport {
    /// On disk but different from what the panel generated.
    pub modified: Vec<String>,
    /// Generated by the panel but gone from disk.
    pub missing: Vec<String>,
    /// On disk but not something the panel generated.
    pub unexpected: Vec<String>,
}

impl DriftReport {
    pub fn is_clean(&self) -> bool {
        self.modified.is_empty() && self.missing.is_empty() && self.unexpected.is_empty()
    }
}

/// Compares the panel's last-applied files with what is on disk now.
pub fn detect_drift(expected: &[AppliedFile], actual: &[AppliedFile]) -> DriftReport {
    let exp: BTreeMap<&str, &str> = expected.iter().map(|f| (f.path.as_str(), f.sha256.as_str())).collect();
    let act: BTreeMap<&str, &str> = actual.iter().map(|f| (f.path.as_str(), f.sha256.as_str())).collect();
    let mut report = DriftReport::default();
    for (path, hash) in &exp {
        match act.get(path) {
            None => report.missing.push(path.to_string()),
            Some(h) if h != hash => report.modified.push(path.to_string()),
            _ => {}
        }
    }
    report.unexpected = act.keys().filter(|p| !exp.contains_key(*p)).map(|p| p.to_string()).collect();
    report
}

// ---- transaction ----------------------------------------------------------

enum Action {
    Write { content: String, mode: u32 },
    Delete,
}

struct Entry {
    path: PathBuf,
    before: Option<(Vec<u8>, u32)>,
    action: Action,
}

struct Transaction {
    entries: Vec<Entry>,
}

impl Transaction {
    /// Snapshots the current state and keeps only what actually changes.
    fn plan(root: &Path, files: &[ConfigFile], stale: &[PathBuf]) -> Result<Self> {
        let mut entries = Vec::new();
        for f in files {
            let path = safe_join(root, &f.path)?;
            let before = snapshot(&path)?;
            if before.as_ref().is_some_and(|(bytes, _)| bytes == f.content.as_bytes()) {
                continue; // unchanged
            }
            entries.push(Entry { path, before, action: Action::Write { content: f.content.clone(), mode: f.mode } });
        }
        for rel in stale {
            let path = safe_join(root, rel)?;
            if let Some(before) = snapshot(&path)? {
                entries.push(Entry { path, before: Some(before), action: Action::Delete });
            }
        }
        Ok(Self { entries })
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn write(&self) -> Result<()> {
        for e in &self.entries {
            let res = match &e.action {
                Action::Write { content, mode } => write_atomic(&e.path, content.as_bytes(), *mode),
                Action::Delete => std::fs::remove_file(&e.path).map_err(Into::into),
            };
            if let Err(err) = res {
                self.restore();
                return Err(err);
            }
        }
        Ok(())
    }

    /// Puts every touched file back as it was. Best effort per file: one
    /// failure must not stop the others from being restored.
    fn restore(&self) {
        for e in self.entries.iter().rev() {
            let res = match &e.before {
                Some((bytes, mode)) => write_atomic(&e.path, bytes, *mode),
                None => match std::fs::remove_file(&e.path) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
                    _ => Ok(()),
                },
            };
            if let Err(err) = res {
                tracing::error!(path = %e.path.display(), error = %err, "could not restore file during rollback");
            }
        }
    }
}

fn snapshot(path: &Path) -> Result<Option<(Vec<u8>, u32)>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some((bytes, file_mode(path)))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(unix)]
fn file_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644)
}

#[cfg(not(unix))]
fn file_mode(_: &Path) -> u32 {
    0o644
}

/// `root/rel`, refusing anything that could leave `root`.
fn safe_join(root: &Path, rel: &Path) -> Result<PathBuf> {
    let ok = rel.components().all(|c| matches!(c, Component::Normal(_))) && rel.components().count() > 0;
    if ok { Ok(root.join(rel)) } else { Err(Error::invalid(format!("unsafe config path {}", rel.display()))) }
}

/// Write to a temporary file in the same directory, fsync, then rename over
/// the target: readers (and a crash) only ever see the old or the new file.
pub fn write_atomic(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().ok_or_else(|| Error::invalid("config path has no parent"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension(match path.extension() {
        Some(ext) => format!("{}.xp-tmp", ext.to_string_lossy()),
        None => "xp-tmp".to_string(),
    });
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let result = (|| -> std::io::Result<()> {
        let mut f = options.open(&tmp)?;
        f.write_all(content)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(Into::into)
}

// ---- helpers --------------------------------------------------------------

fn applied_file(rel: &Path, content: String) -> AppliedFile {
    AppliedFile { path: rel.to_string_lossy().replace('\\', "/"), sha256: hex::encode(Sha256::digest(content.as_bytes())), content }
}

fn describe(files: &[ConfigFile]) -> Applied {
    let mut applied: Vec<AppliedFile> = files.iter().map(|f| applied_file(&f.path, f.content.clone())).collect();
    applied.sort_by(|a, b| a.path.cmp(&b.path));
    let mut h = Sha256::new();
    for f in &applied {
        h.update(f.path.as_bytes());
        h.update([0]);
        h.update(f.sha256.as_bytes());
        h.update(b"\n");
    }
    Applied { files: applied, checksum: hex::encode(h.finalize()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Layout;
    use crate::nginx::NginxDriver;
    use crate::runner::{CommandOutput, DryRunRunner};
    use xp_core::site::fixtures::static_site;
    use xp_core::site::{BasicAuth, BasicAuthUser, SslConfig, SslMode};

    struct Env {
        _dir: tempfile::TempDir,
        driver: NginxDriver,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let driver = NginxDriver::new(Layout::under(dir.path()));
        Env { _dir: dir, driver }
    }

    fn site_conf(env: &Env) -> PathBuf {
        env.driver.layout().conf_root.join("sites/example-com.conf")
    }

    fn rejecting_runner() -> DryRunRunner {
        DryRunRunner::with_script(|c| {
            if c.program == "nginx" { CommandOutput::failed("nginx: [emerg] unknown directive \"bogus\"") } else { CommandOutput::ok() }
        })
    }

    #[tokio::test]
    async fn apply_writes_files_validates_then_reloads() {
        let env = env();
        let runner = DryRunRunner::new();
        let applier = ConfigApplier::new(&env.driver, &runner);

        let applied = applier.apply(&static_site()).await.unwrap();
        assert_eq!(applied.files.len(), 1);
        assert_eq!(applied.files[0].path, "sites/example-com.conf");
        assert!(site_conf(&env).exists());
        assert!(env.driver.layout().conf_root.join("main.conf").exists(), "global files are installed with the first site");
        assert_eq!(runner.commands(), ["nginx -t", "systemctl reload nginx"], "validate strictly before reload");

        // identical re-apply is a no-op: nothing is reloaded
        applier.apply(&static_site()).await.unwrap();
        assert_eq!(runner.commands().len(), 2);
    }

    #[tokio::test]
    async fn validation_failure_restores_the_previous_version() {
        let env = env();
        let ok = DryRunRunner::new();
        ConfigApplier::new(&env.driver, &ok).apply(&static_site()).await.unwrap();
        let v1 = std::fs::read_to_string(site_conf(&env)).unwrap();

        let mut changed = static_site();
        changed.maintenance = true;
        let bad = rejecting_runner();
        let err = ConfigApplier::new(&env.driver, &bad).apply(&changed).await.unwrap_err();

        assert!(matches!(err, Error::Invalid(ref m) if m.contains("unknown directive")), "{err}");
        assert_eq!(std::fs::read_to_string(site_conf(&env)).unwrap(), v1, "old config is back");
        assert_eq!(bad.commands(), ["nginx -t"], "no reload after a failed validation");
    }

    #[tokio::test]
    async fn first_apply_failing_leaves_nothing_behind() {
        let env = env();
        let bad = rejecting_runner();
        assert!(ConfigApplier::new(&env.driver, &bad).apply(&static_site()).await.is_err());
        assert!(!site_conf(&env).exists());
        assert!(!env.driver.layout().conf_root.join("main.conf").exists());
        assert!(!env.driver.layout().conf_root.join("http.d/00-extrapanel.conf").exists());
    }

    #[tokio::test]
    async fn reload_failure_rolls_back_and_reloads_the_old_config() {
        let env = env();
        let ok = DryRunRunner::new();
        ConfigApplier::new(&env.driver, &ok).apply(&static_site()).await.unwrap();
        let v1 = std::fs::read_to_string(site_conf(&env)).unwrap();

        let runner = DryRunRunner::with_script(|c| {
            if c.program == "systemctl" { CommandOutput::failed("Job for nginx.service failed") } else { CommandOutput::ok() }
        });
        let mut changed = static_site();
        changed.maintenance = true;
        let err = ConfigApplier::new(&env.driver, &runner).apply(&changed).await.unwrap_err();
        assert!(matches!(err, Error::Internal(_)));
        assert_eq!(std::fs::read_to_string(site_conf(&env)).unwrap(), v1);
        assert_eq!(runner.commands(), ["nginx -t", "systemctl reload nginx", "systemctl reload nginx"]);
    }

    #[tokio::test]
    async fn files_that_are_no_longer_needed_are_removed() {
        let env = env();
        let runner = DryRunRunner::new();
        let applier = ConfigApplier::new(&env.driver, &runner);

        let mut site = static_site();
        site.access.basic_auth = Some(BasicAuth {
            realm: "Private".into(),
            users: vec![BasicAuthUser { name: "bob".into(), hash: "$2y$10$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ01234".into() }],
        });
        applier.apply(&site).await.unwrap();
        let htpasswd = env.driver.layout().conf_root.join("htpasswd/example-com");
        assert!(htpasswd.exists());

        site.access.basic_auth = None;
        applier.apply(&site).await.unwrap();
        assert!(!htpasswd.exists(), "stale htpasswd is deleted");
    }

    #[tokio::test]
    async fn missing_certificate_is_reported_before_anything_is_written() {
        let env = env();
        let runner = DryRunRunner::new();
        let mut site = static_site();
        site.ssl = SslConfig { mode: SslMode::LetsEncrypt, ..Default::default() };

        let err = ConfigApplier::new(&env.driver, &runner).apply(&site).await.unwrap_err();
        assert!(matches!(err, Error::Invalid(ref m) if m.contains("fullchain.pem")), "{err}");
        assert!(!site_conf(&env).exists());
        assert!(runner.commands().is_empty());

        let ssl_dir = env.driver.layout().site_ssl_dir("example-com");
        std::fs::create_dir_all(&ssl_dir).unwrap();
        std::fs::write(ssl_dir.join("fullchain.pem"), "x").unwrap();
        std::fs::write(ssl_dir.join("privkey.pem"), "x").unwrap();
        ConfigApplier::new(&env.driver, &runner).apply(&site).await.unwrap();
    }

    #[tokio::test]
    async fn remove_site_and_its_rollback() {
        let env = env();
        let ok = DryRunRunner::new();
        let applier = ConfigApplier::new(&env.driver, &ok);
        applier.apply(&static_site()).await.unwrap();

        let bad = rejecting_runner();
        assert!(ConfigApplier::new(&env.driver, &bad).remove("example-com").await.is_err());
        assert!(site_conf(&env).exists(), "failed removal restores the file");

        applier.remove("example-com").await.unwrap();
        assert!(!site_conf(&env).exists());
        applier.remove("example-com").await.unwrap(); // idempotent
        assert!(applier.remove("../etc").await.is_err(), "slug is validated");
    }

    #[tokio::test]
    async fn drift_is_detected_against_what_was_applied() {
        let env = env();
        let runner = DryRunRunner::new();
        let applier = ConfigApplier::new(&env.driver, &runner);
        let applied = applier.apply(&static_site()).await.unwrap();

        assert!(detect_drift(&applied.files, &applier.read_site("example-com").unwrap()).is_clean());

        std::fs::write(site_conf(&env), "# edited by hand\n").unwrap();
        let drift = detect_drift(&applied.files, &applier.read_site("example-com").unwrap());
        assert_eq!(drift.modified, ["sites/example-com.conf"]);

        std::fs::remove_file(site_conf(&env)).unwrap();
        let drift = detect_drift(&applied.files, &applier.read_site("example-com").unwrap());
        assert_eq!(drift.missing, ["sites/example-com.conf"]);
    }

    #[test]
    fn unsafe_paths_are_refused() {
        let root = Path::new("/etc/nginx/extrapanel");
        assert!(safe_join(root, Path::new("sites/a.conf")).is_ok());
        for bad in ["../x", "/etc/passwd", "sites/../../x", ""] {
            assert!(safe_join(root, Path::new(bad)).is_err(), "{bad:?}");
        }
    }
}
