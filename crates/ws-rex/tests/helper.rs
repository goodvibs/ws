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
