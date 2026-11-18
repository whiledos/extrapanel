//! Authentication building blocks: password hashing (argon2id), opaque session
//! tokens, TOTP, authenticated encryption of stored secrets, RBAC and the
//! login/session service that ties them to the database.

pub mod password;
pub mod rbac;
pub mod secrets;
pub mod service;
pub mod token;
pub mod totp;

pub use rbac::{Level, Role, Section, UserMode};
pub use secrets::MasterKey;
pub use service::{AuthContext, AuthService, LoginOutcome, LoginRequest};
