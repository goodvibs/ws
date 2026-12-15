//! The bridge's own error type: argument-collection failures shared by
//! every front door.
//!
//! Deliberately minimal (hand-rolled, no `thiserror` dependency): one
//! usage variant carrying the diagnostic message. Consumers convert it
//! into their domain error (`ws` maps it to its `usage` code) — the
//! bridge has no opinion about machine-readable codes or details.

use std::fmt;

/// An argument-collection failure (arity, missing, coercion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Usage(String),
}

impl Error {
    pub fn usage(message: impl Into<String>) -> Self {
        Error::Usage(message.into())
    }

    pub fn message(&self) -> &str {
        match self {
            Error::Usage(m) => m,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Error::Usage(message)
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Error::Usage(message.to_string())
    }
}
