//! Generated shell surfaces, derived from the structural descriptors.
//!
//! The mechanical `mod.nu` wrappers and the Rex Lua adapter's `ws` argv
//! table are emitted from each descriptor's signature metadata (the
//! same metadata the plugin builds signatures from) by these
//! functions. `cargo run -p ws-gen` regenerates the checked-in marked
//! regions; the tests below pin them byte-for-byte.

use crate::args::DESCRIPTORS;
use crate::command_spec::{
    tree_children, tree_node, CommandDescriptor, CommandNode, COMMAND_TREE, PLUGIN_PREFIX,
};
use nu_bridge::{SigMeta, SigShape};

/// Full plugin command name for a wrapper call: registry prefix +
/// canonical slug (the same rule the bridge applies at registration).
fn plugin_name(desc: &CommandDescriptor) -> String {
    format!("{PLUGIN_PREFIX}{}", desc.spec.slug)
}

/// The generated region of `nu/ws/mod.nu`: pass-through wrappers for every
/// registered command except `complete` (Nu-internal, no public wrapper),
/// wrappers for the custom `rex *` leaves, and one command per command
/// group — the full tree, not only its handler leaves.
///
/// Shell-owned commands (`path`, which owns `--pick` in the shell)
/// contribute their *noninteractive* surface here as a private helper
/// (`ws-core-path-value`, derived from the signature metadata — the
/// transport-only `pick`/`lenient` flags are `nu = false`, so they are
/// absent); the hand-written shell section composes the interactive
/// override on that helper instead of duplicating flags. Everything
/// generation needs — exposure, shell ownership, return shape — is
/// read structurally from each descriptor; no table is joined by name.
///
/// `rex *` has no plugin surface (`nu = false` on `RexArgs`), so its
/// wrappers delegate to the shell-owned `rex-call` transport helper
/// below the generated region, which shells out to the `ws` binary.
/// Their flags are the tree leaves' per-action filters over the one
/// `RexArgs` spec, so the Nu signatures cannot drift from the CLI's.
///
/// Group commands (`child`, `worktree`, `rex`) exist because Nushell
/// has no implicit group nodes: a bare `ws rex` otherwise falls
/// through to module `main` and dies in the parser as an extra
/// positional before any `ws` code runs. The binary synthesizes the
/// same nodes by walking tree prefixes. A generated group def mirrors
/// the binary's bare-group usage error; Nushell's automatic `--help`
/// for it lists the subcommands sharing its name prefix.
pub fn mod_nu_region() -> String {
    let mut out = format!("const WS_VERSION = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    for desc in DESCRIPTORS.iter().filter(|d| d.spec.cli) {
        if !out.is_empty() {
            out.push('\n');
        }
        let meta = desc.sigmeta.expect("registered commands carry sigmeta");
        if desc.spec.shell_owned {
            let head = format!("def {PLUGIN_PREFIX}{}-value", desc.spec.slug);
            let comment = format!(
                "{} (noninteractive surface; the shell composes interactive overrides on it)",
                meta.description
            );
            out.push_str(&wrapper_as(desc, meta, &head, &comment));
        } else {
            out.push_str(&wrapper(desc, meta));
        }
    }
    for node in COMMAND_TREE
        .iter()
        .filter(|n| !n.hidden && n.path.first() == Some(&"rex"))
    {
        out.push('\n');
        out.push_str(&rex_wrapper(node));
    }
    for group in tree_groups() {
        out.push('\n');
        out.push_str(&group_wrapper(&group));
    }
    out
}

/// Tree prefixes that are groups, not leaves (`child`, `worktree`,
/// `rex`), in first-appearance order.
fn tree_groups() -> Vec<Vec<&'static str>> {
    let mut groups: Vec<Vec<&'static str>> = Vec::new();
    for node in COMMAND_TREE.iter().filter(|n| !n.hidden) {
        for len in 1..node.path.len() {
            let prefix = node.path[..len].to_vec();
            if tree_node(&prefix).is_none() && !groups.contains(&prefix) {
                groups.push(prefix);
            }
        }
    }
    groups
}

fn shape_type(shape: SigShape) -> &'static str {
    match shape {
        SigShape::Path => "path",
        SigShape::Str => "string",
    }
}

fn completion_suffix(completion: Option<&'static str>) -> String {
    match completion {
        // Resolve the bridge tag through the one shared
        // projection; an undeclared vocabulary value fails
        // generation (and therefore `ws-gen check`) loudly.
        Some(key) => {
            let kind: ws_core::types::CompletionKind = key.parse().unwrap_or_else(|_| {
                panic!("undeclared completion key '{key}' in argument metadata")
            });
            format!("@complete-{}", crate::command_spec::completion_tag(kind))
        }
        None => String::new(),
    }
}

fn wrapper(desc: &CommandDescriptor, meta: &SigMeta) -> String {
    let name = if meta.cli_name.contains(' ') {
        format!("\"{}\"", meta.cli_name)
    } else {
        meta.cli_name.to_string()
    };
    wrapper_as(desc, meta, &format!("export def {name}"), meta.description)
}

/// Signature parameters and the `--long=$var` call arguments for them,
/// optionally filtered to a leaf's allowed flag set (`rex *` leaves).
fn sig_params(
    meta: &SigMeta,
    allowed: Option<&[&str]>,
) -> (Vec<(String, &'static str)>, Vec<String>) {
    let mut params: Vec<(String, &str)> = Vec::new();
    let mut call_args: Vec<String> = Vec::new();
    for p in meta.positionals {
        let ty = shape_type(p.shape);
        let comp = completion_suffix(p.completion);
        let head = if p.required {
            format!("{}: {ty}{comp}", p.name)
        } else {
            format!("{}?: {ty}{comp}", p.name)
        };
        params.push((head, p.description));
        call_args.push(format!("${}", p.name));
    }
    for f in meta.flags {
        if allowed.is_some_and(|a| !a.contains(&f.long)) {
            continue;
        }
        let var = f.long.replace('-', "_");
        let short = match f.short {
            Some(c) => format!(" (-{c})"),
            None => String::new(),
        };
        let comp = completion_suffix(f.completion);
        let head = if f.takes_value {
            format!("--{}{short}: {}{comp}", f.long, shape_type(f.shape))
        } else {
            format!("--{}{short}", f.long)
        };
        params.push((head, f.description));
        call_args.push(format!("--{}=${var}", f.long));
    }
    (params, call_args)
}

/// One `export def` block: comment, aligned parameters (or `[]`), and a
/// single-expression body.
fn render_def(
    head: &str,
    comment: &str,
    params: &[(String, &'static str)],
    nu_return: &str,
    call: &str,
) -> String {
    let mut out = format!("# {comment}\n");
    if params.is_empty() {
        out.push_str(&format!(
            "{head} []: nothing -> {nu_return} {{\n    {call}\n}}"
        ));
        return out;
    }
    let width = params.iter().map(|(t, _)| t.len()).max().unwrap_or(0);
    out.push_str(&format!("{head} [\n"));
    for (text, comment) in params {
        if comment.is_empty() {
            out.push_str(&format!("    {text}\n"));
        } else {
            out.push_str(&format!("    {text:<width$}  # {comment}\n"));
        }
    }
    out.push_str(&format!("]: nothing -> {nu_return} {{\n    {call}\n}}"));
    out
}

fn wrapper_as(desc: &CommandDescriptor, meta: &SigMeta, head: &str, comment: &str) -> String {
    let (params, call_args) = sig_params(meta, None);
    let target = plugin_name(desc);
    let call = if call_args.is_empty() {
        target
    } else {
        format!("{} {}", target, call_args.join(" "))
    };
    render_def(head, comment, &params, desc.nu_return, &call)
}

/// Wrapper for one custom `rex *` leaf: the leaf's flag filter over the
/// shared `RexArgs` signature, delegating to the shell-owned `rex-call`
/// transport helper (Nu has no plugin command for rex; the call
/// reaches the `ws` binary, whose `ws-commands` dispatch runs the
/// installer).
fn rex_wrapper(node: &CommandNode) -> String {
    let meta = &crate::args::RexArgs::SIGMETA;
    let (params, call_args) = sig_params(meta, node.flags);
    let action = node.path[1];
    let head = format!("export def \"{}\"", node.display_name());
    let call = if call_args.is_empty() {
        format!("rex-call {action}")
    } else {
        format!("rex-call {action} {}", call_args.join(" "))
    };
    render_def(&head, meta.description, &params, "record", &call)
}

/// Immediate child segments under a tree prefix, in first-appearance
/// order. Unlike `tree_children` (direct leaves only), this also sees
/// subgroups, so a group containing only subgroups still renders.
fn child_segments(prefix: &[&str]) -> Vec<&'static str> {
    let mut segments: Vec<&'static str> = Vec::new();
    for node in COMMAND_TREE.iter().filter(|n| !n.hidden) {
        if node.path.len() > prefix.len() && &node.path[..prefix.len()] == prefix {
            let segment = node.path[prefix.len()];
            if !segments.contains(&segment) {
                segments.push(segment);
            }
        }
    }
    segments
}

/// Group command for one tree prefix: bare invocation is the same usage
/// error the binary produces for a bare group, and Nushell's automatic
/// `--help` lists the subcommands sharing the prefix. The description
/// follows the binary's group help: the shared leaf description when
/// every child is the same spec (`rex *`), else the child list.
fn group_wrapper(prefix: &[&str]) -> String {
    let children = tree_children(prefix);
    let display = prefix.join(" ");
    let segments = child_segments(prefix);
    let shared = !children.is_empty()
        && children
            .iter()
            .all(|c| c.spec.slug == children[0].spec.slug);
    let comment = if shared {
        children[0].spec.description.to_string()
    } else if children.is_empty() {
        let names: Vec<String> = segments.iter().map(|s| format!("{display} {s}")).collect();
        format!("`ws {display}` subcommands: {}.", names.join(", "))
    } else {
        let names: Vec<String> = children.iter().map(|c| c.display_name()).collect();
        format!("`ws {display}` subcommands: {}.", names.join(", "))
    };
    let msg = format!("usage: ws {display} {} ...", segments.join("|"));
    let head = if display.contains(' ') {
        format!("export def \"{display}\"")
    } else {
        format!("export def {display}")
    };
    let call = format!("error make {{msg: \"{msg}\", code: \"usage\"}}");
    // No return annotation: Nushell types `error make` as `error`,
    // which does not match a declared `nothing` output.
    format!("# {comment}\n{head} [] {{\n    {call}\n}}")
}

/// The generated region of `integrations/rex/ws.lua`: argv prefixes and
/// flag spellings for every CLI command, keyed as the Lua call sites use
/// them (`worktree_add`, `dry_run`, ...).
pub fn rex_lua_region() -> String {
    let mut cmds = String::from("local WS_COMMANDS = {\n");
    let mut flags = String::from("local WS_FLAGS = {\n");
    for desc in DESCRIPTORS.iter().filter(|d| d.spec.cli) {
        let meta = desc.sigmeta.expect("registered commands carry sigmeta");
        let key = desc.spec.cli_name.replace(' ', "_");
        let argv: Vec<String> = desc
            .spec
            .cli_name
            .split(' ')
            .map(|part| format!("\"{part}\""))
            .collect();
        cmds.push_str(&format!("    {key} = {{ {} }},\n", argv.join(", ")));
        if meta.flags.is_empty() {
            flags.push_str(&format!("    {key} = {{}},\n"));
        } else {
            let entries: Vec<String> = meta
                .flags
                .iter()
                .map(|f| format!("{} = \"--{}\"", f.long.replace('-', "_"), f.long))
                .collect();
            flags.push_str(&format!("    {key} = {{ {} }},\n", entries.join(", ")));
        }
    }
    cmds.push_str("}\n\n");
    flags.push_str("}\n\n");
    flags.push_str(
        "local function argv_for(key)\n    local argv = {}\n    for _, a in ipairs(WS_COMMANDS[key]) do\n        table.insert(argv, a)\n    end\n    return argv\nend",
    );
    format!("{cmds}{flags}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Splice `region` between the markers exactly as `ws-gen
    /// write` does; the checked-in file must already equal the
    /// spliced output byte-for-byte (no trimming), so this test,
    /// `ws-gen check`, and `ws-gen write` all agree.
    fn assert_region_fresh(ws_path: &str, begin: &str, end: &str, region: &str) {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let text = std::fs::read_to_string(format!("{root}/{ws_path}"))
            .unwrap_or_else(|e| panic!("read {ws_path}: {e}"));
        let a = text
            .find(begin)
            .unwrap_or_else(|| panic!("begin marker in {ws_path}"));
        let a = text[a..].find('\n').unwrap() + a + 1;
        let b = text[a..]
            .find(end)
            .unwrap_or_else(|| panic!("end marker in {ws_path}"))
            + a;
        let mut spliced = String::with_capacity(text.len() + region.len());
        spliced.push_str(&text[..a]);
        spliced.push_str(region);
        spliced.push('\n');
        spliced.push_str(&text[b..]);
        assert_eq!(spliced, text, "{ws_path} generated region is stale");
    }

    #[test]
    fn generated_mod_nu_region_matches() {
        assert_region_fresh(
            "nu/ws/mod.nu",
            "# GENERATED-BEGIN",
            "# GENERATED-END",
            &mod_nu_region(),
        );
    }

    /// The region covers the whole tree, not only handler leaves: every
    /// group prefix has a command (so bare `ws rex` / `ws child` parse
    /// in Nushell instead of falling through to `main`), and every
    /// `rex *` leaf carries exactly its tree-filtered flags.
    #[test]
    fn generated_region_covers_groups_and_rex_leaves() {
        let region = mod_nu_region();
        for needle in [
            "export def child [] {",
            "usage: ws child add|rm ...",
            "export def worktree [] {",
            "usage: ws worktree add|rm ...",
            "export def rex [] {",
            "usage: ws rex setup|status|unlink ...",
            "export def \"rex setup\"",
            "export def \"rex status\"",
            "export def \"rex unlink\"",
            "rex-call setup --config=$config --force=$force",
            "rex-call status --config=$config",
        ] {
            assert!(region.contains(needle), "region missing {needle:?}");
        }
        for leaf in ["rex status", "rex unlink"] {
            let start = region.find(&format!("export def \"{leaf}\"")).unwrap();
            let block = &region[start..region[start..].find("\n}\n").unwrap() + start];
            assert!(!block.contains("--force"), "{leaf} must not offer --force");
        }
    }

    #[test]
    fn generated_rex_lua_region_matches() {
        assert_region_fresh(
            "integrations/rex/ws.lua",
            "-- GENERATED-BEGIN",
            "-- GENERATED-END",
            &rex_lua_region(),
        );
    }
}
