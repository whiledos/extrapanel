//! Web server drivers.
//!
//! The panel describes a site with the neutral model in `xp_core::site`. A
//! driver turns that model into the native configuration of one web server and
//! knows how to validate and reload it. [`pipeline::ConfigApplier`] applies
//! rendered configuration safely (validate, atomic replace, reload, rollback)
//! and is the same for every driver.

pub mod apache;
pub mod caddy;
pub mod driver;
pub mod nginx;
pub mod nginx_apache;
pub mod openlitespeed;
pub mod pipeline;
pub mod runner;

pub use driver::{Command, ConfigFile, Layout, WebServerDriver};
pub use pipeline::{Applied, ConfigApplier, DriftReport};
pub use runner::{CommandOutput, CommandRunner, DryRunRunner, SystemRunner};

use xp_core::{Result, webserver::WebServerKind};

/// Driver for `kind`. nginx is the reference implementation the neutral model
/// is tuned against; every other driver must pass the same contract tests
/// (`tests/driver_contract.rs`).
pub fn driver_for(kind: WebServerKind, layout: Layout) -> Result<Box<dyn WebServerDriver>> {
    Ok(match kind {
        WebServerKind::Nginx => Box::new(nginx::NginxDriver::new(layout)),
        WebServerKind::Apache => Box::new(apache::ApacheDriver::new(layout)),
        WebServerKind::Caddy => Box::new(caddy::CaddyDriver::new(layout)),
        WebServerKind::OpenLiteSpeed => Box::new(openlitespeed::OpenLiteSpeedDriver::new(layout)),
        WebServerKind::NginxApache => Box::new(nginx_apache::NginxApacheDriver::new(layout)),
    })
}
