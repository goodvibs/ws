//! Black-box tests for the `ws-rex-helper` store port: JSON in/out,
//! asserting registry state through the snapshot op.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

struct Fx {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

fn call_at(state: &Path, home: &Path, op: &str, req: Value) -> Result<Value, String> {
    call_raw_at(state, home, op, &req.to_string())
}

fn call_raw_at(state: &Path, home: &Path, op: &str, raw: &str) -> Result<Value, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ws-rex-helper"))
        .arg(op)
        .env("XDG_STATE_HOME", state)
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(raw.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        serde_json::from_str(stdout.trim()).map_err(|e| format!("bad json {stdout}: {e}"))
    } else {
        Err(format!(
            "exit {:?}: stdout={stdout} stderr={stderr}",
            out.status.code()
        ))
    }
}

impl Fx {
    fn new() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        Fx { _tmp: tmp, root }
    }
    fn state(&self) -> PathBuf {
        self.root.join("state")
    }
    fn registry(&self) -> PathBuf {
        self.state()
            .join("workspace-sessions")
            .join("registry.sqlite3")
    }
    fn call(&self, op: &str, req: Value) -> Result<Value, String> {
        call_at(&self.state(), &self.root, op, req)
    }
    fn call_raw(&self, op: &str, raw: &str) -> Result<Value, String> {
        call_raw_at(&self.state(), &self.root, op, raw)
    }
    fn revision(&self, server: &str) -> i64 {
        self.call("revision", json!({"server": server})).unwrap()["revision"]
            .as_i64()
            .unwrap()
    }
}

#[test]
fn token_does_not_create_registry() {
    let fx = Fx::new();
    // Malformed stdin is drained leniently, like the legacy check.
    let malformed = fx.call_raw("token", "not json {{{").unwrap();
    assert_eq!(malformed["token"].as_str().unwrap().len(), 36);
    assert!(!fx.registry().exists());
    let out = fx.call("token", json!({})).unwrap();
    let token = out["token"].as_str().unwrap();
    assert_eq!(token.len(), 36);
    assert_eq!(token.as_bytes()[14], b'4');
    assert!(!fx.registry().exists());
}

#[test]
fn reserve_record_snapshot_forget_flow() {
    let fx = Fx::new();
    let server = "srv1";
    let rev = fx.revision(server);
    assert_eq!(rev, 0);
    let res = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/a", "revision": rev}),
        )
        .unwrap();
    assert_eq!(res["status"], "create");
    let token = res["token"].as_str().unwrap().to_string();
    // Second opener at the new revision waits on the claim.
    let rev2 = fx.revision(server);
    let res2 = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/a", "revision": rev2}),
        )
        .unwrap();
    assert_eq!(res2["status"], "wait");
    // Wrong token cannot record.
    assert!(fx
        .call(
            "record",
            json!({"server": server, "path": "/ws/a", "session_id": "s1", "token": "nope"})
        )
        .is_err());
    let recorded = fx
        .call(
            "record",
            json!({"server": server, "path": "/ws/a", "session_id": "s1", "token": token}),
        )
        .unwrap();
    assert_eq!(recorded["status"], "ok");
    let rev3 = fx.revision(server);
    let snap = fx.call("snapshot", json!({"server": server, "revision": rev3, "live": [{"session_id": "s1", "label": "A"}]})).unwrap();
    assert_eq!(snap["status"], "ok");
    assert_eq!(snap["mappings"][0]["path"], "/ws/a");
    // Stale revision snapshot retries.
    let stale = fx.call("snapshot", json!({"server": server, "revision": rev, "live": [{"session_id": "s1", "label": "A"}]})).unwrap();
    assert_eq!(stale["status"], "retry");
    // Session gone: tombstoned, and a later snapshot must not resurrect it.
    let rev4 = fx.revision(server);
    let snap2 = fx
        .call(
            "snapshot",
            json!({"server": server, "revision": rev4, "live": []}),
        )
        .unwrap();
    assert_eq!(snap2["status"], "ok");
    assert_eq!(snap2["mappings"].as_array().unwrap().len(), 0);
    let rev5 = fx.revision(server);
    let snap3 = fx.call("snapshot", json!({"server": server, "revision": rev5, "live": [{"session_id": "s1", "label": "A"}]})).unwrap();
    assert_eq!(snap3["mappings"].as_array().unwrap().len(), 0);
    // forget is idempotent-shaped.
    let f1 = fx
        .call(
            "forget",
            json!({"server": server, "path": "/ws/a", "session_id": "s1"}),
        )
        .unwrap();
    assert_eq!(f1["forgotten"], false); // already tombstoned
    fx.call(
        "record",
        json!({"server": server, "path": "/ws/a", "session_id": "s1"}),
    )
    .unwrap();
    let f2 = fx
        .call(
            "forget",
            json!({"server": server, "path": "/ws/a", "session_id": "s1"}),
        )
        .unwrap();
    assert_eq!(f2["forgotten"], true);
}

#[test]
fn release_and_reclaim() {
    let fx = Fx::new();
    let server = "srv";
    let rev = fx.revision(server);
    let res = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/b", "revision": rev}),
        )
        .unwrap();
    let token = res["token"].as_str().unwrap().to_string();
    let wrong = fx
        .call(
            "release",
            json!({"server": server, "path": "/ws/b", "token": "nope"}),
        )
        .unwrap();
    assert_eq!(wrong["status"], "ok");
    assert_eq!(wrong["released"], false);
    let right = fx
        .call(
            "release",
            json!({"server": server, "path": "/ws/b", "token": token}),
        )
        .unwrap();
    assert_eq!(right["status"], "ok");
    assert_eq!(right["released"], true);
    let rev2 = fx.revision(server);
    let res2 = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/b", "revision": rev2}),
        )
        .unwrap();
    assert_eq!(res2["status"], "create");
}

#[test]
fn lineage_recovery_restores_across_server_instances() {
    let fx = Fx::new();
    fx.call("revision", json!({"server": "old", "lineage": "L1"}))
        .unwrap();
    fx.call(
        "record",
        json!({"server": "old", "path": "/ws/c", "session_id": "s9"}),
    )
    .unwrap();
    let rev = fx
        .call("revision", json!({"server": "new", "lineage": "L1"}))
        .unwrap()["revision"]
        .as_i64()
        .unwrap();
    let snap = fx
        .call(
            "snapshot",
            json!({"server": "new", "revision": rev, "live": [{"session_id": "s9", "label": "C"}]}),
        )
        .unwrap();
    assert_eq!(snap["status"], "ok");
    assert_eq!(snap["mappings"][0]["path"], "/ws/c");
    // A different lineage must not inherit.
    let rev2 = fx
        .call("revision", json!({"server": "other", "lineage": "L2"}))
        .unwrap()["revision"]
        .as_i64()
        .unwrap();
    let snap2 = fx.call("snapshot", json!({"server": "other", "revision": rev2, "live": [{"session_id": "s9", "label": "C"}]})).unwrap();
    assert_eq!(snap2["mappings"].as_array().unwrap().len(), 0);
}

#[test]
fn validation_errors() {
    let fx = Fx::new();
    assert!(fx
        .call(
            "reserve",
            json!({"server": "s", "path": "relative", "revision": 0})
        )
        .is_err());
    let rev = fx.revision("s");
    assert!(fx
        .call("snapshot", json!({"server": "s", "revision": rev, "live": [{"session_id": "x", "label": "l"}, {"session_id": "x", "label": "m"}]}))
        .is_err());
    assert!(fx
        .call("snapshot", json!({"server": "s", "revision": rev}))
        .is_err());
    let err = fx.call("bogus", json!({})).unwrap_err();
    assert!(err.contains("unknown storage operation: bogus"), "{err}");
    assert!(fx
        .call(
            "record",
            json!({"server": "s", "path": "/ws/x", "session_id": ""})
        )
        .is_err());
}

#[test]
fn concurrent_first_use_and_reserve_converge() {
    let fx = Fx::new();
    let server = "srv-race";
    // First use races registry initialization from several processes.
    let mut handles = Vec::new();
    for _ in 0..4 {
        let state = fx.state();
        let home = fx.root.clone();
        handles.push(std::thread::spawn(move || {
            call_at(&state, &home, "revision", json!({"server": server}))
        }));
    }
    for h in handles {
        let out = h.join().unwrap().unwrap();
        assert_eq!(out["revision"], 0);
    }
    // Two openers race one claim: exactly one creates, the other waits.
    let mut handles = Vec::new();
    for _ in 0..2 {
        let state = fx.state();
        let home = fx.root.clone();
        handles.push(std::thread::spawn(move || {
            // Mirror the Lua caller: on "retry", refresh the revision
            // and try again.
            for _ in 0..50 {
                let fresh = call_at(&state, &home, "revision", json!({"server": server})).unwrap()
                    ["revision"]
                    .as_i64()
                    .unwrap();
                let out = call_at(
                    &state,
                    &home,
                    "reserve",
                    json!({"server": server, "path": "/ws/race", "revision": fresh}),
                )
                .unwrap();
                let status = out["status"].as_str().unwrap().to_string();
                if status != "retry" {
                    return status;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("reserve kept returning retry");
        }));
    }
    let mut statuses: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    statuses.sort();
    assert_eq!(statuses, vec!["create", "wait"]);
}

/// Behavioral wire-vocabulary contract for the two reserve statuses
/// no other test drives. Spellings here are hardcoded independently
/// of the producer's enums on purpose: they pin the exact JSON the
/// Lua adapter branches on (`retry` = loop with a fresh revision,
/// `uncertain` = stop and recover by hand). The remaining ops and
/// statuses (`token`, `revision`, `snapshot`, `record`, `release`,
/// `forget`; `create`/`wait`/`ok`) are pinned by the flow tests
/// above against the same literals, and the Lua consumer side is
/// covered by `integrations/rex/tests/ws_client_test.lua`.
#[test]
fn reserve_retry_and_uncertain_wire_statuses() {
    let fx = Fx::new();
    let server = "srv";

    // A recorded mapping blocks a new claim and leaves no pending
    // claim row at the current revision: reserve reports `retry`.
    let recorded = fx
        .call(
            "record",
            json!({"server": server, "path": "/ws/mapped", "session_id": "s1"}),
        )
        .unwrap();
    assert_eq!(recorded["status"], "ok");
    let rev = fx.revision(server);
    let res = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/mapped", "revision": rev}),
        )
        .unwrap();
    assert_eq!(res["status"], "retry");
    assert!(res.get("token").is_none());

    // A claim aged past the freshness window reports `uncertain`
    // (with the pending token), never `wait` or `retry`. Age the
    // stored claim directly instead of sleeping.
    let rev = fx.revision(server);
    let created = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/aged", "revision": rev}),
        )
        .unwrap();
    assert_eq!(created["status"], "create");
    let token = created["token"].as_str().unwrap().to_string();
    let conn = rusqlite::Connection::open(fx.registry()).unwrap();
    conn.execute(
        "UPDATE claims SET created = unixepoch() - 16 WHERE path = '/ws/aged'",
        [],
    )
    .unwrap();
    drop(conn);
    let rev = fx.revision(server);
    let res = fx
        .call(
            "reserve",
            json!({"server": server, "path": "/ws/aged", "revision": rev}),
        )
        .unwrap();
    assert_eq!(res["status"], "uncertain");
    assert_eq!(res["token"], token);
}

#[test]
fn probe_is_side_effect_free_and_needs_no_home() {
    let fx = Fx::new();
    // Probe answers with no HOME/XDG_STATE_HOME at all, and never
    // creates a registry: it is the explicit capability check.
    let mut child = Command::new(env!("CARGO_BIN_EXE_ws-rex-helper"))
        .arg("probe")
        .env_remove("HOME")
        .env_remove("XDG_STATE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"not json")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["protocol"], 3);
    assert_eq!(v["status"], "ok");
    let ops: Vec<&str> = v["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o.as_str().unwrap())
        .collect();
    assert!(ops.contains(&"probe"), "{ops:?}");
    assert!(ops.contains(&"reserve"), "{ops:?}");
    let caps: Vec<&str> = v["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(caps.contains(&"revision_bound_prepare"), "{caps:?}");
    assert!(caps.contains(&"generation_settlement"), "{caps:?}");
    assert!(!fx.registry().exists(), "probe must not create a registry");
}

#[test]
fn protocol_version_field_and_structured_errors() {
    let fx = Fx::new();
    // Additive version field on ordinary responses (old Lua reads
    // only the fields it knows).
    let rev = fx.call("revision", json!({"server": "s"})).unwrap();
    assert_eq!(rev["protocol"], 3);
    assert_eq!(rev["revision"], 0);
    // A newer declared protocol is refused with a structured category.
    let err = fx
        .call("revision", json!({"server": "s", "protocol": 99}))
        .unwrap_err();
    assert!(err.contains("unsupported_protocol"), "{err}");
    assert!(err.contains("99"), "{err}");
    // Validation failures carry the invalid_request category.
    let err = fx
        .call(
            "reserve",
            json!({"server": "s", "path": "relative", "revision": 0}),
        )
        .unwrap_err();
    assert!(err.contains("\"category\":\"invalid_request\""), "{err}");
    assert!(err.contains("expected an absolute workspace path"), "{err}");
}

#[test]
fn coordinator_prepare_settle_reconcile_flow() {
    let fx = Fx::new();
    let server = "srv1";
    // Host-shaped prepare: revision read before the live list.
    let prep_now = |path: &str, live: Value| {
        let revision = fx.revision(server);
        fx.call(
            "prepare_open",
            json!({"server": server, "path": path, "live": live, "revision": revision}),
        )
        .unwrap()
    };

    // prepare_open authorizes a creation and persists its claim.
    let prep = prep_now("/ws/a", json!([]));
    assert_eq!(prep["protocol"], 3);
    assert_eq!(prep["status"], "create");
    let token = prep["token"].as_str().unwrap().to_string();
    let generation = prep["generation"].as_i64().unwrap();

    // A second prepare waits on the fresh claim.
    let prep2 = prep_now("/ws/a", json!([]));
    assert_eq!(prep2["status"], "wait");

    // settle_create records the confirmed creation; replay is fine.
    for _ in 0..2 {
        let settled = fx
            .call(
                "settle_create",
                json!({"server": server, "path": "/ws/a", "session_id": "s1", "token": token, "generation": generation}),
            )
            .unwrap();
        assert_eq!(settled["status"], "ok");
        assert_eq!(settled["session_id"], "s1");
    }

    // prepare_open now maps the live session.
    let prep3 = prep_now("/ws/a", json!([{"session_id": "s1", "label": "a"}]));
    assert_eq!(prep3["status"], "mapped");
    assert_eq!(prep3["session_id"], "s1");
    assert_eq!(prep3["label"], "a");

    // reconcile_claim with a conclusive rejection releases a claim
    // only while it is still current under that token.
    let prep4 = prep_now("/ws/b", json!([]));
    let token_b = prep4["token"].as_str().unwrap().to_string();
    let generation_b = prep4["generation"].as_i64().unwrap();
    let rec = fx
        .call(
            "reconcile_claim",
            json!({"server": server, "path": "/ws/b", "token": token_b, "generation": generation_b, "verdict": "rejected"}),
        )
        .unwrap();
    assert_eq!(rec["status"], "ok");
    assert_eq!(rec["released"], true);
    let rec2 = fx
        .call(
            "reconcile_claim",
            json!({"server": server, "path": "/ws/b", "token": token_b, "generation": generation_b, "verdict": "rejected"}),
        )
        .unwrap();
    assert_eq!(rec2["released"], false);
    // After release, a fresh prepare may authorize again.
    let prep5 = prep_now("/ws/b", json!([]));
    assert_eq!(prep5["status"], "create");

    // Unknown verdicts are invalid requests, structurally reported.
    let err = fx
        .call(
            "reconcile_claim",
            json!({"server": server, "path": "/ws/b", "token": "t", "generation": generation_b, "verdict": "timed_out"}),
        )
        .unwrap_err();
    assert!(err.contains("\"category\":\"invalid_request\""), "{err}");
    assert!(err.contains("unknown claim verdict"), "{err}");

    // Fail-closed negotiation: a protocol-2-shaped prepare_open
    // (no revision binding) is refused before any authorization.
    let err = fx
        .call(
            "prepare_open",
            json!({"server": server, "path": "/ws/c", "live": []}),
        )
        .unwrap_err();
    assert!(err.contains("\"category\":\"invalid_request\""), "{err}");
}

/// Cross-language harness: the installed-shape Lua adapter
/// (`integrations/rex/ws.lua`) driving this real helper process over
/// JSON, with only the Rex host stubbed. Covers reserve/record/select
/// and same-token ack-loss replay against a temporary SQLite registry.
/// Skips when no `lua` interpreter is available (the stubbed harness in
/// `integrations/rex/tests/ws_client_test.lua` still runs manually).
#[test]
fn installed_lua_drives_real_helper() {
    if Command::new("lua").arg("-v").output().is_err() {
        eprintln!("skipping installed-lua integration: no lua interpreter");
        return;
    }
    let fx = Fx::new();
    let state = fx.state();
    let home = fx.root.join("home");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = root.join("integrations/rex/tests/ws_helper_integration_test.lua");
    let adapter = root.join("integrations/rex/ws.lua");
    let out = Command::new("lua")
        .arg(&script)
        .arg(env!("CARGO_BIN_EXE_ws-rex-helper"))
        .arg(&state)
        .arg(&home)
        .arg(&adapter)
        .env("XDG_STATE_HOME", &state)
        .env("HOME", &home)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "lua harness failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("ws_helper_integration_test: ok"),
        "{stdout}"
    );
    assert!(fx.registry().exists(), "real registry must be created");
}
