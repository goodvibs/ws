//! Black-box tests for the `ws-rex-helper` store port: JSON in/out,
//! asserting registry state through the snapshot op.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

struct Fx {
    root: PathBuf,
}

impl Fx {
    fn new() -> Fx {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("ws-rex-helper-test-{}-{nanos}", std::process::id()));
        let root = std::fs::canonicalize(&root).unwrap_or_else(|_| {
            std::fs::create_dir_all(&root).unwrap();
            std::fs::canonicalize(&root).unwrap()
        });
        Fx { root }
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
        let mut child = Command::new(env!("CARGO_BIN_EXE_ws-rex-helper"))
            .arg(op)
            .env("XDG_STATE_HOME", self.state())
            .env("HOME", &self.root)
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
