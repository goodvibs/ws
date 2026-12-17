//! Rex integration library: the versioned JSON protocol
//! ([`protocol`]) behind the `ws-rex-helper` binary, plus the
//! SQLite registry ([`registry`], `helper` feature) and the
//! module installer ([`install`], `install` feature).
//!
//! The helper binary is a thin adapter (argv/stdin/stdout/exit); all
//! behavior lives here so tests and the future Rust coordinator
//! (Phase 9) consume typed operations directly instead of shelling
//! out. The wire contract stays frozen for the installed Lua
//! adapter: same operations, same fields, same status spellings —
//! plus the additive `protocol` response field and the
//! side-effect-free `probe` operation. See [`protocol`] for the
//! compatibility rules and [`registry`] for revision/transaction
//! discipline.
//!
//! Features: `helper` (default) compiles the registry/coordinator
//! and pulls in rusqlite/uuid; `install` compiles the module
//! installer and pulls in sha2 only. `protocol` and the error types
//! are always available, so install-only consumers never compile
//! SQLite code.

#[cfg(feature = "helper")]
pub mod coordinator;
#[cfg(feature = "helper")]
pub mod helper;
#[cfg(feature = "install")]
pub mod install;
pub mod protocol;
#[cfg(feature = "helper")]
pub mod registry;

#[cfg(feature = "helper")]
pub(crate) use helper::decode;
#[cfg(feature = "helper")]
pub use helper::{default_registry_path, handle_op, new_token};

/// Structured error classification, serialized as the `category`
/// field of the one-line JSON error the binary writes to stderr.
/// The message remains the historical human-readable diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// Malformed or invalid request (bad fields, bad paths, …).
    InvalidRequest,
    /// The peer speaks a newer protocol/schema than this build.
    UnsupportedProtocol,
    /// A state conflict the caller must resolve (token mismatch…).
    Conflict,
    /// Registry database failure.
    Database,
    /// Filesystem/environment failure (HOME, mkdir, link…).
    Io,
}

impl ErrorCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorCategory::InvalidRequest => "invalid_request",
            ErrorCategory::UnsupportedProtocol => "unsupported_protocol",
            ErrorCategory::Conflict => "conflict",
            ErrorCategory::Database => "database",
            ErrorCategory::Io => "io",
        }
    }
}

/// Typed helper error: a stable category plus the historical
/// message. `Display` is the bare message, so every diagnostic the
/// legacy helper printed survives verbatim in the JSON envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexError {
    pub category: ErrorCategory,
    pub message: String,
}

impl RexError {
    pub fn new(category: ErrorCategory, message: impl Into<String>) -> Self {
        RexError {
            category,
            message: message.into(),
        }
    }
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::InvalidRequest, message)
    }
    pub fn unsupported_protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::UnsupportedProtocol, message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Conflict, message)
    }
    pub fn database(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Database, message)
    }
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Io, message)
    }

    /// The one-line JSON form written to stderr on failure.
    pub fn to_json_line(&self) -> String {
        serde_json::json!({
            "category": self.category.as_str(),
            "message": self.message,
        })
        .to_string()
    }
}

impl std::fmt::Display for RexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RexError {}

impl From<std::io::Error> for RexError {
    fn from(e: std::io::Error) -> Self {
        RexError::io(e.to_string())
    }
}

impl From<serde_json::Error> for RexError {
    fn from(e: serde_json::Error) -> Self {
        RexError::invalid_request(e.to_string())
    }
}

pub type RexResult<T> = Result<T, RexError>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::check_envelope;
    use serde_json::json;

    #[test]
    fn error_json_line_carries_category_and_message() {
        let e = RexError::invalid_request("bad path");
        assert_eq!(
            e.to_json_line(),
            r#"{"category":"invalid_request","message":"bad path"}"#
        );
        assert_eq!(e.to_string(), "bad path");
    }

    #[test]
    fn envelope_and_decode_share_the_typed_path() {
        // A request for a newer protocol is refused before decoding.
        let err = check_envelope(&json!({"protocol": 99})).unwrap_err();
        assert_eq!(err.category, ErrorCategory::UnsupportedProtocol);
    }
}
