//! The Rust session-lifecycle coordinator.
//!
//! The Lua adapter is a host adapter: it calls Rex (`session.list`,
//! `session.create`, `session.select`), renders UI (the picker),
//! runs the validated layout callback, and reports *observed host
//! outcomes* back. Every lifecycle decision over registry state —
//! which revision to snapshot at, whether a path is already mapped,
//! whether a creation may proceed, whether a claim is fresh, stale,
//! or uncertain, and how a conclusive rejection reconciles a claim —
//! is made here, in one place, over the versioned registry.
//!
//! Transition discipline:
//!
//! * `prepare_open` persists intent (a claim token) *before* the
//!   host is authorized to create anything. A `create` outcome is
//!   the only authorization, and it binds exactly one
//!   `session.create` attempt (plus its ack-loss replay under the
//!   same idempotency key) to that token.
//! * Bounded internal retries absorb revision churn (competing
//!   claims/mappings advancing the revision between snapshot and
//!   reserve) so the host does not drive the registry one operation
//!   at a time. Exhaustion reports `Retry`; the host re-prepares.
//! * Freshness/uncertainty classification happens inside `reserve`
//!   (claim ages into `uncertain`); the coordinator never deletes an
//!   uncertain claim on its own. Only a conclusive host verdict
//!   reconciles one, via `reconcile_claim`.
//! * `settle_create` is the commit point for a confirmed creation:
//!   idempotent under replay, token-guarded, and generation-checked
//!   by the registry's revision discipline (see `registry` module
//!   docs).
//!
//! The host keeps purely local sequencing — attempt timing, the
//! ack-loss replay decision, picker interaction — because those
//! depend on Rex call semantics, not registry state.

use serde_json::Value;

use crate::protocol::{
    ClaimVerdict, Mapping, PrepareOpenResponse, PrepareStatus, ReconcileClaimResponse,
    SettleCreateResponse, StoreStatus,
};
use crate::registry::{Registry, ReserveOutcome, SnapshotOutcome};
use crate::{decode, RexResult};

/// Bounded internal attempts for `prepare_open`'s snapshot+reserve
/// loop. Each attempt re-reads the current revision; revision churn
/// from unrelated servers' activity is expected to settle well
/// within this bound. The host's outer loop (wait-pause across
/// calls) covers longer contention.
const PREPARE_ATTEMPTS: usize = 16;

/// Decide the next step for opening `path` on `server`.
///
/// The host supplies the live sessions it observed and, when the
/// server scope has instance lineage, that lineage (the registry
/// keys state per server+lineage pair; see `server_scope` in the
/// Lua adapter). Outcomes:
///
/// * `Mapped` — exactly one live mapping for `path`; the host may
///   select it.
/// * `Candidates` — several mappings; the host's picker/exact-ID
///   logic owns the choice (a UI decision, not a registry one).
/// * `Create` — a fresh claim token was persisted; the host may
///   attempt exactly one creation under it.
/// * `Wait` — another open holds a fresh claim; the host pauses and
///   re-prepares.
/// * `Uncertain` — a claim aged past the freshness window without
///   a confirmed outcome; the host surfaces recovery (never a
///   silent retry with a new token).
/// * `Retry` — revision churn exhausted the internal bound; the
///   host re-prepares immediately.
pub fn prepare_open(
    registry: &Registry,
    server: &str,
    lineage: Option<&str>,
    path: &str,
    live: &Value,
) -> RexResult<PrepareOpenResponse> {
    for _ in 0..PREPARE_ATTEMPTS {
        let revision = registry.revision(server, lineage)?;
        let (revision, mappings) = match registry.snapshot(server, revision, live)? {
            SnapshotOutcome::Ok { revision, mappings } => (revision, mappings),
            SnapshotOutcome::Retry => continue,
        };
        let mut matches = mappings
            .into_iter()
            .filter(|m| m.path == path)
            .collect::<Vec<Mapping>>();
        match matches.len() {
            1 => {
                let only = matches.remove(0);
                let mut response = PrepareOpenResponse::new(PrepareStatus::Mapped);
                response.revision = Some(revision);
                response.session_id = Some(only.session_id);
                response.label = Some(only.label);
                return Ok(response);
            }
            0 => match registry.reserve(server, path, revision)? {
                ReserveOutcome::Create { token } => {
                    let mut response = PrepareOpenResponse::new(PrepareStatus::Create);
                    response.revision = Some(revision);
                    response.token = Some(token);
                    return Ok(response);
                }
                ReserveOutcome::Wait => {
                    let mut response = PrepareOpenResponse::new(PrepareStatus::Wait);
                    response.revision = Some(revision);
                    return Ok(response);
                }
                ReserveOutcome::Uncertain { token } => {
                    let mut response = PrepareOpenResponse::new(PrepareStatus::Uncertain);
                    response.revision = Some(revision);
                    response.token = Some(token);
                    return Ok(response);
                }
                ReserveOutcome::Retry => continue,
            },
            _ => {
                matches.sort_by(|a, b| a.session_id.cmp(&b.session_id));
                let mut response = PrepareOpenResponse::new(PrepareStatus::Candidates);
                response.revision = Some(revision);
                response.candidates = Some(matches);
                return Ok(response);
            }
        }
    }
    Ok(PrepareOpenResponse::new(PrepareStatus::Retry))
}

/// Settle a host-confirmed creation: persist the mapping under the
/// reservation token that authorized the creation. Idempotent —
/// replaying with the same token and session is a no-op success.
/// A token-less settle (the `--new` flow, where no reservation was
/// made) records directly.
pub fn settle_create(
    registry: &Registry,
    server: &str,
    path: &str,
    session_id: &str,
    token: Option<&str>,
) -> RexResult<SettleCreateResponse> {
    registry.record(server, path, session_id, token)?;
    Ok(SettleCreateResponse {
        protocol: crate::protocol::PROTOCOL_VERSION,
        status: StoreStatus::Ok,
        path: path.to_string(),
        session_id: session_id.to_string(),
    })
}

/// Reconcile a claim against a conclusive host verdict.
///
/// `Rejected` means Rex conclusively refused the exact creation
/// this claim authorized (a structured bad-request/not-found/
/// conflict error — the host adapter owns that classification of
/// Rex errors). The claim is released iff it is still the current
/// claim for the path under this token; a claim already consumed
/// or superseded is left untouched and reported as not released.
pub fn reconcile_claim(
    registry: &Registry,
    server: &str,
    path: &str,
    token: &str,
    verdict: ClaimVerdict,
) -> RexResult<ReconcileClaimResponse> {
    let released = match verdict {
        ClaimVerdict::Rejected => registry.release(server, path, token)?,
    };
    Ok(ReconcileClaimResponse {
        protocol: crate::protocol::PROTOCOL_VERSION,
        status: StoreStatus::Ok,
        verdict,
        released,
    })
}

/// Dispatch entry for the coordinator operations (called from
/// `handle_op` after envelope validation).
pub fn handle_coordinator_op(
    registry: &Registry,
    op: crate::protocol::StoreOp,
    req: &Value,
) -> RexResult<Value> {
    use crate::protocol::{PrepareOpenRequest, ReconcileClaimRequest, SettleCreateRequest};
    match op {
        crate::protocol::StoreOp::PrepareOpen => {
            let request: PrepareOpenRequest = decode(req)?;
            let response = prepare_open(
                registry,
                &request.server,
                request.lineage.as_deref(),
                &request.path,
                &request.live,
            )?;
            Ok(serde_json::to_value(response)?)
        }
        crate::protocol::StoreOp::SettleCreate => {
            let request: SettleCreateRequest = decode(req)?;
            let response = settle_create(
                registry,
                &request.server,
                &request.path,
                &request.session_id,
                request.token.as_deref(),
            )?;
            Ok(serde_json::to_value(response)?)
        }
        crate::protocol::StoreOp::ReconcileClaim => {
            let request: ReconcileClaimRequest = decode(req)?;
            let verdict = ClaimVerdict::parse(&request.verdict)?;
            let response = reconcile_claim(
                registry,
                &request.server,
                &request.path,
                &request.token,
                verdict,
            )?;
            Ok(serde_json::to_value(response)?)
        }
        other => Err(crate::RexError::invalid_request(format!(
            "not a coordinator operation: {}",
            other.as_str()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Clock, Registry};

    /// A clock whose instant the test advances by hand.
    struct MutableClock(Arc<AtomicU64>);

    impl Clock for MutableClock {
        fn now_unix(&self) -> i64 {
            self.0.load(Ordering::Relaxed) as i64
        }
    }
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn temp_registry() -> (Registry, PathBuf) {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ws-rex-coordinator-test-{}-{}.db",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_file(&path);
        (Registry::open(&path).unwrap(), path)
    }

    fn live(rows: &[(&str, &str)]) -> Value {
        json!(rows
            .iter()
            .map(|(id, label)| json!({"session_id": id, "label": label}))
            .collect::<Vec<_>>())
    }

    #[test]
    fn prepare_open_creates_then_waits_then_maps() {
        let (registry, path) = temp_registry();
        let empty = live(&[]);

        // First prepare authorizes a creation under a persisted claim.
        let first = prepare_open(&registry, "srv", None, "/ws/a", &empty).unwrap();
        assert_eq!(first.status, PrepareStatus::Create);
        let token = first.token.clone().expect("create carries a token");

        // A second prepare while the claim is fresh waits (no second
        // authorization for the same logical creation).
        let second = prepare_open(&registry, "srv", None, "/ws/a", &empty).unwrap();
        assert_eq!(second.status, PrepareStatus::Wait);
        assert!(second.token.is_none());

        // Settling the confirmed creation persists the mapping.
        settle_create(&registry, "srv", "/ws/a", "s1", Some(&token)).unwrap();

        // The host now lists the live session; prepare maps it.
        let listed = live(&[("s1", "a")]);
        let third = prepare_open(&registry, "srv", None, "/ws/a", &listed).unwrap();
        assert_eq!(third.status, PrepareStatus::Mapped);
        assert_eq!(third.session_id.as_deref(), Some("s1"));
        assert_eq!(third.label.as_deref(), Some("a"));

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn prepare_open_reports_candidates_for_multiple_mappings() {
        let (registry, path) = temp_registry();
        let first = prepare_open(&registry, "srv", None, "/ws/a", &live(&[])).unwrap();
        settle_create(&registry, "srv", "/ws/a", "s1", first.token.as_deref()).unwrap();
        // A direct (token-less) record for a second session on the
        // same path.
        settle_create(&registry, "srv", "/ws/a", "s2", None).unwrap();

        let listed = live(&[("s1", "one"), ("s2", "two")]);
        let prepared = prepare_open(&registry, "srv", None, "/ws/a", &listed).unwrap();
        assert_eq!(prepared.status, PrepareStatus::Candidates);
        let candidates = prepared.candidates.expect("candidates listed");
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].session_id, "s1");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn aged_claim_becomes_uncertain_and_rejection_releases_it() {
        let now = Arc::new(AtomicU64::new(1_000_000));
        let clock = MutableClock(Arc::clone(&now));
        static SEQ: AtomicU64 = AtomicU64::new(100);
        let path = std::env::temp_dir().join(format!(
            "ws-rex-coordinator-clock-{}-{}.db",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let registry = Registry::open_with_clock(&path, Arc::new(clock)).unwrap();

        let first = prepare_open(&registry, "srv", None, "/ws/a", &live(&[])).unwrap();
        let token = first.token.expect("create carries a token");

        // Age the claim past the freshness window: the creation's
        // outcome is now unknown, and prepare must not authorize a
        // second creation or silently mint a new token.
        now.store(1_000_000 + 20, Ordering::Relaxed);
        let aged = prepare_open(&registry, "srv", None, "/ws/a", &live(&[])).unwrap();
        assert_eq!(aged.status, PrepareStatus::Uncertain);
        assert_eq!(aged.token.as_deref(), Some(token.as_str()));

        // A conclusive rejection of that creation releases the
        // claim; the next prepare may authorize a fresh creation.
        let reconciled =
            reconcile_claim(&registry, "srv", "/ws/a", &token, ClaimVerdict::Rejected).unwrap();
        assert!(reconciled.released);
        let fresh = prepare_open(&registry, "srv", None, "/ws/a", &live(&[])).unwrap();
        assert_eq!(fresh.status, PrepareStatus::Create);

        // Reconciling with a stale token releases nothing.
        let stale =
            reconcile_claim(&registry, "srv", "/ws/a", &token, ClaimVerdict::Rejected).unwrap();
        assert!(!stale.released);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn settle_create_is_idempotent_under_replay() {
        let (registry, path) = temp_registry();
        let first = prepare_open(&registry, "srv", None, "/ws/a", &live(&[])).unwrap();
        let token = first.token.as_deref();
        settle_create(&registry, "srv", "/ws/a", "s1", token).unwrap();
        // Ack-loss replay: the same settle again is a success.
        settle_create(&registry, "srv", "/ws/a", "s1", token).unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn unknown_verdict_is_invalid_request() {
        let err = ClaimVerdict::parse("timed_out").unwrap_err();
        assert_eq!(err.category.as_str(), "invalid_request");
        assert!(
            err.message.contains("unknown claim verdict"),
            "{}",
            err.message
        );
    }
}
