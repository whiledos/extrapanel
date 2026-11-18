use std::path::{Path, PathBuf};

/// Every filesystem location ExtraPanel uses.
///
/// In production these are the fixed system paths from the plan
/// (`/opt/extrapanel`, `/etc/extrapanel`, ...). For development and tests the
/// whole tree can be re-rooted under one directory with [`Paths::dev`] (also
/// selected by the `EXTRAPANEL_DEV_ROOT` environment variable), which is what
/// lets the panel run on a Windows workstation without touching the system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub bin_dir: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub run_dir: PathBuf,
    /// Parent of Linux user home directories (`/home`).
    pub homes_dir: PathBuf,
}

impl Paths {
    pub const DEV_ROOT_ENV: &'static str = "EXTRAPANEL_DEV_ROOT";

    pub fn system() -> Self {
        Self {
            bin_dir: "/opt/extrapanel".into(),
            config_dir: "/etc/extrapanel".into(),
            data_dir: "/var/lib/extrapanel".into(),
            log_dir: "/var/log/extrapanel".into(),
            run_dir: "/run/extrapanel".into(),
            homes_dir: "/home".into(),
        }
    }

    pub fn dev(root: &Path) -> Self {
        Self {
            bin_dir: root.join("opt"),
            config_dir: root.join("etc"),
            data_dir: root.join("var-lib"),
            log_dir: root.join("var-log"),
            run_dir: root.join("run"),
            homes_dir: root.join("home"),
        }
    }

    /// `EXTRAPANEL_DEV_ROOT` if set, otherwise the system layout.
    pub fn from_env() -> Self {
        match std::env::var_os(Self::DEV_ROOT_ENV) {
            Some(root) if !root.is_empty() => Self::dev(Path::new(&root)),
            _ => Self::system(),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn master_key_file(&self) -> PathBuf {
        self.config_dir.join("master.key")
    }
    pub fn db_file(&self) -> PathBuf {
        self.data_dir.join("panel.db")
    }
    pub fn tls_dir(&self) -> PathBuf {
        self.data_dir.join("tls")
    }
    pub fn agent_socket(&self) -> PathBuf {
        self.run_dir.join("agent.sock")
    }
    pub fn agent_audit_log(&self) -> PathBuf {
        self.log_dir.join("agent-audit.log")
    }
    /// Config-version history written by the agent (rollback source).
    pub fn config_history_dir(&self) -> PathBuf {
        self.data_dir.join("config-history")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_root_keeps_everything_inside() {
        let root = Path::new("/tmp/xp");
        let p = Paths::dev(root);
        for dir in [&p.bin_dir, &p.config_dir, &p.data_dir, &p.log_dir, &p.run_dir, &p.homes_dir] {
            assert!(dir.starts_with(root), "{dir:?} escapes dev root");
        }
        assert_eq!(p.db_file(), root.join("var-lib").join("panel.db"));
    }
}
