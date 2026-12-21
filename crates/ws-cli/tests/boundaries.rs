//! Architecture boundary pins.
//!
//! The dependency direction is enforced here by tests, not by
//! convention:
//!
//! ```text
//! nu-bridge (generic plugin machinery)   nu-bridge-build (build-time
//!     ^                                    clap-tree inspector)
//!     └──────── nu-bridge-build ─────────┘ (default-features = false:
//!              sigmeta/argplan vocabulary only, no plugin machinery)
//! ws-core ──────────────── realm of domain truth: typed requests,
//!     ^                    WsError, manifest, removal/worktree ops.
//!     │                    Knows nothing of argv, dispatch, or shells.
//! ws-commands ─────────── transport: the hand-written clap tree,
//!     ^                    argv parsing, diagnostic projection.
//! ws-surface ──────────── front-door spec: host overlays over the
//!     ^                    clap tree (plugin build script + ws-gen
//!     ^                    only; ws-commands knows no front door).
//! ws-cli / ws-nu / ws-gen  front doors (thin rendering/dispatch).
//!                          Clap likewise: declared headless (no
//!                          `color`) wherever it appears; ws-cli and
//!                          ws-nu never depend on it as a normal dep
//!                          (only ws-surface, for the inspector,
//!                          declares it normally). nu-bridge-build
//!                          is a build-time/generator-only dependency
//!                          (via ws-surface).
//! ```
//!
//! Dependency edges are read from `cargo metadata` JSON (package
//! ids resolved to names). Only normal dependencies are read —
//! dev/build edges are not, so these pins govern the shipped
//! dependency graph, not test-only wiring (the nu-bridge-build
//! pin reads normal edges only, which is exactly the point: it
//! must never become a shipped dependency). The source-level scan
//! additionally pins that no transport machinery (`nu_bridge`,
//! argv parsing) appears in core sources at all: core owns the
//! strict `FromStr` spellings both parsers delegate to.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// One declared dependency edge's shape, from `cargo metadata`:
/// the features it requests, whether default features are on, and
/// whether it is optional. The graph test ignores these fields;
/// the `cli` pin below asserts them exactly.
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

/// Every declared clap edge of every kind (normal/build/dev):
/// `(from, to, kind)` -> declared edge shape. Build/dev edges are
/// pinned here even though the shipped-graph pins ignore them:
/// a build-time clap with default features would still unify
/// `color` into the plugin binary.
fn clap_edges_all_kinds() -> Vec<(String, String, DepEdge)> {
    let mut edges = Vec::new();
    for (from, pkg) in member_packages(cargo_metadata()) {
        for dep in pkg["dependencies"].as_array().expect("dependencies") {
            if dep["name"].as_str() != Some("clap") {
                continue;
            }
            let features = dep["features"]
                .as_array()
                .expect("dep features")
                .iter()
                .map(|f| f.as_str().expect("feature name").to_string())
                .collect();
            edges.push((
                from.to_string(),
                dep["kind"].as_str().unwrap_or("normal").to_string(),
                DepEdge {
                    features,
                    uses_default_features: dep["uses_default_features"]
                        .as_bool()
                        .expect("uses_default_features"),
                    optional: dep["optional"].as_bool().expect("optional"),
                },
            ));
        }
    }
    edges.sort_by(|a, b| (&a.0, &a.1, &a.2.features).cmp(&(&b.0, &b.1, &b.2.features)));
    edges.dedup();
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
        "ws-gen",
        "ws-surface",
        "nu-bridge",
        "nu-bridge-build",
        "clap",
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
    for banned in ["ws-cli", "ws-nu", "ws-gen", "ws-surface", "nu-bridge"] {
        assert!(
            !deps.contains(banned),
            "ws-commands must not depend on {banned}: {deps:?}"
        );
    }
}

#[test]
fn commands_clap_edge_is_headless() {
    // Clap parses the standalone binary's argv and is the surface
    // the Nushell bridge inspects at build time. ws-commands
    // depends on it unconditionally, with default features off
    // and exactly the headless feature set (no `color`, so
    // rendered text is never styled).
    let edges = dep_edges();
    let edge = edges
        .get(&("ws-commands".to_string(), "clap".to_string()))
        .expect("ws-commands must declare its clap edge");
    assert!(
        !edge.optional,
        "ws-commands -> clap must be unconditional: {edge:?}"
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
}

const HEADLESS: [&str; 6] = [
    "derive",
    "error-context",
    "help",
    "std",
    "suggestions",
    "usage",
];

/// Every declared clap edge — normal, build, or dev — is
/// headless: default features off, exactly the shared feature
/// set (plus `env` on the build-time inspector, which reads
/// `Arg::get_env`), never `color`.
///
/// Scope note: these pins govern *declared* edges. Feature
/// unification can still compile the plugin binary's single clap
/// build with `color` (nu-protocol transitively enables clap
/// defaults), so the guarantee is: no ws-owned declaration ever
/// requests styling, clap renders plain text into non-tty plugin
/// pipes, and the bridge strips any residual ANSI in
/// `failure_message`.
#[test]
fn all_clap_edges_are_headless() {
    let mut seen: Vec<(String, String)> = Vec::new();
    for (from, kind, edge) in clap_edges_all_kinds() {
        assert!(
            !edge.uses_default_features,
            "{from} ({kind}) -> clap must disable default features: {edge:?}"
        );
        assert!(
            !edge.features.iter().any(|f| f == "color"),
            "{from} ({kind}) -> clap must never enable color: {edge:?}"
        );
        let mut features = edge.features.clone();
        features.sort();
        let mut want: Vec<&str> = HEADLESS.to_vec();
        if from == "nu-bridge-build" {
            want.push("env");
        }
        want.sort_unstable();
        assert_eq!(
            features, want,
            "{from} ({kind}) -> clap must request exactly the headless feature set: {edge:?}"
        );
        if edge.optional {
            assert_eq!(
                (from.as_str(), kind.as_str()),
                ("nu-bridge", "normal"),
                "only nu-bridge's clap edge may be optional: {from} ({kind}) {edge:?}"
            );
        }
        seen.push((from, kind));
    }
    // The expected declarations exist (guards against the
    // collector silently going empty).
    for want in [
        ("ws-commands".to_string(), "normal".to_string()),
        ("nu-bridge".to_string(), "normal".to_string()),
        ("nu-bridge-build".to_string(), "normal".to_string()),
        ("ws-surface".to_string(), "normal".to_string()),
        ("ws-nu".to_string(), "dev".to_string()),
    ] {
        assert!(
            seen.contains(&want),
            "missing clap edge {want:?} in {seen:?}"
        );
    }
}

/// The plugin's build graph stays free of the plugin machinery:
/// `ws-nu`'s build script may depend on `ws-surface` (inspector
/// plus transport crate, transitively), but never on the plugin
/// runtime crates — that would drag the host runtime into every
/// host build.
#[test]
fn ws_nu_build_graph_stays_free_of_plugin_machinery() {
    let out = Command::new(env!("CARGO"))
        .args([
            "tree", "-p", "ws-nu", "--edges", "build", "--prefix", "none",
        ])
        .current_dir(root())
        .output()
        .expect("cargo tree should run");
    assert!(
        out.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    for banned in ["nu-plugin", "nu-protocol"] {
        assert!(
            !text.contains(banned),
            "ws-nu build graph must not contain {banned}:\n{text}"
        );
    }
}

/// `nu-bridge-build` depends on `nu-bridge` only for the shared
/// sigmeta/argplan vocabulary, with default features off and no
/// features requested — so nu-plugin/nu-protocol can never enter
/// a build script that depends on the inspector.
#[test]
fn bridge_build_nu_bridge_edge_is_vocabulary_only() {
    let edges = dep_edges();
    let edge = edges
        .get(&("nu-bridge-build".to_string(), "nu-bridge".to_string()))
        .expect("nu-bridge-build must declare its nu-bridge edge");
    assert!(
        !edge.uses_default_features,
        "nu-bridge-build -> nu-bridge must disable default features: {edge:?}"
    );
    assert!(
        edge.features.is_empty(),
        "nu-bridge-build -> nu-bridge must request no features: {edge:?}"
    );
    assert!(
        !edge.optional,
        "nu-bridge-build -> nu-bridge must be unconditional: {edge:?}"
    );
}

/// `nu-bridge-build` inspects clap trees at build/codegen time
/// only: no shipped front door or transport crate may depend on
/// it normally (`ws-surface`, consumed only by `ws-nu`'s build
/// script and the `ws-gen` generator, is the one exception).
#[test]
fn bridge_build_is_build_time_only() {
    let graph = normal_dep_names();
    for krate in ["ws-cli", "ws-nu", "ws-commands", "ws-core"] {
        let deps = deps_of(&graph, krate);
        assert!(
            !deps.contains("nu-bridge-build"),
            "{krate} must not depend on nu-bridge-build normally: {deps:?}"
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
        // Clap: ws-cli never depends on it; ws-nu only at build
        // time (via ws-surface; its normal edge is filtered out
        // above) — pinned headless by
        // `all_clap_edges_are_headless`. ws-surface is likewise
        // build-time-only for ws-nu: never a normal dependency.
        ("ws-cli", "clap"),
        ("ws-nu", "clap"),
        ("ws-nu", "ws-surface"),
        ("ws-cli", "ws-surface"),
        ("ws-cli", "nu-bridge"),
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
                "ws_surface",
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
