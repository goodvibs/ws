//! Front-door surface spec: the host adjustments over the
//! `ws-commands` clap tree that clap cannot express itself —
//! CLI-only flags/commands hidden from the Nushell plugin,
//! dynamic-completion sources for every shell, output-kind
//! overrides, and the plugin command-name prefix.
//!
//! `ws-commands` is pure transport (the clap tree, parsing,
//! dispatch) and knows nothing of its front doors; this crate is
//! the one place that knowledge lives, shared by `ws-nu`'s build
//! script and `ws-gen` so the plugin surface, the `mod.nu`
//! wrappers, and the shell completions cannot drift. The
//! inspector validates every overlay entry against the built
//! tree — a stale `(command path, arg id)` fails generation.

use clap::CommandFactory;

/// Inspector vocabulary and code emitter, re-exported so front
/// doors depend on this crate alone for surface generation.
pub use nu_bridge_build::{
    emit_rust, BuildError, FlagSpec, LeafSpec, OutputKind, Overlays, PlanAction, PosSpec, SigShape,
    TreeSpec,
};

/// Plugin command-name prefix: registration forms
/// `ws-core-<slug>` per leaf, and `ws-gen` formats wrapper calls
/// with the same rule.
pub const PLUGIN_PREFIX: &str = "ws-core-";

/// Source const for [`PLUGIN_PREFIX`], emitted into the plugin's
/// generated command table by `ws-nu`'s build script — the
/// plugin binary itself must not depend on this crate (it is
/// build-time-only there), so the value travels as generated
/// source from this single definition.
pub fn plugin_prefix_source() -> String {
    format!("pub const PLUGIN_PREFIX: &str = {PLUGIN_PREFIX:?};\n")
}

fn owned(pairs: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    pairs
        .iter()
        .map(|(p, i, t)| (p.to_string(), i.to_string(), t.to_string()))
        .collect()
}

/// The `ws` front-door overlays over the clap tree.
pub fn overlays() -> Overlays {
    Overlays {
        // The `--json` CLI global stays CLI-only; the plugin
        // returns native values.
        exclude_global_flags: vec!["json".to_string()],
        // Terminal-only interactions the plugin cannot perform.
        exclude_flags: vec![
            ("path".to_string(), "pick".to_string()),
            ("path".to_string(), "lenient".to_string()),
        ],
        exclude_commands: vec![],
        // Dynamic-completion sources, resolved shell-side through
        // the hidden `ws complete <kind>` data source.
        completions: owned(&[
            ("list", "group", "groups"),
            ("list", "kind", "kinds"),
            ("info", "target", "targets"),
            ("path", "target", "targets"),
            ("create", "target", "scan-groups"),
            ("child add", "target", "targets"),
            ("child add", "parent", "targets"),
            ("child rm", "target", "targets"),
            ("child rm", "parent", "targets"),
            ("worktree add", "repo", "targets"),
            ("worktree add", "parent", "targets"),
            ("worktree rm", "target", "targets"),
            ("rm", "target", "targets"),
            ("status", "target", "targets"),
        ]),
        output_kinds: vec![("path".to_string(), OutputKind::Text)],
    }
}

/// Inspect the built clap tree with the front-door overlays
/// applied. Shared by every generated surface; overlay entries
/// that no longer match the tree are errors, before any file is
/// touched.
pub fn tree_spec() -> Result<TreeSpec, BuildError> {
    let mut cmd = ws_commands::cli::Cli::command();
    nu_bridge_build::inspect(&mut cmd, &overlays())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_spec_validates_and_carries_overlays() {
        let tree = tree_spec().expect("clap tree must be Nu-representable");
        let create = tree
            .leaves
            .iter()
            .find(|l| l.cli_name == "create")
            .expect("create leaf");
        let target = create
            .positionals
            .iter()
            .find(|p| p.id == "target")
            .expect("create target positional");
        assert_eq!(target.completion.as_deref(), Some("scan-groups"));
        let path = tree
            .leaves
            .iter()
            .find(|l| l.cli_name == "path")
            .expect("path leaf");
        assert_eq!(path.output, OutputKind::Text);
        for leaf in &tree.leaves {
            assert!(
                leaf.flags.iter().all(|f| f.id != "json" || f.nu_excluded),
                "json global must be excluded on {}",
                leaf.cli_name
            );
        }
    }
}
