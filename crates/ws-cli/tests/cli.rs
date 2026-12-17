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

    // Retry after fixing the lock detaches only.
    std::fs::remove_file(&locks).unwrap();
    let out = fx.run(&[
        "child",
        "rm",
        "inner",
        "--parent",
        "work/proj",
        "--delete",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!proj.join(".ws.toml").exists());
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
    // Value attached to a boolean flag. (--json anywhere makes the
    // diagnostic JSON; the pre-scan is argv-wide.)
    assert!(usage(&["create", "x", "--git=true", "--json"]).contains("does not take a value"));
    assert!(usage(&["rm", "x", "-f=true", "--json"]).contains("does not take a value"));
    // Missing option values (end of argv; --json first so it is not eaten
    // as the missing value).
    assert!(usage(&["create", "--json", "x", "--group"]).contains("requires a value"));
    assert!(usage(&["list", "--json", "-g"]).contains("requires a value"));
    // Duplicate value options are refused; duplicate switches are not.
    assert!(usage(&["list", "-g", "work", "--group", "work", "--json"]).contains("given twice"));
    // Unknown short in a bundle.
    assert!(usage(&["rm", "x", "-rz", "--json"]).contains("unknown option: -z"));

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
    // Help wiring smoke: every shape exits 0 with text on stdout. The
    // text itself is pinned byte-for-byte by command_spec unit goldens;
    // this only proves the binary routes argv there.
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

    // Bare groups are usage errors with one shared shape, exit 2
    // (the Nushell module generates the same message, same code).
    for (group, usage) in [
        ("rex", "usage: ws rex setup|status|unlink ..."),
        ("child", "usage: ws child add|rm ..."),
        ("worktree", "usage: ws worktree add|rm ..."),
    ] {
        let out = fx.run(&[group]);
        assert_eq!(out.status.code(), Some(2), "{group}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(usage),
            "{group}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Unknown command suggests the closest match, exit 2.
    let out = fx.run(&["lst"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("did you mean 'list'?"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // The hidden Nu-only `complete` leaf is unknown on the CLI and
    // must not suggest itself.
    let out = fx.run(&["complete"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown command: complete"), "{stderr}");
    assert!(!stderr.contains("did you mean 'complete'"), "{stderr}");

    // Unknown help topic is a usage error naming the topic.
    let out = fx.run(&["help", "frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown help topic: frobnicate"));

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
    // keeps the two `nil` binding points the installer substitutes.
    // That setup renders them as quoted literals under the artifact
    // header (and status parses them back) is exercised end-to-end
    // by `rex_install_binary_lifecycle_and_overwrite_protection`
    // below and by the installer's own unit tests in `ws-rex`.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lua = std::fs::read_to_string(root.join("integrations/rex/ws.lua")).unwrap();
    for key in ["PACKAGED_WS_BIN", "PACKAGED_STORE_BIN"] {
        assert!(
            lua.contains(&format!("local {key} = nil")),
            "template must keep the {key} binding point"
        );
    }
}

#[test]
fn rex_force_is_setup_only() {
    // `--force` parses everywhere (full RexArgs spec) but is only
    // meaningful for setup: structured applicability validation
    // rejects it for status/unlink before anything is read or
    // written — a usage error (exit 2), JSON diagnostic on stderr.
    // (Regression coverage for the former `validate_force` unit
    // test, now pinned at the binary boundary.)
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
        assert_eq!(diag["message"], "unexpected --force", "{action}: {diag}");
    }
}

#[cfg(unix)]
#[test]
fn rex_install_binary_lifecycle_and_overwrite_protection() {
    use std::os::unix::fs::PermissionsExt;

    let fx = Fixture::new();
    let data_home = fx.root.join("data-home");
    let config_home = fx.root.join("config-home");
    let stub_log = fx.root.join("probe.log");
    // Stub helper: logs every probe invocation and answers with a
    // protocol-3 coordinator-capable probe response.
    let stub = fx.root.join("ws-rex-helper-stub");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\necho probe >> {}\ncat >/dev/null\n\
             printf '{{\"protocol\":3,\"capabilities\":\
             [\"revision_bound_prepare\",\"generation_settlement\"]}}\\n'\n",
            stub_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A second executable the binding edit can point at: if status
    // wrongly probed the edited binding, this script's probe would
    // land in the same log.
    let other_stub = fx.root.join("other-helper");
    std::fs::write(
        &other_stub,
        format!(
            "#!/bin/sh\necho probe >> {}\ncat >/dev/null\n",
            stub_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&other_stub, std::fs::Permissions::from_mode(0o755)).unwrap();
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
            .env("WS_REX_HELPER", &stub)
            .env_remove("REX_CONFIG")
            .env_remove("WS_REX_LUA")
            .env_remove("XDG_STATE_HOME")
            .output()
            .unwrap()
    };
    let stderr = |out: &Output| String::from_utf8_lossy(&out.stderr).into_owned();

    // Fresh setup installs a current artifact; status probes the
    // bound helper (log line) and reports protocol + coordinator.
    let out = run_rex(&["rex", "setup"]);
    assert!(out.status.success(), "fresh setup: {}", stderr(&out));
    assert!(module.exists(), "module rendered at {}", module.display());
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "fresh status: {}", stderr(&out));
    let status = stdout_json(&out);
    assert_eq!(status["artifact"]["classification"], "current");
    assert_eq!(status["artifact"]["current"], true);
    assert_eq!(status["helper_protocol"], 3);
    assert_eq!(status["helper_coordinator"], true);
    assert!(stub_log.exists(), "status must probe an intact artifact");

    // Binding-only edit: detected as modified, the edited binding
    // is never executed, and setup refuses without --force.
    let edited = std::fs::read_to_string(&module).unwrap().replace(
        &stub.to_string_lossy().into_owned(),
        &other_stub.to_string_lossy(),
    );
    std::fs::write(&module, &edited).unwrap();
    let _ = std::fs::remove_file(&stub_log);
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "edited status: {}", stderr(&out));
    let status = stdout_json(&out);
    assert_eq!(status["artifact"]["classification"], "modified");
    assert_eq!(status["artifact"]["intact"], false);
    assert!(status["helper_protocol"].is_null(), "{status}");
    assert!(status["helper_coordinator"].is_null(), "{status}");
    assert!(!stub_log.exists(), "modified artifact must not be probed");
    let out = run_rex(&["rex", "setup"]);
    assert!(!out.status.success(), "setup must refuse a modified module");
    assert!(
        stderr(&out).contains("locally modified"),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_to_string(&module).unwrap(), edited);
    let out = run_rex(&["rex", "setup", "--force"]);
    assert!(out.status.success(), "forced setup: {}", stderr(&out));

    // Downgrading the header to format=1/protocol=2 yields an
    // intact v1 artifact (the v2 digest covers the same bytes the
    // v1 rules cover): migratable without force. Editing its
    // body makes it modified v1: refused without force.
    let v1 = std::fs::read_to_string(&module)
        .unwrap()
        .replace("format=2 protocol=3", "format=1 protocol=2");
    std::fs::write(&module, &v1).unwrap();
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "v1 status: {}", stderr(&out));
    let status = stdout_json(&out);
    assert_eq!(status["artifact"]["classification"], "legacy");
    assert_eq!(status["artifact"]["format"], 1);
    assert_eq!(status["artifact"]["intact"], true);
    let out = run_rex(&["rex", "setup"]);
    assert!(out.status.success(), "v1 migration: {}", stderr(&out));
    let v1_edited = std::fs::read_to_string(&module)
        .unwrap()
        .replace("format=2 protocol=3", "format=1 protocol=2")
        .replace("local M = {}", "local M = { -- edited\n}");
    std::fs::write(&module, &v1_edited).unwrap();
    let out = run_rex(&["rex", "setup"]);
    assert!(!out.status.success(), "modified v1 must be refused");
    assert_eq!(std::fs::read_to_string(&module).unwrap(), v1_edited);
    let out = run_rex(&["rex", "setup", "--force"]);
    assert!(out.status.success(), "forced v1 replace: {}", stderr(&out));

    // The raw canonical template (the old installer's copy) and a
    // pre-metadata module with executable bindings both migrate
    // without force.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = std::fs::read_to_string(root.join("integrations/rex/ws.lua")).unwrap();
    std::fs::write(&module, &template).unwrap();
    let out = run_rex(&["rex", "setup"]);
    assert!(
        out.status.success(),
        "raw template migration: {}",
        stderr(&out)
    );
    std::fs::write(
        &module,
        format!(
            "local PACKAGED_WS_BIN = [[{}]]\nlocal PACKAGED_STORE_BIN = [[{}]]\nreturn {{}}\n",
            other_stub.display(),
            other_stub.display()
        ),
    )
    .unwrap();
    let out = run_rex(&["rex", "setup"]);
    assert!(out.status.success(), "legacy migration: {}", stderr(&out));
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(
        out.status.success(),
        "post-migration status: {}",
        stderr(&out)
    );
    assert_eq!(stdout_json(&out)["artifact"]["classification"], "current");

    // Concurrent double setup converges on one clean result: at
    // least one wins, the loser (if any) reports the change, and
    // no staging debris remains.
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
            .env("WS_REX_HELPER", &stub)
            .env_remove("REX_CONFIG")
            .env_remove("WS_REX_LUA")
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
            assert!(
                msg.contains("changed during setup") || msg.contains("refusing to overwrite"),
                "loser must explain itself: status={:?} stderr={msg} stdout={}",
                out.status,
                String::from_utf8_lossy(&out.stdout)
            );
        }
    }
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(out.status.success(), "post-race status: {}", stderr(&out));
    assert_eq!(stdout_json(&out)["artifact"]["classification"], "current");
    let debris: Vec<_> = std::fs::read_dir(module.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(debris.is_empty(), "staging debris left behind: {debris:?}");

    // Doctor model: a successfully produced status report for a
    // broken installation is result data (stdout, exit 0, empty
    // stderr) in both modes. Remove the bound stub helper after
    // setup so the artifact stays intact while the binding breaks.
    std::fs::remove_file(&stub).unwrap();
    let out = run_rex(&["rex", "status"]);
    assert!(
        out.status.success(),
        "broken-binding status: {}",
        stderr(&out)
    );
    assert!(stderr(&out).is_empty(), "stderr: {}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("unavailable"), "{text}");
    assert!(text.contains("Artifact: current"), "{text}");
    let out = run_rex(&["rex", "status", "--json"]);
    assert!(
        out.status.success(),
        "broken-binding status --json: {}",
        stderr(&out)
    );
    assert!(stderr(&out).is_empty());
    let status = stdout_json(&out);
    assert_eq!(status["artifact"]["classification"], "current");
    assert_eq!(status["ws_ok"], true);
    assert_eq!(status["store_ok"], false);
    let obj = status.as_object().unwrap();
    assert!(obj.contains_key("helper_protocol"), "{status}");
    assert!(obj.contains_key("helper_coordinator"), "{status}");
    assert_eq!(status["helper_protocol"], serde_json::Value::Null);

    // Restore the stub helper (same script as the fixture head).
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\necho probe >> {}\ncat >/dev/null\n\
             printf '{{\"protocol\":3,\"capabilities\":\
             [\"revision_bound_prepare\",\"generation_settlement\"]}}\\n'\n",
            stub_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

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
