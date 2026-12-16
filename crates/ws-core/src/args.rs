//! Typed per-command argument structs — the single definition of every
//! command's arguments.
//!
//! Each struct derives `NuArgs` (from `nu-bridge-derive`), generating
//! its bridge spec fragment, Nushell signature metadata, and the one
//! parser both front doors share, from this one field list. Handlers
//! take `&XArgs` (wired by `ws_handlers!` below; `SPEC` rows are
//! assembled by `ws_specs!` through `command_spec::ws_spec`) so neither
//! front door extracts arguments by string any more.
//!
//! Field declaration order is the spec order (usage rendering follows it).

use crate::types::Kind;
use nu_bridge_derive::NuArgs;

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(name = "list", description = "List discovered workspaces")]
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(name = "info", description = "Inspect a workspace and its children")]
pub struct InfoArgs {
    #[arg(
        positional,
        help = "Workspace target (defaults to PWD)",
        completion = "targets"
    )]
    pub target: Option<String>,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(name = "path", description = "Resolve a workspace target to its canonical path", output = Text, shell_owned = true)]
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(name = "create", description = "Create a new workspace directory")]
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "child-add",
    description = "Attach an existing directory as a child"
)]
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "child-rm",
    description = "Detach (and optionally delete) a child workspace"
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(name = "worktree-add", description = "Create a linked git worktree")]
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "worktree-rm",
    description = "Remove a linked git worktree (branch kept)"
)]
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "rm",
    description = "Remove a workspace with child and repository guardrails",
    note = "Removing a workspace consumes its ordinary contents, including\nunregistered directories inside it; registered children are checked.",
    arg_usage = "TARGET"
)]
pub struct RmArgs {
    #[arg(
        positional,
        help = "Workspace target (required; name it explicitly)",
        completion = "targets"
    )]
    pub target: Option<String>,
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

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "status",
    description = "Show structured git status for a workspace and children"
)]
pub struct StatusArgs {
    #[arg(
        positional,
        help = "Workspace target (defaults to PWD)",
        completion = "targets"
    )]
    pub target: Option<String>,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "doctor",
    description = "Run health checks on configuration and workspaces"
)]
pub struct DoctorArgs {}

/// Which completion candidate set `complete` returns. A distinct
/// concept from the workspace [`Kind`]: the three documented selectors
/// the Nushell wrappers pass. Parsed strictly ([`crate::parse`]'s
/// `FromText` impl, on both front-door parsers): an unknown selector
/// is an error, never a silent fall-through to targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Targets,
    Groups,
    Kinds,
}

impl CompletionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            CompletionKind::Targets => "targets",
            CompletionKind::Groups => "groups",
            CompletionKind::Kinds => "kinds",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "targets" => Some(CompletionKind::Targets),
            "groups" => Some(CompletionKind::Groups),
            "kinds" => Some(CompletionKind::Kinds),
            _ => None,
        }
    }
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "complete",
    cli = false,
    description = "Completion data for ws wrappers"
)]
pub struct CompleteArgs {
    #[arg(positional, help = "Completion kind: targets, groups, or kinds")]
    pub kind: CompletionKind,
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
#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "rex",
    nu = false,
    description = "Manage the optional Rex integration link"
)]
pub struct RexArgs {
    #[arg(long, value_name = "PATH", help = "Rex entry file path")]
    pub config: Option<String>,
    #[arg(
        long,
        value_name = "",
        help = "Replace a foreign file or link (setup only)"
    )]
    pub force: bool,
}

impl RexArgs {
    pub const SPEC: crate::command_spec::CommandSpec =
        crate::command_spec::ws_spec(&Self::BRIDGE_SPEC);
}

/// Assemble each registered command's `SPEC` inventory row from its
/// bridge fragment (the `ws` policies live in `ws_spec`).
macro_rules! ws_specs {
    ($($ty:path),+ $(,)?) => {
        $(impl $ty {
            pub const SPEC: crate::command_spec::CommandSpec =
                crate::command_spec::ws_spec(&Self::BRIDGE_SPEC);
        })*
    };
}
crate::command_types!(ws_specs);

/// Wire each args struct to its handler: generates the bridge
/// `HandleArgs` impls and the CLI `dispatch` entry points the
/// dispatch table references.
macro_rules! ws_handlers {
    ($($ty:path => $handler:path),+ $(,)?) => {
        $(
            impl nu_bridge::HandleArgs<crate::context::Context> for $ty {
                type Outcome = crate::types::Outcome;
                type Error = crate::error::WsError;
                fn handle(
                    &self,
                    ctx: &crate::context::Context,
                ) -> Result<crate::types::Outcome, crate::error::WsError> {
                    $handler(ctx, self)
                }
            }
            impl $ty {
                pub fn dispatch(
                    ctx: &crate::context::Context,
                    p: &crate::parse::Parsed,
                ) -> crate::error::WsResult<crate::types::Outcome> {
                    let args = <Self as crate::parse::ParseExt>::from_parsed(p)?;
                    <Self as nu_bridge::HandleArgs<crate::context::Context>>::handle(&args, ctx)
                }
            }
        )*
    };
}
ws_handlers! {
    ListArgs => crate::ops::list_workspaces,
    InfoArgs => crate::ops::info,
    PathArgs => crate::ops::resolve_path,
    CreateArgs => crate::ops::create_workspace,
    ChildAddArgs => crate::ops::child_add,
    ChildRmArgs => crate::removal::child_remove,
    WorktreeAddArgs => crate::worktree::worktree_add,
    WorktreeRmArgs => crate::removal::worktree_remove,
    RmArgs => crate::removal::remove_workspace,
    StatusArgs => crate::ops::workspace_status,
    DoctorArgs => crate::ops::doctor,
    CompleteArgs => crate::ops::complete,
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
            name: <$ty>::SPEC.cli_name,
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
    use crate::parse::{parse_args, ParseExt, Parsed};
    use nu_bridge::{CallValue, CallValues, NuArgs};
    use std::collections::HashSet;

    fn cli(name: &str, argv: &[&str]) -> Parsed {
        // Keyed by slug, not CLI name: `complete` is Nu-only (no CLI
        // name) but still belongs in the parser-agreement corpus.
        let slug = name.replace(' ', "-");
        let spec = COMMANDS
            .iter()
            .find(|c| c.slug == slug)
            .unwrap()
            .parse_spec();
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

    /// `CompletionKind` is strict on both parsers: the three documented
    /// selectors parse to their variants, and an unknown selector is a
    /// usage error on both paths (no silent fall-through to targets).
    #[test]
    fn completion_kind_parses_strictly_on_both_parsers() {
        for (spelling, expected) in [
            ("targets", CompletionKind::Targets),
            ("groups", CompletionKind::Groups),
            ("kinds", CompletionKind::Kinds),
        ] {
            assert_eq!(CompletionKind::parse(spelling), Some(expected));
            assert_eq!(expected.as_str(), spelling);
            let a = CompleteArgs::from_parsed(&cli("complete", &[spelling])).unwrap();
            let b = CompleteArgs::from_values(&values(&[spelling], &[])).unwrap();
            assert_eq!(a.kind, expected);
            assert_eq!(b.kind, expected);
        }
        assert_eq!(CompletionKind::parse("bogus"), None);
        let e = CompleteArgs::from_parsed(&cli("complete", &["bogus"])).unwrap_err();
        assert!(
            e.message
                .contains("invalid completion kind 'bogus' (expected: targets, groups, kinds)"),
            "{e:?}"
        );
        let e = CompleteArgs::from_values(&values(&["bogus"], &[])).unwrap_err();
        assert_eq!(
            e.message(),
            "invalid completion kind 'bogus' (expected: targets, groups, kinds)"
        );
    }

    /// `group` is a generated mutual-exclusion constraint: the same
    /// declaration that renders `[--dest/-d PATH | --parent/-p …]` in
    /// usage rejects both flags on either front door.
    #[test]
    fn group_members_are_mutually_exclusive() {
        let e = WorktreeAddArgs::from_parsed(&cli(
            "worktree add",
            &["feat", "--dest", "/d", "--parent", "p"],
        ))
        .unwrap_err();
        assert!(
            e.message
                .contains("cannot specify both --dest and --parent"),
            "{e:?}"
        );
        let e = WorktreeAddArgs::from_values(&values(
            &["feat"],
            &[("dest", text("/d")), ("parent", text("p"))],
        ))
        .unwrap_err();
        assert!(
            e.message()
                .contains("cannot specify both --dest and --parent"),
            "{e:?}"
        );
        assert!(
            WorktreeAddArgs::from_parsed(&cli("worktree add", &["feat", "--dest", "/d"])).is_ok()
        );
    }

    /// Inventory, CLI dispatch, and Nushell metadata cover the same set
    /// of commands (the table-level check behind the compile-enforced
    /// per-type generation).
    #[test]
    fn registry_surfaces_agree() {
        let cli_names: HashSet<&str> = COMMANDS
            .iter()
            .filter(|c| c.cli && c.slug != "rex")
            .map(|c| c.cli_name)
            .collect();
        let dispatched: HashSet<&str> = DISPATCH
            .iter()
            .map(|d| d.name)
            .filter(|n| crate::command_spec::find(n).is_some_and(|c| c.cli && c.slug != "rex"))
            .collect();
        assert_eq!(cli_names, dispatched);

        let command_slugs: HashSet<&str> = COMMANDS
            .iter()
            .filter(|c| c.slug != "rex")
            .map(|c| c.slug)
            .collect();
        // SIGMETAS carry canonical slugs; every registered command
        // except rex (CLI-only lifecycle) has signature metadata.
        let metas: HashSet<&str> = SIGMETAS.iter().map(|m| m.name).collect();
        assert_eq!(command_slugs, metas);

        // Codegen joins SIGMETA → COMMANDS by cli_name (shell_owned);
        // every non-empty cli_name must resolve (empty = CLI-less).
        for m in SIGMETAS.iter().filter(|m| !m.cli_name.is_empty()) {
            assert!(
                COMMANDS.iter().any(|c| c.cli_name == m.cli_name),
                "{} has no COMMANDS row by cli_name",
                m.cli_name
            );
        }
    }
    /// Negative corpus for the Nushell surface: the shared validation
    /// path rejects bad calls with the same diagnostics as the CLI.
    #[test]
    fn from_values_rejects_bad_calls() {
        // Extra positionals.
        let e = InfoArgs::from_values(&values(&["a", "b"], &[])).unwrap_err();
        assert_eq!(e.message(), "expected at most one target");
        let e = DoctorArgs::from_values(&values(&["x"], &[])).unwrap_err();
        assert_eq!(
            e.message(),
            "expected arguments, got 1 positional argument(s)"
        );
        // Missing required positionals.
        let e = CreateArgs::from_values(&values(&[], &[])).unwrap_err();
        assert_eq!(
            e.message(),
            "expected NAME_OR_PATH, got 0 positional argument(s)"
        );
        let e = CompleteArgs::from_values(&values(&[], &[])).unwrap_err();
        assert_eq!(e.message(), "expected KIND, got 0 positional argument(s)");
        // `rm`'s target is parser-optional by design: the handler
        // owns the diagnostic (see `removal::remove_workspace`).
        assert_eq!(RmArgs::from_values(&values(&[], &[])).unwrap().target, None);
        // Present-but-non-text: supplied for arity, missing for text.
        let present = CallValues {
            positionals: vec![Some(CallValue::Present)],
            named: vec![],
        };
        let e = CreateArgs::from_values(&present).unwrap_err();
        assert_eq!(
            e.message(),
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
        assert!(
            e.message().contains("invalid kind 'bogus'"),
            "{}",
            e.message()
        );
        // CLI parity: same diagnostics through the tokenizer.
        let e = CreateArgs::from_parsed(&cli("create", &[])).unwrap_err();
        assert_eq!(
            e.message,
            "expected NAME_OR_PATH, got 0 positional argument(s)"
        );
        let e = InfoArgs::from_parsed(&cli("info", &["a", "b"])).unwrap_err();
        assert_eq!(e.message, "expected at most one target");
        // `rm` with no target parses (`None`); the handler rejects it
        // (see `removal::remove_workspace`).
        assert_eq!(RmArgs::from_parsed(&cli("rm", &[])).unwrap().target, None);
    }
}
