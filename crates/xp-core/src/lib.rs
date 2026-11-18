//! Shared building blocks for every ExtraPanel binary: errors, paths, panel
//! configuration, input validation and the web-server-neutral site model.

pub mod config;
pub mod dns;
pub mod error;
pub mod ids;
pub mod paths;
pub mod site;
pub mod validate;
pub mod webserver;

pub use error::{Error, ErrorBody, Result};
pub use ids::{new_id, now_ts};
pub use paths::Paths;

/// Version of the whole workspace (all binaries are released together).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
