//! Helper-only operations (`helper` feature): SQLite registry
//! dispatch, claim tokens, and the default registry location.
//! Consumers that only need the wire protocol or the installer
//! (`install` feature) never compile this module — and never pull
//! in rusqlite/uuid.

use crate::protocol::{
    check_envelope, ForgetRequest, ForgetResponse, RecordRequest, RecordResponse, ReleaseRequest,
    ReleaseResponse, ReserveRequest, ReserveResponse, RevisionRequest, RevisionResponse,
    SnapshotRequest, SnapshotResponse, StoreOp, StoreStatus, PROTOCOL_VERSION,
};
use crate::registry::{Registry, ReserveOutcome, SnapshotOutcome};
use crate::{RexError, RexResult};
use serde_json::Value;
use std::path::PathBuf;

impl From<rusqlite::Error> for RexError {
    fn from(e: rusqlite::Error) -> Self {
        RexError::database(e.to_string())
    }
}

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

pub(crate) fn decode<T: serde::de::DeserializeOwned>(req: &Value) -> RexResult<T> {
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
            return crate::coordinator::handle_coordinator_op(registry, op, req);
        }
    };
    Ok(out)
}
