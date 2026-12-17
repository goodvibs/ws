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
//! Transition discipline (protocol 3):
//!
//! * `prepare_open` persists intent (a claim token) *before* the
//!   host is authorized to create anything. A `create` outcome is
//!   the only authorization, and it binds exactly one
//!   `session.create` attempt (plus its ack-loss replay under the
//!   same idempotency key) to that token and to the scope
//!   generation it was issued in.
//! * Live observations are revision-bound: the host reads the
//!   registry revision *before* listing sessions and presents both.
//!   Any revision movement since the observation yields `Retry` —
//!   the host re-lists. The coordinator never re-applies a stale
//!   list at a fresh revision (that could tombstone a peer's
//!   just-settled mapping), and performs no internal retry loop:
//!   the host's outer loop owns re-observation timing.
//! * Freshness/uncertainty classification happens inside `reserve`
//!   (claim ages into `uncertain`); the coordinator never deletes an
//!   uncertain claim on its own. Only a conclusive host verdict
//!   reconciles one, via `reconcile_claim`.
//! * `settle_create` is the commit point for a confirmed creation:
//!   generation-fenced, token-guarded, and a true no-op under
//!   identical replay (see `registry` module docs).
//!
//! The host keeps purely local sequencing — attempt timing, the
//! ack-loss replay decision, picker interaction — because those
//! depend on Rex call semantics, not registry state.

use serde_json::Value;

use crate::protocol::{
    ClaimVerdict, Mapping, PrepareOpenResponse, PrepareStatus, ReconcileClaimResponse,
    SettleCreateResponse, StoreStatus,
};
use crate::registry::{absolute, Registry, ReserveOutcome, SnapshotOutcome};
use crate::{decode, RexResult};

/// The typed decision `prepare_open` returns before wire shaping.
/// Variants carry exactly their payloads, so an invalid field
/// combination (`create` without token, `mapped` without ID) is
/// unrepresentable.
enum PrepareDecision {
    Mapped {
        session_id: String,
        label: String,
        revision: i64,
    },
    Candidates {
        candidates: Vec<Mapping>,
        revision: i64,
    },
    Create {
        token: String,
        revision: i64,
        generation: i64,
    },
    Wait {
        revision: i64,
    },
    Uncertain {
        token: String,
        revision: i64,
    },
    Retry,
}

impl PrepareDecision {
    fn into_response(self) -> PrepareOpenResponse {
        let mut response = PrepareOpenResponse::new(match self {
            PrepareDecision::Mapped { .. } => PrepareStatus::Mapped,
            PrepareDecision::Candidates { .. } => PrepareStatus::Candidates,
            PrepareDecision::Create { .. } => PrepareStatus::Create,
            PrepareDecision::Wait { .. } => PrepareStatus::Wait,
            PrepareDecision::Uncertain { .. } => PrepareStatus::Uncertain,
            PrepareDecision::Retry => PrepareStatus::Retry,
        });
        match self {
            PrepareDecision::Mapped {
                session_id,
                label,
                revision,
            } => {
                response.revision = Some(revision);
                response.session_id = Some(session_id);
                response.label = Some(label);
            }
            PrepareDecision::Candidates {
                candidates,
                revision,
            } => {
                response.revision = Some(revision);
                response.candidates = Some(candidates);
            }
            PrepareDecision::Create {
                token,
                revision,
                generation,
            } => {
                response.revision = Some(revision);
                response.generation = Some(generation);
                response.token = Some(token);
            }
            PrepareDecision::Wait { revision } => {
                response.revision = Some(revision);
            }
            PrepareDecision::Uncertain { token, revision } => {
                response.revision = Some(revision);
                response.token = Some(token);
            }
            PrepareDecision::Retry => {}
        }
        response
    }
}

/// Decide the next step for opening `path` on `server`.
///
/// The host supplies the live sessions it observed and the registry
/// revision read *before* observing them, plus lineage when the
/// server scope has it. If the revision has moved, the observation
/// is stale: `Retry` (the host re-lists). Outcomes:
///
/// * `Mapped` — exactly one live mapping for `path`; the host may
///   select it.
/// * `Candidates` — several mappings; the host's picker/exact-ID
///   logic owns the choice (a UI decision, not a registry one).
/// * `Create` — a fresh claim token was persisted under the current
///   scope generation; the host may attempt exactly one creation.
/// * `Wait` — another open holds a fresh claim; the host pauses and
///   re-prepares.
/// * `Uncertain` — a claim aged past the freshness window without
///   a confirmed outcome; the host surfaces recovery (never a
///   silent retry with a new token).
/// * `Retry` — the observed revision moved (or snapshot/reserve
///   lost a revision race); the host re-reads and re-lists.
pub fn prepare_open(
    registry: &Registry,
    server: &str,
    lineage: Option<&str>,
    path: &str,
    observed_revision: i64,
    live: &Value,
) -> RexResult<PrepareOpenResponse> {
    // Validate before any write below (snapshot may prune).
    absolute(path)?;
    let (generation, current_revision) = registry.scope_info(server, lineage)?;
    if current_revision != observed_revision {
        return Ok(PrepareDecision::Retry.into_response());
    }
    let (revision, mappings) = match registry.snapshot(server, observed_revision, live)? {
        SnapshotOutcome::Ok { revision, mappings } => (revision, mappings),
        SnapshotOutcome::Retry => return Ok(PrepareDecision::Retry.into_response()),
    };
    let mut matches: Vec<Mapping> = mappings.into_iter().filter(|m| m.path == path).collect();
    let decision = match matches.len() {
        1 => {
            let only = matches.remove(0);
            PrepareDecision::Mapped {
                session_id: only.session_id,
                label: only.label,
                revision,
            }
        }
        0 => match registry.reserve(server, path, revision)? {
            ReserveOutcome::Create { token } => PrepareDecision::Create {
                token,
                revision,
                generation,
            },
            ReserveOutcome::Wait => PrepareDecision::Wait { revision },
            ReserveOutcome::Uncertain { token } => PrepareDecision::Uncertain { token, revision },
            ReserveOutcome::Retry => PrepareDecision::Retry,
        },
        _ => {
            matches.sort_by(|a, b| a.session_id.cmp(&b.session_id));
            PrepareDecision::Candidates {
                candidates: matches,
                revision,
            }
        }
    };
    Ok(decision.into_response())
}

/// Settle a host-confirmed creation: persist the mapping under the
/// reservation token and scope generation that authorized the
/// creation. Idempotent — replaying with the same token and
/// session is a no-op success; a superseded generation conflicts.
/// (Token-less creation flows such as `--new` do not settle here;
/// they record directly through the registry.)
pub fn settle_create(
    registry: &Registry,
    generation: i64,
    server: &str,
    path: &str,
    session_id: &str,
    token: &str,
) -> RexResult<SettleCreateResponse> {
    registry.record_authorized(generation, server, path, session_id, token)?;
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
    generation: i64,
    server: &str,
    path: &str,
    token: &str,
    verdict: ClaimVerdict,
) -> RexResult<ReconcileClaimResponse> {
    let released = match verdict {
        ClaimVerdict::Rejected => {
            registry.release_in_generation(generation, server, path, token)?
        }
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
                request.revision,
                &request.live,
            )?;
            Ok(serde_json::to_value(response)?)
        }
        crate::protocol::StoreOp::SettleCreate => {
            let request: SettleCreateRequest = decode(req)?;
            let response = settle_create(
                registry,
                request.generation,
                &request.server,
                &request.path,
                &request.session_id,
                &request.token,
            )?;
            Ok(serde_json::to_value(response)?)
        }
        crate::protocol::StoreOp::ReconcileClaim => {
            let request: ReconcileClaimRequest = decode(req)?;
            let verdict = ClaimVerdict::parse(&request.verdict)?;
            let response = reconcile_claim(
                registry,
                request.generation,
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

    /// Host-shaped prepare: read the revision first (as Lua now
    /// does), then present it with the live observation.
    fn prep(
        registry: &Registry,
        server: &str,
        lineage: Option<&str>,
        path: &str,
        live: &Value,
    ) -> PrepareOpenResponse {
        let revision = registry.revision(server, lineage).unwrap();
        prepare_open(registry, server, lineage, path, revision, live).unwrap()
    }

    #[test]
    fn prepare_open_creates_then_waits_then_maps() {
        let (registry, path) = temp_registry();
        let empty = live(&[]);

        // First prepare authorizes a creation under a persisted claim.
        let first = prep(&registry, "srv", None, "/ws/a", &empty);
        assert_eq!(first.status, PrepareStatus::Create);
        let token = first.token.clone().expect("create carries a token");
        let generation = first.generation.expect("create carries generation");

        // A second prepare while the claim is fresh waits (no second
        // authorization for the same logical creation).
        let second = prep(&registry, "srv", None, "/ws/a", &empty);
        assert_eq!(second.status, PrepareStatus::Wait);
        assert!(second.token.is_none());

        // Settling the confirmed creation persists the mapping.
        settle_create(&registry, generation, "srv", "/ws/a", "s1", &token).unwrap();

        // The host now lists the live session; prepare maps it.
        let listed = live(&[("s1", "a")]);
        let third = prep(&registry, "srv", None, "/ws/a", &listed);
        assert_eq!(third.status, PrepareStatus::Mapped);
        assert_eq!(third.session_id.as_deref(), Some("s1"));
        assert_eq!(third.label.as_deref(), Some("a"));

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_observed_revision_retries_without_tombstoning() {
        let (registry, path) = temp_registry();
        // B creates and settles s1.
        let first = prep(&registry, "srv", None, "/ws/a", &live(&[]));
        let token = first.token.clone().unwrap();
        let generation = first.generation.unwrap();
        settle_create(&registry, generation, "srv", "/ws/a", "s1", &token).unwrap();

        // A observes revision R and a live list containing only s1.
        let observed = registry.revision("srv", None).unwrap();
        // Meanwhile B records a second session s2 (revision moves).
        registry.record("srv", "/ws/a", "s2", None).unwrap();

        // A's prepare with the stale revision must retry WITHOUT
        // applying its snapshot (which would tombstone s2).
        let stale = prepare_open(
            &registry,
            "srv",
            None,
            "/ws/a",
            observed,
            &live(&[("s1", "a")]),
        )
        .unwrap();
        assert_eq!(stale.status, PrepareStatus::Retry);

        // A fresh observation sees both mappings: nothing was pruned.
        let fresh = prep(
            &registry,
            "srv",
            None,
            "/ws/a",
            &live(&[("s1", "a"), ("s2", "b")]),
        );
        assert_eq!(fresh.status, PrepareStatus::Candidates);
        let candidates = fresh.candidates.expect("candidates listed");
        assert!(candidates.iter().any(|c| c.session_id == "s1"));
        assert!(candidates.iter().any(|c| c.session_id == "s2"));

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn superseded_generation_cannot_settle_or_reconcile() {
        let (registry, path) = temp_registry();
        let lineage = Some("lin-1");
        let first = prep(&registry, "srv-a", lineage, "/ws/a", &live(&[]));
        let generation = first.generation.expect("create carries generation");
        let token = first.token.expect("create carries token");

        // The server restarts: new instance id, same lineage. The
        // scoped generation for srv-a is now superseded.
        let _ = registry.scope_info("srv-b", lineage).unwrap();

        // A's own token presented with A's correct generation: fenced.
        let err = settle_create(&registry, generation, "srv-a", "/ws/a", "s1", &token).unwrap_err();
        assert_eq!(err.category.as_str(), "conflict", "{err}");
        assert!(err.message.contains("stale generation"), "{}", err.message);
        let rec = reconcile_claim(
            &registry,
            generation,
            "srv-a",
            "/ws/a",
            &token,
            ClaimVerdict::Rejected,
        )
        .unwrap();
        assert!(!rec.released);

        // The fresh generation proceeds normally.
        let fresh = prep(&registry, "srv-b", lineage, "/ws/a", &live(&[]));
        assert_eq!(fresh.status, PrepareStatus::Create);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn prepare_open_reports_candidates_for_multiple_mappings() {
        let (registry, path) = temp_registry();
        let first = prep(&registry, "srv", None, "/ws/a", &live(&[]));
        let generation = first.generation.unwrap();
        let token = first.token.clone().expect("create carries a token");
        settle_create(&registry, generation, "srv", "/ws/a", "s1", &token).unwrap();
        // A direct (token-less) record for a second session on the
        // same path.
        registry.record("srv", "/ws/a", "s2", None).unwrap();

        let listed = live(&[("s1", "one"), ("s2", "two")]);
        let prepared = prep(&registry, "srv", None, "/ws/a", &listed);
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

        let first = prep(&registry, "srv", None, "/ws/a", &live(&[]));
        let generation = first.generation.expect("create carries generation");
        let token = first.token.expect("create carries token");

        // Age the claim past the freshness window: the creation's
        // outcome is now unknown, and prepare must not authorize a
        // second creation or silently mint a new token.
        now.store(1_000_000 + 20, Ordering::Relaxed);
        let aged = prep(&registry, "srv", None, "/ws/a", &live(&[]));
        assert_eq!(aged.status, PrepareStatus::Uncertain);
        assert_eq!(aged.token.as_deref(), Some(token.as_str()));

        // A conclusive rejection of that creation releases the
        // claim; the next prepare may authorize a fresh creation.
        let reconciled = reconcile_claim(
            &registry,
            generation,
            "srv",
            "/ws/a",
            &token,
            ClaimVerdict::Rejected,
        )
        .unwrap();
        assert!(reconciled.released);
        let fresh = prep(&registry, "srv", None, "/ws/a", &live(&[]));
        assert_eq!(fresh.status, PrepareStatus::Create);
        let fresh_generation = fresh.generation.expect("fresh create carries generation");

        // Reconciling with a stale token releases nothing.
        let stale = reconcile_claim(
            &registry,
            fresh_generation,
            "srv",
            "/ws/a",
            &token,
            ClaimVerdict::Rejected,
        )
        .unwrap();
        assert!(!stale.released);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn settle_create_is_idempotent_under_replay() {
        let (registry, path) = temp_registry();
        let first = prep(&registry, "srv", None, "/ws/a", &live(&[]));
        let generation = first.generation.expect("create carries generation");
        let token = first.token.expect("create carries token");
        settle_create(&registry, generation, "srv", "/ws/a", "s1", &token).unwrap();
        let after_first = registry.revision("srv", None).unwrap();
        // Ack-loss replay: identical settle again is a no-op success
        // that writes nothing (revision does not advance).
        settle_create(&registry, generation, "srv", "/ws/a", "s1", &token).unwrap();
        assert_eq!(registry.revision("srv", None).unwrap(), after_first);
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
