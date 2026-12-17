//! Versioned wire protocol between the Lua adapter and the helper.
//!
//! One JSON object in on stdin, one JSON object out on stdout; the
//! operation is named by argv (see [`StoreOp`]). Protocol version 3:
//! every response carries `"protocol": 3` (additive — older consumers
//! ignore unknown fields). A request may carry `"protocol": n`; a
//! helper refuses `n` greater than its own with category
//! `unsupported_protocol` instead of guessing.
//!
//! Protocol 3 changes coordinator request *requirements* (see
//! [`PrepareOpenRequest`]): `prepare_open` must bind its live list
//! to a pre-observation revision, and `settle_create` /
//! `reconcile_claim` must present the generation they were
//! authorized under. A protocol-2 helper executes the older,
//! unsafe coordinator semantics, so capability is negotiated
//! explicitly: `probe` advertises `capabilities`, and adapters
//! select the coordinator only at protocol ≥ 3 with the markers
//! present (older helpers fall back to the legacy per-operation
//! flow, which reads the revision before listing). The v3 helper
//! rejects under-specified coordinator requests before any
//! authorization, so a stale adapter fails closed.
//!
//! Compatibility rules:
//! - Field *names* and status spellings for the seven original
//!   operations are frozen; `tests/helper.rs` pins them with
//!   independently hardcoded literals.
//! - `token` stays stateless and lenient (any stdin, no registry
//!   access) so installation checks keep working against any helper.
//! - `probe` is the explicit capability check: side-effect-free, it
//!   never opens or creates the registry and requires no `HOME`.
//!   Mixed-version installs probe first instead of relying on
//!   `token`.
//! - Errors exit 1 with one JSON line on stderr:
//!   `{"category": "...", "message": "..."}` (see [`super::RexError`]).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version this helper speaks.
pub const PROTOCOL_VERSION: i64 = 3;

/// The minimum helper protocol that advertises coordinator
/// operations (with both capability markers below). Distinct from
/// [`PROTOCOL_VERSION`]: the installed Lua adapter gates on
/// `>= 3` (`integrations/rex/ws.lua`), so a future helper speaking
/// protocol 4 must not make status retroactively report a
/// protocol-3 helper unsupported. The installer compares probed
/// helpers against this floor; artifact rendering compares
/// against [`PROTOCOL_VERSION`] (what this build writes).
pub const MIN_COORDINATOR_PROTOCOL: i64 = 3;

/// Capability markers advertised by `probe` (protocol ≥ 3): the
/// coordinator's revision-bound `prepare_open`.
pub const CAPABILITY_REVISION_BOUND_PREPARE: &str = "revision_bound_prepare";
/// Capability marker: generation-fenced `settle_create` /
/// `reconcile_claim`.
pub const CAPABILITY_GENERATION_SETTLEMENT: &str = "generation_settlement";

/// Store operations accepted on argv, shared with the Lua adapter
/// (`integrations/rex/ws.lua`). The enum is the single vocabulary:
/// argv is parsed into it once in the binary, dispatch matches it
/// exhaustively, and `as_str()` is the only spelling source.
/// `tests/helper.rs` pins the wire behavior against independently
/// hardcoded strings, so renaming a spelling breaks a test instead
/// of a session at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOp {
    Token,
    Revision,
    Snapshot,
    Reserve,
    Record,
    Release,
    Forget,
    /// Side-effect-free capability/protocol probe (see module docs).
    Probe,
    /// Coordinator: snapshot + mapped/candidate lookup + reserve in
    /// one coarse operation (see `coordinator::prepare_open`).
    PrepareOpen,
    /// Coordinator: settlement of a confirmed creation (the record
    /// step, named for the transition it completes).
    SettleCreate,
    /// Coordinator: reconcile a claim against a conclusive verdict
    /// (currently: release the claim on conclusive rejection).
    ReconcileClaim,
}

impl StoreOp {
    /// Every operation, for pinning tests.
    pub const ALL: [StoreOp; 11] = [
        StoreOp::Token,
        StoreOp::Revision,
        StoreOp::Snapshot,
        StoreOp::Reserve,
        StoreOp::Record,
        StoreOp::Release,
        StoreOp::Forget,
        StoreOp::Probe,
        StoreOp::PrepareOpen,
        StoreOp::SettleCreate,
        StoreOp::ReconcileClaim,
    ];

    /// The stable argv spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            StoreOp::Token => "token",
            StoreOp::Revision => "revision",
            StoreOp::Snapshot => "snapshot",
            StoreOp::Reserve => "reserve",
            StoreOp::Record => "record",
            StoreOp::Release => "release",
            StoreOp::Forget => "forget",
            StoreOp::Probe => "probe",
            StoreOp::PrepareOpen => "prepare_open",
            StoreOp::SettleCreate => "settle_create",
            StoreOp::ReconcileClaim => "reconcile_claim",
        }
    }
}

impl std::str::FromStr for StoreOp {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "token" => Ok(StoreOp::Token),
            "revision" => Ok(StoreOp::Revision),
            "snapshot" => Ok(StoreOp::Snapshot),
            "reserve" => Ok(StoreOp::Reserve),
            "record" => Ok(StoreOp::Record),
            "release" => Ok(StoreOp::Release),
            "forget" => Ok(StoreOp::Forget),
            "probe" => Ok(StoreOp::Probe),
            "prepare_open" => Ok(StoreOp::PrepareOpen),
            "settle_create" => Ok(StoreOp::SettleCreate),
            "reconcile_claim" => Ok(StoreOp::ReconcileClaim),
            _ => Err(format!("unknown storage operation: {s}")),
        }
    }
}

impl std::fmt::Display for StoreOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Status strings returned in JSON, shared with the Lua adapter.
/// Emitted only via `as_str()` at the response sites, so a misspelled
/// status cannot be coined as a fresh literal; the exhaustive
/// `as_str()` match is the single spelling source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreStatus {
    Ok,
    Retry,
    Create,
    Wait,
    Uncertain,
}

impl StoreStatus {
    /// Every status, for pinning tests.
    pub const ALL: [StoreStatus; 5] = [
        StoreStatus::Ok,
        StoreStatus::Retry,
        StoreStatus::Create,
        StoreStatus::Wait,
        StoreStatus::Uncertain,
    ];

    /// The stable JSON spelling. `uncertain` is deliberately distinct
    /// from `retry`: the Lua adapter treats retry as loopable and
    /// uncertain as a recover-by-hand outcome. An expired claim is
    /// always `uncertain`, never proof that creation failed or that
    /// the claim is safely available.
    pub fn as_str(&self) -> &'static str {
        match self {
            StoreStatus::Ok => "ok",
            StoreStatus::Retry => "retry",
            StoreStatus::Create => "create",
            StoreStatus::Wait => "wait",
            StoreStatus::Uncertain => "uncertain",
        }
    }
}

impl std::fmt::Display for StoreStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for StoreStatus {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Requests. Operation-specific and typed; unknown extra fields are
// ignored (version-1 senders and rows proxied from Rex session lists
// carry fields this helper does not read).

/// Common envelope check: a request may declare its protocol
/// version; anything newer than this helper speaks is refused
/// explicitly rather than misinterpreted.
pub fn check_envelope(req: &Value) -> Result<(), super::RexError> {
    match req.get("protocol") {
        None => Ok(()),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(v) if v <= PROTOCOL_VERSION => Ok(()),
            Some(v) => Err(super::RexError::unsupported_protocol(format!(
                "unsupported protocol version {v} (helper supports up to {PROTOCOL_VERSION})"
            ))),
            None => Err(super::RexError::invalid_request(
                "request field protocol must be an integer",
            )),
        },
        Some(_) => Err(super::RexError::invalid_request(
            "request field protocol must be an integer",
        )),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RevisionRequest {
    pub server: String,
    #[serde(default)]
    pub lineage: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SnapshotRequest {
    pub server: String,
    pub revision: i64,
    /// Raw live rows: validated field-by-field in the registry with
    /// the historical diagnostics before any destructive prune. An
    /// empty JSON object (an empty Lua table) means "no live
    /// sessions"; missing/null is an error, never an implicit empty.
    pub live: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReserveRequest {
    pub server: String,
    pub path: String,
    pub revision: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RecordRequest {
    pub server: String,
    pub path: String,
    pub session_id: String,
    #[serde(default)]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseRequest {
    pub server: String,
    pub path: String,
    pub token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ForgetRequest {
    pub server: String,
    pub path: String,
    pub session_id: String,
}

/// Coordinator `prepare_open`: the host supplies the live-session
/// list it observed from Rex *and the registry revision it read
/// before listing*. The coordinator applies the list only at that
/// exact revision — a moved revision means the observation is
/// stale and the host must re-list (`Retry`), never silently
/// re-applied against newer state.
#[derive(Debug, Clone, Deserialize)]
pub struct PrepareOpenRequest {
    pub server: String,
    #[serde(default)]
    pub lineage: Option<String>,
    pub path: String,
    pub revision: i64,
    pub live: Value,
}

/// Coordinator `settle_create`: a creation the host confirms
/// (a returned session ID) settles against its reservation token
/// under the generation the creation was authorized in.
#[derive(Debug, Clone, Deserialize)]
pub struct SettleCreateRequest {
    pub server: String,
    pub path: String,
    pub session_id: String,
    pub token: String,
    pub generation: i64,
}

/// The conclusive verdicts a host may reconcile a claim against.
/// Only `rejected` exists today: Rex's documented structured
/// rejection of the exact creation attempt this claim authorized.
/// Timeouts/malformed responses are never verdicts — they retain
/// uncertainty and are reconciled by recovery, not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimVerdict {
    Rejected,
}

impl ClaimVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            ClaimVerdict::Rejected => "rejected",
        }
    }

    pub fn parse(s: &str) -> Result<Self, super::RexError> {
        match s {
            "rejected" => Ok(ClaimVerdict::Rejected),
            other => Err(super::RexError::invalid_request(format!(
                "unknown claim verdict: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReconcileClaimRequest {
    pub server: String,
    pub path: String,
    pub token: String,
    pub generation: i64,
    pub verdict: String,
}

// ---------------------------------------------------------------------------
// Responses. Field-for-field the version-1 shapes plus `protocol`.

#[derive(Debug, Clone, Serialize)]
pub struct TokenResponse {
    pub protocol: i64,
    pub token: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    /// Operation spellings this helper accepts on argv.
    pub operations: Vec<&'static str>,
    /// Coordinator contract markers (protocol ≥ 3). An adapter must
    /// require the markers it relies on — operation presence alone
    /// does not distinguish contract versions.
    pub capabilities: Vec<&'static str>,
}

/// The capability probe answer. Constructed without touching the
/// registry, the environment, or the filesystem.
pub fn probe_response() -> ProbeResponse {
    ProbeResponse {
        protocol: PROTOCOL_VERSION,
        status: StoreStatus::Ok,
        operations: StoreOp::ALL.iter().map(|op| op.as_str()).collect(),
        capabilities: vec![
            CAPABILITY_REVISION_BOUND_PREPARE,
            CAPABILITY_GENERATION_SETTLEMENT,
        ],
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RevisionResponse {
    pub protocol: i64,
    pub revision: i64,
}

/// One restored/confirmed mapping in a snapshot response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mapping {
    pub session_id: String,
    pub path: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mappings: Option<Vec<Mapping>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReserveResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordResponse {
    pub protocol: i64,
    pub status: StoreStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    pub released: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ForgetResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    pub forgotten: bool,
}

/// The coarse outcomes of coordinator `prepare_open`. `mapped` and
/// `candidates` carry registry mappings for the path; `create`
/// authorizes exactly one host `session.create` under the embedded
/// token; `wait`/`uncertain`/`retry` authorize nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareStatus {
    Mapped,
    Candidates,
    Create,
    Wait,
    Uncertain,
    Retry,
}

impl PrepareStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PrepareStatus::Mapped => "mapped",
            PrepareStatus::Candidates => "candidates",
            PrepareStatus::Create => "create",
            PrepareStatus::Wait => "wait",
            PrepareStatus::Uncertain => "uncertain",
            PrepareStatus::Retry => "retry",
        }
    }
}

impl Serialize for PrepareStatus {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PrepareOpenResponse {
    pub protocol: i64,
    pub status: PrepareStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
    /// Authorization generation for `create` outcomes: the host
    /// must present it to `settle_create`/`reconcile_claim`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<Mapping>>,
}

impl PrepareOpenResponse {
    pub fn new(status: PrepareStatus) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            status,
            revision: None,
            generation: None,
            session_id: None,
            label: None,
            token: None,
            candidates: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SettleCreateResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    pub path: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReconcileClaimResponse {
    pub protocol: i64,
    pub status: StoreStatus,
    pub verdict: ClaimVerdict,
    pub released: bool,
}

impl Serialize for ClaimVerdict {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn op_and_status_spellings_pinned() {
        let ops: Vec<&str> = StoreOp::ALL.iter().map(|o| o.as_str()).collect();
        assert_eq!(
            ops,
            [
                "token",
                "revision",
                "snapshot",
                "reserve",
                "record",
                "release",
                "forget",
                "probe",
                "prepare_open",
                "settle_create",
                "reconcile_claim"
            ]
        );
        for op in StoreOp::ALL {
            assert_eq!(op.to_string().parse::<StoreOp>().unwrap(), op);
        }
        assert!("bogus".parse::<StoreOp>().is_err());
        let statuses: Vec<&str> = StoreStatus::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(statuses, ["ok", "retry", "create", "wait", "uncertain"]);
    }

    #[test]
    fn envelope_refuses_newer_protocol() {
        check_envelope(&json!({})).unwrap();
        check_envelope(&json!({"protocol": 1})).unwrap();
        check_envelope(&json!({"protocol": PROTOCOL_VERSION})).unwrap();
        let err = check_envelope(&json!({"protocol": 99})).unwrap_err();
        assert_eq!(err.category, crate::ErrorCategory::UnsupportedProtocol);
        assert!(err.message.contains("99"), "{}", err.message);
        assert!(check_envelope(&json!({"protocol": "two"})).is_err());
    }

    #[test]
    fn probe_response_advertises_every_operation() {
        let v = serde_json::to_value(probe_response()).unwrap();
        assert_eq!(v["protocol"], PROTOCOL_VERSION);
        assert_eq!(v["status"], "ok");
        assert_eq!(
            v["operations"].as_array().unwrap().len(),
            StoreOp::ALL.len()
        );
    }

    #[test]
    fn retry_snapshot_response_omits_revision_and_mappings() {
        let v = serde_json::to_value(SnapshotResponse {
            protocol: PROTOCOL_VERSION,
            status: StoreStatus::Retry,
            revision: None,
            mappings: None,
        })
        .unwrap();
        assert_eq!(v["status"], "retry");
        assert!(v.get("revision").is_none());
        assert!(v.get("mappings").is_none());
    }
}
