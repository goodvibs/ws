//! Typed per-command argument structs — the single definition of every
//! command's arguments.
//!
//! Each struct derives `NuArgs` (from `nu-bridge-derive`), generating
//! its bridge spec fragment and Nushell signature metadata from this
//! one field list; under the `cli` feature each also co-derives
//! `clap::Args`, so the standalone binary parses the same fields
//! with clap while the plugin goes through `from_source` — one
//! declaration, host-specific parsers. Handlers take `&XArgs`
//! (wired by `ws_handlers!` below; `SPEC` rows are assembled by
//! `ws_specs!` through `command_spec::ws_spec`) so neither front
//! door extracts arguments by string any more.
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

impl std::str::FromStr for KindArg {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        <Self as nu_bridge::FromText>::from_text(s)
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

impl std::str::FromStr for CompletionKindArg {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        <Self as nu_bridge::FromText>::from_text(s)
    }
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(name = "list", description = "List discovered workspaces")]
pub struct ListArgs {
    #[arg(long, short = 'g', help = "Filter by configured group name")]
    #[nu_arg(completion = "groups")]
    pub group: Option<String>,
    #[arg(long, short = 'k', help = "Filter by kind (default, repo, worktree)")]
    #[nu_arg(completion = "kinds")]
    pub kind: Option<KindArg>,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(name = "info", description = "Inspect a workspace and its children")]
pub struct InfoArgs {
    #[arg(help = "Workspace target (defaults to PWD)")]
    #[nu_arg(positional, completion = "targets")]
    pub target: Option<String>,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(name = "path", description = "Resolve a workspace target to its canonical path", output = Text, shell_owned = true)]
pub struct PathArgs {
    #[arg(help = "Workspace target (defaults to PWD)")]
    #[nu_arg(positional, completion = "targets")]
    pub target: Option<String>,
    #[arg(long, short = 'p', help = "Interactively pick a workspace")]
    #[nu_arg(nu = false)]
    pub pick: bool,
    #[arg(
        long,
        help = "Resolve allowing a missing tail under a canonical prefix (for close-after-delete)"
    )]
    #[nu_arg(nu = false)]
    pub lenient: bool,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(name = "create", description = "Create a new workspace directory")]
pub struct CreateArgs {
    #[arg(help = "Directory name (with --group) or path")]
    #[nu_arg(positional)]
    pub name_or_path: String,
    #[arg(long, short = 'g', help = "Create inside a configured group")]
    #[nu_arg(completion = "groups")]
    pub group: Option<String>,
    #[arg(long, help = "Initialize a git repository")]
    pub git: bool,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(
    name = "child-add",
    description = "Attach an existing directory as a child"
)]
pub struct ChildAddArgs {
    #[arg(help = "Child workspace target")]
    #[nu_arg(positional, completion = "targets")]
    pub target: String,
    #[arg(long, short = 'p', help = "Parent workspace (defaults to PWD)")]
    #[nu_arg(completion = "targets")]
    pub parent: Option<String>,
    #[arg(long, help = "Mark child as owned by parent workspace")]
    pub owned: bool,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(
    name = "child-rm",
    description = "Detach (and optionally delete) a child workspace"
)]
pub struct ChildRmArgs {
    #[arg(value_name = "CHILD", help = "Child path, relative path, or name")]
    #[nu_arg(positional, completion = "targets")]
    pub target: String,
    #[arg(long, short = 'p', help = "Parent workspace (defaults to PWD)")]
    #[nu_arg(completion = "targets")]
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
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(name = "worktree-add", description = "Create a linked git worktree")]
pub struct WorktreeAddArgs {
    #[arg(help = "Branch name to check out or create")]
    #[nu_arg(positional)]
    pub branch: String,
    #[arg(long, short = 'r', help = "Source repository (defaults to PWD)")]
    #[nu_arg(completion = "targets")]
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
        group = "destination"
    )]
    #[nu_arg(shape = "path")]
    pub dest: Option<String>,
    #[arg(
        long,
        short = 'p',
        help = "Parent workspace to place worktree inside and register owned",
        group = "destination"
    )]
    #[nu_arg(completion = "targets")]
    pub parent: Option<String>,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(
    name = "worktree-rm",
    description = "Remove a linked git worktree (branch kept)"
)]
pub struct WorktreeRmArgs {
    #[arg(help = "Worktree target (defaults to PWD)")]
    #[nu_arg(positional, completion = "targets")]
    pub target: Option<String>,
    #[arg(long, short = 'f', help = "Remove even with uncommitted changes")]
    pub force: bool,
    #[arg(long, help = "Preview the removal without mutating anything")]
    pub dry_run: bool,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(
    name = "rm",
    description = "Remove a workspace with child and repository guardrails",
    note = "Removing a workspace consumes its ordinary contents, including\nunregistered directories inside it; registered children are checked."
)]
pub struct RmArgs {
    #[arg(help = "Workspace target (required; name it explicitly)")]
    #[nu_arg(positional, completion = "targets")]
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
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(
    name = "status",
    description = "Show structured git status for a workspace and children"
)]
pub struct StatusArgs {
    #[arg(help = "Workspace target (defaults to PWD)")]
    #[nu_arg(positional, completion = "targets")]
    pub target: Option<String>,
}

#[derive(NuArgs, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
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
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[nu_command(
    name = "complete",
    hidden = true,
    description = "Completion candidates for shells (hidden data source)"
)]
pub struct CompleteArgs {
    #[arg(help = "Completion kind: targets, groups, or kinds")]
    #[nu_arg(positional)]
    pub kind: CompletionKindArg,
}

/// Arguments of `ws rex setup|status|unlink`. This struct carries
/// only the flags — enough to generate the `rex` inventory row that
/// used to be hand-written. It deliberately stays out of
/// `command_inventory!`: the plugin tables are for handler-driven
/// commands, and rex has no plugin surface (`nu = false`) — its
/// handler needs the calling binary's executable location, which a
/// `Context`-only handler cannot see. Instead its three tree
/// leaves in `command_spec` carry per-action flag filters over
/// this spec, and the generated clap tree builds one payload
/// struct per action; execution goes through
/// `crate::handlers::execute_rex` (gated on `rex-install`) against
/// the installer in `ws-rex`. Its Nu wrappers are still generated
/// — from the tree leaves in `command_spec` (per-action flag sets;
/// `--force` is setup-only) over this spec — delegating to the
/// binary through the shell-owned `rex-call` helper in `mod.nu`.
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
/// impl, and the structural `DESCRIPTOR` binding them together —
/// plus the `DESCRIPTORS` table itself. Handlers are the adapter
/// functions in `crate::handlers`, converting transport args to
/// core requests. CLI execution dispatches through the generated
/// clap tree (`crate::cli_parse`), not through descriptors.
macro_rules! ws_commands {
    ($($ty:path => $handler:path, $ret:expr),+ $(,)?) => {
        $(
            impl $ty {
                pub const SPEC: crate::command_spec::CommandSpec =
                    crate::command_spec::ws_spec(&Self::BRIDGE_SPEC);

                pub const DESCRIPTOR: crate::command_spec::CommandDescriptor =
                    crate::command_spec::CommandDescriptor {
                        spec: &Self::SPEC,
                        sigmeta: Some(&Self::SIGMETA),
                        path: Self::PATH,
                        nu_return: $ret,
                        args_type: stringify!($ty),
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
        /// inventory (display) order.
        pub const DESCRIPTORS: &[crate::command_spec::CommandDescriptor] =
            &[$(<$ty>::DESCRIPTOR),*];
    };
}
crate::command_inventory!(ws_commands);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command_spec::{COMMANDS, COMMAND_TREE};
    use nu_bridge::{CallValue, CallValues, NuArgs};
    use std::collections::HashSet;

    /// CLI side of the parser-agreement corpus: full `Cli` parse of
    /// argv (including argv[0]) through the generated clap tree.
    #[cfg(feature = "cli")]
    fn clap_cmd(parts: &[&str]) -> crate::cli_parse::Cmd {
        let argv: Vec<String> = std::iter::once("ws".to_string())
            .chain(parts.iter().map(|s| s.to_string()))
            .collect();
        match crate::cli_parse::parse(&argv) {
            Ok(crate::cli_parse::CliParse::Run { cmd, .. }) => cmd,
            Ok(_) => panic!("{parts:?} must parse as a run"),
            Err(failure) => panic!("{parts:?} must parse: {}", failure.diagnostic.message),
        }
    }

    #[cfg(feature = "cli")]
    fn clap_err(parts: &[&str]) -> crate::cli_parse::CliFailure {
        let argv: Vec<String> = std::iter::once("ws".to_string())
            .chain(parts.iter().map(|s| s.to_string()))
            .collect();
        match crate::cli_parse::parse(&argv) {
            Err(failure) => failure,
            Ok(_) => panic!("{parts:?} must be rejected"),
        }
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

    /// The same corpus parses to the same typed struct through clap
    /// (the CLI side, cfg-gated) and through Nushell call values
    /// (unconditional), for every command. Tokenization-only cases
    /// (attached values, bundles, `--`) live in the `ws-cli`
    /// integration tests, not here.
    #[test]
    // Without the `cli` feature the clap assertions compile out and
    // the Nu-side expected values would be unused.
    #[allow(unused_variables)]
    fn both_parsers_agree() {
        #[cfg(feature = "cli")]
        use crate::cli_parse::{ChildCmd, Cmd, WorktreeCmd};
        let b = ListArgs::from_values(&values(
            &[],
            &[("group", text("work")), ("kind", text("repo"))],
        ))
        .unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["list", "--group", "work", "--kind", "repo"]) {
                Cmd::List(a) => a,
                _ => panic!("list variant"),
            },
            b
        );

        let b = InfoArgs::from_values(&values(&["work/w1"], &[])).unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["info", "work/w1"]) {
                Cmd::Info(a) => a,
                _ => panic!("info variant"),
            },
            b
        );

        let b = PathArgs::from_values(&values(&[], &[])).unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["path"]) {
                Cmd::Path(a) => a,
                _ => panic!("path variant"),
            },
            b
        );

        let b = CreateArgs::from_values(&values(
            &["new-ws"],
            &[("group", text("work")), ("git", switch())],
        ))
        .unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["create", "new-ws", "--group", "work", "--git"]) {
                Cmd::Create(a) => a,
                _ => panic!("create variant"),
            },
            b
        );

        let b = ChildAddArgs::from_values(&values(
            &["kid"],
            &[("parent", text("p1")), ("owned", switch())],
        ))
        .unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["child", "add", "kid", "--parent", "p1", "--owned"]) {
                Cmd::Child {
                    cmd: ChildCmd::Add(a),
                } => a,
                _ => panic!("child add variant"),
            },
            b
        );

        let b = ChildRmArgs::from_values(&values(
            &["kid"],
            &[("force", switch()), ("dry-run", switch())],
        ))
        .unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["child", "rm", "kid", "--force", "--dry-run"]) {
                Cmd::Child {
                    cmd: ChildCmd::Rm(a),
                } => a,
                _ => panic!("child rm variant"),
            },
            b
        );

        let b = WorktreeAddArgs::from_values(&values(
            &["feat"],
            &[
                ("repo", text("r1")),
                ("base", text("main")),
                ("dest", text("/tmp/wt")),
            ],
        ))
        .unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&[
                "worktree", "add", "feat", "--repo", "r1", "--base", "main", "--dest", "/tmp/wt",
            ]) {
                Cmd::Worktree {
                    cmd: WorktreeCmd::Add(a),
                } => a,
                _ => panic!("worktree add variant"),
            },
            b
        );

        let b = WorktreeRmArgs::from_values(&values(&["wt1"], &[("force", switch())])).unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["worktree", "rm", "wt1", "-f"]) {
                Cmd::Worktree {
                    cmd: WorktreeCmd::Rm(a),
                } => a,
                _ => panic!("worktree rm variant"),
            },
            b
        );

        let b = RmArgs::from_values(&values(
            &["ws1"],
            &[("recursive", switch()), ("dry-run", switch())],
        ))
        .unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["rm", "ws1", "--recursive", "--dry-run"]) {
                Cmd::Rm(a) => a,
                _ => panic!("rm variant"),
            },
            b
        );

        let b = StatusArgs::from_values(&values(&[], &[])).unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["status"]) {
                Cmd::Status(a) => a,
                _ => panic!("status variant"),
            },
            b
        );

        let b = DoctorArgs::from_values(&values(&[], &[])).unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["doctor"]) {
                Cmd::Doctor(a) => a,
                _ => panic!("doctor variant"),
            },
            b
        );

        let b = CompleteArgs::from_values(&values(&["targets"], &[])).unwrap();
        #[cfg(feature = "cli")]
        assert_eq!(
            match clap_cmd(&["complete", "targets"]) {
                Cmd::Complete(a) => a,
                _ => panic!("complete variant"),
            },
            b
        );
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
            let b = CompleteArgs::from_values(&values(&[spelling], &[])).unwrap();
            assert_eq!(b.kind.0, expected);
            #[cfg(feature = "cli")]
            assert_eq!(
                match clap_cmd(&["complete", spelling]) {
                    crate::cli_parse::Cmd::Complete(a) => a.kind.0,
                    _ => panic!("complete variant"),
                },
                expected
            );
        }
        assert_eq!(CompletionKind::parse("bogus"), None);
        #[cfg(feature = "cli")]
        assert!(
            clap_err(&["complete", "bogus"])
                .diagnostic
                .message
                .contains("bogus"),
            "clap side must name the bad selector"
        );
        let e = CompleteArgs::from_values(&values(&["bogus"], &[])).unwrap_err();
        assert_eq!(
            e.message(),
            "invalid completion kind 'bogus' (expected: targets, groups, kinds)"
        );
    }

    /// `group` is a mutual-exclusion constraint on both parsers:
    /// the Nushell side generates the check from the spec group;
    /// the clap side declares the same group on the fields.
    #[test]
    fn group_members_are_mutually_exclusive() {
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
        #[cfg(feature = "cli")]
        {
            let failure = clap_err(&["worktree", "add", "feat", "--dest", "/d", "--parent", "p"]);
            assert!(
                failure.diagnostic.message.contains("--dest")
                    && failure.diagnostic.message.contains("--parent"),
                "{:?}",
                failure.diagnostic.message
            );
            assert!(
                matches!(
                    clap_cmd(&["worktree", "add", "feat", "--dest", "/d"]),
                    crate::cli_parse::Cmd::Worktree {
                        cmd: crate::cli_parse::WorktreeCmd::Add(_)
                    }
                ),
                "dest alone parses on the clap side"
            );
        }
    }

    /// Spike 2 gate: the clap-side `destination` group covers only
    /// `dest`/`parent` — branch/repo/base alongside `dest` parses,
    /// `dest`+`parent` together is rejected by clap itself.
    #[cfg(feature = "cli")]
    #[test]
    fn clap_destination_group_is_exclusive_only() {
        use clap::{Args, Command, FromArgMatches};
        let cmd = <WorktreeAddArgs as Args>::augment_args(Command::new("worktree-add"));
        cmd.clone().debug_assert();
        let ok_matches = cmd
            .clone()
            .try_get_matches_from(["ws", "feat", "--repo", "r", "--base", "b", "--dest", "/d"])
            .expect("branch+repo+base+dest parses");
        let parsed = WorktreeAddArgs::from_arg_matches(&ok_matches).expect("extracts");
        assert_eq!(parsed.branch, "feat");
        assert_eq!(parsed.dest.as_deref(), Some("/d"));
        assert!(
            cmd.try_get_matches_from(["ws", "feat", "--dest", "/d", "--parent", "p"])
                .is_err(),
            "dest+parent together must be rejected"
        );
    }

    /// Inventory, tree leaves, and Nushell metadata cover the same
    /// set of commands (the table-level check behind the
    /// compile-enforced per-type generation).
    #[test]
    fn registry_surfaces_agree() {
        // Every visible CLI spec has exactly one visible tree leaf;
        // the three rex leaves (one COMMANDS row, three tree
        // leaves) carry their per-action flag filters structurally.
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
            .filter(|n| !n.hidden)
            .map(|n| n.display_name())
            .collect();
        assert_eq!(
            cli_names,
            handled.iter().map(|s| s.as_str()).collect::<HashSet<_>>()
        );
        // `--force` is setup-only, bound at leaf construction —
        // not re-parsed from path strings at dispatch time.
        for (path, force_ok) in [
            (&["rex", "setup"][..], true),
            (&["rex", "status"][..], false),
            (&["rex", "unlink"][..], false),
        ] {
            let node = COMMAND_TREE
                .iter()
                .find(|n| n.path == path)
                .unwrap_or_else(|| panic!("no rex leaf at {path:?}"));
            assert_eq!(node.allows_flag("force"), force_ok, "{path:?} --force");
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
        // CLI parity (clap wording differs; rejection is the
        // shared contract): a missing required positional and an
        // extra positional are both refused, while `rm` with no
        // target still parses (`None`) for the handler to reject
        // (see `removal::remove_workspace`).
        #[cfg(feature = "cli")]
        {
            assert_eq!(clap_err(&["create"]).diagnostic.code.as_str(), "usage");
            assert_eq!(
                clap_err(&["info", "a", "b"]).diagnostic.code.as_str(),
                "usage"
            );
            assert!(matches!(
                clap_cmd(&["rm"]),
                crate::cli_parse::Cmd::Rm(RmArgs { target: None, .. })
            ));
        }
    }
}
