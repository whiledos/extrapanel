use serde::{Deserialize, Serialize};

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Error type shared by the panel, the agent and all library crates.
///
/// Variants map 1:1 to stable machine-readable codes (see [`Error::code`]) so
/// the UI and API clients can react to them without parsing messages.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("authentication required")]
    Unauthorized,
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("too many requests: {0}")]
    RateLimited(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl Error {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }
    pub fn internal(err: impl std::fmt::Display) -> Self {
        Self::Internal(err.to_string())
    }

    /// Stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::Invalid(_) => "invalid",
            Self::Conflict(_) => "conflict",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::RateLimited(_) => "rate_limited",
            Self::Internal(_) => "internal",
        }
    }

    /// The message without the variant prefix (what a user should read).
    pub fn detail(&self) -> String {
        match self {
            Self::NotFound(m)
            | Self::Invalid(m)
            | Self::Conflict(m)
            | Self::Forbidden(m)
            | Self::Unavailable(m)
            | Self::RateLimited(m)
            | Self::Internal(m) => m.clone(),
            Self::Unauthorized => "authentication required".to_string(),
        }
    }

    pub fn to_body(&self) -> ErrorBody {
        ErrorBody { code: self.code().to_string(), message: self.detail() }
    }
}

impl From<ErrorBody> for Error {
    fn from(b: ErrorBody) -> Self {
        match b.code.as_str() {
            "not_found" => Self::NotFound(b.message),
            "invalid" => Self::Invalid(b.message),
            "conflict" => Self::Conflict(b.message),
            "unauthorized" => Self::Unauthorized,
            "forbidden" => Self::Forbidden(b.message),
            "unavailable" => Self::Unavailable(b.message),
            "rate_limited" => Self::RateLimited(b.message),
            _ => Self::Internal(b.message),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Internal(format!("io: {e}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Internal(format!("json: {e}"))
    }
}

/// Wire representation of an [`Error`] (used by RPC and the HTTP API).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}
