//! Typed per-command argument structs — the single definition of
//! every command's arguments.
//!
//! Each struct co-derives `clap::Args`; the standalone binary parses
//! them through the hand-written root tree in [`crate::cli`], and
//! the Nushell plugin reaches the same fields by reconstructing a
//! clap argv from the call (see the `nu-bridge` clap path, driven
//! by `nu-bridge-build` tables generated from that tree at build
//! time). Handlers take `&XArgs` directly.
//!
//! Field declaration order is the spec order (usage rendering
//! follows it).

use ws_core::types::{CompletionKind, Kind};

/// Transport wrapper for the core [`Kind`] filter: core owns the
/// strict spelling via `FromStr`. Handlers unwrap to the domain
/// type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindArg(pub Kind);

impl std::str::FromStr for KindArg {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<Kind>().map(KindArg)
    }
}

/// Transport wrapper for the core [`CompletionKind`] selector,
/// delegating to its strict `FromStr` (see [`KindArg`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionKindArg(pub CompletionKind);

impl std::str::FromStr for CompletionKindArg {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<CompletionKind>().map(CompletionKindArg)
    }
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct ListArgs {
    #[arg(help = "Filter by configured group name")]
    pub group: Option<String>,
    #[arg(long, short = 'k', help = "Filter by kind (default, repo, worktree)")]
    pub kind: Option<KindArg>,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct InfoArgs {
    #[arg(help = "Workspace target (defaults to PWD)")]
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct PathArgs {
    #[arg(help = "Workspace target (defaults to PWD)")]
    pub target: Option<String>,
    #[arg(
        long,
        short = 'p',
        conflicts_with = "target",
        help = "Interactively pick a workspace"
    )]
    pub pick: bool,
    #[arg(
        long,
        help = "Resolve allowing a missing tail under a canonical prefix (for close-after-delete)"
    )]
    pub lenient: bool,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct CreateArgs {
    #[arg(help = "Directory name (with --group) or path")]
    pub name_or_path: String,
    #[arg(long, short = 'g', help = "Create inside a configured group")]
    pub group: Option<String>,
    #[arg(long, help = "Initialize a git repository")]
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct ChildAddArgs {
    #[arg(help = "Child workspace target")]
    pub target: String,
    #[arg(long, short = 'p', help = "Parent workspace (defaults to PWD)")]
    pub parent: Option<String>,
    #[arg(long, help = "Mark child as owned by parent workspace")]
    pub owned: bool,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct ChildRmArgs {
    #[arg(value_name = "CHILD", help = "Child path, relative path, or name")]
    pub target: String,
    #[arg(long, short = 'p', help = "Parent workspace (defaults to PWD)")]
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

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct WorktreeAddArgs {
    #[arg(help = "Branch name to check out or create")]
    pub branch: String,
    #[arg(long, short = 'r', help = "Source repository (defaults to PWD)")]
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
        value_hint = clap::ValueHint::AnyPath,
        help = "Explicit destination directory",
        group = "destination"
    )]
    pub dest: Option<String>,
    #[arg(
        long,
        short = 'p',
        help = "Parent workspace to place worktree inside and register owned",
        group = "destination"
    )]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct WorktreeRmArgs {
    #[arg(help = "Worktree target (defaults to PWD)")]
    pub target: Option<String>,
    #[arg(long, short = 'f', help = "Remove even with uncommitted changes")]
    pub force: bool,
    #[arg(long, help = "Preview the removal without mutating anything")]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct RmArgs {
    #[arg(help = "Workspace target (required; name it explicitly)")]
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

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct StatusArgs {
    #[arg(help = "Workspace target (defaults to PWD)")]
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct DoctorArgs {}

/// The `kind` field's type is the transport wrapper
/// [`CompletionKindArg`] over the core domain selector: an
/// unknown selector is an error on both front-door parsers,
/// never a silent fall-through.

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct CompleteArgs {
    #[arg(help = "Completion kind: targets, groups, or kinds")]
    pub kind: CompletionKindArg,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_core::types::CompletionKind;

    /// CLI side: full `Cli` parse of argv (including argv[0]).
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

    fn clap_err(parts: &[&str]) -> crate::cli_parse::CliFailure {
        let argv: Vec<String> = std::iter::once("ws".to_string())
            .chain(parts.iter().map(|s| s.to_string()))
            .collect();
        match crate::cli_parse::parse(&argv) {
            Err(failure) => failure,
            Ok(_) => panic!("{parts:?} must be rejected"),
        }
    }

    /// `CompletionKind` is strict through the clap value parser:
    /// the three documented selectors parse to their variants and
    /// an unknown selector is a usage error naming the bad
    /// selector (no silent fall-through to targets). The Nushell
    /// side reaches the same parser by argv reconstruction (see
    /// the parity tests in `ws-nu`).
    #[test]
    fn completion_kind_parses_strictly() {
        for (spelling, expected) in [
            ("targets", CompletionKind::Targets),
            ("groups", CompletionKind::Groups),
            ("kinds", CompletionKind::Kinds),
        ] {
            assert_eq!(CompletionKind::parse(spelling), Some(expected));
            assert_eq!(expected.as_str(), spelling);
            assert_eq!(
                match clap_cmd(&["complete", spelling]) {
                    crate::cli_parse::Cmd::Complete(a) => a.kind.0,
                    _ => panic!("complete variant"),
                },
                expected
            );
        }
        assert_eq!(CompletionKind::parse("bogus"), None);
        assert!(
            clap_err(&["complete", "bogus"])
                .diagnostic
                .message
                .contains("bogus"),
            "clap side must name the bad selector"
        );
    }

    /// The clap `destination` group is mutually exclusive:
    /// `dest` and `parent` together are rejected by clap itself,
    /// while either alone parses (with the other fields alongside).
    #[test]
    fn destination_group_is_exclusive() {
        let failure = clap_err(&["worktree", "add", "feat", "--dest", "/d", "--parent", "p"]);
        assert!(
            failure.diagnostic.message.contains("--dest")
                && failure.diagnostic.message.contains("--parent"),
            "{:?}",
            failure.diagnostic.message
        );
        assert!(matches!(
            clap_cmd(&["worktree", "add", "feat", "--dest", "/d"]),
            crate::cli_parse::Cmd::Worktree {
                cmd: crate::cli_parse::WorktreeCmd::Add(_)
            }
        ));
    }

    /// Spike 2 gate: the clap-side `destination` group covers only
    /// `dest`/`parent` — branch/repo/base alongside `dest` parses,
    /// `dest`+`parent` together is rejected by clap itself.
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

    /// `rm`'s target is parser-optional by design: the handler owns
    /// the diagnostic (see `handlers::remove_workspace`), so a bare
    /// `rm` parses to `None` on both front doors.
    #[test]
    fn rm_target_is_parser_optional() {
        match clap_cmd(&["rm"]) {
            crate::cli_parse::Cmd::Rm(a) => assert_eq!(a.target, None),
            _ => panic!("rm variant"),
        }
    }
}
