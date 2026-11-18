//! Panel <-> agent protocol.
//!
//! The agent runs as root and accepts only the closed set of typed requests
//! defined in [`proto`]. There is deliberately no "run this command" request:
//! every operation is an enum variant whose fields are validated on
//! deserialisation, and the agent turns them into fixed argument vectors
//! (never shell strings).

pub mod frame;
pub mod ops;
pub mod proto;
pub mod transport;

pub use ops::*;
pub use proto::*;
pub use transport::{Client, Endpoint, Handler, Peer, ServerOptions, serve};
