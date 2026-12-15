//! Typed per-command argument structs — the single definition of every
//! command's arguments.
//!
//! Each struct derives `WsArgs`, generating its `COMMANDS` inventory row,
//! Nushell signature metadata, and both front-door parsers from this one
//! field list. Handlers take `&XArgs` (see `handler =` in `#[ws_command]`)
//! so neither front door extracts arguments by string any more.
//!
//! Field declaration order is the spec order (usage rendering follows it).

use crate::types::Kind;
use ws_derive::WsArgs;

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "list",
    nu = "ws-core-list",
    description = "List discovered workspaces",
    nu_return = "list<record>"
, handler = crate::ops::list_workspaces)]
pub struct ListArgs {
    #[arg(
        long,
        short = 'g',
        help = "Filter by configured group name",
        completion = "groups"
    )]
    pub group: Option<String>,
    #[arg(
        long,
        short = 'k',
        help = "Filter by kind (default, repo, worktree)",
        completion = "kinds"
    )]
    pub kind: Option<Kind>,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "info",
    nu = "ws-core-info",
    description = "Inspect a workspace and its children"
, handler = crate::ops::info)]
pub struct InfoArgs {
    #[arg(
        positional,
        help = "Workspace target (defaults to PWD)",
        completion = "targets"
    )]
    pub target: Option<String>,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(cli = "path", nu = "ws-core-path", description = "Resolve a workspace target to its canonical path", output = Text, handler = crate::ops::resolve_path, shell_owned)]
pub struct PathArgs {
    #[arg(
        positional,
        help = "Workspace target (defaults to PWD)",
        completion = "targets"
    )]
    pub target: Option<String>,
    #[arg(long, short = 'p', help = "Interactively pick a workspace", nu = false)]
    pub pick: bool,
    #[arg(
        long,
        help = "Resolve allowing a missing tail under a canonical prefix (for close-after-delete)",
        nu = false
    )]
    pub lenient: bool,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "create",
    nu = "ws-core-create",
    description = "Create a new workspace directory"
, handler = crate::ops::create_workspace)]
pub struct CreateArgs {
    #[arg(positional, help = "Directory name (with --group) or path")]
    pub name_or_path: String,
    #[arg(
        long,
        short = 'g',
        help = "Create inside a configured group",
        completion = "groups"
    )]
    pub group: Option<String>,
    #[arg(long, help = "Initialize a git repository")]
    pub git: bool,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "child add",
    nu = "ws-core-child-add",
    description = "Attach an existing directory as a child"
, handler = crate::ops::child_add)]
pub struct ChildAddArgs {
    #[arg(positional, help = "Child workspace target", completion = "targets")]
    pub target: String,
    #[arg(
        long,
        short = 'p',
        help = "Parent workspace (defaults to PWD)",
        completion = "targets"
    )]
    pub parent: Option<String>,
    #[arg(long, help = "Mark child as owned by parent workspace")]
    pub owned: bool,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "child rm",
    nu = "ws-core-child-rm",
    description = "Detach (and optionally delete) a child workspace",
    handler = crate::removal::child_remove
)]
pub struct ChildRmArgs {
    #[arg(
        positional,
        value_name = "CHILD",
        help = "Child path, relative path, or name",
        completion = "targets"
    )]
    pub target: String,
    #[arg(
        long,
        short = 'p',
        help = "Parent workspace (defaults to PWD)",
        completion = "targets"
    )]
    pub parent: Option<String>,
    #[arg(long, help = "Also remove the child directory on disk (owned only)")]
    pub delete: bool,
    #[arg(
        long,
        short = 'f',
        help = "Force removal of a dirty worktree or git repository"
    )]
    pub force: bool,
    #[arg(long, help = "Preview the removal without mutating anything")]
    pub dry_run: bool,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "worktree add",
    nu = "ws-core-worktree-add",
    description = "Create a linked git worktree"
, handler = crate::worktree::worktree_add)]
pub struct WorktreeAddArgs {
    #[arg(positional, help = "Branch name to check out or create")]
    pub branch: String,
    #[arg(
        long,
        short = 'r',
        help = "Source repository (defaults to PWD)",
        completion = "targets"
    )]
    pub repo: Option<String>,
    #[arg(
        long,
        short = 'b',
        value_name = "REF",
        help = "Base ref for new branches"
    )]
    pub base: Option<String>,
    #[arg(
        long,
        short = 'd',
        value_name = "PATH",
        help = "Explicit destination directory",
        shape = "path",
        group = "dest"
    )]
    pub dest: Option<String>,
    #[arg(
        long,
        short = 'p',
        help = "Parent workspace to place worktree inside and register owned",
        completion = "targets",
        group = "dest"
    )]
    pub parent: Option<String>,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "worktree rm",
    nu = "ws-core-worktree-rm",
    description = "Remove a linked git worktree (branch kept)"
, handler = crate::removal::worktree_remove)]
pub struct WorktreeRmArgs {
    #[arg(
        positional,
        help = "Worktree target (defaults to PWD)",
        completion = "targets"
    )]
    pub target: Option<String>,
    #[arg(long, short = 'f', help = "Remove even with uncommitted changes")]
    pub force: bool,
    #[arg(long, help = "Preview the removal without mutating anything")]
    pub dry_run: bool,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "rm",
    nu = "ws-core-rm",
    description = "Remove a workspace with child and repository guardrails",
    note = "      Removing a workspace consumes its ordinary contents, including\n      unregistered directories inside it; registered children are checked."
, handler = crate::removal::remove_workspace)]
pub struct RmArgs {
    #[arg(
        positional,
        help = "Workspace target (required; name it explicitly)",
        completion = "targets",
        missing = "rm requires a target; name it explicitly"
    )]
    pub target: String,
    #[arg(long, short = 'r', help = "Remove owned children before the workspace")]
    pub recursive: bool,
    #[arg(
        long,
        short = 'f',
        help = "Force removal of dirty worktrees or git repositories"
    )]
    pub force: bool,
    #[arg(long, help = "Preview the removal without mutating anything")]
    pub dry_run: bool,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "status",
    nu = "ws-core-status",
    description = "Show structured git status for a workspace and children",
    nu_return = "list<record>"
, handler = crate::ops::workspace_status)]
pub struct StatusArgs {
    #[arg(
        positional,
        help = "Workspace target (defaults to PWD)",
        completion = "targets"
    )]
    pub target: Option<String>,
}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "doctor",
    nu = "ws-core-doctor",
    description = "Run health checks on configuration and workspaces",
    nu_return = "list<record>"
, handler = crate::ops::doctor)]
pub struct DoctorArgs {}

#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    nu = "ws-core-complete",
    description = "Completion data for ws wrappers",
    nu_return = "list"
, handler = crate::ops::complete)]
pub struct CompleteArgs {
    #[arg(positional, help = "Completion kind: targets, groups, or kinds")]
    pub kind: String,
}

/// Arguments of `ws rex setup|status|unlink`. The subcommand token is
/// resolved by the command tree in the CLI binary (which also threads
/// install paths); this struct carries only the flags — enough to
/// generate the `rex` inventory row that used to be hand-written. It
/// deliberately stays out of `command_types!`: the dispatch and Nu
/// tables are for handler-driven commands, and rex has neither a Nu
/// surface nor a `Context`-only handler. The per-action flag sets
/// (`--force` is setup-only) live on the tree leaves in
/// `command_spec`, so `arg_usage` is empty: leaf names carry the
/// subcommands.
#[derive(WsArgs, Debug, Clone, PartialEq)]
#[ws_command(
    cli = "rex",
    description = "Manage the optional Rex integration link",
    arg_usage = "",
    note = "      --force is only accepted by 'setup'."
)]
pub struct RexArgs {
    #[arg(long, value_name = "PATH", help = "Rex entry file path", nu = false)]
    pub config: Option<String>,
    #[arg(
        long,
        value_name = "",
        help = "Replace a foreign file or link (setup only)",
        nu = false
    )]
    pub force: bool,
}

/// One row of the generated CLI dispatch table.
pub struct CommandDispatch {
    pub name: &'static str,
    pub run: fn(
        &crate::context::Context,
        &crate::parse::Parsed,
    ) -> crate::error::WsResult<crate::types::Outcome>,
}

macro_rules! collect_dispatch {
    ($($ty:path),+ $(,)?) => {
        &[$(CommandDispatch {
            name: <$ty>::SPEC.name,
            run: <$ty>::dispatch,
        }),*]
    };
}

/// Generated dispatch for every registered command. The Nu-only
/// `complete` row is present by name but filtered out by `cli` at lookup.
pub const DISPATCH: &[CommandDispatch] = crate::command_types!(collect_dispatch);

/// Run one CLI command by name against already-tokenized arguments.
pub fn dispatch(
    name: &str,
    ctx: &crate::context::Context,
    parsed: &crate::parse::Parsed,
) -> Option<crate::error::WsResult<crate::types::Outcome>> {
    DISPATCH
        .iter()
        .find(|d| d.name == name && crate::command_spec::find(name).is_some_and(|c| c.cli))
        .map(|d| (d.run)(ctx, parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command_spec::{COMMANDS, SIGMETAS};
    use crate::parse::{parse_args, CallValue, CallValues, Parsed, WsArgs};
    use std::collections::HashSet;

    fn cli(name: &str, argv: &[&str]) -> Parsed {
        let spec = crate::command_spec::find(name).unwrap().parse_spec();
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        parse_args(&argv, &spec).unwrap()
    }

    fn text(s: &str) -> Option<CallValue> {
        Some(CallValue::Text(s.to_string()))
    }

    fn switch() -> Option<CallValue> {
        Some(CallValue::Bool(true))
    }

    fn values(positionals: &[&str], named: &[(&str, Option<CallValue>)]) -> CallValues {
        CallValues {
            positionals: positionals
                .iter()
                .map(|s| Some(CallValue::Text(s.to_string())))
                .collect(),
            named: named
                .iter()
                .map(|(n, v)| (n.to_string(), v.clone()))
                .collect(),
        }
    }

    /// The same corpus parses to the same typed struct through the CLI
    /// tokenizer and through Nushell call values, for every command.
    #[test]
    fn both_parsers_agree() {
        let a =
            ListArgs::from_parsed(&cli("list", &["--group", "work", "--kind", "repo"])).unwrap();
        let b = ListArgs::from_values(&values(
            &[],
            &[("group", text("work")), ("kind", text("repo"))],
        ))
        .unwrap();
        assert_eq!(a, b);

        let a = InfoArgs::from_parsed(&cli("info", &["work/w1"])).unwrap();
        let b = InfoArgs::from_values(&values(&["work/w1"], &[])).unwrap();
        assert_eq!(a, b);

        let a = PathArgs::from_parsed(&cli("path", &[])).unwrap();
        let b = PathArgs::from_values(&values(&[], &[])).unwrap();
        assert_eq!(a, b);

        let a = CreateArgs::from_parsed(&cli("create", &["new-ws", "--group", "work", "--git"]))
            .unwrap();
        let b = CreateArgs::from_values(&values(
            &["new-ws"],
            &[("group", text("work")), ("git", switch())],
        ))
        .unwrap();
        assert_eq!(a, b);

        let a = ChildAddArgs::from_parsed(&cli("child add", &["kid", "--parent", "p1", "--owned"]))
            .unwrap();
        let b = ChildAddArgs::from_values(&values(
            &["kid"],
            &[("parent", text("p1")), ("owned", switch())],
        ))
        .unwrap();
        assert_eq!(a, b);

        let a =
            ChildRmArgs::from_parsed(&cli("child rm", &["kid", "--force", "--dry-run"])).unwrap();
        let b = ChildRmArgs::from_values(&values(
            &["kid"],
            &[("force", switch()), ("dry-run", switch())],
        ))
        .unwrap();
        assert_eq!(a, b);

        let a = WorktreeAddArgs::from_parsed(&cli(
            "worktree add",
            &[
                "feat", "--repo", "r1", "--base", "main", "--dest", "/tmp/wt",
            ],
        ))
        .unwrap();
        let b = WorktreeAddArgs::from_values(&values(
            &["feat"],
            &[
                ("repo", text("r1")),
                ("base", text("main")),
                ("dest", text("/tmp/wt")),
            ],
        ))
        .unwrap();
        assert_eq!(a, b);

        let a = WorktreeRmArgs::from_parsed(&cli("worktree rm", &["wt1", "-f"])).unwrap();
        let b = WorktreeRmArgs::from_values(&values(&["wt1"], &[("force", switch())])).unwrap();
        assert_eq!(a, b);

        let a = RmArgs::from_parsed(&cli("rm", &["ws1", "--recursive", "--dry-run"])).unwrap();
        let b = RmArgs::from_values(&values(
            &["ws1"],
            &[("recursive", switch()), ("dry-run", switch())],
        ))
        .unwrap();
        assert_eq!(a, b);

        let a = StatusArgs::from_parsed(&cli("status", &[])).unwrap();
        let b = StatusArgs::from_values(&values(&[], &[])).unwrap();
        assert_eq!(a, b);

        let a = DoctorArgs::from_parsed(&cli("doctor", &[])).unwrap();
        let b = DoctorArgs::from_values(&values(&[], &[])).unwrap();
        assert_eq!(a, b);

        let a = CompleteArgs::from_parsed(&cli("complete", &["targets"])).unwrap();
        let b = CompleteArgs::from_values(&values(&["targets"], &[])).unwrap();
        assert_eq!(a, b);
    }

    /// Inventory, CLI dispatch, and Nushell metadata cover the same set
    /// of commands (the table-level check behind the compile-enforced
    /// per-type generation).
    #[test]
    fn registry_surfaces_agree() {
        let cli_names: HashSet<&str> = COMMANDS
            .iter()
            .filter(|c| c.cli && c.name != "rex")
            .map(|c| c.name)
            .collect();
        let dispatched: HashSet<&str> = DISPATCH
            .iter()
            .map(|d| d.name)
            .filter(|n| crate::command_spec::find(n).is_some_and(|c| c.cli && c.name != "rex"))
            .collect();
        assert_eq!(cli_names, dispatched);

        let nu_names: HashSet<&str> = COMMANDS
            .iter()
            .filter(|c| !c.nu_name.is_empty())
            .map(|c| c.nu_name)
            .collect();
        let metas: HashSet<&str> = SIGMETAS.iter().map(|m| m.name).collect();
        assert_eq!(nu_names, metas);
    }
    /// Negative corpus for the Nushell surface: the shared validation
    /// path rejects bad calls with the same diagnostics as the CLI.
    #[test]
    fn from_values_rejects_bad_calls() {
        // Extra positionals.
        let e = InfoArgs::from_values(&values(&["a", "b"], &[])).unwrap_err();
        assert_eq!(e.message, "expected at most one target");
        let e = DoctorArgs::from_values(&values(&["x"], &[])).unwrap_err();
        assert_eq!(
            e.message,
            "expected arguments, got 1 positional argument(s)"
        );
        // Missing required positionals.
        let e = CreateArgs::from_values(&values(&[], &[])).unwrap_err();
        assert_eq!(
            e.message,
            "expected NAME_OR_PATH, got 0 positional argument(s)"
        );
        let e = CompleteArgs::from_values(&values(&[], &[])).unwrap_err();
        assert_eq!(e.message, "expected KIND, got 0 positional argument(s)");
        // The per-command custom missing message applies on this surface too.
        let e = RmArgs::from_values(&values(&[], &[])).unwrap_err();
        assert_eq!(e.message, "rm requires a target; name it explicitly");
        // Present-but-non-text: supplied for arity, missing for text.
        let present = CallValues {
            positionals: vec![Some(CallValue::Present)],
            named: vec![],
        };
        let e = CreateArgs::from_values(&present).unwrap_err();
        assert_eq!(
            e.message,
            "expected NAME_OR_PATH, got 1 positional argument(s)"
        );
        assert_eq!(InfoArgs::from_values(&present).unwrap().target, None);
        // Bool scalars coerce to text in core, not in the adapter.
        let bools = CallValues {
            positionals: vec![Some(CallValue::Bool(true))],
            named: vec![],
        };
        assert_eq!(
            CreateArgs::from_values(&bools).unwrap().name_or_path,
            "true"
        );
        // Present optional flag reads as not given; Bool(false) switch is off.
        let a =
            ListArgs::from_values(&values(&[], &[("group", Some(CallValue::Present))])).unwrap();
        assert_eq!(a.group, None);
        let a = CreateArgs::from_values(&values(&["x"], &[("git", Some(CallValue::Bool(false)))]))
            .unwrap();
        assert!(!a.git);
        // Typed conversion failures surface identically.
        let e = ListArgs::from_values(&values(&[], &[("kind", text("bogus"))])).unwrap_err();
        assert!(e.message.contains("invalid kind 'bogus'"), "{}", e.message);
        // CLI parity: same diagnostics through the tokenizer.
        let e = CreateArgs::from_parsed(&cli("create", &[])).unwrap_err();
        assert_eq!(
            e.message,
            "expected NAME_OR_PATH, got 0 positional argument(s)"
        );
        let e = InfoArgs::from_parsed(&cli("info", &["a", "b"])).unwrap_err();
        assert_eq!(e.message, "expected at most one target");
        let e = RmArgs::from_parsed(&cli("rm", &[])).unwrap_err();
        assert_eq!(e.message, "rm requires a target; name it explicitly");
    }
}
