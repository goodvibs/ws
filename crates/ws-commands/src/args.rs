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

use nu_bridge_derive::NuArgs;
use ws_core::types::{CompletionKind, Kind};

/// Transport wrapper for the core [`Kind`] filter: core owns the
/// strict spelling via `FromStr`; the bridge's `FromText` impl
/// lives here (orphan rule: local type, foreign trait) and
/// delegates. Handlers unwrap to the domain type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindArg(pub Kind);

impl nu_bridge::FromText for KindArg {
    fn from_text(s: &str) -> Result<Self, String> {
        s.parse::<Kind>().map(KindArg)
    }
}

/// Transport wrapper for the core [`CompletionKind`] selector,
/// delegating to its strict `FromStr` (see [`KindArg`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionKindArg(pub CompletionKind);

impl nu_bridge::FromText for CompletionKindArg {
    fn from_text(s: &str) -> Result<Self, String> {
        s.parse::<CompletionKind>().map(CompletionKindArg)
    }
}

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
    pub kind: Option<KindArg>,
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

/// The `kind` field's type is the transport wrapper
/// [`CompletionKindArg`] over the core domain selector: an
/// unknown selector is an error on both front-door parsers,
/// never a silent fall-through.

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[nu_command(
    name = "complete",
    hidden = true,
    description = "Completion candidates for shells (hidden data source)"
)]
pub struct CompleteArgs {
    #[arg(positional, help = "Completion kind: targets, groups, or kinds")]
    pub kind: CompletionKindArg,
}

/// Arguments of `ws rex setup|status|unlink`. This struct carries
/// only the flags — enough to generate the `rex` inventory row that
/// used to be hand-written. It deliberately stays out of
/// `command_inventory!`: the plugin tables are for handler-driven
/// commands, and rex has no plugin surface (`nu = false`) — its
/// handler needs the calling binary's executable location, which a
/// `Context`-only handler cannot see. Instead its three tree
/// leaves in `command_spec` carry typed
/// `DispatchTarget::Rex(action)` targets, executed by the CLI
/// boundary in `crate::handlers` (gated on `rex-install`) against
/// the installer in `ws-rex`. Its Nu wrappers are still generated
/// — from the tree leaves in `command_spec` (per-action flag sets;
/// `--force` is setup-only) over this spec — delegating to the
/// binary through the shell-owned `rex-call` helper in `mod.nu`.
/// `arg_usage` is empty: leaf names carry the subcommands.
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

/// Generate every per-command projection from the one inventory
/// (`command_inventory!`): the `SPEC` row, the bridge `HandleArgs`
/// impl, the descriptor-carried CLI `dispatch` entry point, and the
/// structural `DESCRIPTOR` binding them together — plus the
/// `DESCRIPTORS` table itself. Handlers are the adapter functions
/// in `crate::handlers`, converting transport args to core requests.
macro_rules! ws_commands {
    ($($ty:path => $handler:path, $ret:expr),+ $(,)?) => {
        $(
            impl $ty {
                pub const SPEC: crate::command_spec::CommandSpec =
                    crate::command_spec::ws_spec(&Self::BRIDGE_SPEC);

                pub fn dispatch(
                    ctx: &ws_core::context::Context,
                    p: &crate::parse::Parsed,
                ) -> ws_core::error::WsResult<crate::Outcome> {
                    let args = <Self as crate::parse::ParseExt>::from_parsed(p)?;
                    <Self as nu_bridge::HandleArgs<ws_core::context::Context>>::handle(&args, ctx)
                }

                pub const DESCRIPTOR: crate::command_spec::CommandDescriptor =
                    crate::command_spec::CommandDescriptor {
                        spec: &Self::SPEC,
                        sigmeta: Some(&Self::SIGMETA),
                        path: Self::PATH,
                        nu_return: $ret,
                        handler: Some(Self::dispatch),
                    };
            }

            impl nu_bridge::HandleArgs<ws_core::context::Context> for $ty {
                type Outcome = crate::Outcome;
                type Error = ws_core::error::WsError;
                fn handle(
                    &self,
                    ctx: &ws_core::context::Context,
                ) -> Result<crate::Outcome, ws_core::error::WsError> {
                    $handler(ctx, self)
                }
            }
        )*

        /// Structural descriptors for every registered command, in
        /// inventory (display) order. CLI dispatch reads the handler
        /// from the descriptor's tree leaf — there is no separate
        /// name-keyed dispatch table to join against.
        pub const DESCRIPTORS: &[crate::command_spec::CommandDescriptor] =
            &[$(<$ty>::DESCRIPTOR),*];
    };
}
crate::command_inventory!(ws_commands);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command_spec::{COMMANDS, COMMAND_TREE};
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
            assert_eq!(a.kind.0, expected);
            assert_eq!(b.kind.0, expected);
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

    /// Inventory, descriptor-carried dispatch, tree leaves, and
    /// Nushell metadata cover the same set of commands (the
    /// table-level check behind the compile-enforced per-type
    /// generation).
    #[test]
    fn registry_surfaces_agree() {
        // Every CLI spec has exactly one tree leaf carrying a
        // typed dispatch target structurally — no name-keyed join.
        // Inventory commands dispatch `Shared(handler)`; the three
        // rex leaves (one COMMANDS row, three tree leaves) dispatch
        // `Rex(action)`. Both are present unconditionally as data;
        // only rex *execution* is feature-gated.
        let mut cli_names: HashSet<&str> = COMMANDS
            .iter()
            .filter(|c| c.cli && !c.hidden && c.slug != "rex")
            .map(|c| c.cli_name)
            .collect();
        cli_names.insert("rex setup");
        cli_names.insert("rex status");
        cli_names.insert("rex unlink");
        let handled: HashSet<String> = COMMAND_TREE
            .iter()
            .filter(|n| !n.hidden && n.dispatch.is_some())
            .map(|n| n.display_name())
            .collect();
        assert_eq!(
            cli_names,
            handled.iter().map(|s| s.as_str()).collect::<HashSet<_>>()
        );
        // The rex targets are the typed actions, bound at leaf
        // construction — not re-parsed from path strings.
        for (path, action) in [
            (&["rex", "setup"][..], crate::command_spec::RexAction::Setup),
            (
                &["rex", "status"][..],
                crate::command_spec::RexAction::Status,
            ),
            (
                &["rex", "unlink"][..],
                crate::command_spec::RexAction::Unlink,
            ),
        ] {
            let node = crate::command_spec::tree_node(path).expect("rex leaf");
            assert!(
                matches!(node.dispatch, Some(crate::command_spec::DispatchTarget::Rex(a)) if a == action),
                "{path:?} must dispatch Rex({action:?})"
            );
        }

        // Every registered command except rex (CLI-only lifecycle)
        // has signature metadata, reached through its descriptor.
        let command_slugs: HashSet<&str> = COMMANDS
            .iter()
            .filter(|c| c.slug != "rex")
            .map(|c| c.slug)
            .collect();
        let metas: HashSet<&str> = DESCRIPTORS.iter().map(|d| d.spec.slug).collect();
        assert_eq!(command_slugs, metas);
        for desc in DESCRIPTORS {
            let meta = desc.sigmeta.expect("registered sigmeta");
            assert_eq!(meta.name, desc.spec.slug, "{}", desc.spec.slug);
            assert_eq!(meta.cli_name, desc.spec.cli_name, "{}", desc.spec.slug);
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
