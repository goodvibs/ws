//! Handler adapters: transport arguments in, core requests across,
//! erased dispatch outcomes out.
//!
//! Each function converts one transport args struct into the core
//! operation's typed request and lifts the concrete result into
//! [`Outcome`]. Conversion is explicit and field-by-field; adapter
//! behaviors that are not domain inputs (the `path --pick` terminal
//! UI) never reach this layer.

use crate::args::{
    ChildAddArgs, ChildRmArgs, CompleteArgs, CreateArgs, DoctorArgs, InfoArgs, ListArgs, PathArgs,
    RmArgs, StatusArgs, WorktreeAddArgs, WorktreeRmArgs,
};
use crate::command_spec::{
    resolve_command_path, suggest_command, suggest_from, tree_child_segment, tree_children,
    CommandNode, DispatchTarget, RexAction,
};
use crate::parse::{parse_args, Parsed};
use crate::Outcome;
use std::path::PathBuf;
use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::requests::{
    ChildAddRequest, ChildRmRequest, CompleteRequest, CreateRequest, ListRequest, RmRequest,
    TargetRequest, WorktreeAddRequest, WorktreeDest, WorktreeRmRequest,
};

pub fn list_workspaces(ctx: &Context, args: &ListArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspaces(ws_core::ops::list_workspaces(
        ctx,
        &ListRequest {
            group: args.group.clone(),
            kind: args.kind.map(|k| k.0),
        },
    )?))
}

pub fn info(ctx: &Context, args: &InfoArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(ws_core::ops::info(
        ctx,
        &TargetRequest {
            target: args.target.clone(),
        },
    )?))
}

pub fn resolve_path(ctx: &Context, args: &PathArgs) -> WsResult<Outcome> {
    let request = TargetRequest {
        target: args.target.clone(),
    };
    // The transport `lenient` flag selects a differently-named core
    // operation (absent-workspace identity resolution); it is not a
    // mode of strict resolution and never enters the domain request.
    let text = if args.lenient {
        ws_core::ops::resolve_absent_workspace_identity(ctx, &request)?
    } else {
        ws_core::ops::resolve_path(ctx, &request)?
    };
    Ok(Outcome::Text(text))
}

pub fn create_workspace(ctx: &Context, args: &CreateArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(ws_core::ops::create_workspace(
        ctx,
        &CreateRequest {
            name_or_path: args.name_or_path.clone(),
            group: args.group.clone(),
            git: args.git,
        },
    )?))
}

pub fn child_add(ctx: &Context, args: &ChildAddArgs) -> WsResult<Outcome> {
    Ok(Outcome::Child(ws_core::ops::child_add(
        ctx,
        &ChildAddRequest {
            target: args.target.clone(),
            parent: args.parent.clone(),
            owned: args.owned,
        },
    )?))
}

pub fn child_remove(ctx: &Context, args: &ChildRmArgs) -> WsResult<Outcome> {
    Ok(Outcome::ChildRm(ws_core::removal::child_remove(
        ctx,
        &ChildRmRequest {
            target: args.target.clone(),
            parent: args.parent.clone(),
            delete: args.delete,
            force: args.force,
            dry_run: args.dry_run,
        },
    )?))
}

pub fn worktree_add(ctx: &Context, args: &WorktreeAddArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(ws_core::worktree::worktree_add(
        ctx,
        &WorktreeAddRequest {
            branch: args.branch.clone(),
            repo: args.repo.clone(),
            base: args.base.clone(),
            dest: match (&args.dest, &args.parent) {
                (Some(d), _) => WorktreeDest::Path(d.clone()),
                (_, Some(p)) => WorktreeDest::Parent(p.clone()),
                _ => WorktreeDest::Default,
            },
        },
    )?))
}

pub fn worktree_remove(ctx: &Context, args: &WorktreeRmArgs) -> WsResult<Outcome> {
    Ok(Outcome::Removal(ws_core::removal::worktree_remove(
        ctx,
        &WorktreeRmRequest {
            target: args.target.clone(),
            force: args.force,
            dry_run: args.dry_run,
        },
    )?))
}

pub fn remove_workspace(ctx: &Context, args: &RmArgs) -> WsResult<Outcome> {
    Ok(Outcome::Removal(ws_core::removal::remove_workspace(
        ctx,
        &RmRequest {
            target: args.target.clone(),
            recursive: args.recursive,
            force: args.force,
            dry_run: args.dry_run,
        },
    )?))
}

pub fn workspace_status(ctx: &Context, args: &StatusArgs) -> WsResult<Outcome> {
    Ok(Outcome::Statuses(ws_core::ops::workspace_status(
        ctx,
        &TargetRequest {
            target: args.target.clone(),
        },
    )?))
}

pub fn doctor(ctx: &Context, _args: &DoctorArgs) -> WsResult<Outcome> {
    Ok(Outcome::Checks(ws_core::ops::doctor(ctx)?))
}

pub fn complete(ctx: &Context, args: &CompleteArgs) -> WsResult<Outcome> {
    Ok(Outcome::Completions(ws_core::ops::complete(
        ctx,
        &CompleteRequest { kind: args.kind.0 },
    )?))
}

// ---------------------------------------------------------------------------
// CLI execution boundary
//
// Shared inventory commands dispatch through their descriptor
// handlers with a plain `&Context` (`HandleArgs<Context>` is
// unchanged, and Nushell never sees this boundary). The rex leaves
// additionally need the calling binary's own executable location —
// only the CLI front door knows it — so CLI execution takes a
// `CliContext` and returns a `CliOutcome`: shared targets receive
// `core`, rex targets receive the install paths derived from `exe`.
// Installer execution is gated on the `rex-install` feature; the
// dispatch metadata above is unconditional.

/// Inputs only a CLI front door can supply: the domain `Context`
/// plus the absolute path of the calling `ws` binary (`None` when
/// it cannot be located, exactly like a failed `current_exe`).
pub struct CliContext<'a> {
    pub core: &'a Context,
    pub exe: Option<PathBuf>,
}

/// The result of CLI execution: the shared erased [`Outcome`] for
/// inventory commands, or the installer's own typed outcome for
/// `rex`. Kept separate from `Outcome` so the Nushell surface —
/// which has no rex commands — never matches a variant it cannot
/// produce.
#[derive(Debug)]
pub enum CliOutcome {
    Standard(Outcome),
    #[cfg(feature = "rex-install")]
    Rex(ws_rex::install::InstallOutcome),
}

/// Parse `rest` for `node`. Shared leaves parse their
/// node-filtered spec; rex leaves parse the FULL `RexArgs` spec
/// (the Rex handler applies per-action applicability validation
/// afterwards — parsing the filtered leaf spec would change the
/// `unexpected --force` diagnostic into `unknown option`).
pub fn parse_for_node(node: &CommandNode, rest: &[String]) -> WsResult<Parsed> {
    match node.dispatch {
        Some(DispatchTarget::Rex(_)) => parse_args(rest, &crate::args::RexArgs::SPEC.parse_spec()),
        _ => parse_args(rest, &node.parse_spec()),
    }
}

/// Execute one already-parsed CLI invocation against its typed
/// dispatch target.
pub fn execute_cli(cli: &CliContext, node: &CommandNode, p: &Parsed) -> WsResult<CliOutcome> {
    match node.dispatch {
        Some(DispatchTarget::Shared(handler)) => Ok(CliOutcome::Standard(handler(cli.core, p)?)),
        Some(DispatchTarget::Rex(action)) => execute_rex(cli, action, p),
        None => Err(WsError::usage(format!(
            "unknown command: {}",
            node.display_name()
        ))),
    }
}

/// `--force` is meaningful only for setup. The Rex dispatch parses the
/// full RexArgs spec for every leaf, then applies this structured
/// validation — no error-message string matching.
#[cfg(feature = "rex-install")]
fn validate_force(action: RexAction, force: bool) -> WsResult<()> {
    if force && action != RexAction::Setup {
        return Err(WsError::usage("unexpected --force"));
    }
    Ok(())
}

#[cfg(feature = "rex-install")]
fn execute_rex(cli: &CliContext, action: RexAction, p: &Parsed) -> WsResult<CliOutcome> {
    validate_force(action, p.has("force"))?;
    p.exactly(0, "arguments")?;
    let paths = ws_rex::install::InstallPaths {
        ws_bin: cli.exe.as_ref().map(|e| ws_rex::install::absolute(e)),
    };
    let config = p.get("config").map(|s| s.to_string());
    let request = match action {
        RexAction::Setup => ws_rex::install::RexInstallRequest::Setup {
            config,
            force: p.has("force"),
        },
        RexAction::Status => ws_rex::install::RexInstallRequest::Status { config },
        RexAction::Unlink => ws_rex::install::RexInstallRequest::Unlink { config },
    };
    Ok(CliOutcome::Rex(ws_rex::install::execute(
        cli.core, &paths, request,
    )?))
}

#[cfg(not(feature = "rex-install"))]
fn execute_rex(_cli: &CliContext, _action: RexAction, _p: &Parsed) -> WsResult<CliOutcome> {
    Err(WsError::usage(
        "rex install support is not compiled into this binary (rex-install feature)",
    ))
}

/// The single JSON projection for a successful `ws rex` outcome:
/// one `"status":"ok"` envelope per variant.
#[cfg(feature = "rex-install")]
pub fn rex_json_value(outcome: &ws_rex::install::InstallOutcome) -> serde_json::Value {
    use ws_rex::install::InstallOutcome;
    match outcome {
        InstallOutcome::Setup {
            already_linked,
            updated,
            link,
            module,
            entry_file,
        } => serde_json::json!({
            "status": "ok",
            "already_linked": already_linked,
            "updated": updated,
            "link": link.to_string_lossy(),
            "module": module.to_string_lossy(),
            "entry_file": entry_file.to_string_lossy(),
        }),
        InstallOutcome::Status {
            link,
            module,
            entry_file,
            ws_bin,
            ws_ok,
        } => {
            serde_json::json!({
                "status": "ok",
                "link": link.to_string_lossy(),
                "module": module.to_string_lossy(),
                "entry_file": entry_file.to_string_lossy(),
                "ws_bin": ws_bin,
                "ws_ok": ws_ok,
            })
        }
        InstallOutcome::Unlink {
            removed,
            link,
            entry_file,
        } => serde_json::json!({
            "status": "ok",
            "link": link.to_string_lossy(),
            "removed": removed,
            "entry_file": entry_file.to_string_lossy(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Invocation resolution (CLI front doors)
//
// One resolver walks the command tree once and classifies argv
// into a closed `Invocation`: full usage, version, a help topic,
// or a parsed command. Front doors keep only terminal rendering,
// the `path --pick` interaction, and exit-code selection on top
// of it. Routing diagnostics (unknown command/group/help topic,
// suggestions, the rex subcommand wording) are transport-owned
// here, so every front door phrases them identically.
//
// Failure JSON-ness is argv-wide by design and pinned by the CLI
// tests: a `--json` token anywhere in argv makes the diagnostic
// JSON, including when parsing fails before `--json` is reached.
// `CliError::from_error` centralizes that scan; successful output
// rendering still keys off the parsed flags.

/// A routing/parsing failure from [`resolve_invocation`]: the
/// diagnostic plus an optional human hint (never part of the JSON
/// payload).
#[derive(Debug)]
pub struct InvocationError {
    pub error: WsError,
    pub hint: Option<String>,
}

/// The closed classification of one argv.
pub enum Invocation {
    /// No args, `-h`/`--help`, or bare `ws help`: full usage text.
    Usage,
    /// `-V`/`--version`: the front door prints its own version.
    Version,
    /// Help for a matched topic path.
    HelpTopic(Vec<String>),
    /// A resolved leaf with its arguments parsed.
    Command {
        node: &'static CommandNode,
        parsed: Parsed,
    },
}

/// Compact manual `Debug` (nodes carry fn pointers/specs): enough
/// for `unwrap` diagnostics in tests and logs-by-eye.
impl std::fmt::Debug for Invocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Invocation::Usage => write!(f, "Usage"),
            Invocation::Version => write!(f, "Version"),
            Invocation::HelpTopic(path) => f.debug_tuple("HelpTopic").field(path).finish(),
            Invocation::Command { node, .. } => {
                write!(f, "Command({})", node.display_name())
            }
        }
    }
}

/// The CLI failure channel: the diagnostic, whether `--json` was
/// requested anywhere in argv (JSON diagnostic on stderr), and an
/// optional human hint rendered by the front door's formatter.
#[derive(Debug)]
pub struct CliError {
    pub error: WsError,
    pub json: bool,
    pub hint: Option<String>,
}

impl CliError {
    /// Wrap a domain/transport error with the argv-wide `--json`
    /// scan (see the module note above).
    pub fn from_error(argv: &[String], error: WsError) -> Self {
        CliError {
            error,
            json: argv.iter().any(|a| a == "--json"),
            hint: None,
        }
    }

    pub fn from_invocation(argv: &[String], err: InvocationError) -> Self {
        CliError {
            error: err.error,
            json: argv.iter().any(|a| a == "--json"),
            hint: err.hint,
        }
    }
}

fn usage_err(error: WsError, hint: Option<String>) -> InvocationError {
    InvocationError { error, hint }
}

fn suggest_hint(topic: &str) -> String {
    match suggest_command(topic) {
        Some(s) => format!("did you mean '{s}'? Run 'ws help' for usage."),
        None => "Run 'ws help' for usage.".to_string(),
    }
}

/// Resolve `argv` (already stripped of argv[0]) into an
/// invocation, walking the command tree exactly once.
pub fn resolve_invocation(argv: &[String]) -> Result<Invocation, InvocationError> {
    if argv.is_empty() || matches!(argv[0].as_str(), "-h" | "--help") {
        return Ok(Invocation::Usage);
    }
    if matches!(argv[0].as_str(), "-V" | "--version") {
        return Ok(Invocation::Version);
    }
    if argv[0] == "help" {
        return resolve_help_topic(&argv[1..]);
    }
    let res = resolve_command_path(argv);
    // Per-command help: a `--help`/`-h` token after a matched path
    // prints generated help, exit 0, before dispatch or argument
    // parsing. An unmatched segment before `--help` is an unknown
    // command, exactly as without `--help`; `--help` itself as the
    // unmatched segment (group help, e.g. `ws child --help`) still
    // resolves to the matched group.
    let help_after_match =
        res.unknown.is_none() || matches!(res.unknown.as_deref(), Some("--help" | "-h"));
    if help_after_match && res.rest.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(Invocation::HelpTopic(
            res.path.iter().map(|s| s.to_string()).collect(),
        ));
    }
    let Some(node) = res.node else {
        return Err(resolve_unknown(&res));
    };
    if node.dispatch.is_none() {
        // Defensive only: every visible leaf carries a target.
        let name = node.display_name();
        return Err(usage_err(
            WsError::usage(format!("unknown command: {name}")),
            Some(suggest_hint(&name)),
        ));
    }
    let parsed = parse_for_node(node, res.rest).map_err(|e| usage_err(e, None))?;
    Ok(Invocation::Command { node, parsed })
}

/// `ws help [topic...]`: walk matched tree segments; any unmatched
/// segment is an unknown help topic error.
fn resolve_help_topic(args: &[String]) -> Result<Invocation, InvocationError> {
    if args.is_empty() {
        return Ok(Invocation::Usage);
    }
    let mut path: Vec<&'static str> = Vec::new();
    for token in args {
        match tree_child_segment(&path, token) {
            Some(segment) => path.push(segment),
            None => {
                let siblings: Vec<&str> = tree_children(&path)
                    .iter()
                    .map(|c| c.path[path.len()])
                    .collect();
                let hint = suggest_from(token, &siblings)
                    .map(|s| format!("did you mean '{s}'? Run 'ws help' for usage."))
                    .unwrap_or_else(|| "Run 'ws help' for usage.".to_string());
                return Err(usage_err(
                    WsError::usage(format!("unknown help topic: {token}")),
                    Some(hint),
                ));
            }
        }
    }
    Ok(Invocation::HelpTopic(
        path.iter().map(|s| s.to_string()).collect(),
    ))
}

/// Group/unknown diagnostics from a tree resolution with no leaf:
/// one shared shape for every group.
fn resolve_unknown(res: &crate::command_spec::Resolution<'_>) -> InvocationError {
    let group = res.path.join(" ");
    let segments: Vec<&str> = tree_children(&res.path)
        .iter()
        .map(|c| c.path[res.path.len()])
        .collect();
    if let Some(unknown) = &res.unknown {
        if res.path.is_empty() {
            return usage_err(
                WsError::usage(format!("unknown command: {unknown}")),
                Some(suggest_hint(unknown)),
            );
        }
        let suggestion = suggest_from(unknown, &segments)
            .map(|s| format!(" (did you mean '{s}'?)"))
            .unwrap_or_default();
        return usage_err(
            WsError::usage(format!("unknown {group} command: {unknown}{suggestion}")),
            None,
        );
    }
    usage_err(
        WsError::usage(format!("usage: ws {} {} ...", group, segments.join("|"))),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn resolves_usage_version_and_help_topics() {
        assert!(matches!(
            resolve_invocation(&[]).unwrap(),
            Invocation::Usage
        ));
        assert!(matches!(
            resolve_invocation(&argv(&["--help"])).unwrap(),
            Invocation::Usage
        ));
        assert!(matches!(
            resolve_invocation(&argv(&["help"])).unwrap(),
            Invocation::Usage
        ));
        assert!(matches!(
            resolve_invocation(&argv(&["-V"])).unwrap(),
            Invocation::Version
        ));
        // Per-command and per-group help ride the single walk.
        match resolve_invocation(&argv(&["child", "add", "--help"])).unwrap() {
            Invocation::HelpTopic(path) => assert_eq!(path, vec!["child", "add"]),
            _ => panic!("expected help topic"),
        }
        match resolve_invocation(&argv(&["help", "worktree"])).unwrap() {
            Invocation::HelpTopic(path) => assert_eq!(path, vec!["worktree"]),
            _ => panic!("expected help topic"),
        }
        // Group help via `--help` on the group itself still resolves.
        match resolve_invocation(&argv(&["child", "--help"])).unwrap() {
            Invocation::HelpTopic(path) => assert_eq!(path, vec!["child"]),
            _ => panic!("expected help topic"),
        }
        // An unmatched help tail is an unknown help topic.
        let err = resolve_invocation(&argv(&["help", "child", "bogus"])).unwrap_err();
        assert_eq!(err.error.message, "unknown help topic: bogus");
        // --help does not rescue an unmatched command segment.
        let err = resolve_invocation(&argv(&["bogus", "--help"])).unwrap_err();
        assert_eq!(err.error.message, "unknown command: bogus");
        let err = resolve_invocation(&argv(&["child", "bogus", "--help"])).unwrap_err();
        assert_eq!(err.error.message, "unknown child command: bogus");
    }

    #[test]
    fn resolves_unknown_diagnostics() {
        // Unknown help topic carries the suggestion hint.
        let err = resolve_invocation(&argv(&["help", "lst"])).unwrap_err();
        assert_eq!(err.error.message, "unknown help topic: lst");
        assert_eq!(
            err.hint.as_deref(),
            Some("did you mean 'list'? Run 'ws help' for usage.")
        );
        // Unknown rex subcommand uses the shared group diagnostic.
        let err = resolve_invocation(&argv(&["rex", "bogus"])).unwrap_err();
        assert!(
            err.error.message.contains("unknown rex command: bogus"),
            "{}",
            err.error.message
        );
        // Bare group lists its children as usage alternatives.
        let err = resolve_invocation(&argv(&["child"])).unwrap_err();
        assert_eq!(err.error.message, "usage: ws child add|rm ...");
        // A resolved leaf parses into a command invocation.
        match resolve_invocation(&argv(&["list", "--group", "work"])).unwrap() {
            Invocation::Command { node, parsed } => {
                assert_eq!(node.display_name(), "list");
                assert_eq!(parsed.get("group"), Some("work"));
            }
            _ => panic!("expected command invocation"),
        }
    }
}
