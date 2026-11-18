//! Host facts and account lookups (read from /etc and /proc directly; no
//! external commands, no extra dependencies).

use xp_core::VERSION;
use xp_rpc::HostInfo;

pub fn info() -> HostInfo {
    HostInfo {
        hostname: first_line("/etc/hostname")
            .or_else(|| std::env::var("HOSTNAME").ok())
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .unwrap_or_else(|| "unknown".into()),
        os: os_pretty_name().unwrap_or_else(|| std::env::consts::OS.to_string()),
        kernel: first_line("/proc/sys/kernel/osrelease").unwrap_or_else(|| "unknown".into()),
        arch: std::env::consts::ARCH.to_string(),
        uptime_secs: first_line("/proc/uptime").and_then(|l| l.split('.').next().and_then(|s| s.parse().ok())).unwrap_or(0),
        agent_version: VERSION.to_string(),
        dry_run: false,
    }
}

fn first_line(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()?.lines().next().map(|l| l.trim().to_string()).filter(|l| !l.is_empty())
}

fn os_pretty_name() -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim_matches('"').to_string())
}

/// uid of `user` from `/etc/passwd`.
pub fn lookup_uid(user: &str) -> Option<u32> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    text.lines().find_map(|line| {
        let mut f = line.split(':');
        (f.next()? == user).then(|| f.nth(1)?.parse().ok()).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_never_panics_and_has_basics() {
        let i = info();
        assert!(!i.hostname.is_empty());
        assert!(!i.arch.is_empty());
    }

    #[test]
    fn unknown_user_is_none() {
        assert_eq!(lookup_uid("definitely-not-a-user-xp"), None);
    }
}
