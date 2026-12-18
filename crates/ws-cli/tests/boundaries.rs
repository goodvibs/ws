//! Architecture boundary pins.
//!
//! The dependency direction is enforced here by tests, not by
//! convention:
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
//! ws-rex ──────────────── sibling: depends on ws-core only; the
//!                          Rex module installer. The ws-commands
//!                          edge to it is optional (behind
//!                          `rex-install`, enabled by ws-cli alone)
//!                          — never direct from a front door.
//!                          Likewise clap: ws-commands' edge is
//!                          optional (behind `cli`, enabled by
//!                          ws-cli alone), so ws-nu/ws-gen never
//!                          compile it.
//! ```
//!
//! Dependency edges are read from `cargo metadata` JSON (package
//! ids resolved to names). Only normal dependencies are read —
//! dev/build edges are not, so these pins govern the shipped
//! dependency graph, not test-only wiring. The source-level scan
//! additionally
//! pins that no transport machinery (`nu_bridge`, the bridge
//! traits, argv parsing) appears in core sources at all:
//! core owns strict `FromStr` spellings, and the bridge
//! `FromText` wrappers delegating to them live in `ws-commands`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// One declared dependency edge's shape, from `cargo metadata`:
/// the features it requests, whether default features are on, and
/// whether it is optional. The graph test ignores these fields;
/// the `rex-install`/`cli` pins below assert them exactly.
#[derive(Debug, Clone, PartialEq)]
struct DepEdge {
    features: Vec<String>,
    uses_default_features: bool,
    optional: bool,
}

/// `cargo metadata` output, parsed once for the whole test binary.
fn cargo_metadata() -> &'static serde_json::Value {
    static META: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    META.get_or_init(|| {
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
        serde_json::from_slice(&out.stdout).expect("cargo metadata emits JSON")
    })
}

/// `(member name, package JSON)` for every workspace member.
fn member_packages(
    meta: &'static serde_json::Value,
) -> Vec<(&'static str, &'static serde_json::Value)> {
    let packages: HashMap<&str, &serde_json::Value> = meta["packages"]
        .as_array()
        .expect("packages array")
        .iter()
        .map(|p| (p["id"].as_str().expect("package id"), p))
        .collect();
    meta["workspace_members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|id| {
            let pkg = packages[id.as_str().expect("member id")];
            (pkg["name"].as_str().expect("package name"), pkg)
        })
        .collect()
}

/// `(from, to)` -> declared edge shape for every normal dependency.
fn dep_edges() -> HashMap<(String, String), DepEdge> {
    let mut edges = HashMap::new();
    for (from, pkg) in member_packages(cargo_metadata()) {
        for dep in pkg["dependencies"].as_array().expect("dependencies") {
            if !dep["kind"].is_null() {
                continue;
            }
            let to = dep["name"].as_str().expect("dep name").to_string();
            let features = dep["features"]
                .as_array()
                .expect("dep features")
                .iter()
                .map(|f| f.as_str().expect("feature name").to_string())
                .collect();
            edges.insert(
                (from.to_string(), to),
                DepEdge {
                    features,
                    uses_default_features: dep["uses_default_features"]
                        .as_bool()
                        .expect("uses_default_features"),
                    optional: dep["optional"].as_bool().expect("optional"),
                },
            );
        }
    }
    edges
}

/// Workspace member name -> set of normal-dependency package names.
fn normal_dep_names() -> HashMap<String, HashSet<String>> {
    let mut graph = HashMap::new();
    for (name, pkg) in member_packages(cargo_metadata()) {
        // `kind` is null for normal deps, "dev"/"build" otherwise;
        // target-specific normal deps (`target` set) still count.
        let deps = pkg["dependencies"]
            .as_array()
            .expect("dependencies")
            .iter()
            .filter(|dep| dep["kind"].is_null())
            .map(|dep| dep["name"].as_str().expect("dep name").to_string())
            .collect();
        graph.insert(name.to_string(), deps);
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
    // `ws-rex` is the one deliberate exception above core: the
    // optional installer edge pinned by
    // `commands_rex_edge_is_installer_only` below.
    for banned in ["ws-cli", "ws-nu", "ws-gen"] {
        assert!(
            !deps.contains(banned),
            "ws-commands must not depend on {banned}: {deps:?}"
        );
    }
}

#[test]
fn commands_rex_edge_is_installer_only() {
    // The rex installer lives in ws-rex. ws-commands may depend on
    // it only optionally and must request no features on the edge
    // (ws-rex has none: it is installer-only). The `rex-install`
    // feature that activates the edge is enabled by ws-cli alone
    // (asserted below; front doors also have no direct ws-rex
    // edge — see `front_doors_do_not_depend_on_each_other`).
    let edges = dep_edges();
    let edge = edges
        .get(&("ws-commands".to_string(), "ws-rex".to_string()))
        .expect("ws-commands must declare its ws-rex edge");
    assert!(
        edge.optional,
        "ws-commands -> ws-rex must be optional (rex-install feature): {edge:?}"
    );
    assert_eq!(
        edge.features,
        Vec::<String>::new(),
        "ws-commands -> ws-rex must request no features: {edge:?}"
    );
    assert!(
        edge.uses_default_features,
        "ws-commands -> ws-rex keeps default features (ws-rex has none to add): {edge:?}"
    );
    // Exclusive activation: only ws-cli turns the edge on (via
    // `ws-commands/rex-install`); the Nu plugin and the generator
    // must not carry the feature, so their builds never compile
    // the installer.
    for (front_door, enabled) in [("ws-cli", true), ("ws-nu", false), ("ws-gen", false)] {
        let edge = edges
            .get(&(front_door.to_string(), "ws-commands".to_string()))
            .unwrap_or_else(|| panic!("{front_door} -> ws-commands edge must exist"));
        assert_eq!(
            edge.features.iter().any(|f| f == "rex-install"),
            enabled,
            "{front_door} -> ws-commands must {}rex-install: {edge:?}",
            if enabled { "enable " } else { "not enable " }
        );
    }
}

#[test]
fn commands_cli_edge_is_clap_only() {
    // Clap parses the standalone binary's argv (leaf `Args`
    // derives + the generated tree in `cli_parse`). ws-commands
    // may depend on it only optionally, with default features off
    // and exactly the headless feature set (no `color`, so
    // rendered text is never styled). The `cli` feature that
    // activates the edge is enabled by ws-cli alone — ws-nu and
    // ws-gen must not carry it, so neither compiles clap (and
    // `ws-gen` can regenerate the tree without compiling it).
    let edges = dep_edges();
    let edge = edges
        .get(&("ws-commands".to_string(), "clap".to_string()))
        .expect("ws-commands must declare its clap edge");
    assert!(
        edge.optional,
        "ws-commands -> clap must be optional (cli feature): {edge:?}"
    );
    assert!(
        !edge.uses_default_features,
        "ws-commands -> clap must disable default features: {edge:?}"
    );
    let mut features = edge.features.clone();
    features.sort();
    assert_eq!(
        features,
        vec![
            "derive",
            "error-context",
            "help",
            "std",
            "suggestions",
            "usage"
        ],
        "ws-commands -> clap must request exactly the headless feature set: {edge:?}"
    );
    // Exclusive activation: only ws-cli turns the edge on (via
    // `ws-commands/cli`), mirroring `rex-install` above.
    for (front_door, enabled) in [("ws-cli", true), ("ws-nu", false), ("ws-gen", false)] {
        let edge = edges
            .get(&(front_door.to_string(), "ws-commands".to_string()))
            .unwrap_or_else(|| panic!("{front_door} -> ws-commands edge must exist"));
        assert_eq!(
            edge.features.iter().any(|f| f == "cli"),
            enabled,
            "{front_door} -> ws-commands must {}cli: {edge:?}",
            if enabled { "enable " } else { "not enable " }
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
    // ws-rex is installer-only: no SQLite store, no helper deps.
    for banned in [
        "ws-commands",
        "ws-cli",
        "ws-nu",
        "ws-gen",
        "rusqlite",
        "uuid",
        "libsqlite3-sys",
    ] {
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
        // Front doors reach the rex installer only through
        // ws-commands' optional rex-install edge, never directly.
        ("ws-cli", "ws-rex"),
        ("ws-nu", "ws-rex"),
        ("ws-gen", "ws-rex"),
        // Likewise clap: only ws-commands declares it (optionally,
        // behind `cli`); front doors never depend on it directly.
        ("ws-cli", "clap"),
        ("ws-nu", "clap"),
        ("ws-gen", "clap"),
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
                "clap",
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
