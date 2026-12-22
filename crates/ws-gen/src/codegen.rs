//! Generated shell surfaces, projected from the inspected clap tree
//! (`ws_surface::TreeSpec` over the `ws_commands::cli::Cli` tree).
//!
//! The mechanical `mod.nu` wrappers are emitted from the same
//! leaf specs the plugin builds signatures from. `ws-gen`
//! regenerates the checked-in regions/files; the tests below pin
//! them byte-for-byte. Host-only policy that clap cannot carry
//! (the `mod.nu` return annotation, shell ownership of `path`) is
//! the small [`HOST_TABLE`] below, validated exhaustively against
//! the inspected leaves on every generation run.

use ws_surface::{LeafSpec, PlanAction, SigShape, TreeSpec, PLUGIN_PREFIX};

/// Host-side per-leaf policy the clap tree does not carry.
pub struct HostLeaf {
    /// Return-type annotation for generated `mod.nu` wrappers.
    pub nu_return: &'static str,
    /// The shell owns the interactive invocation (`path --pick`);
    /// its generated surface is the noninteractive helper only.
    pub shell_owned: bool,
}

/// Exhaustive host table keyed by space-joined CLI path. Every
/// inspected leaf (hidden included) must have exactly one entry
/// and every entry must name a leaf — drift fails generation.
const HOST_TABLE: &[(&str, HostLeaf)] = &[
    (
        "list",
        HostLeaf {
            nu_return: "list<record>",
            shell_owned: false,
        },
    ),
    (
        "info",
        HostLeaf {
            nu_return: "record",
            shell_owned: false,
        },
    ),
    (
        "path",
        HostLeaf {
            nu_return: "string",
            shell_owned: true,
        },
    ),
    (
        "create",
        HostLeaf {
            nu_return: "record",
            shell_owned: false,
        },
    ),
    (
        "add-worktree",
        HostLeaf {
            nu_return: "record",
            shell_owned: false,
        },
    ),
    (
        "rm",
        HostLeaf {
            nu_return: "record",
            shell_owned: false,
        },
    ),
    (
        "mv",
        HostLeaf {
            nu_return: "record",
            shell_owned: false,
        },
    ),
    (
        "status",
        HostLeaf {
            nu_return: "list<record>",
            shell_owned: false,
        },
    ),
    (
        "doctor",
        HostLeaf {
            nu_return: "list<record>",
            shell_owned: false,
        },
    ),
    (
        "complete",
        HostLeaf {
            nu_return: "list<string>",
            shell_owned: false,
        },
    ),
];

fn host_entry(leaf: &LeafSpec) -> &'static HostLeaf {
    HOST_TABLE
        .iter()
        .find(|(path, _)| *path == leaf.cli_name)
        .map(|(_, host)| host)
        .unwrap_or_else(|| panic!("no HOST_TABLE entry for leaf '{}'", leaf.cli_name))
}

/// Fail generation if the host table and the inspected tree drift.
pub fn validate_host_table(tree: &TreeSpec) {
    for leaf in &tree.leaves {
        host_entry(leaf);
    }
    for (path, _) in HOST_TABLE {
        assert!(
            tree.leaves.iter().any(|l| l.cli_name == *path),
            "HOST_TABLE entry '{path}' has no matching leaf in the clap tree"
        );
    }
}

/// Full plugin command name for a wrapper call: plugin prefix +
/// canonical slug (the same rule the bridge applies at registration).
fn plugin_name(leaf: &LeafSpec) -> String {
    format!("{PLUGIN_PREFIX}{}", leaf.slug)
}

fn visible_leaves(tree: &TreeSpec) -> Vec<&LeafSpec> {
    tree.leaves.iter().filter(|l| !l.hidden).collect()
}

fn path_starts_with(path: &[String], prefix: &[&str]) -> bool {
    path.len() >= prefix.len() && path[..prefix.len()].iter().zip(prefix).all(|(a, b)| a == b)
}

/// Tree prefixes that are groups, not leaves (none in the
/// current tree; the machinery is generic over the tree),
/// in first-appearance order.
fn tree_groups(tree: &TreeSpec) -> Vec<Vec<String>> {
    let leaves = visible_leaves(tree);
    let mut groups: Vec<Vec<String>> = Vec::new();
    for leaf in &leaves {
        for len in 1..leaf.path.len() {
            let prefix = leaf.path[..len].to_vec();
            let is_leaf = leaves.iter().any(|l| l.path == prefix);
            if !is_leaf && !groups.contains(&prefix) {
                groups.push(prefix);
            }
        }
    }
    groups
}

/// Immediate child segments under a tree prefix, in
/// first-appearance order. Unlike direct leaves, this also sees
/// subgroups, so a group containing only subgroups still renders.
fn child_segments(tree: &TreeSpec, prefix: &[&str]) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    for leaf in tree.leaves.iter().filter(|l| !l.hidden) {
        if leaf.path.len() > prefix.len() && path_starts_with(&leaf.path, prefix) {
            let segment = leaf.path[prefix.len()].clone();
            if !segments.contains(&segment) {
                segments.push(segment);
            }
        }
    }
    segments
}

fn direct_children<'a>(tree: &'a TreeSpec, prefix: &[&str]) -> Vec<&'a LeafSpec> {
    tree.leaves
        .iter()
        .filter(|l| {
            !l.hidden && l.path.len() == prefix.len() + 1 && path_starts_with(&l.path, prefix)
        })
        .collect()
}

fn shape_type(shape: SigShape) -> &'static str {
    match shape {
        SigShape::Path => "path",
        SigShape::Str => "string",
        SigShape::Int => "int",
        SigShape::Float => "float",
        SigShape::Bool => "bool",
    }
}

fn completion_suffix(completion: Option<&str>) -> String {
    match completion {
        // Resolve the bridge tag through the core vocabulary; an
        // undeclared value fails generation (and therefore
        // `ws-gen check`) loudly.
        Some(key) => {
            let kind: ws_core::types::CompletionKind = key.parse().unwrap_or_else(|_| {
                panic!("undeclared completion key '{key}' in argument metadata")
            });
            format!("@complete-{}", kind.as_str())
        }
        None => String::new(),
    }
}

/// The generated region of `nu/ws/mod.nu`: pass-through wrappers for
/// every visible leaf, plus one command per group — the full tree,
/// not only handler leaves.
///
/// Shell-owned commands (`path`, which owns `--pick` in the shell)
/// contribute their *noninteractive* surface here as a private
/// helper (`ws-core-path-value`); the hand-written shell section
/// composes the interactive override on that helper instead of
/// duplicating flags. Nu-excluded arguments (transport-only flags)
/// are absent from the wrappers.
///
/// Group commands exist because Nushell has
/// no implicit group nodes: a bare `ws <group>` otherwise falls
/// through to module `main` and dies in the parser as an extra
/// positional before any `ws` code runs. Accepted divergence: the
/// binary's bare-group errors are clap-rendered (stderr, exit 2),
/// while a generated group def emits this stub's own
/// `usage: ws <group> a|b ...` message — same `usage` code and exit
/// posture in Nushell, different text. Nushell's automatic
/// `--help` lists the subcommands sharing its name prefix.
pub fn mod_nu_region(tree: &TreeSpec) -> String {
    validate_host_table(tree);
    let mut out = format!("const WS_VERSION = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    for leaf in visible_leaves(tree) {
        if !out.is_empty() {
            out.push('\n');
        }
        let host = host_entry(leaf);
        if host.shell_owned {
            let head = format!("def {PLUGIN_PREFIX}{}-value", leaf.slug);
            let comment = format!(
                "{} (noninteractive surface; the shell composes interactive overrides on it)",
                leaf.description
            );
            out.push_str(&wrapper_as(leaf, &head, &comment));
        } else {
            out.push_str(&wrapper(leaf));
        }
    }
    for group in tree_groups(tree) {
        out.push('\n');
        out.push_str(&group_wrapper(tree, &group));
    }
    out
}

fn wrapper(leaf: &LeafSpec) -> String {
    let name = if leaf.cli_name.contains(' ') {
        format!("\"{}\"", leaf.cli_name)
    } else {
        leaf.cli_name.clone()
    };
    wrapper_as(
        leaf,
        &format!("export def {name}"),
        &leaf.description.clone(),
    )
}

/// Signature parameters and the `--long=$var` call arguments for
/// them. Nu-excluded arguments never appear: the plugin surface is
/// a subset of the CLI surface.
fn sig_params(leaf: &LeafSpec) -> (Vec<(String, String)>, Vec<String>) {
    let mut params: Vec<(String, String)> = Vec::new();
    let mut call_args: Vec<String> = Vec::new();
    for p in leaf.positionals.iter().filter(|p| !p.nu_excluded) {
        let ty = shape_type(p.shape);
        let comp = completion_suffix(p.completion.as_deref());
        let head = if p.is_rest {
            format!("...{}: {ty}{comp}", p.id)
        } else {
            let full = if p.is_list {
                format!("list<{ty}>")
            } else {
                ty.to_string()
            };
            if p.sig_required {
                format!("{}: {full}{comp}", p.id)
            } else {
                format!("{}?: {full}{comp}", p.id)
            }
        };
        params.push((head, p.description.clone()));
        if p.is_rest {
            call_args.push(format!("...${}", p.id));
        } else {
            call_args.push(format!("${}", p.id));
        }
    }
    for f in leaf.flags.iter().filter(|f| !f.nu_excluded) {
        let var = f.nu_name.replace('-', "_");
        let short = match f.cli_short {
            Some(c) => format!(" (-{c})"),
            None => String::new(),
        };
        let comp = completion_suffix(f.completion.as_deref());
        let head = if matches!(
            f.action,
            PlanAction::Set | PlanAction::Append | PlanAction::Count
        ) {
            let ty = shape_type(f.shape);
            let full = if f.is_list {
                format!("list<{ty}>")
            } else {
                ty.to_string()
            };
            format!("--{}{short}: {full}{comp}", f.nu_name)
        } else {
            format!("--{}{short}", f.nu_name)
        };
        params.push((head, f.description.clone()));
        call_args.push(format!("--{}=${var}", f.nu_name));
    }
    (params, call_args)
}

/// One `export def` block: comment, aligned parameters (or `[]`),
/// and a single-expression body.
fn render_def(
    head: &str,
    comment: &str,
    params: &[(String, String)],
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

fn wrapper_as(leaf: &LeafSpec, head: &str, comment: &str) -> String {
    let (params, call_args) = sig_params(leaf);
    let target = plugin_name(leaf);
    let call = if call_args.is_empty() {
        target
    } else {
        format!("{} {}", target, call_args.join(" "))
    };
    render_def(head, comment, &params, host_entry(leaf).nu_return, &call)
}

/// Group command for one tree prefix: bare invocation emits the
/// stub's own `usage: ws <group> a|b ...` error (the binary's
/// bare-group text is clap-rendered — accepted divergence, see
/// `mod_nu_region`), and Nushell's automatic `--help` lists the
/// subcommands sharing the prefix. The description follows the
/// shared leaf description when every child is the same spec,
/// else the child list.
fn group_wrapper(tree: &TreeSpec, prefix: &[String]) -> String {
    let prefix_refs: Vec<&str> = prefix.iter().map(String::as_str).collect();
    let children = direct_children(tree, &prefix_refs);
    let display = prefix.join(" ");
    let segments = child_segments(tree, &prefix_refs);
    let shared = !children.is_empty()
        && children
            .iter()
            .all(|c| c.description == children[0].description);
    let comment = if shared {
        children[0].description.clone()
    } else if children.is_empty() {
        let names: Vec<String> = segments.iter().map(|s| format!("{display} {s}")).collect();
        format!("`ws {display}` subcommands: {}.", names.join(", "))
    } else {
        let names: Vec<String> = children.iter().map(|c| c.cli_name.clone()).collect();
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
    /// `None` for short-only flags (no long spelling exists).
    long: Option<String>,
    short: Option<char>,
    takes_value: bool,
    completion: Option<String>,
    is_path: bool,
    description: String,
}

struct CompletionPositional {
    completion: Option<String>,
}

struct CompletionLeaf {
    path: String,
    flags: Vec<CompletionFlag>,
    positionals: Vec<CompletionPositional>,
}

fn completion_kind_tag(key: Option<&str>) -> Option<String> {
    key.map(|k| {
        let kind: ws_core::types::CompletionKind = k
            .parse()
            .unwrap_or_else(|_| panic!("undeclared completion key '{k}' in argument metadata"));
        kind.as_str().to_string()
    })
}

/// Visible leaves with completion metadata from the inspected tree:
/// every flag the CLI parser accepts (including Nu-excluded
/// transport flags such as `path --pick`), then the global `--json`
/// appended per leaf (accepted everywhere, `path` included,
/// exactly as the binary behaves).
fn completion_leaves(tree: &TreeSpec) -> Vec<CompletionLeaf> {
    let mut leaves = Vec::new();
    for leaf in visible_leaves(tree) {
        let mut flags: Vec<CompletionFlag> = leaf
            .flags
            .iter()
            .filter(|f| !f.is_global && !f.hidden)
            .map(|f| CompletionFlag {
                long: f.cli_long.clone(),
                short: f.cli_short,
                takes_value: matches!(f.action, PlanAction::Set | PlanAction::Append),
                completion: completion_kind_tag(f.completion.as_deref()),
                is_path: f.shape == SigShape::Path,
                description: f.description.clone(),
            })
            .collect();
        let json_desc = leaf
            .flags
            .iter()
            .find(|f| f.is_global && f.id == "json")
            .map(|f| f.description.clone())
            .unwrap_or_else(|| "Emit one JSON value on stdout".to_string());
        flags.push(CompletionFlag {
            long: Some("json".to_string()),
            short: None,
            takes_value: false,
            completion: None,
            is_path: false,
            description: json_desc,
        });
        let positionals = leaf
            .positionals
            .iter()
            .filter(|p| !p.nu_excluded && !p.hidden)
            .map(|p| CompletionPositional {
                completion: completion_kind_tag(p.completion.as_deref()),
            })
            .collect();
        leaves.push(CompletionLeaf {
            path: leaf.cli_name.clone(),
            flags,
            positionals,
        });
    }
    leaves
}

/// Group prefixes of the visible completion tree, in
/// first-appearance order.
fn completion_groups(leaves: &[CompletionLeaf]) -> Vec<Vec<String>> {
    let leaf_paths: Vec<Vec<String>> = leaves
        .iter()
        .map(|l| l.path.split(' ').map(str::to_string).collect())
        .collect();
    let mut groups: Vec<Vec<String>> = Vec::new();
    for path in &leaf_paths {
        for len in 1..path.len() {
            let prefix = path[..len].to_vec();
            if !leaf_paths.contains(&prefix) && !groups.contains(&prefix) {
                groups.push(prefix);
            }
        }
    }
    groups
}

/// Immediate child segments under a completion-tree prefix.
fn leaf_child_segments(leaves: &[CompletionLeaf], prefix: &[&str]) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    for leaf in leaves {
        let path: Vec<&str> = leaf.path.split(' ').collect();
        if path.len() > prefix.len() && &path[..prefix.len()] == prefix {
            let segment = path[prefix.len()].to_string();
            if !segments.contains(&segment) {
                segments.push(segment);
            }
        }
    }
    segments
}

/// `(parent path, segment, child path)` edges of the visible tree,
/// in display order — the subcommand transitions every script
/// encodes.
fn completion_edges(leaves: &[CompletionLeaf]) -> Vec<(String, String, String)> {
    let mut prefixes: Vec<Vec<String>> = vec![Vec::new()];
    prefixes.extend(completion_groups(leaves));
    let mut edges = Vec::new();
    for prefix in &prefixes {
        let refs: Vec<&str> = prefix.iter().map(String::as_str).collect();
        for seg in leaf_child_segments(leaves, &refs) {
            let mut child = prefix.clone();
            child.push(seg.clone());
            edges.push((prefix.join(" "), seg, child.join(" ")));
        }
    }
    edges
}

fn completion_prefixes(leaves: &[CompletionLeaf]) -> Vec<String> {
    let mut prefixes = vec![String::new()];
    prefixes.extend(completion_groups(leaves).iter().map(|g| g.join(" ")));
    prefixes
}

const COMPLETION_HEADER: &str = "# Generated by ws-gen from the ws clap tree. Do not edit by hand;\n# regenerate with `just gen` (cargo run -p ws-gen -- write).\n";

/// Shared scan prelude for bash/zsh: walk prior words down the tree,
/// skipping flag values, ending with `cmd` (matched path) and `pos`
/// (positionals already consumed at the leaf).
fn scan_transition_cases(leaves: &[CompletionLeaf]) -> String {
    let mut out = String::new();
    for (parent, seg, child) in completion_edges(leaves) {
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
                if let Some(long) = &flag.long {
                    out.push_str(&format!(
                        "            \"{}:--{long}\") skip_next=1 ;;\n",
                        leaf.path
                    ));
                }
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
pub fn bash_completions(tree: &TreeSpec) -> String {
    validate_host_table(tree);
    let leaves = completion_leaves(tree);
    let mut out = String::from(COMPLETION_HEADER);
    out.push_str(
        r#"
_ws_complete_dynamic() {
    local kind=$1 prefix=$2 line
    while IFS= read -r line; do
        if [[ $line == "$prefix"* ]]; then
            if [[ -n $strip_prefix && $line == "$strip_prefix"* ]]; then
                line="${line:${#strip_prefix}}"
            fi
            COMPREPLY+=("$line")
        fi
    done < <(ws complete "$kind" 2>/dev/null)
}

_ws_reply_words() {
    local word
    for word in "$@"; do
        if [[ $word == "$lcur"* ]]; then
            if [[ -n $strip_prefix && $word == "$strip_prefix"* ]]; then
                word="${word:${#strip_prefix}}"
            fi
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
    local cur
    cur="${COMP_WORDS[COMP_CWORD]}"
    # ':' is a wordbreak, so a qualified target arrives as fragments
    # (work + : + pr). Rebuild the logical current word (work:pr) and
    # the logical word before it (`lprev`, itself possibly joined).
    local lcur="$cur" lprev="" strip_prefix="" j=$COMP_CWORD k
    while [[ $j -ge 2 && ${COMP_WORDS[j-1]} == ":" ]]; do
        lcur="${COMP_WORDS[j-2]}:$lcur"
        j=$((j-2))
    done
    if [[ $j -ge 2 ]]; then
        lprev="${COMP_WORDS[j-1]}"
        k=$((j-1))
        while [[ $k -ge 3 && ${COMP_WORDS[k-1]} == ":" ]]; do
            lprev="${COMP_WORDS[k-2]}:$lprev"
            k=$((k-2))
        done
    fi
    # Readline replaces only the fragment after the last ':', so
    # candidates must lose the already-typed `group:` prefix — the
    # same double-prefix trap as the '=' eq-form below.
    if [[ $COMP_WORDBREAKS == *:* && $lcur == *:* ]]; then
        strip_prefix="${lcur%:*}:"
    fi
    local cmd="" pos=0 skip_next=0 consumed=0 i w pfrag="" jcount=0
    for ((i=1; i<COMP_CWORD; i++)); do
        w="${COMP_WORDS[i]}"
        # Glue fragments of a ':'-joined word back into one logical
        # word: ':' itself never counts, a head fragment followed by
        # ':' defers its positional slot (jcount) until a later
        # fragment proves the run ended before the cursor, and a run
        # still open at the cursor is the word being completed.
        if [[ $w == ":" ]]; then
            pfrag=":"
            continue
        fi
        if [[ $pfrag == ":" ]]; then
            pfrag="$w"
            if [[ ${COMP_WORDS[i+1]} != ":" && $jcount == 1 ]]; then
                pos=$((pos+1))
                jcount=0
            fi
            continue
        fi
        pfrag="$w"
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
    out.push_str(&scan_transition_cases(&leaves));
    out.push_str(
        r#"        esac
        if [[ ${COMP_WORDS[i+1]} == ":" ]]; then
            if [[ $consumed == 0 ]]; then
                jcount=1
            fi
            continue
        fi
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
    // (prefixed candidates double the flag: --kind=--kind=…).
    out.push_str("    case \"$cmd:$lcur\" in\n");
    for leaf in &leaves {
        for flag in &leaf.flags {
            if flag.takes_value {
                if let (Some(kind), Some(long)) = (&flag.completion, &flag.long) {
                    out.push_str(&format!(
                        "        \"{}:--{long}=\"*) _ws_complete_dynamic {kind} \"${{lcur#*=}}\"; return ;;\n",
                        leaf.path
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
        "    local eff_prev=$lprev\n    if [[ $lprev == \"=\" && $j -ge 3 ]]; then\n        eff_prev=\"${COMP_WORDS[j-2]}\"\n    fi\n    eff_prev=\"${eff_prev%=}\"\n",
    );
    out.push_str("    case \"$cmd:$eff_prev\" in\n");
    for leaf in &leaves {
        for flag in &leaf.flags {
            if !flag.takes_value {
                continue;
            }
            let body = match &flag.completion {
                Some(kind) => format!("_ws_complete_dynamic {kind} \"$lcur\"; return"),
                None if flag.is_path => "_ws_reply_file \"$cur\"; return".to_string(),
                None => "return".to_string(),
            };
            let mut patterns: Vec<String> = Vec::new();
            if let Some(long) = &flag.long {
                patterns.push(format!("\"{}:--{long}\"", leaf.path));
            }
            if let Some(s) = flag.short {
                patterns.push(format!("\"{}:-{s}\"", leaf.path));
            }
            out.push_str(&format!("        {} ) {body} ;;\n", patterns.join("|")));
        }
    }
    out.push_str("    esac\n");
    // Flag-name candidates.
    out.push_str("    if [[ $cur == -* ]]; then\n        case \"$cmd\" in\n");
    out.push_str(
        "            \"\") _ws_reply_words \"-h\" \"--help\" \"-V\" \"--version\" \"--json\" ;;\n",
    );
    for prefix in completion_prefixes(&leaves).iter().skip(1) {
        out.push_str(&format!(
            "            \"{prefix}\") _ws_reply_words \"-h\" \"--help\" \"--json\" ;;\n"
        ));
    }
    for leaf in &leaves {
        let mut words = vec!["\"-h\"".to_string(), "\"--help\"".to_string()];
        for flag in &leaf.flags {
            // No trailing '=' on takes-value flags: bare `--kind`
            // completes to `--kind `, and the value completes via
            // the previous-word case (an inserted '=' would gain a
            // stray space and confuse '=' wordbreak handling).
            if let Some(long) = &flag.long {
                words.push(format!("\"--{long}\""));
            }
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
    let mut root_words: Vec<String> = leaf_child_segments(&leaves, &[])
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect();
    root_words.push("\"help\"".to_string());
    out.push_str(&format!(
        "        \"\") if [[ $pos == 0 ]]; then _ws_reply_words {}; fi ;;\n",
        root_words.join(" ")
    ));
    for prefix in completion_prefixes(&leaves).iter().skip(1) {
        let segments = leaf_child_segments(&leaves, &prefix.split(' ').collect::<Vec<_>>());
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
            let body = match &pos.completion {
                Some(kind) => format!("_ws_complete_dynamic {kind} \"$lcur\""),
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
pub fn zsh_completions(tree: &TreeSpec) -> String {
    validate_host_table(tree);
    let leaves = completion_leaves(tree);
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
    out.push_str(&scan_transition_cases(&leaves));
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
                if let (Some(kind), Some(long)) = (&flag.completion, &flag.long) {
                    out.push_str(&format!(
                        "        \"{}:--{long}=\"*) _ws_dynamic_eq --{long} {kind}; return ;;\n",
                        leaf.path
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
            let body = match &flag.completion {
                Some(kind) => format!("_ws_dynamic {kind}"),
                None if flag.is_path => "_path_files".to_string(),
                None => "return 1".to_string(),
            };
            let mut patterns: Vec<String> = Vec::new();
            if let Some(long) = &flag.long {
                patterns.push(format!("\"{}:--{long}\"", leaf.path));
            }
            if let Some(s) = flag.short {
                patterns.push(format!("\"{}:-{s}\"", leaf.path));
            }
            out.push_str(&format!("        {} ) {body} ;;\n", patterns.join("|")));
        }
    }
    out.push_str("    esac\n");
    // Flag-name candidates via _values (zsh filters by prefix itself).
    out.push_str("    if [[ $curword == -* ]]; then\n        case \"$cmd\" in\n");
    out.push_str("            \"\") _values 'flag' '-h' '--help[Show help]' '-V' '--version[Print version]' '--json[Emit one JSON value on stdout]' ;;\n");
    for prefix in completion_prefixes(&leaves).iter().skip(1) {
        out.push_str(&format!(
            "            \"{prefix}\") _values 'flag' '-h' '--help[Show help]' '--json[Emit one JSON value on stdout]' ;;\n"
        ));
    }
    for leaf in &leaves {
        let mut words = vec!["'-h'".to_string(), "'--help[Show help]'".to_string()];
        for flag in &leaf.flags {
            let desc = flag.description.replace('\'', "");
            if let Some(long) = &flag.long {
                let entry = if flag.takes_value {
                    format!("--{long}=[{desc}]")
                } else {
                    format!("--{long}[{desc}]")
                };
                words.push(zsh_single_quote(&entry));
            }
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
    let mut root_words: Vec<String> = leaf_child_segments(&leaves, &[])
        .iter()
        .map(|s| zsh_single_quote(s))
        .collect();
    root_words.push(zsh_single_quote("help"));
    out.push_str(&format!(
        "        \"\") (( pos == 0 )) && _values 'command' {} ;;\n",
        root_words.join(" ")
    ));
    for prefix in completion_prefixes(&leaves).iter().skip(1) {
        let segments = leaf_child_segments(&leaves, &prefix.split(' ').collect::<Vec<_>>());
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
            let body = match &pos.completion {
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
pub fn fish_completions(tree: &TreeSpec) -> String {
    validate_host_table(tree);
    let leaves = completion_leaves(tree);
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
    let mut root_words: Vec<String> = leaf_child_segments(&leaves, &[])
        .iter()
        .map(|s| s.to_string())
        .collect();
    root_words.push("help".to_string());
    out.push_str(&format!(
        "complete -c ws -n '__fish_use_subcommand' -a {} -f\n",
        fish_single_quote(&root_words.join(" "))
    ));
    for prefix in completion_prefixes(&leaves).iter().skip(1) {
        let segments = leaf_child_segments(&leaves, &prefix.split(' ').collect::<Vec<_>>());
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
            if let Some(kind) = &first.completion {
                // Only at the first positional slot: `_ws_first_positional`
                // verifies the exact leading path, then counts complete
                // non-flag tokens after it (skipping takes-value flag
                // values) and requires zero.
                let spellings: Vec<String> = leaf
                    .flags
                    .iter()
                    .filter(|f| f.takes_value)
                    .flat_map(|f| {
                        let mut v: Vec<String> = Vec::new();
                        if let Some(long) = &f.long {
                            v.push(format!("--{long}"));
                        }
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
            if flag.long.as_deref() == Some("json") {
                continue;
            }
            let mut line = format!("complete -c ws -n {cond}");
            if let Some(long) = &flag.long {
                line.push_str(&format!(" -l {long}"));
            }
            if let Some(s) = flag.short {
                line.push_str(&format!(" -s {s}"));
            }
            if !flag.description.is_empty() {
                line.push_str(&format!(" -d {}", fish_single_quote(&flag.description)));
            }
            if flag.takes_value {
                line.push_str(" -r");
                match &flag.completion {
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

    fn test_tree() -> TreeSpec {
        crate::tree_spec()
    }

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
        let tree = test_tree();
        assert_region_fresh(
            "nu/ws/mod.nu",
            "# GENERATED-BEGIN",
            "# GENERATED-END",
            &mod_nu_region(&tree),
        );
    }

    /// The current tree is flat (no group prefixes), so the region
    /// carries handler leaves only: no group stub commands.
    #[test]
    fn generated_region_has_no_group_stubs() {
        let tree = test_tree();
        let region = mod_nu_region(&tree);
        assert!(
            region.contains("export def add-worktree"),
            "region missing add-worktree leaf"
        );
        assert!(
            !region.contains("export def worktree []"),
            "unexpected group stub"
        );
        assert!(
            !region.contains("usage: ws worktree"),
            "unexpected group usage stub"
        );
    }

    fn assert_file_fresh(path: &str, generated: &str) {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let text = std::fs::read_to_string(format!("{root}/{path}"))
            .unwrap_or_else(|e| panic!("read {path}: {e}"));
        assert_eq!(text, generated, "{path} generated file is stale");
    }

    #[test]
    fn generated_completion_scripts_match() {
        let tree = test_tree();
        assert_file_fresh("completions/ws.bash", &bash_completions(&tree));
        assert_file_fresh("completions/_ws", &zsh_completions(&tree));
        assert_file_fresh("completions/ws.fish", &fish_completions(&tree));
    }

    #[test]
    fn completions_cover_dynamic_kinds() {
        let tree = test_tree();
        // Bash/zsh route kinds through a helper variable; fish
        // inlines the call. Assert each script's own spelling.
        let bash = bash_completions(&tree);
        let zsh = zsh_completions(&tree);
        let fish = fish_completions(&tree);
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
        // The hidden `complete` leaf is a data source, never a
        // candidate command in any script.
        assert!(!bash_completions(&tree).contains("\"complete\""));
        assert!(!zsh_completions(&tree).contains("'complete'"));
        assert!(
            fish_completions(&tree)
                .contains("-a 'list info path create add-worktree rm mv status doctor help'"),
            "fish root candidates exclude hidden complete"
        );
        // Advisor regression cases: bash Readline inserts after `=`, so the
        // eq-form branch must emit bare values (prefixed candidates doubled
        // into `--kind=--kind=repo`), and fish conditions must pin the
        // exact command path instead of matching tokens anywhere (which
        // offered top-level `rm` flags at `ws child rm --`).
        let bash = bash_completions(&tree);
        let fish = fish_completions(&tree);
        assert!(
            bash.contains("_ws_complete_dynamic kinds \"${lcur#*=}\""),
            "bash eq-form must complete bare values:\n{bash}"
        );
        // ':' is a wordbreak: qualified targets arrive as fragments, so
        // the script must rebuild the logical word for prefix filtering
        // and strip the typed `group:` prefix from candidates (Readline
        // replaces only the post-':' fragment — unstripped candidates
        // doubled into work:work:proj, and fragment-only matching
        // returned nothing at all).
        assert!(
            bash.contains("${COMP_WORDS[j-1]} == \":\""),
            "bash must reassemble ':'-split fragments:\n{bash}"
        );
        assert!(
            bash.contains("strip_prefix=")
                && bash.contains("${lcur%:*}")
                && bash.contains("${line:${#strip_prefix}}"),
            "bash must strip typed group: prefix from candidates:\n{bash}"
        );
        assert!(
            bash.contains("_ws_complete_dynamic targets \"$lcur\""),
            "bash positional completion must filter on the logical word:\n{bash}"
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
    }

    #[test]
    fn completions_offer_global_json() {
        let tree = test_tree();
        // `--json` is a global root flag on the CLI, so completions
        // offer it at the root and on every leaf — `path` included
        // (accepted and ignored there).
        let bash = bash_completions(&tree);
        assert!(
            bash.contains("_ws_reply_words \"-h\" \"--help\" \"-V\" \"--version\" \"--json\""),
            "bash root offers --json"
        );
        let aw_at = bash
            .find("\"add-worktree\") _ws_reply_words")
            .expect("add-worktree flag candidates");
        let aw_line = &bash[aw_at..bash[aw_at..].find(";;").unwrap() + aw_at];
        assert!(
            aw_line.contains("--json"),
            "bash add-worktree leaf offers --json"
        );
        let path_at = bash
            .find("\"path\") _ws_reply_words")
            .expect("path flag candidates");
        let path_line = &bash[path_at..bash[path_at..].find(";;").unwrap() + path_at];
        assert!(path_line.contains("--json"), "bash path leaf offers --json");

        let zsh = zsh_completions(&tree);
        assert!(
            zsh.contains("'--json[Emit one JSON value on stdout]'"),
            "zsh offers --json"
        );
        let aw_at = zsh
            .find("\"add-worktree\") _values 'flag'")
            .expect("zsh add-worktree flag candidates");
        let aw_line = &zsh[aw_at..zsh[aw_at..].find(";;").unwrap() + aw_at];
        assert!(
            aw_line.contains("--json"),
            "zsh add-worktree leaf offers --json"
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
        let fish = fish_completions(&tree);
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
