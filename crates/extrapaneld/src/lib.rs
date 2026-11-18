//! The agent's request handling, as a library so the panel's integration tests
//! can run a real agent (with a dry-run command runner) in-process.

mod ai;
pub mod audit;
mod cloudflare;
mod dns;
mod docker;
pub mod handler;
pub mod host;
mod ops;
mod restic;
mod security;
mod update;
mod wordpress;
