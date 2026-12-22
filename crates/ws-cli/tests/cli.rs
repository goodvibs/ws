//! Standalone CLI binary tests: JSON channel discipline, exit codes, and
//! the plain-path contract.

use std::path::PathBuf;
use std::process::{Command, Output};
struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
    case: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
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
            _tmp: tmp,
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
            .env_remove("XDG_STATE_HOME")
            .output()
            .unwrap()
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

    let out = fx.run(&["create", "work:proj", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rec = stdout_json(&out);
    assert_eq!(rec["name"], "proj");
    assert_eq!(rec["group"], "work");
    assert_eq!(rec["kind"], "default");
    assert!(rec["modified"].as_str().unwrap().ends_with('Z'));

    // path always emits one plain path + newline, never JSON.
    let out = fx.run(&["path", "work:proj"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.ends_with('\n') && !text.trim().contains('\n'));
    assert!(text.trim().ends_with("work/proj"));

    let out = fx.run(&["info", "work:proj", "--json"]);
    assert_eq!(stdout_json(&out)["children"], serde_json::json!([]));

    // dry-run preview then real removal.
    let out = fx.run(&["rm", "work:proj", "--dry-run", "--json"]);
    assert!(out.status.success());
    let preview = stdout_json(&out);
    assert_eq!(preview["actions"][0]["kind"], "remove_dir");
    assert_eq!(preview["consumes_contents"], true);
    assert!(fx.work.join("proj").exists());

    let out = fx.run(&["rm", "work:proj", "--json"]);
    assert!(out.status.success());
    assert_eq!(stdout_json(&out)["removed"], true);
    assert!(!fx.work.join("proj").exists());
}

#[test]
fn cli_rm_delete_partial_json_when_detach_is_refused() {
    let fx = Fixture::new();
    let out = fx.run(&["create", "work:proj", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let proj = fx.work.join("proj");
    let inner = proj.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(
        proj.join(".ws.toml"),
        "[[children]]\npath = \"inner\"\nowned = true\n",
    )
    .unwrap();
    // Break manifest locking deterministically: locks path is a file.
    // State dir is ~/.local/state/ws (XDG_STATE_HOME removed in run()).
    let locks = fx
        .home
        .join(".local")
        .join("state")
        .join("ws")
        .join("locks");
    std::fs::create_dir_all(locks.parent().unwrap()).unwrap();
    std::fs::write(&locks, "not a directory").unwrap();

    let out = fx.run(&["rm", "work:proj/inner", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "partial", "{diag}");
    // The physical delete completed; the refused detach is pending
    // (not uncertain): nothing was attempted at the publish step.
    assert_eq!(
        diag["details"]["completed"][0]["kind"], "remove_dir",
        "{diag}"
    );
    assert_eq!(
        diag["details"]["pending"][0]["kind"], "detach_child",
        "{diag}"
    );
    assert!(diag["details"]["uncertain"].is_null(), "{diag}");
    assert!(!inner.exists(), "physical delete already happened");
    assert!(
        proj.join(".ws.toml").exists(),
        "registration remains for retry"
    );
    // Retry choreography (fix the lock, detach only) is owned by
    // the core test `rm_partial_when_detach_fails_then_retry_detaches`.
}

#[test]
fn cli_error_channel_and_exit_codes() {
    let fx = Fixture::new();
    // Domain failure: exit 1, empty stdout, one JSON diagnostic on stderr.
    let out = fx.run(&["info", "work:ghost", "--json"]);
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

    // `--json` is a global root flag: `path --json` parses and is
    // ignored for output (`path` always renders plain text).
    let out = fx.run(&["create", "work:proj"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = fx.run(&["path", "work:proj", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "path --json: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.ends_with('\n') && !text.trim().contains('\n'));
    assert!(text.trim().ends_with("work/proj"));

    let out = fx.run(&["frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn cli_parser_edge_cases() {
    let fx = Fixture::new();
    let usage = |args: &[&str]| {
        let out = fx.run(args);
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        assert!(out.stdout.is_empty(), "args: {args:?}");
        let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["code"], "usage", "args: {args:?}");
        diag["message"].as_str().unwrap().to_string()
    };
    // Value attached to a boolean flag. (A `--json` token before
    // `--` makes the clap failure a JSON diagnostic instead of the
    // raw render.)
    assert!(usage(&["create", "x", "--git=true", "--json"]).contains("unexpected value"));
    assert!(usage(&["rm", "x", "-f=true", "--json"]).contains("unexpected argument"));
    // Missing option values (end of argv; --json first so it is not eaten
    // as the missing value). `create` has no --group flag anymore.
    assert!(
        usage(&["create", "--json", "work:x", "--group", "work"]).contains("unexpected argument")
    );
    assert!(usage(&["list", "--json", "--kind"]).contains("a value is required"));
    // Duplicate occurrences are refused by clap — value options and
    // switches alike.
    assert!(
        usage(&["list", "--kind", "repo", "--kind", "repo", "--json"])
            .contains("cannot be used multiple times")
    );
    assert!(usage(&["create", "x", "--git", "--git", "--json"])
        .contains("cannot be used multiple times"));
    // Unknown short in a bundle.
    assert!(usage(&["rm", "x", "-rz", "--json"]).contains("unexpected argument '-z'"));

    // Attached short values (`-krepo`) work, as does `=` long values.
    let out = fx.run(&["list", "-krepo", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(stdout_json(&out), serde_json::json!([]));

    let out = fx.run(&["create", "work:proj", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(stdout_json(&out)["name"], "proj");

    // Combined boolean shorts: -r (recursive) is accepted alongside --dry-run.
    let out = fx.run(&["rm", "work:proj", "-r", "--dry-run", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `--` makes dash-leading tokens positional: `-weird` reaches the
    // resolver as a target (not_found, exit 1) instead of failing flag
    // parsing as an unknown short (usage, exit 2).
    let out = fx.run(&["path", "-weird"]);
    assert_eq!(out.status.code(), Some(2));
    let out = fx.run(&["path", "--", "-weird"]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn cli_help_surface() {
    let fx = Fixture::new();
    // Help wiring smoke: every shape exits 0 with text on stdout.
    // The tree that generates the text is pinned structurally by
    // the `cli_parse` agreement test; here we pin the binary-level
    // routing and the shapes whose content is contractual.
    for args in [
        &["--help"][..],
        &["list", "--help"][..],
        &["list", "-h"][..],
        &["help", "list"][..],
        &["worktree", "add", "--help"][..],
        &["help", "worktree", "add"][..],
        &["rm", "--help"][..],
    ] {
        let out = fx.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.stdout.is_empty(), "{args:?}");
    }

    // `-h` (short) vs `--help` (long): rm's consumption note lives
    // in the long help only (`after_long_help`).
    let out = fx.run(&["rm", "--help"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("consumes its ordinary contents"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = fx.run(&["rm", "-h"]);
    assert!(out.status.success());
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("consumes its ordinary contents"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    // Bare `ws` and bare groups are clap usage errors on stderr,
    // exit 2. (Accepted divergence: the generated Nushell group
    // stubs still emit their own `usage: ws <group> a|b ...`
    // message with code `usage` — same exit posture, different
    // text, because Nushell has no implicit group nodes.)
    let out = fx.run(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Usage: ws"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let group = "worktree";
    let out = fx.run(&[group]);
    assert_eq!(out.status.code(), Some(2), "{group}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&format!("Usage: ws {group}")),
        "{group}: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `ws child` no longer exists: unknown subcommand, exit 2.
    let out = fx.run(&["child"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unrecognized subcommand 'child'"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Unknown command suggests the closest match (clap's tip), exit 2.
    let out = fx.run(&["lst"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("a similar subcommand exists: 'list'"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `complete` is a hidden CLI leaf: invocable by the generated
    // shell-completion scripts as a data source, but never listed
    // in help.
    let out = fx.run(&["complete", "groups"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "work");
    let out = fx.run(&["complete", "kinds"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let kinds = String::from_utf8_lossy(&out.stdout).into_owned();
    for kind in ["default", "repo", "worktree"] {
        assert!(
            kinds.lines().any(|l| l == kind),
            "kinds missing {kind}: {kinds}"
        );
    }
    let out = fx.run(&["complete", "targets"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Bare `complete` is a usage error (missing kind), not an
    // unknown command.
    let out = fx.run(&["complete"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("unknown command: complete"), "{stderr}");
    assert!(stderr.contains("<KIND>"), "{stderr}");
    // Accepted divergence: clap's suggestion engine does not
    // exclude hidden subcommands, so a typo of `complete` gets a
    // tip naming it. `complete` stays out of every listing.
    let out = fx.run(&["complet"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("a similar subcommand exists: 'complete'"),
        "{stderr}"
    );
    let out = fx.run(&["--help"]);
    assert!(
        !String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.starts_with("  complete")),
        "hidden leaf must not be listed: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // Unknown help topic is a usage error naming the topic.
    let out = fx.run(&["help", "frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unrecognized subcommand 'frobnicate'"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // --version / -V print the package version, exit 0.
    for flag in ["--version", "-V"] {
        let out = fx.run(&[flag]);
        assert_eq!(out.status.code(), Some(0), "{flag}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            env!("CARGO_PKG_VERSION"),
            "{flag}"
        );
    }
}

#[test]
fn cli_invalid_config_diagnostic_shape_is_pinned() {
    // Pinned contract: the invalid_config details object is a frozen
    // external contract ({path, errors}).
    let fx = Fixture::new();
    let bad = fx.root.join("broken.toml");
    std::fs::write(&bad, "[groups]\nwork = 3\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ws"))
        .args(["list", "--json"])
        .current_dir(&fx.case)
        .env("HOME", &fx.home)
        .env("WS_CONFIG", &bad)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "invalid_config");
    let details = &diag["details"];
    let mut keys: Vec<&str> = details
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["errors", "path"]);
    assert_eq!(
        details["path"],
        serde_json::json!(bad.to_string_lossy().into_owned())
    );
    let errors = details["errors"].as_array().unwrap();
    assert!(!errors.is_empty(), "errors must describe the bad config");
    assert!(errors[0].as_str().unwrap().contains("work"));
}
