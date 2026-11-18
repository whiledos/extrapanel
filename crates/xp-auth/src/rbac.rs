//! Roles and permissions.
//!
//! There is always exactly one model: a role grants each UI/API *section* up to
//! a *level* (read < write < manage). "Simple mode" is not a separate system;
//! it merely limits which roles can be assigned and hides sections, so
//! switching modes back and forth never loses data.
//!
//! Per-site scoping ("this user only sees sites A and B") is data, not role
//! logic, and is layered on top when sites get owners/grants.

use serde::{Deserialize, Serialize};
use xp_core::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Dashboard,
    Sites,
    Databases,
    Ssl,
    Files,
    Deployments,
    Backups,
    Cron,
    Docker,
    Mail,
    Dns,
    Monitoring,
    Logs,
    Security,
    Users,
    Settings,
    Jobs,
    Audit,
}

impl Section {
    pub const ALL: [Section; 18] = [
        Self::Dashboard,
        Self::Sites,
        Self::Databases,
        Self::Ssl,
        Self::Files,
        Self::Deployments,
        Self::Backups,
        Self::Cron,
        Self::Docker,
        Self::Mail,
        Self::Dns,
        Self::Monitoring,
        Self::Logs,
        Self::Security,
        Self::Users,
        Self::Settings,
        Self::Jobs,
        Self::Audit,
    ];
}

/// Ordered: `Manage` implies `Write` implies `Read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Read,
    Write,
    Manage,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Manage => "manage",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "read" => Ok(Self::Read),
            "write" => Ok(Self::Write),
            "manage" => Ok(Self::Manage),
            _ => Err(Error::invalid("level must be read, write or manage")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Admin,
    Reseller,
    SiteManager,
    Developer,
    Viewer,
}

impl Role {
    pub const ALL: [Role; 6] = [Self::Owner, Self::Admin, Self::Reseller, Self::SiteManager, Self::Developer, Self::Viewer];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Reseller => "reseller",
            Self::SiteManager => "site_manager",
            Self::Developer => "developer",
            Self::Viewer => "viewer",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s).ok_or_else(|| Error::invalid(format!("unknown role '{s}'")))
    }

    /// Highest level this role has on `section`, if any.
    pub fn level(self, section: Section) -> Option<Level> {
        use Level::*;
        use Section::*;
        match self {
            Self::Owner => Some(Manage),
            Self::Admin => Some(Manage),
            Self::Reseller => match section {
                Sites | Databases | Ssl | Files | Deployments | Cron | Dns => Some(Manage),
                Backups | Users => Some(Write),
                Dashboard | Logs | Monitoring | Jobs => Some(Read),
                _ => None,
            },
            Self::SiteManager => match section {
                Sites | Databases | Ssl | Files | Cron => Some(Write),
                Dashboard | Backups | Logs | Deployments | Jobs => Some(Read),
                _ => None,
            },
            Self::Developer => match section {
                Deployments => Some(Manage),
                Files | Cron | Docker | Sites => Some(Write),
                Dashboard | Databases | Logs | Monitoring | Jobs => Some(Read),
                _ => None,
            },
            Self::Viewer => match section {
                Users | Settings | Security | Audit => None,
                _ => Some(Read),
            },
        }
    }

    /// May an account with this role hand out (or take away) `target`?
    /// Nobody can grant more than they are: owners manage everyone, admins
    /// everyone but owners, resellers only customer-level roles.
    pub fn can_assign(self, target: Role) -> bool {
        match self {
            Self::Owner => true,
            Self::Admin => target != Self::Owner,
            Self::Reseller => matches!(target, Self::SiteManager | Self::Developer | Self::Viewer),
            _ => false,
        }
    }

    pub fn can(self, section: Section, needed: Level) -> bool {
        self.level(section).is_some_and(|have| have >= needed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserMode {
    /// Admin + users limited to chosen sites; quotas/teams/resellers hidden.
    Simple,
    /// Every role, plans and quotas, impersonation.
    Full,
}

impl UserMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "simple" => Ok(Self::Simple),
            "full" => Ok(Self::Full),
            _ => Err(Error::invalid("user mode must be 'simple' or 'full'")),
        }
    }

    /// Roles that can be handed out in this mode.
    pub fn assignable_roles(self) -> &'static [Role] {
        match self {
            Self::Simple => &[Role::Owner, Role::SiteManager],
            Self::Full => &Role::ALL,
        }
    }

    /// Sections visible in the UI in this mode (everything else is hidden, not deleted).
    pub fn hides(self, section: Section) -> bool {
        matches!(self, Self::Simple) && matches!(section, Section::Audit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_ordered() {
        assert!(Level::Manage > Level::Write && Level::Write > Level::Read);
        assert!(Role::SiteManager.can(Section::Sites, Level::Read));
        assert!(Role::SiteManager.can(Section::Sites, Level::Write));
        assert!(!Role::SiteManager.can(Section::Sites, Level::Manage));
    }

    #[test]
    fn privilege_boundaries() {
        for role in [Role::Reseller, Role::SiteManager, Role::Developer, Role::Viewer] {
            assert!(!role.can(Section::Settings, Level::Read), "{role:?} must not see settings");
            assert!(!role.can(Section::Security, Level::Read), "{role:?} must not see security");
            assert!(!role.can(Section::Audit, Level::Read), "{role:?} must not read the audit log");
        }
        assert!(!Role::Viewer.can(Section::Sites, Level::Write), "viewer is read-only everywhere");
        for s in Section::ALL {
            assert!(Role::Owner.can(s, Level::Manage));
        }
    }

    #[test]
    fn nobody_grants_more_than_they_are() {
        for r in Role::ALL {
            assert!(Role::Owner.can_assign(r));
            assert!(!Role::Developer.can_assign(r) && !Role::Viewer.can_assign(r) && !Role::SiteManager.can_assign(r));
        }
        assert!(!Role::Admin.can_assign(Role::Owner) && Role::Admin.can_assign(Role::Admin));
        assert!(!Role::Reseller.can_assign(Role::Admin) && Role::Reseller.can_assign(Role::Viewer));
        assert_eq!(Level::parse("write").unwrap(), Level::Write);
        assert!(Level::parse("root").is_err());
    }

    #[test]
    fn roles_round_trip_and_simple_mode_is_a_subset() {
        for r in Role::ALL {
            assert_eq!(Role::parse(r.as_str()).unwrap(), r);
        }
        assert!(Role::parse("root").is_err());
        for r in UserMode::Simple.assignable_roles() {
            assert!(UserMode::Full.assignable_roles().contains(r));
        }
    }
}
