//! Architecture boundary pins (architecture migration, final phase).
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
//! The one sanctioned exception to "core knows no transport" is the
//! trait-only `nu-bridge` dependency in ws-core, needed so core can
//! own the strict `FromText` spellings of its own types (orphan
//! rule). It is confined to `crates/ws-core/src/parse.rs` — this
//! test fails if `nu_bridge` use spreads anywhere else in core.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// The `[dependencies]` section of a crate manifest, as text.
fn manifest_deps(rel: &str) -> String {
    let text = read(rel);
    let mut in_deps = false;
    let mut out = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_deps = trimmed == "[dependencies]";
            continue;
        }
        if in_deps {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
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
fn core_depends_on_no_transport_or_front_door() {
    let deps = manifest_deps("crates/ws-core/Cargo.toml");
    for banned in [
        "ws-commands",
        "ws-cli",
        "ws-nu",
        "ws-rex",
        "ws-gen",
        "nu-bridge-derive",
    ] {
        assert!(
            !deps.contains(banned),
            "ws-core must not depend on {banned}:\n{deps}"
        );
    }
    // The documented exception: trait-only nu-bridge for FromText.
    assert!(
        deps.contains("nu-bridge ="),
        "ws-core keeps its trait-only nu-bridge dep:\n{deps}"
    );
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
                "lexopt",
            ] {
                assert!(
                    !line.contains(banned),
                    "{name}: transport marker `{banned}` in code line: {}",
                    line.trim()
                );
            }
            if line.contains("nu_bridge") {
                assert_eq!(
                    name,
                    "parse.rs",
                    "{name}: nu_bridge use is confined to parse.rs (FromText trait impls): {}",
                    line.trim()
                );
            }
        }
    }
}

#[test]
fn commands_sits_between_core_and_front_doors() {
    let deps = manifest_deps("crates/ws-commands/Cargo.toml");
    assert!(
        deps.contains("ws-core"),
        "ws-commands builds on ws-core:\n{deps}"
    );
    for banned in ["ws-cli", "ws-nu", "ws-gen", "ws-rex"] {
        assert!(
            !deps.contains(banned),
            "ws-commands must not depend on {banned}:\n{deps}"
        );
    }
}

#[test]
fn rex_depends_on_core_only() {
    let deps = manifest_deps("crates/ws-rex/Cargo.toml");
    assert!(
        deps.contains("ws-core"),
        "ws-rex builds on ws-core:\n{deps}"
    );
    for banned in ["ws-commands", "ws-cli", "ws-nu", "ws-gen"] {
        assert!(
            !deps.contains(banned),
            "ws-rex must not depend on {banned}:\n{deps}"
        );
    }
}

#[test]
fn front_doors_do_not_depend_on_each_other() {
    for (krate, banned) in [
        ("crates/ws-nu/Cargo.toml", "ws-cli"),
        ("crates/ws-cli/Cargo.toml", "ws-nu"),
        ("crates/ws-gen/Cargo.toml", "ws-cli"),
        ("crates/ws-gen/Cargo.toml", "ws-nu"),
    ] {
        let deps = manifest_deps(krate);
        assert!(
            !deps.contains(banned),
            "{krate} must not depend on {banned}:\n{deps}"
        );
    }
}
