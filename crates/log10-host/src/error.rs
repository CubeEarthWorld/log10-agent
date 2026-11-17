//! The one error type of the host. Ports return it; no `anyhow`.

use std::fmt;
use std::time::Duration;

/// Model failure, classified so the loop can decide without parsing messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// Transient (5xx, connection reset, timeout): the same request may be sent again.
    Retryable(String),
    /// 429: back off, then retry. `retry_after` is the server's hint, if any.
    RateLimited { retry_after: Option<Duration> },
    /// Do not retry (4xx other than 429, bad credentials, malformed request).
    Fatal(String),
    /// The prompt does not fit the model's context window. Sending it again cannot help; the
    /// loop shrinks the context first.
    ContextLength(String),
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    /// Stored data failed validation (broken hash chain, bad blob hash).
    Corrupt(String),
    /// A blob or session that is not in the store.
    NotFound(String),
    /// Another writer holds the session.
    Locked(String),
    Model(ModelError),
    /// The cell could not run or finish a call (not a tool failure: those are `Output`s).
    Cell(String),
    /// Egress refused or failed to send.
    Egress(String),
    /// Settings or a registration the Host cannot use.
    Config(String),
    /// The request is not allowed (a looser mode than the cap, a busy session, an unknown one).
    Refused(String),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Retryable(m) => write!(f, "retryable model error: {m}"),
            Self::RateLimited {
                retry_after: Some(d),
            } => {
                write!(f, "rate limited, retry after {}s", d.as_secs())
            }
            Self::RateLimited { retry_after: None } => f.write_str("rate limited"),
            Self::Fatal(m) => write!(f, "model error: {m}"),
            Self::ContextLength(m) => write!(f, "context too long: {m}"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Json(e) => write!(f, "json: {e}"),
            Self::Corrupt(m) => write!(f, "corrupt store: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Locked(m) => write!(f, "locked: {m}"),
            Self::Model(e) => e.fmt(f),
            Self::Cell(m) => write!(f, "cell: {m}"),
            Self::Egress(m) => write!(f, "egress: {m}"),
            Self::Config(m) => write!(f, "settings: {m}"),
            Self::Refused(m) => write!(f, "refused: {m}"),
        }
    }
}

impl std::error::Error for ModelError {}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
            Self::Model(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

impl From<ModelError> for Error {
    fn from(e: ModelError) -> Self {
        Self::Model(e)
    }
}
