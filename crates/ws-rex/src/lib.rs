//! Rex session-store library: the versioned JSON protocol
//! ([`protocol`]) and the SQLite registry ([`registry`]) behind the
//! `ws-rex-helper` binary.
//!
//! The binary is a thin adapter (argv/stdin/stdout/exit); all
//! behavior lives here so tests and the future Rust coordinator
//! (Phase 9) consume typed operations directly instead of shelling
//! out. The wire contract stays frozen for the installed Lua
//! adapter: same operations, same fields, same status spellings —
//! plus the additive `protocol` response field and the
//! side-effect-free `probe` operation. See [`protocol`] for the
//! compatibility rules and [`registry`] for revision/transaction
//! discipline.

pub mod coordinator;
pub mod protocol;
pub mod registry;

use protocol::{
    check_envelope, ForgetRequest, ForgetResponse, RecordRequest, RecordResponse, ReleaseRequest,
    ReleaseResponse, ReserveRequest, ReserveResponse, RevisionRequest, RevisionResponse,
    SnapshotRequest, SnapshotResponse, StoreOp, StoreStatus, PROTOCOL_VERSION,
};
use registry::{Registry, ReserveOutcome, SnapshotOutcome};
use serde_json::Value;
use std::path::PathBuf;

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

impl From<rusqlite::Error> for RexError {
    fn from(e: rusqlite::Error) -> Self {
        RexError::database(e.to_string())
    }
}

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

/// Generate a random UUID (v4) claim token.
pub fn new_token() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The default registry location from the process environment.
/// Unlike core `Context` (which falls back to "/"), the helper
/// requires `HOME`: its registry must never silently land in a
/// shared location.
pub fn default_registry_path() -> RexResult<PathBuf> {
    let home = std::env::var("HOME").map_err(|_| RexError::io("HOME is not set"))?;
    let mut env = std::collections::HashMap::new();
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME") {
        env.insert("XDG_STATE_HOME".to_string(), xdg);
    }
    Ok(ws_core::context::state_home_for(
        &ws_core::context::CapturedEnv::from_map(&env),
        &PathBuf::from(home),
    )
    .join("workspace-sessions")
    .join("registry.sqlite3"))
}

fn decode<T: serde::de::DeserializeOwned>(req: &Value) -> RexResult<T> {
    serde_json::from_value(req.clone()).map_err(RexError::from)
}

/// Dispatch one decoded registry operation and produce its typed
/// response value. `Token`/`Probe` never reach here — the binary
/// answers them without opening the registry — so those arms refuse
/// defensively instead of being silently callable.
pub fn handle_op(registry: &Registry, op: StoreOp, req: &Value) -> RexResult<Value> {
    check_envelope(req)?;
    let out: Value = match op {
        StoreOp::Token => {
            return Err(RexError::invalid_request(
                "token operation handled before dispatch",
            ))
        }
        StoreOp::Probe => {
            return Err(RexError::invalid_request(
                "probe operation handled before dispatch",
            ))
        }
        StoreOp::Revision => {
            let req: RevisionRequest = decode(req)?;
            let revision = registry.revision(&req.server, req.lineage.as_deref())?;
            serde_json::to_value(RevisionResponse {
                protocol: PROTOCOL_VERSION,
                revision,
            })
            .map_err(RexError::from)?
        }
        StoreOp::Snapshot => {
            let req: SnapshotRequest = decode(req)?;
            match registry.snapshot(&req.server, req.revision, &req.live)? {
                SnapshotOutcome::Ok { revision, mappings } => {
                    serde_json::to_value(SnapshotResponse {
                        protocol: PROTOCOL_VERSION,
                        status: StoreStatus::Ok,
                        revision: Some(revision),
                        mappings: Some(mappings),
                    })
                    .map_err(RexError::from)?
                }
                SnapshotOutcome::Retry => serde_json::to_value(SnapshotResponse {
                    protocol: PROTOCOL_VERSION,
                    status: StoreStatus::Retry,
                    revision: None,
                    mappings: None,
                })
                .map_err(RexError::from)?,
            }
        }
        StoreOp::Reserve => {
            let req: ReserveRequest = decode(req)?;
            let (status, token) = match registry.reserve(&req.server, &req.path, req.revision)? {
                ReserveOutcome::Create { token } => (StoreStatus::Create, Some(token)),
                ReserveOutcome::Wait => (StoreStatus::Wait, None),
                ReserveOutcome::Uncertain { token } => (StoreStatus::Uncertain, Some(token)),
                ReserveOutcome::Retry => (StoreStatus::Retry, None),
            };
            serde_json::to_value(ReserveResponse {
                protocol: PROTOCOL_VERSION,
                status,
                token,
            })
            .map_err(RexError::from)?
        }
        StoreOp::Record => {
            let req: RecordRequest = decode(req)?;
            registry.record(
                &req.server,
                &req.path,
                &req.session_id,
                req.token.as_deref(),
            )?;
            serde_json::to_value(RecordResponse {
                protocol: PROTOCOL_VERSION,
                status: StoreStatus::Ok,
            })
            .map_err(RexError::from)?
        }
        StoreOp::Release => {
            let req: ReleaseRequest = decode(req)?;
            let released = registry.release(&req.server, &req.path, &req.token)?;
            serde_json::to_value(ReleaseResponse {
                protocol: PROTOCOL_VERSION,
                status: StoreStatus::Ok,
                released,
            })
            .map_err(RexError::from)?
        }
        StoreOp::Forget => {
            let req: ForgetRequest = decode(req)?;
            let forgotten = registry.forget(&req.server, &req.path, &req.session_id)?;
            serde_json::to_value(ForgetResponse {
                protocol: PROTOCOL_VERSION,
                status: StoreStatus::Ok,
                forgotten,
            })
            .map_err(RexError::from)?
        }
        // Coordinator operations own their request/response shapes.
        StoreOp::PrepareOpen | StoreOp::SettleCreate | StoreOp::ReconcileClaim => {
            return coordinator::handle_coordinator_op(registry, op, req);
        }
    };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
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
