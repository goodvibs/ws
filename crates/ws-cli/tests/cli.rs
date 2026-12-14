//! Standalone CLI binary tests: JSON channel discipline, exit codes, and
//! the plain-path contract.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
    case: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let raw = std::env::temp_dir().join(format!("ws-cli-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(&raw).unwrap();
        let root = std::fs::canonicalize(&raw).unwrap();
        let home = root.join("home");
        let work = root.join("work");
        let case = root.join("case");
        for d in [&home, &work, &case] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            root.join("config.toml"),
            format!("[groups]\nwork = \"{}\"\n", work.display()),
        )
        .unwrap();
        Fixture {
            root,
            home,
            work,
            case,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ws"))
            .args(args)
            .current_dir(&self.case)
            .env("HOME", &self.home)
            .env("WS_CONFIG", self.root.join("config.toml"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn stdout_json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

#[test]
fn cli_json_flow_and_path_contract() {
    let fx = Fixture::new();
    let out = fx.run(&["list", "--json"]);
    assert!(out.status.success());
    assert_eq!(stdout_json(&out), serde_json::json!([]));

    let out = fx.run(&["create", "proj", "--group", "work", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rec = stdout_json(&out);
    assert_eq!(rec["name"], "proj");
    assert_eq!(rec["group"], "work");
    assert_eq!(rec["kind"], "default");
    assert!(rec["modified"].as_str().unwrap().ends_with("+00:00"));

    // path always emits one plain path + newline, never JSON.
    let out = fx.run(&["path", "work/proj"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.ends_with('\n') && !text.trim().contains('\n'));
    assert!(text.trim().ends_with("work/proj"));

    let out = fx.run(&["info", "work/proj", "--json"]);
    assert_eq!(stdout_json(&out)["children"], serde_json::json!([]));

    // dry-run preview then real removal.
    let out = fx.run(&["rm", "work/proj", "--dry-run", "--json"]);
    assert!(out.status.success());
    let preview = stdout_json(&out);
    assert_eq!(preview["actions"][0]["kind"], "remove_dir");
    assert_eq!(preview["consumes_contents"], true);
    assert!(fx.work.join("proj").exists());

    let out = fx.run(&["rm", "work/proj", "--json"]);
    assert!(out.status.success());
    assert_eq!(stdout_json(&out)["removed"], true);
    assert!(!fx.work.join("proj").exists());
}

#[test]
fn cli_error_channel_and_exit_codes() {
    let fx = Fixture::new();
    // Domain failure: exit 1, empty stdout, one JSON diagnostic on stderr.
    let out = fx.run(&["info", "work/ghost", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let diag: serde_json::Value =
        serde_json::from_slice(&out.stderr).expect("stderr diagnostic must be JSON");
    assert_eq!(diag["code"], "not_found");
    assert!(diag["message"].as_str().unwrap().contains("ghost"));

    // Usage failure: exit 2.
    let out = fx.run(&["info", "--bogus-flag", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "usage");

    let out = fx.run(&["rm", "--json"]);
    assert_eq!(out.status.code(), Some(2), "rm requires an explicit target");

    let out = fx.run(&["path", "work/x", "--json"]);
    assert_eq!(out.status.code(), Some(2), "--json is not a path flag");

    let out = fx.run(&["frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
}
