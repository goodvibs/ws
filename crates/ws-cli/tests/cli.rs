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
    assert!(rec["modified"].as_str().unwrap().ends_with('Z'));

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
fn cli_child_delete_partial_json_when_detach_is_refused() {
    let fx = Fixture::new();
    let out = fx.run(&["create", "proj", "--group", "work", "--json"]);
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

    let out = fx.run(&[
        "child",
        "rm",
        "inner",
        "--parent",
        "work/proj",
        "--delete",
        "--json",
    ]);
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
    // the core test `child_delete_partial_when_detach_fails_then_retry_detaches`.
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

    // `--json` is a global root flag: `path --json` parses and is
    // ignored for output (`path` always renders plain text).
    let out = fx.run(&["create", "proj", "--group", "work"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = fx.run(&["path", "work/proj", "--json"]);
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
    // as the missing value).
    assert!(usage(&["create", "--json", "x", "--group"]).contains("a value is required"));
    assert!(usage(&["list", "--json", "-g"]).contains("a value is required"));
    // Duplicate occurrences are refused by clap — value options and
    // switches alike (the former custom tokenizer silently accepted
    // duplicate switches).
    assert!(usage(&["list", "-g", "work", "--group", "work", "--json"])
        .contains("cannot be used multiple times"));
    assert!(usage(&["create", "x", "--git", "--git", "--json"])
        .contains("cannot be used multiple times"));
    // Unknown short in a bundle.
    assert!(usage(&["rm", "x", "-rz", "--json"]).contains("unexpected argument '-z'"));

    // Attached short value and `=` long value both work.
    let out = fx.run(&["create", "proj", "-gwork", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(stdout_json(&out)["name"], "proj");

    // Combined boolean shorts: -r (recursive) is accepted alongside --dry-run.
    let out = fx.run(&["rm", "work/proj", "-r", "--dry-run", "--json"]);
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
        &["child", "--help"][..],
        &["rex", "--help"][..],
        &["rex", "setup", "--help"][..],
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

    // Per-action rex help agrees with the per-action payloads:
    // `--force` shows only on setup.
    let out = fx.run(&["rex", "setup", "--help"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("--force"));
    let out = fx.run(&["rex", "status", "--help"]);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("--force"));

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
    for group in ["rex", "child", "worktree"] {
        let out = fx.run(&[group]);
        assert_eq!(out.status.code(), Some(2), "{group}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(&format!("Usage: ws {group}")),
            "{group}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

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
    // tip naming it (the former custom suggester never suggested
    // hidden leaves). `complete` stays out of every listing.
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
fn rex_template_keeps_installer_binding_points() {
    // Behavioral contract, not source-text: the canonical template
    // keeps the `nil` ws binding point the installer substitutes.
    // That setup renders it as a quoted literal (and status parses
    // it back) is exercised end-to-end by
    // `rex_install_binary_lifecycle_and_overwrite_protection`
    // below and by the installer's own unit tests in `ws-rex`.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lua = std::fs::read_to_string(root.join("integrations/rex/ws.lua")).unwrap();
    assert!(
        lua.contains("local PACKAGED_WS_BIN = nil"),
        "template must keep the PACKAGED_WS_BIN binding point"
    );
}

#[test]
fn rex_force_is_setup_only() {
    // `--force` exists only on setup's generated payload struct,
    // so clap itself rejects it for status/unlink at parse time —
    // a usage error (exit 2), JSON diagnostic on stderr, before
    // anything is read or written.
    let fx = Fixture::new();
    for action in ["status", "unlink"] {
        let out = fx.run(&["rex", action, "--force", "--json"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{action} --force stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "{action} --force stdout must be empty"
        );
        let diag: serde_json::Value =
            serde_json::from_slice(&out.stderr).expect("stderr diagnostic must be JSON");
        assert_eq!(diag["code"], "usage", "{action}: {diag}");
        assert!(
            diag["message"].as_str().unwrap().contains("--force"),
            "{action}: {diag}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rex_install_binary_lifecycle_and_overwrite_protection() {
    use std::os::unix::fs::PermissionsExt;

    let fx = Fixture::new();
    let data_home = fx.root.join("data-home");
    let config_home = fx.root.join("config-home");
    // A stand-in executable for binding edits: status reports the
    // binding it finds and whether that path is executable.
    let other_stub = fx.root.join("other-ws");
    std::fs::write(&other_stub, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&other_stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_ws"));
    let module = data_home.join("ws").join("rex").join("ws.lua");
    let run_rex = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_ws"))
            .args(args)
            .current_dir(&fx.case)
            .env("HOME", &fx.home)
            .env("WS_CONFIG", fx.root.join("config.toml"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("XDG_DATA_HOME", &data_home)
            .env("XDG_CONFIG_HOME", &config_home)
            .env_remove("REX_CONFIG")
            .env_remove("XDG_STATE_HOME")
            .output()
            .unwrap()
    };
    let stderr = |out: &Output| String::from_utf8_lossy(&out.stderr).into_owned();

    // Fresh setup renders the module; status reports the link and
    // the single ws binding.
    let out = run_rex(&["rex", "setup"]);
    assert!(out.status.success(), "fresh setup: {}", stderr(&out));
    assert!(module.exists(), "module rendered at {}", module.display());
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "fresh status: {}", stderr(&out));
    let status = stdout_json(&out);
    assert_eq!(status["ws_ok"], true);
    assert!(status["ws_bin"].as_str().is_some_and(|s| !s.is_empty()));

    // Binding-only edit: status reports the edited binding (the
    // stub is executable, so ws_ok stays true), and plain setup
    // rewrites the module back to the freshly rendered bytes.
    let exe_str = exe.to_string_lossy().into_owned();
    let edited = std::fs::read_to_string(&module)
        .unwrap()
        .replace(&exe_str, &other_stub.to_string_lossy());
    std::fs::write(&module, &edited).unwrap();
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "edited status: {}", stderr(&out));
    let status = stdout_json(&out);
    assert_eq!(
        status["ws_bin"].as_str(),
        Some(&*other_stub.to_string_lossy())
    );
    assert_eq!(status["ws_ok"], true);
    let out = run_rex(&["rex", "setup"]);
    assert!(
        out.status.success(),
        "setup overwrites an edited module without --force: {}",
        stderr(&out)
    );
    let restored = std::fs::read_to_string(&module).unwrap();
    assert!(restored.contains(&exe_str), "{restored}");
    assert!(!restored.contains(&*other_stub.to_string_lossy()));

    // Binary-boundary smoke for the recognition gate (the full
    // matrix — edited bodies, long-string and malformed bindings —
    // is pinned by ws-rex unit tests): an unrecognized module is
    // refused by plain setup and left unchanged; --force
    // overwrites it.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = std::fs::read_to_string(root.join("integrations/rex/ws.lua")).unwrap();
    std::fs::write(&module, &template).unwrap();
    let out = run_rex(&["rex", "setup"]);
    assert!(
        !out.status.success(),
        "raw template must be refused: {}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("unrecognized"), "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&module).unwrap(), template);
    let out = run_rex(&["rex", "setup", "--force"]);
    assert!(out.status.success(), "forced overwrite: {}", stderr(&out));
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "post-force status: {}", stderr(&out));
    assert_eq!(stdout_json(&out)["ws_ok"], true);

    // Concurrent double setup converges on one clean result: at
    // least one wins, the loser (if any) fails with a plain io
    // error rather than corrupting the install, and no temp-file
    // debris remains.
    std::fs::remove_file(&module).unwrap();
    let link = config_home.join("rex").join("ws_rex.lua");
    let _ = std::fs::remove_file(&link);
    let spawn_setup = || {
        Command::new(env!("CARGO_BIN_EXE_ws"))
            .args(["rex", "setup"])
            .current_dir(&fx.case)
            .env("HOME", &fx.home)
            .env("WS_CONFIG", fx.root.join("config.toml"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("XDG_DATA_HOME", &data_home)
            .env("XDG_CONFIG_HOME", &config_home)
            .env_remove("REX_CONFIG")
            .env_remove("XDG_STATE_HOME")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = spawn_setup();
    let second = spawn_setup();
    let out1 = first.wait_with_output().unwrap();
    let out2 = second.wait_with_output().unwrap();
    assert!(
        out1.status.success() || out2.status.success(),
        "concurrent setups both failed: {} / {}",
        stderr(&out1),
        stderr(&out2)
    );
    for out in [&out1, &out2] {
        if !out.status.success() {
            let msg = stderr(out);
            let explained = ["could not link", "refusing to overwrite"]
                .iter()
                .any(|needle| msg.contains(needle));
            assert!(
                explained,
                "loser must explain itself: status={:?} stderr={msg} stdout={}",
                out.status,
                String::from_utf8_lossy(&out.stdout)
            );
        }
    }
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "post-race status: {}", stderr(&out));
    assert_eq!(stdout_json(&out)["ws_ok"], true);
    // The surviving module is the intact rendered text, not just
    // a parseable binding.
    let module_text = std::fs::read_to_string(&module).unwrap();
    assert!(
        module_text.starts_with("-- ws-rex managed module:"),
        "{module_text}"
    );
    assert!(module_text.contains("local PACKAGED_WS_BIN = \""));
    assert!(module_text.contains("local M = {}"));
    let debris: Vec<_> = std::fs::read_dir(module.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(debris.is_empty(), "staging debris left behind: {debris:?}");

    // Doctor model: a successfully produced status report for a
    // broken installation is result data (stdout, exit 0, empty
    // stderr) in both modes. Install via a deletable copy of the
    // ws binary, then remove the copy so the module stays
    // installed while its ws binding breaks.
    let ws_copy = fx.root.join("ws-copy");
    std::fs::copy(&exe, &ws_copy).unwrap();
    std::fs::set_permissions(&ws_copy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(&ws_copy)
        .args(["rex", "setup", "--force"])
        .current_dir(&fx.case)
        .env("HOME", &fx.home)
        .env("WS_CONFIG", fx.root.join("config.toml"))
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("XDG_DATA_HOME", &data_home)
        .env("XDG_CONFIG_HOME", &config_home)
        .env_remove("REX_CONFIG")
        .env_remove("XDG_STATE_HOME")
        .output()
        .unwrap();
    assert!(out.status.success(), "copy setup: {}", stderr(&out));
    std::fs::remove_file(&ws_copy).unwrap();
    let out = run_rex(&["rex", "status"]);
    assert!(
        out.status.success(),
        "broken-binding status: {}",
        stderr(&out)
    );
    assert!(stderr(&out).is_empty(), "stderr: {}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("unavailable"), "{text}");
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(
        out.status.success(),
        "broken-binding status --json: {}",
        stderr(&out)
    );
    assert!(stderr(&out).is_empty());
    let status = stdout_json(&out);
    assert_eq!(status["ws_ok"], false);

    // Failed inspections stay errors: module missing behind an
    // otherwise correct symlink, and invalid UTF-8 module bytes.
    std::fs::remove_file(&module).unwrap();
    let out = run_rex(&["rex", "status", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        out.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "io", "{diag}");
    std::fs::write(&module, [0xff, 0xfe]).unwrap();
    let out = run_rex(&["rex", "status", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
    let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "io", "{diag}");

    // Setup JSON surfaces the rediscovered already_linked/updated
    // facts (fresh vs rerun differ only there); unlink JSON gains
    // entry_file in both cases.
    std::fs::remove_file(&module).unwrap();
    std::fs::remove_file(&link).unwrap();
    let out = run_rex(&["rex", "setup", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let setup = stdout_json(&out);
    assert_eq!(setup["already_linked"], false, "{setup}");
    assert_eq!(setup["updated"], true, "{setup}");
    let out = run_rex(&["rex", "setup", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let setup = stdout_json(&out);
    assert_eq!(setup["already_linked"], true, "{setup}");
    assert_eq!(setup["updated"], false, "{setup}");
    let out = run_rex(&["rex", "unlink", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let unlink = stdout_json(&out);
    assert_eq!(unlink["removed"], true, "{unlink}");
    assert!(
        unlink.as_object().unwrap().contains_key("entry_file"),
        "{unlink}"
    );
    let out = run_rex(&["rex", "unlink", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let unlink = stdout_json(&out);
    assert_eq!(unlink["removed"], false, "{unlink}");
    assert!(
        unlink.as_object().unwrap().contains_key("entry_file"),
        "{unlink}"
    );
}

#[test]
fn cli_invalid_config_diagnostic_shape_is_pinned() {
    // Phase 0 baseline: the invalid_config details object is a frozen
    // external contract ({path, errors}) even though later phases type
    // it internally.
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
