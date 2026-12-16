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

    // Unknown command suggests the closest match, exit 2.
    let out = fx.run(&["lst"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("did you mean 'list'?"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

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
fn rex_template_binding_points_match_the_substitutions() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lua = std::fs::read_to_string(root.join("integrations/rex/ws.lua")).unwrap();
    let main_src = std::fs::read_to_string(root.join("crates/ws-cli/src/rex_install.rs")).unwrap();
    for key in ["PACKAGED_WS_BIN", "PACKAGED_STORE_BIN"] {
        assert!(
            lua.contains(&format!("local {key} = nil")),
            "template must keep the {key} binding point"
        );
        assert!(
            main_src.contains(&format!("local {key} = ")),
            "setup must substitute the {key} binding point"
        );
    }
    // The canonical template is embedded in the CLI binary, and the
    // rendered module carries a verifiable artifact header.
    assert!(
        main_src.contains("include_str!(\"../../../integrations/rex/ws.lua\")"),
        "setup must embed the canonical template, not search for it"
    );
    assert!(
        main_src.contains("-- ws-rex-artifact: ws.lua "),
        "rendered modules must carry artifact metadata"
    );
    assert!(
        main_src.contains("fn lua_string_literal"),
        "bindings must be quoted Lua literals, not long-string substitution"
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
