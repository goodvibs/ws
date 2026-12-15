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
        .write_all(req.to_string().as_bytes())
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
    fn revision(&self, server: &str) -> i64 {
        self.call("revision", json!({"server": server})).unwrap()["revision"]
            .as_i64()
            .unwrap()
    }
}

#[test]
fn token_does_not_create_registry() {
    let fx = Fx::new();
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
    fx.call(
        "record",
        json!({"server": server, "path": "/ws/a", "session_id": "s1", "token": token}),
    )
    .unwrap();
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
    assert_eq!(wrong["released"], false);
    let right = fx
        .call(
            "release",
            json!({"server": server, "path": "/ws/b", "token": token}),
        )
        .unwrap();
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
    assert!(fx.call("bogus", json!({})).is_err());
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

#[test]
fn lua_adapter_uses_only_the_shared_store_vocabulary() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lua = std::fs::read_to_string(root.join("integrations/rex/ws.lua")).unwrap();
    let src = std::fs::read_to_string(root.join("crates/ws-rex/src/main.rs")).unwrap();
    assert!(src.contains("STORE_OPS") && src.contains("STORE_STATUSES"));
    for op in [
        "token", "revision", "snapshot", "reserve", "record", "release", "forget",
    ] {
        assert!(
            lua.contains(&format!("\"{op}\"")),
            "ws.lua must name store op {op}"
        );
        assert!(
            src.contains(&format!("\"{op}\"")),
            "helper must implement op {op}"
        );
    }
    let vocab = ["ok", "retry", "create", "wait", "uncertain"];
    let mut seen: Vec<String> = Vec::new();
    for marker in ["status == \"", "status ~= \""] {
        let mut rest = lua.as_str();
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            let end = after.find('"').unwrap();
            seen.push(after[..end].to_string());
            rest = after;
        }
    }
    assert!(!seen.is_empty(), "expected Lua status branches to check");
    // Lua-internal flow statuses from its choose() helper are not
    // helper statuses; everything else must be in the shared vocabulary.
    let lua_internal = ["ambiguous", "select", "absent"];
    for status in &seen {
        assert!(
            vocab.contains(&status.as_str()) || lua_internal.contains(&status.as_str()),
            "Lua branches on unknown status {status}"
        );
    }
    for expected in ["create", "wait", "uncertain", "retry"] {
        assert!(
            seen.iter().any(|s| s == expected),
            "Lua must branch on store status {expected}"
        );
    }
    for status in vocab {
        assert!(
            src.contains(&format!("\"{status}\"")),
            "helper must produce status {status}"
        );
    }
}
