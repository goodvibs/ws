//! Architecture boundary pins (advisor-findings plan, Phase G).
//!
//! The dependency direction established by the migration is
//! enforced here by tests, not by convention:
//!
//! ```text
//! nu-bridge (generic plugin machinery)
//!     ^
//! ws-core ──────────────── realm of domain truth: typed requests,
//!     ^                    WsError, manifest, removal/worktree ops.
//!     │                    Knows nothing of argv, dispatch, or shells.
//! ws-commands ─────────── transport: argv parsing, descriptors,
//!     ^                    diagnostics projection, codegen sources.
//! ws-cli / ws-nu / ws-gen  front doors (thin rendering/dispatch).
//! ws-rex ──────────────── sibling: depends on ws-core only; the Lua
//!                          adapter drives it over stdin/stdout JSON.
//! ```
//!
//! Dependency edges are read from `cargo metadata` JSON (package
//! ids resolved to names; dependency kinds honored, so a banned
//! edge cannot hide as a dev-dependency, a renamed dependency, or
//! a target-specific one). The source-level scan additionally
//! pins that no transport machinery (`nu_bridge`, the bridge
//! traits, the CLI tokenizer) appears in core sources at all:
//! core owns strict `FromStr` spellings, and the bridge
//! `FromText` wrappers delegating to them live in `ws-commands`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Workspace member name -> set of normal-dependency package names,
/// from `cargo metadata --no-deps`.
fn normal_dep_names() -> HashMap<String, HashSet<String>> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(root())
        .output()
        .expect("cargo metadata should run");
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("cargo metadata emits JSON");
    let packages: HashMap<&str, &serde_json::Value> = meta["packages"]
        .as_array()
        .expect("packages array")
        .iter()
        .map(|p| (p["id"].as_str().expect("package id"), p))
        .collect();
    let mut graph = HashMap::new();
    for member_id in meta["workspace_members"].as_array().expect("members") {
        let id = member_id.as_str().expect("member id");
        let pkg = packages[id];
        let name = pkg["name"].as_str().expect("package name").to_string();
        let mut deps = HashSet::new();
        for dep in pkg["dependencies"].as_array().expect("dependencies") {
            // `kind` is null for normal deps, "dev"/"build" otherwise;
            // target-specific normal deps (`target` set) still count.
            if dep["kind"].is_null() {
                deps.insert(dep["name"].as_str().expect("dep name").to_string());
            }
        }
        graph.insert(name, deps);
    }
    graph
}

fn deps_of<'a>(graph: &'a HashMap<String, HashSet<String>>, krate: &str) -> &'a HashSet<String> {
    graph
        .get(krate)
        .unwrap_or_else(|| panic!("{krate} must be a workspace member: {graph:?}"))
}

#[test]
fn core_depends_on_no_transport_or_front_door() {
    let graph = normal_dep_names();
    let deps = deps_of(&graph, "ws-core");
    for banned in [
        "ws-commands",
        "ws-cli",
        "ws-nu",
        "ws-rex",
        "ws-gen",
        "nu-bridge",
        "nu-bridge-derive",
    ] {
        assert!(
            !deps.contains(banned),
            "ws-core must not depend on {banned}: {deps:?}"
        );
    }
}

#[test]
fn commands_sits_between_core_and_front_doors() {
    let graph = normal_dep_names();
    let deps = deps_of(&graph, "ws-commands");
    assert!(
        deps.contains("ws-core"),
        "ws-commands builds on ws-core: {deps:?}"
    );
    for banned in ["ws-cli", "ws-nu", "ws-gen", "ws-rex"] {
        assert!(
            !deps.contains(banned),
            "ws-commands must not depend on {banned}: {deps:?}"
        );
    }
}

#[test]
fn rex_depends_on_core_only() {
    let graph = normal_dep_names();
    let deps = deps_of(&graph, "ws-rex");
    assert!(
        deps.contains("ws-core"),
        "ws-rex builds on ws-core: {deps:?}"
    );
    for banned in ["ws-commands", "ws-cli", "ws-nu", "ws-gen"] {
        assert!(
            !deps.contains(banned),
            "ws-rex must not depend on {banned}: {deps:?}"
        );
    }
}

#[test]
fn front_doors_do_not_depend_on_each_other() {
    let graph = normal_dep_names();
    for (krate, banned) in [
        ("ws-nu", "ws-cli"),
        ("ws-cli", "ws-nu"),
        ("ws-gen", "ws-cli"),
        ("ws-gen", "ws-nu"),
    ] {
        let deps = deps_of(&graph, krate);
        assert!(
            !deps.contains(banned),
            "{krate} must not depend on {banned}: {deps:?}"
        );
    }
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Non-comment lines of a Rust source file (doc cross-references to
/// the transport layer are welcome; code must not reference it).
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
}

#[test]
fn core_sources_carry_no_transport_machinery() {
    for file in rust_files(&root().join("crates/ws-core/src")) {
        let text = std::fs::read_to_string(&file).unwrap();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        for line in code_lines(&text) {
            for banned in [
                "ParseExt",
                "HandleArgs",
                "struct Parsed",
                "ws_commands",
                "nu_bridge",
                "lexopt",
            ] {
                assert!(
                    !line.contains(banned),
                    "{name}: transport marker `{banned}` in code line: {}",
                    line.trim()
                );
            }
        }
    }
}
