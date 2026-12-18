//! Generated shell surfaces, derived from the structural descriptors.
//!
//! The mechanical `mod.nu` wrappers and the Rex Lua plugin's `ws` argv
//! table are emitted from each descriptor's signature metadata (the
//! same metadata the plugin builds signatures from) by these
//! functions. `cargo run -p ws-gen` regenerates the checked-in marked
//! regions; the tests below pin them byte-for-byte.

use crate::args::DESCRIPTORS;
use crate::command_spec::{
    tree_children, CommandDescriptor, CommandNode, COMMAND_TREE, PLUGIN_PREFIX,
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
/// positional before any `ws` code runs. Accepted divergence: the
/// binary's bare-group errors are clap-rendered (stderr, exit 2),
/// while a generated group def emits this stub's own
/// `usage: ws <group> a|b ...` message — same `usage` code and
/// exit posture in Nushell, different text. Nushell's automatic
/// `--help` lists the subcommands sharing its name prefix.
pub fn mod_nu_region() -> String {
    let mut out = format!("const WS_VERSION = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    for desc in DESCRIPTORS.iter().filter(|d| d.spec.cli && !d.spec.hidden) {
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
    let leaf_paths: Vec<&[&str]> = COMMAND_TREE.iter().map(|n| n.path).collect();
    let mut groups: Vec<Vec<&'static str>> = Vec::new();
    for node in COMMAND_TREE.iter().filter(|n| !n.hidden) {
        for len in 1..node.path.len() {
            let prefix = node.path[..len].to_vec();
            if !leaf_paths.contains(&prefix.as_slice()) && !groups.contains(&prefix) {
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

/// Group command for one tree prefix: bare invocation emits the
/// stub's own `usage: ws <group> a|b ...` error (the binary's
/// bare-group text is clap-rendered — accepted divergence, see
/// `mod_nu_region`), and Nushell's automatic `--help` lists the
/// subcommands sharing the prefix. The description follows the
/// shared leaf description when every child is the same spec
/// (`rex *`), else the child list.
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
    for desc in DESCRIPTORS.iter().filter(|d| d.spec.cli && !d.spec.hidden) {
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

// ---------------------------------------------------------------------------
// Clap CLI tree (`crates/ws-commands/src/cli_tree.gen.rs`)
//
// The standalone binary's `clap::Parser`/`Subcommand` enum tree,
// generated from the CLI-enabled leaves of `COMMAND_TREE` (the same
// inventory the Nushell surface derives from) and byte-pinned by
// `ws-gen check` like the completion scripts. Leaf payloads are the
// shared `crate::args::*Args` structs (which co-derive `clap::Args`
// under the `cli` feature); `rex` leaves get per-action payload
// structs filtered by the leaf's flag set, so clap itself rejects
// `--force` on `rex status`/`unlink`. The file is included only
// under the `cli` feature (`crate::cli_parse`), so `ws-gen` builds
// this crate without clap and regeneration never depends on
// compiling the generated output.

const CLI_TREE_HEADER: &str = "// Generated by ws-gen from the ws command registry. Do not edit by hand;\n// regenerate with `just gen` (cargo run -p ws-gen -- write).\n";

/// One trie node over `COMMAND_TREE` path segments. `leaf` is set
/// exactly at terminal (command) nodes; internal nodes are groups.
struct CliTrie {
    segment: Option<&'static str>,
    leaf: Option<&'static CommandNode>,
    children: Vec<CliTrie>,
}

impl CliTrie {
    fn new(segment: Option<&'static str>) -> CliTrie {
        CliTrie {
            segment,
            leaf: None,
            children: Vec::new(),
        }
    }

    fn child_mut(&mut self, segment: &'static str) -> &mut CliTrie {
        if let Some(pos) = self
            .children
            .iter()
            .position(|c| c.segment == Some(segment))
        {
            &mut self.children[pos]
        } else {
            self.children.push(CliTrie::new(Some(segment)));
            self.children.last_mut().expect("just pushed")
        }
    }
}

fn cli_trie_insert(root: &mut CliTrie, node: &'static CommandNode) {
    let mut cur = root;
    for segment in node.path {
        if let Some(leaf) = cur.leaf {
            panic!(
                "cli tree leaf {} is a prefix of {}",
                leaf.display_name(),
                node.display_name()
            );
        }
        cur = cur.child_mut(segment);
    }
    if cur.leaf.is_some() {
        panic!("duplicate cli tree path {}", node.display_name());
    }
    if !cur.children.is_empty() {
        panic!(
            "cli tree leaf {} is a prefix of an existing leaf",
            node.display_name()
        );
    }
    cur.leaf = Some(node);
}

/// PascalCase ident for one path segment (`child-add` segments arrive
/// already split, so this is `add` -> `Add`, `rm` -> `Rm`).
fn cli_pascal_case(segment: &str) -> String {
    let mut out = String::new();
    for part in segment.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut chars = part.chars();
        let Some(first) = chars.next() else {
            continue;
        };
        out.extend(first.to_uppercase());
        out.push_str(chars.as_str());
    }
    let valid = !out.is_empty()
        && out != "Self"
        && out
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && out.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        panic!("path segment {segment:?} has no valid PascalCase ident");
    }
    out
}

/// Group `about` strings for the clap tree, by full group path. A new
/// group must be added here — generation failing loudly is the drift
/// alarm, mirroring the `no descriptor` panics elsewhere.
fn cli_group_about(path: &[&str]) -> String {
    match path {
        ["rex"] => crate::args::RexArgs::SPEC.description.to_string(),
        ["child"] => "Manage child workspaces".to_string(),
        ["worktree"] => "Manage git worktrees".to_string(),
        _ => panic!("no clap group about for {}", path.join(" ")),
    }
}

/// Payload type path for a shared leaf, resolved from the
/// descriptor's `args_type` (`stringify!($ty)` spelling): whitespace
/// is stripped, `$crate` becomes `crate`, and every segment must be a
/// plain ident.
fn cli_payload_path(node: &CommandNode) -> String {
    let desc = DESCRIPTORS
        .iter()
        .find(|d| d.path == node.path)
        .unwrap_or_else(|| panic!("no descriptor for {}", node.display_name()));
    let compact: String = desc
        .args_type
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let mut parts: Vec<String> = Vec::new();
    for segment in compact.split("::") {
        let segment = if segment == "$crate" {
            "crate"
        } else {
            segment
        };
        let valid = segment
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            panic!(
                "bad args_type {:?} for {}",
                desc.args_type,
                node.display_name()
            );
        }
        parts.push(segment.to_string());
    }
    parts.join("::")
}

/// One generated per-action `rex` payload struct plus its type name:
/// the shared `RexArgs` spec's flags filtered by this leaf's
/// applicability (`node.allows_flag`), so `setup` carries `force`
/// and `status`/`unlink` do not.
fn cli_rex_payload(node: &CommandNode) -> (String, String) {
    let action = *node
        .path
        .last()
        .expect("rex leaf path has an action segment");
    let type_name = format!("Rex{}Args", cli_pascal_case(action));
    let mut out =
        format!("#[derive(Debug, Clone, PartialEq, clap::Args)]\npub struct {type_name} {{\n");
    for flag in crate::args::RexArgs::SPEC
        .flags
        .iter()
        .filter(|f| node.allows_flag(f.long))
    {
        let field = flag.long.replace('-', "_");
        let valid = field
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && field.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            panic!("rex flag {:?} has no valid field ident", flag.long);
        }
        let mut attrs: Vec<String> = vec!["long".to_string()];
        if let Some(short) = flag.short {
            attrs.push(format!("short = {short:?}"));
        }
        if flag.takes_value && !flag.value_name.is_empty() {
            attrs.push(format!("value_name = {:?}", flag.value_name));
        }
        if let Some(group) = flag.group {
            attrs.push(format!("group = {group:?}"));
        }
        attrs.push(format!("help = {:?}", flag.description));
        let ty = if flag.takes_value {
            "Option<String>"
        } else {
            "bool"
        };
        out.push_str(&format!("    #[arg({})]\n", attrs.join(", ")));
        out.push_str(&format!("    pub {field}: {ty},\n"));
    }
    out.push_str("}\n");
    (type_name, out)
}

/// Generator state: every emitted enum name, for collision checks.
struct CliGen {
    enum_names: Vec<String>,
}

impl CliGen {
    fn claim_enum(&mut self, name: String) -> String {
        if self.enum_names.contains(&name) {
            panic!("duplicate clap enum name {name}");
        }
        self.enum_names.push(name.clone());
        name
    }
}

/// Emit one `Subcommand` enum for `trie`'s children plus, after it,
/// the enums of any group children (pre-order, first-seen order).
/// Rex payload structs for this enum's own rex leaves precede it.
fn cli_emit_enum(gen: &mut CliGen, trie: &CliTrie, enum_name: &str, path: &[&str]) -> Vec<String> {
    let mut variants: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut prelude: Vec<String> = Vec::new();
    let mut group_blocks: Vec<String> = Vec::new();
    for child in &trie.children {
        let segment = child.segment.expect("non-root trie node");
        let variant = cli_pascal_case(segment);
        if seen.contains(&variant) {
            panic!("duplicate clap variant {variant} in {enum_name} (segment {segment:?})");
        }
        seen.push(variant.clone());
        let mut child_path: Vec<&str> = path.to_vec();
        child_path.push(segment);
        if let Some(node) = child.leaf {
            let mut attrs = vec![
                format!("name = {segment:?}"),
                format!("about = {:?}", node.spec.description),
            ];
            if let Some(note) = node.spec.note {
                attrs.push(format!("after_long_help = {note:?}"));
            }
            if node.spec.hidden {
                attrs.push("hide = true".to_string());
            }
            let payload = if node.spec.slug == "rex" {
                let (type_name, source) = cli_rex_payload(node);
                prelude.push(source);
                type_name
            } else {
                cli_payload_path(node)
            };
            variants.push(format!(
                "    #[command({})]\n    {variant}({payload}),\n",
                attrs.join(", ")
            ));
        } else {
            let group_enum = gen.claim_enum(format!(
                "{}Cmd",
                child_path
                    .iter()
                    .map(|s| cli_pascal_case(s))
                    .collect::<Vec<_>>()
                    .join("")
            ));
            variants.push(format!(
                "    #[command(name = {segment:?}, about = {:?})]\n    \
                 {variant} {{\n        #[command(subcommand)]\n        \
                 cmd: {group_enum},\n    }},\n",
                cli_group_about(&child_path)
            ));
            group_blocks.extend(cli_emit_enum(gen, child, &group_enum, &child_path));
        }
    }
    let mut block = String::new();
    for source in &prelude {
        block.push_str(source);
        block.push('\n');
    }
    block.push_str(&format!(
        "#[derive(clap::Subcommand)]\npub enum {enum_name} {{\n{}}}\n",
        variants.concat()
    ));
    let mut blocks = vec![block];
    blocks.extend(group_blocks);
    blocks
}

/// The generated `cli_tree.gen.rs` source: the `Parser` root with its
/// global `--json`, the `Cmd` enum, and one enum per group.
pub fn cli_tree_source() -> String {
    let mut root = CliTrie::new(None);
    for node in COMMAND_TREE.iter().filter(|n| n.spec.cli) {
        cli_trie_insert(&mut root, node);
    }
    let mut gen = CliGen {
        enum_names: vec!["Cli".to_string(), "Cmd".to_string()],
    };
    let blocks = cli_emit_enum(&mut gen, &root, "Cmd", &[]);
    let mut out = String::from(CLI_TREE_HEADER);
    out.push_str(
        "#[derive(clap::Parser)]\n\
         #[command(name = \"ws\", version, arg_required_else_help = true, term_width = 100)]\n\
         pub struct Cli {\n    \
         #[arg(long, global = true, help = \"Emit one JSON value on stdout\")]\n    \
         pub json: bool,\n    \
         #[command(subcommand)]\n    \
         pub cmd: Cmd,\n}\n",
    );
    for block in &blocks {
        out.push('\n');
        out.push_str(block);
    }
    out
}

// ---------------------------------------------------------------------------
// Shell completion scripts (bash / zsh / fish)
//
// Whole-file generated artifacts, projected from the same descriptors
// and command tree as the Nushell/Lua surfaces. Structure (subcommands,
// flags) is static data emitted into each script; values are dynamic —
// at tab time the script calls the hidden `ws complete <kind>` data
// source, so targets/groups always reflect the user's live config.
// Nushell needs no file here: its completion is the plugin hook plus
// the `@complete-*` wrapper annotations above.

struct CompletionFlag {
    long: &'static str,
    short: Option<char>,
    takes_value: bool,
    completion: Option<&'static str>,
    is_path: bool,
    description: &'static str,
}

struct CompletionPositional {
    completion: Option<&'static str>,
}

struct CompletionLeaf {
    path: String,
    flags: Vec<CompletionFlag>,
    positionals: Vec<CompletionPositional>,
}

fn completion_kind_tag(key: Option<&'static str>) -> Option<&'static str> {
    key.map(|k| {
        let kind: ws_core::types::CompletionKind = k
            .parse()
            .unwrap_or_else(|_| panic!("undeclared completion key '{k}' in argument metadata"));
        crate::command_spec::completion_tag(kind)
    })
}

/// Visible leaves with completion-relevant metadata merged from both
/// spec fragments: flag identity from the CLI spec (`CmdFlag`, incl.
/// `nu = false` transport flags the CLI parser accepts), completion
/// keys and path shape from signature metadata.
fn completion_leaves() -> Vec<CompletionLeaf> {
    let mut leaves = Vec::new();
    for node in COMMAND_TREE.iter().filter(|n| !n.hidden) {
        let meta: &SigMeta = if node.spec.slug == "rex" {
            &crate::args::RexArgs::SIGMETA
        } else {
            DESCRIPTORS
                .iter()
                .find(|d| d.path == node.path)
                .unwrap_or_else(|| panic!("no descriptor for {}", node.display_name()))
                .sigmeta
                .expect("registered commands carry sigmeta")
        };
        let mut flags: Vec<CompletionFlag> = node
            .spec
            .flags
            .iter()
            .filter(|f| node.allows_flag(f.long))
            .map(|f| {
                let sig = meta.flags.iter().find(|s| s.long == f.long);
                CompletionFlag {
                    long: f.long,
                    short: f.short,
                    takes_value: f.takes_value,
                    completion: sig.and_then(|s| completion_kind_tag(s.completion)),
                    is_path: sig.is_some_and(|s| s.shape == SigShape::Path),
                    description: f.description,
                }
            })
            .collect();
        // `--json` is a global root flag on the CLI, so every leaf
        // offers it — `path` included (accepted and ignored there,
        // exactly as the binary behaves).
        flags.push(CompletionFlag {
            long: "json",
            short: None,
            takes_value: false,
            completion: None,
            is_path: false,
            description: "Emit one JSON value on stdout",
        });
        let positionals = meta
            .positionals
            .iter()
            .map(|p| CompletionPositional {
                completion: completion_kind_tag(p.completion),
            })
            .collect();
        leaves.push(CompletionLeaf {
            path: node.display_name(),
            flags,
            positionals,
        });
    }
    leaves
}

/// `(parent path, segment, child path)` edges of the visible tree, in
/// display order — the subcommand transitions every script encodes.
fn completion_edges() -> Vec<(String, String, String)> {
    let mut prefixes: Vec<Vec<&'static str>> = vec![Vec::new()];
    prefixes.extend(tree_groups());
    let mut edges = Vec::new();
    for prefix in &prefixes {
        for seg in child_segments(prefix) {
            let mut child = prefix.clone();
            child.push(seg);
            edges.push((prefix.join(" "), seg.to_string(), child.join(" ")));
        }
    }
    edges
}

fn completion_prefixes() -> Vec<String> {
    let mut prefixes = vec![String::new()];
    prefixes.extend(tree_groups().iter().map(|g| g.join(" ")));
    prefixes
}

const COMPLETION_HEADER: &str = "# Generated by ws-gen from the ws command registry. Do not edit by hand;\n# regenerate with `just gen` (cargo run -p ws-gen -- write).\n";

/// Shared scan prelude for bash/zsh: walk prior words down the tree,
/// skipping flag values, ending with `cmd` (matched path) and `pos`
/// (positionals already consumed at the leaf).
fn scan_transition_cases() -> String {
    let mut out = String::new();
    for (parent, seg, child) in completion_edges() {
        out.push_str(&format!(
            "            \"{parent}:{seg}\") cmd=\"{child}\"; consumed=1 ;;\n"
        ));
    }
    out
}

fn scan_skip_cases(leaves: &[CompletionLeaf]) -> String {
    let mut out = String::new();
    for leaf in leaves {
        for flag in &leaf.flags {
            if flag.takes_value {
                out.push_str(&format!(
                    "            \"{}:--{}\") skip_next=1 ;;\n",
                    leaf.path, flag.long
                ));
                if let Some(s) = flag.short {
                    out.push_str(&format!(
                        "            \"{}:-{s}\") skip_next=1 ;;\n",
                        leaf.path
                    ));
                }
            }
        }
    }
    out
}

/// The bash completion script (`completions/ws.bash`).
pub fn bash_completions() -> String {
    let leaves = completion_leaves();
    let mut out = String::from(COMPLETION_HEADER);
    out.push_str(
        r#"
_ws_complete_dynamic() {
    local kind=$1 prefix=$2 line
    while IFS= read -r line; do
        if [[ $line == "$prefix"* ]]; then
            COMPREPLY+=("$line")
        fi
    done < <(ws complete "$kind" 2>/dev/null)
}

_ws_reply_words() {
    local word
    for word in "$@"; do
        if [[ $word == "$cur"* ]]; then
            COMPREPLY+=("$word")
        fi
    done
}

_ws_reply_file() {
    local line
    while IFS= read -r line; do
        COMPREPLY+=("$line")
    done < <(compgen -A file -- "$1")
}

_ws() {
    local cur prev
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    local cmd="" pos=0 skip_next=0 consumed=0 i w
    for ((i=1; i<COMP_CWORD; i++)); do
        w="${COMP_WORDS[i]}"
        consumed=0
        if [[ $skip_next == 1 ]]; then
            skip_next=0
            continue
        fi
        if [[ $w == -* ]]; then
            case "$cmd:$w" in
"#,
    );
    out.push_str(&scan_skip_cases(&leaves));
    out.push_str(
        r#"            esac
            continue
        fi
        case "$cmd:$w" in
"#,
    );
    out.push_str(&scan_transition_cases());
    out.push_str(
        r#"        esac
        if [[ $consumed == 0 ]]; then
            pos=$((pos+1))
        fi
    done
    COMPREPLY=()
"#,
    );
    // --flag=value form: when '=' is not a wordbreak, cur is the
    // whole `--flag=partial` word, but Readline replaces only the
    // after-= segment — so return bare values, never prefixed ones
    // (prefixed candidates double the flag: --group=--group=…).
    out.push_str("    case \"$cmd:$cur\" in\n");
    for leaf in &leaves {
        for flag in &leaf.flags {
            if flag.takes_value {
                if let Some(kind) = flag.completion {
                    out.push_str(&format!(
                        "        \"{}:--{}=\"*) _ws_complete_dynamic {kind} \"${{cur#*=}}\"; return ;;\n",
                        leaf.path, flag.long
                    ));
                }
            }
        }
    }
    out.push_str("    esac\n");
    // Previous-word flag values. With '=' as a wordbreak, the word
    // before the value is literally "="; look back one more word.
    // A trailing '=' on the flag word itself is stripped likewise.
    out.push_str(
        "    local eff_prev=$prev\n    if [[ $prev == \"=\" && $COMP_CWORD -ge 2 ]]; then\n        eff_prev=\"${COMP_WORDS[COMP_CWORD-2]}\"\n    fi\n    eff_prev=\"${eff_prev%=}\"\n",
    );
    out.push_str("    case \"$cmd:$eff_prev\" in\n");
    for leaf in &leaves {
        for flag in &leaf.flags {
            if !flag.takes_value {
                continue;
            }
            let body = match flag.completion {
                Some(kind) => format!("_ws_complete_dynamic {kind} \"$cur\"; return"),
                None if flag.is_path => "_ws_reply_file \"$cur\"; return".to_string(),
                None => "return".to_string(),
            };
            let shorts = match flag.short {
                Some(s) => format!("|\"{}:-{s}\"", leaf.path),
                None => String::new(),
            };
            out.push_str(&format!(
                "        \"{}:--{}\"{} ) {body} ;;\n",
                leaf.path, flag.long, shorts
            ));
        }
    }
    out.push_str("    esac\n");
    // Flag-name candidates.
    out.push_str("    if [[ $cur == -* ]]; then\n        case \"$cmd\" in\n");
    out.push_str(
        "            \"\") _ws_reply_words \"-h\" \"--help\" \"-V\" \"--version\" \"--json\" ;;\n",
    );
    for prefix in completion_prefixes().iter().skip(1) {
        out.push_str(&format!(
            "            \"{prefix}\") _ws_reply_words \"-h\" \"--help\" \"--json\" ;;\n"
        ));
    }
    for leaf in &leaves {
        let mut words = vec!["\"-h\"".to_string(), "\"--help\"".to_string()];
        for flag in &leaf.flags {
            // No trailing '=' on takes-value flags: bare `--group`
            // completes to `--group `, and the value completes via
            // the previous-word case (an inserted '=' would gain a
            // stray space and confuse '=' wordbreak handling).
            words.push(format!("\"--{}\"", flag.long));
            if let Some(s) = flag.short {
                words.push(format!("\"-{s}\""));
            }
        }
        out.push_str(&format!(
            "            \"{}\") _ws_reply_words {} ;;\n",
            leaf.path,
            words.join(" ")
        ));
    }
    out.push_str("        esac\n        return\n    fi\n");
    // Subcommand and positional candidates.
    out.push_str("    case \"$cmd\" in\n");
    let mut root_words: Vec<String> = child_segments(&[])
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect();
    root_words.push("\"help\"".to_string());
    out.push_str(&format!(
        "        \"\") if [[ $pos == 0 ]]; then _ws_reply_words {}; fi ;;\n",
        root_words.join(" ")
    ));
    for prefix in completion_prefixes().iter().skip(1) {
        let segments = child_segments(&prefix.split(' ').collect::<Vec<_>>());
        let words: Vec<String> = segments.iter().map(|s| format!("\"{s}\"")).collect();
        out.push_str(&format!(
            "        \"{prefix}\") if [[ $pos == 0 ]]; then _ws_reply_words {}; fi ;;\n",
            words.join(" ")
        ));
    }
    for leaf in &leaves {
        out.push_str(&format!("        \"{}\")", leaf.path));
        if leaf.positionals.is_empty() {
            out.push_str(" ;;\n");
            continue;
        }
        out.push('\n');
        for (idx, pos) in leaf.positionals.iter().enumerate() {
            let body = match pos.completion {
                Some(kind) => format!("_ws_complete_dynamic {kind} \"$cur\""),
                None => "_ws_reply_file \"$cur\"".to_string(),
            };
            out.push_str(&format!(
                "            if [[ $pos == {idx} ]]; then {body}; fi\n"
            ));
        }
        out.push_str("            ;;\n");
    }
    out.push_str("    esac\n}\n\ncomplete -F _ws ws\n");
    out
}

fn zsh_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn fish_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The zsh completion script (`completions/_ws`).
pub fn zsh_completions() -> String {
    let leaves = completion_leaves();
    let mut out = String::from("#compdef ws\n");
    out.push_str(COMPLETION_HEADER);
    out.push_str(
        r#"
_ws_dynamic() {
    local kind=$1
    local -a candidates matched
    candidates=(${(f)"$(ws complete "$kind" 2>/dev/null)"})
    matched=(${(M)candidates:#${words[CURRENT]}*})
    compadd -a matched
}

_ws_dynamic_eq() {
    local flag=$1 kind=$2
    local -a candidates matched
    candidates=(${(f)"$(ws complete "$kind" 2>/dev/null)"})
    matched=(${(M)candidates:#${words[CURRENT]#*=}*})
    matched=("${(@)matched/#/${flag}=}")
    compadd -a matched
}

_ws() {
    local curword="${words[CURRENT]}"
    local prevword="${words[CURRENT-1]}"
    local cmd="" pos=0 skip_next=0 consumed=0 i w
    for ((i=2; i<CURRENT; i++)); do
        w="${words[i]}"
        consumed=0
        if (( skip_next )); then
            skip_next=0
            continue
        fi
        if [[ $w == -* ]]; then
            case "$cmd:$w" in
"#,
    );
    out.push_str(&scan_skip_cases(&leaves));
    out.push_str(
        r#"            esac
            continue
        fi
        case "$cmd:$w" in
"#,
    );
    out.push_str(&scan_transition_cases());
    out.push_str(
        r#"        esac
        if (( ! consumed )); then
            pos=$((pos+1))
        fi
    done
"#,
    );
    // --flag=value form.
    out.push_str("    case \"$cmd:$curword\" in\n");
    for leaf in &leaves {
        for flag in &leaf.flags {
            if flag.takes_value {
                if let Some(kind) = flag.completion {
                    out.push_str(&format!(
                        "        \"{}:--{}=\"*) _ws_dynamic_eq --{} {kind}; return ;;\n",
                        leaf.path, flag.long, flag.long
                    ));
                }
            }
        }
    }
    out.push_str("    esac\n");
    // Previous-word flag values.
    out.push_str("    case \"$cmd:$prevword\" in\n");
    for leaf in &leaves {
        for flag in &leaf.flags {
            if !flag.takes_value {
                continue;
            }
            let body = match flag.completion {
                Some(kind) => format!("_ws_dynamic {kind}"),
                None if flag.is_path => "_path_files".to_string(),
                None => "return 1".to_string(),
            };
            let shorts = match flag.short {
                Some(s) => format!("|\"{}:-{s}\"", leaf.path),
                None => String::new(),
            };
            out.push_str(&format!(
                "        \"{}:--{}\"{} ) {body} ;;\n",
                leaf.path, flag.long, shorts
            ));
        }
    }
    out.push_str("    esac\n");
    // Flag-name candidates via _values (zsh filters by prefix itself).
    out.push_str("    if [[ $curword == -* ]]; then\n        case \"$cmd\" in\n");
    out.push_str("            \"\") _values 'flag' '-h' '--help[Show help]' '-V' '--version[Print version]' '--json[Emit one JSON value on stdout]' ;;\n");
    for prefix in completion_prefixes().iter().skip(1) {
        out.push_str(&format!(
            "            \"{prefix}\") _values 'flag' '-h' '--help[Show help]' '--json[Emit one JSON value on stdout]' ;;\n"
        ));
    }
    for leaf in &leaves {
        let mut words = vec!["'-h'".to_string(), "'--help[Show help]'".to_string()];
        for flag in &leaf.flags {
            let desc = flag.description.replace('\'', "");
            let entry = if flag.takes_value {
                format!("--{}=[{desc}]", flag.long)
            } else {
                format!("--{}[{desc}]", flag.long)
            };
            words.push(zsh_single_quote(&entry));
            if let Some(s) = flag.short {
                words.push(format!("'-{s}'"));
            }
        }
        out.push_str(&format!(
            "            \"{}\") _values 'flag' {} ;;\n",
            leaf.path,
            words.join(" ")
        ));
    }
    out.push_str("        esac\n        return\n    fi\n");
    // Subcommand and positional candidates.
    out.push_str("    case \"$cmd\" in\n");
    let mut root_words: Vec<String> = child_segments(&[])
        .iter()
        .map(|s| zsh_single_quote(s))
        .collect();
    root_words.push(zsh_single_quote("help"));
    out.push_str(&format!(
        "        \"\") (( pos == 0 )) && _values 'command' {} ;;\n",
        root_words.join(" ")
    ));
    for prefix in completion_prefixes().iter().skip(1) {
        let segments = child_segments(&prefix.split(' ').collect::<Vec<_>>());
        let words: Vec<String> = segments.iter().map(|s| zsh_single_quote(s)).collect();
        out.push_str(&format!(
            "        \"{prefix}\") (( pos == 0 )) && _values 'command' {} ;;\n",
            words.join(" ")
        ));
    }
    for leaf in &leaves {
        out.push_str(&format!("        \"{}\")", leaf.path));
        if leaf.positionals.is_empty() {
            out.push_str(" ;;\n");
            continue;
        }
        out.push('\n');
        for (idx, pos) in leaf.positionals.iter().enumerate() {
            let body = match pos.completion {
                Some(kind) => format!("_ws_dynamic {kind}"),
                None => "_path_files".to_string(),
            };
            out.push_str(&format!("            (( pos == {idx} )) && {body}\n"));
        }
        out.push_str("            ;;\n");
    }
    out.push_str("    esac\n}\n\n_ws \"$@\"\n");
    out
}

/// The fish completion script (`completions/ws.fish`).
pub fn fish_completions() -> String {
    let leaves = completion_leaves();
    let mut out = String::from(COMPLETION_HEADER);
    // Path conditions must match the command-path prefix of the
    // tokenized line, not mere token presence anywhere on it
    // (`__fish_seen_subcommand_from rm` also fires for
    // `ws child rm …`). Helpers drop the partial current token,
    // then compare the leading path segments exactly.
    out.push_str(
        r#"
function _ws_tokens
    # `commandline -poc` already excludes the token being completed.
    # The global `--json` flag may appear before the subcommand path
    # (root, group, or leaf position); strip it once here — up to
    # any `--` separator — so every predicate sees the bare path.
    set -l seen_sep 0
    for t in (commandline -poc)
        if test $seen_sep -eq 0
            if test "$t" = "--"
                set seen_sep 1
            else if test "$t" = "--json"
                continue
            end
        end
        echo $t
    end
end

function _ws_at_path
    set -l toks (_ws_tokens)
    if test (count $toks) -lt (math 1 + (count $argv))
        return 1
    end
    set -l idx 2
    for a in $argv
        if test "$toks[$idx]" != "$a"
            return 1
        end
        set idx (math $idx + 1)
    end
end

function _ws_exact_path
    set -l toks (_ws_tokens)
    if test (count $toks) -ne (math 1 + (count $argv))
        return 1
    end
    _ws_at_path $argv
end

function _ws_first_positional
    set -l toks (_ws_tokens)
    set -l path_count 0
    set -l seen_sep 0
    set -l value_flags
    for a in $argv
        if test $seen_sep -eq 0
            if test "$a" = "--"
                set seen_sep 1
            else
                set path_count (math $path_count + 1)
            end
        else
            set value_flags $value_flags $a
        end
    end
    if test (count $toks) -lt (math 1 + $path_count)
        return 1
    end
    set -l idx 2
    set -l i 1
    while test $i -le $path_count
        if test "$toks[$idx]" != "$argv[$i]"
            return 1
        end
        set idx (math $idx + 1)
        set i (math $i + 1)
    end
    set -l count 0
    set -l skip_next 0
    set -l idx (math 2 + $path_count)
    while test $idx -le (count $toks)
        set t $toks[$idx]
        if test $skip_next -eq 1
            set skip_next 0
        else if contains -- $t $value_flags
            set skip_next 1
        else if not string match -q -- '-*' $t
            set count (math $count + 1)
        end
        set idx (math $idx + 1)
    end
    test $count -eq 0
end

"#,
    );
    out.push_str("complete -c ws -s h -l help -d 'Show help' -f\n");
    // `--json` is global on the CLI root: one unconditional line
    // covers root, group prefixes, and every leaf (`path`
    // included); per-leaf entries would only duplicate it.
    out.push_str("complete -c ws -l json -d 'Emit one JSON value on stdout' -f\n");
    out.push_str(
        "complete -c ws -n '__fish_use_subcommand' -s V -l version -d 'Print version' -f\n",
    );
    // Subcommand candidates per tree prefix.
    let mut root_words: Vec<String> = child_segments(&[]).iter().map(|s| s.to_string()).collect();
    root_words.push("help".to_string());
    out.push_str(&format!(
        "complete -c ws -n '__fish_use_subcommand' -a {} -f\n",
        fish_single_quote(&root_words.join(" "))
    ));
    for prefix in completion_prefixes().iter().skip(1) {
        let segments = child_segments(&prefix.split(' ').collect::<Vec<_>>());
        let words: Vec<String> = segments.iter().map(|s| s.to_string()).collect();
        out.push_str(&format!(
            "complete -c ws -n {} -a {} -f\n",
            fish_single_quote(&format!("_ws_exact_path {prefix}")),
            fish_single_quote(&words.join(" "))
        ));
    }
    // Per-leaf flags and first-positional dynamic values.
    for leaf in &leaves {
        let tokens: Vec<&str> = leaf.path.split(' ').collect();
        let cond = fish_single_quote(&format!("_ws_at_path {}", tokens.join(" ")));
        if let Some(first) = leaf.positionals.first() {
            if let Some(kind) = first.completion {
                // Only at the first positional slot: `_ws_first_positional`
                // verifies the exact leading path, then counts complete
                // non-flag tokens after it (skipping takes-value flag
                // values) and requires zero.
                let spellings: Vec<String> = leaf
                    .flags
                    .iter()
                    .filter(|f| f.takes_value)
                    .flat_map(|f| {
                        let mut v = vec![format!("--{}", f.long)];
                        if let Some(s) = f.short {
                            v.push(format!("-{s}"));
                        }
                        v
                    })
                    .collect();
                let mut pcond = format!("_ws_first_positional {} --", tokens.join(" "));
                if !spellings.is_empty() {
                    pcond.push(' ');
                    pcond.push_str(&spellings.join(" "));
                }
                out.push_str(&format!(
                    "complete -c ws -n {} -a {} -f\n",
                    fish_single_quote(&pcond),
                    fish_single_quote(&format!("(ws complete {kind})"))
                ));
            }
        }
        // Suppress fish's default filename fallback at leaves with
        // no positional to complete (or a dynamically-completed
        // one): a matching condition-only -f entry still lets the
        // positional/flag entries above contribute candidates.
        if leaf.positionals.is_empty()
            || leaf
                .positionals
                .first()
                .is_some_and(|p| p.completion.is_some())
        {
            out.push_str(&format!("complete -c ws -n {cond} -f\n"));
        }
        for flag in &leaf.flags {
            if flag.long == "json" {
                continue;
            }
            let mut line = format!("complete -c ws -n {cond} -l {}", flag.long);
            if let Some(s) = flag.short {
                line.push_str(&format!(" -s {s}"));
            }
            if !flag.description.is_empty() {
                line.push_str(&format!(" -d {}", fish_single_quote(flag.description)));
            }
            if flag.takes_value {
                line.push_str(" -r");
                match flag.completion {
                    Some(kind) => {
                        line.push_str(&format!(
                            " -f -a {}",
                            fish_single_quote(&format!("(ws complete {kind})"))
                        ));
                    }
                    None if flag.is_path => {}
                    None => {}
                }
            } else {
                line.push_str(" -f");
            }
            line.push('\n');
            out.push_str(&line);
        }
    }
    out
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

    fn assert_file_fresh(path: &str, generated: &str) {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let text = std::fs::read_to_string(format!("{root}/{path}"))
            .unwrap_or_else(|e| panic!("read {path}: {e}"));
        assert_eq!(text, generated, "{path} generated file is stale");
    }

    #[test]
    fn generated_cli_tree_matches() {
        assert_file_fresh("crates/ws-commands/src/cli_tree.gen.rs", &cli_tree_source());
    }

    #[test]
    fn generated_completion_scripts_match() {
        assert_file_fresh("completions/ws.bash", &bash_completions());
        assert_file_fresh("completions/_ws", &zsh_completions());
        assert_file_fresh("completions/ws.fish", &fish_completions());
    }

    #[test]
    fn completions_cover_dynamic_kinds_and_rex_leaves() {
        // Bash/zsh route kinds through a helper variable; fish
        // inlines the call. Assert each script's own spelling.
        let bash = bash_completions();
        let zsh = zsh_completions();
        let fish = fish_completions();
        for kind in ["targets", "groups", "kinds"] {
            assert!(
                bash.contains(&format!("_ws_complete_dynamic {kind}")),
                "bash missing dynamic {kind}"
            );
            assert!(
                zsh.contains(&format!("_ws_dynamic {kind}")),
                "zsh missing dynamic {kind}"
            );
            assert!(
                fish.contains(&format!("(ws complete {kind})")),
                "fish missing dynamic {kind}"
            );
        }
        for script in [&bash, &zsh] {
            for needle in ["rex setup", "rex unlink"] {
                assert!(script.contains(needle), "script missing {needle:?}");
            }
        }
        // Fish encodes paths as per-token conditions, not joined
        // path strings.
        assert!(fish.contains("-a 'setup status unlink'"), "fish rex group");
        assert!(
            fish.contains("_ws_at_path rex setup"),
            "fish rex setup condition"
        );
        // The hidden `complete` leaf is a data source, never a
        // candidate command in any script.
        assert!(!bash_completions().contains("\"complete\""));
        assert!(!zsh_completions().contains("'complete'"));
        assert!(
            fish_completions()
                .contains("-a 'list info path create child worktree rm status doctor rex help'"),
            "fish root candidates exclude hidden complete"
        );
        // Advisor regression cases: bash Readline inserts after `=`, so the
        // eq-form branch must emit bare values (prefixed candidates doubled
        // into `--group=--group=personal`), and fish conditions must pin the
        // exact command path instead of matching tokens anywhere (which
        // offered top-level `rm` flags at `ws child rm --`).
        let bash = bash_completions();
        let fish = fish_completions();
        assert!(
            bash.contains("_ws_complete_dynamic groups \"${cur#*=}\""),
            "bash eq-form must complete bare values:\n{bash}"
        );
        assert!(
            !bash.contains("_ws_complete_dynamic_eq"),
            "prefixed eq helper must be gone:\n{bash}"
        );
        assert!(
            fish.contains("_ws_exact_path") && fish.contains("_ws_first_positional"),
            "fish must use exact-path helpers:\n{fish}"
        );
        assert!(
            !fish.contains("__fish_seen_subcommand_from"),
            "fish must not match tokens anywhere:\n{fish}"
        );
        // Per-action rex flags: setup offers --force, status does not
        // (bash flag-candidate lines are the readable projection).
        let bash = bash_completions();
        let setup_at = bash
            .find("\"rex setup\") _ws_reply_words")
            .expect("rex setup flag candidates");
        let setup_line = &bash[setup_at..bash[setup_at..].find(";;").unwrap() + setup_at];
        assert!(setup_line.contains("--force"), "rex setup offers --force");
        let status_at = bash
            .find("\"rex status\") _ws_reply_words")
            .expect("rex status flag candidates");
        let status_line = &bash[status_at..bash[status_at..].find(";;").unwrap() + status_at];
        assert!(
            !status_line.contains("--force"),
            "rex status must not offer --force"
        );
    }

    #[test]
    fn completions_offer_global_json() {
        // `--json` is a global root flag on the CLI, so completions
        // offer it at the root, on group prefixes, and on every
        // leaf — `path` included (accepted and ignored there).
        let bash = bash_completions();
        assert!(
            bash.contains("_ws_reply_words \"-h\" \"--help\" \"-V\" \"--version\" \"--json\""),
            "bash root offers --json"
        );
        assert!(
            bash.contains("\"child\") _ws_reply_words \"-h\" \"--help\" \"--json\""),
            "bash group prefix offers --json"
        );
        let path_at = bash
            .find("\"path\") _ws_reply_words")
            .expect("path flag candidates");
        let path_line = &bash[path_at..bash[path_at..].find(";;").unwrap() + path_at];
        assert!(path_line.contains("--json"), "bash path leaf offers --json");

        let zsh = zsh_completions();
        assert!(
            zsh.contains("'--json[Emit one JSON value on stdout]'"),
            "zsh offers --json"
        );
        assert!(
            zsh.contains("\"child\") _values 'flag' '-h' '--help[Show help]' '--json"),
            "zsh group prefix offers --json"
        );
        let path_at = zsh
            .find("\"path\") _values 'flag'")
            .expect("zsh path flag candidates");
        let path_line = &zsh[path_at..zsh[path_at..].find(";;").unwrap() + path_at];
        assert!(path_line.contains("--json"), "zsh path leaf offers --json");

        // Fish emits one unconditional global line, and the shared
        // `_ws_tokens` helper strips `--json` (before any `--`)
        // once, so `_ws_at_path`/`_ws_exact_path`/
        // `_ws_first_positional` all see the bare path — e.g.
        // `ws --json info <TAB>` completes targets.
        let fish = fish_completions();
        assert!(
            fish.contains("complete -c ws -l json -d 'Emit one JSON value on stdout' -f"),
            "fish global --json line"
        );
        assert_eq!(
            fish.matches("-l json").count(),
            1,
            "fish --json is global only, not per-leaf:\n{fish}"
        );
        assert!(
            fish.contains("test \"$t\" = \"--json\""),
            "fish _ws_tokens strips --json:\n{fish}"
        );
        assert!(
            fish.contains("test \"$t\" = \"--\""),
            "fish _ws_tokens stops stripping at the -- separator"
        );
    }
}
