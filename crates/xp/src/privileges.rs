//! SQLite creates `-wal`/`-shm` files next to the database. If root opens a
//! database owned by the panel's account, those files end up root-owned and the
//! running panel can no longer write to them. So commands that open the
//! database re-run themselves as the database's owner when started as root.

use std::path::Path;

use anyhow::Result;

#[cfg(unix)]
pub fn ensure_db_owner(db: &Path) -> Result<()> {
    use anyhow::{Context, bail};
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::CommandExt;

    let Ok(meta) = std::fs::metadata(db) else { return Ok(()) };
    // owner of /proc/self is the effective uid of this process
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX);
    let owner = meta.uid();
    if me != 0 || owner == 0 {
        return Ok(());
    }
    if std::env::var_os("XP_REEXEC").is_some() {
        bail!("refusing to re-run as the database owner twice");
    }
    let name = user_name(owner).with_context(|| format!("no account with uid {owner} to run as"))?;
    let exe = std::env::current_exe().context("locating xp")?;
    let err = std::process::Command::new("runuser")
        .arg("-u")
        .arg(&name)
        .arg("--")
        .arg(exe)
        .args(std::env::args_os().skip(1))
        .env("XP_REEXEC", "1")
        .exec(); // replaces this process; only returns on failure
    bail!("could not switch to user '{name}' with runuser: {err}");
}

#[cfg(not(unix))]
pub fn ensure_db_owner(_: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn user_name(uid: u32) -> Option<String> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    text.lines().find_map(|line| {
        let mut f = line.split(':');
        let name = f.next()?;
        (f.nth(1)?.parse::<u32>().ok()? == uid).then(|| name.to_string())
    })
}
