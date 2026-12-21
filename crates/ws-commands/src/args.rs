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
    #[arg(help = "Workspace target (group:name or pins:name)")]
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct PathArgs {
    #[arg(help = "Workspace target (group:name or pins:name)")]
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
    #[arg(value_name = "GROUP:NAME", help = "New workspace as group:name")]
    pub target: String,
    #[arg(long, help = "Initialize a git repository")]
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct ChildAddArgs {
    #[arg(
        help = "Child directory inside the parent (path relative to parent, or group:name/pins:name)"
    )]
    pub target: String,
    #[arg(long, short = 'p', help = "Parent workspace (group:name or pins:name)")]
    pub parent: String,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct ChildRmArgs {
    #[arg(
        value_name = "CHILD",
        help = "Child path relative to the parent (or its name)"
    )]
    pub target: String,
    #[arg(long, short = 'p', help = "Parent workspace (group:name or pins:name)")]
    pub parent: String,
    #[arg(long, help = "Also remove the child directory on disk")]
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
    #[arg(
        long,
        short = 'r',
        help = "Source repository (group:name or pins:name)"
    )]
    pub repo: String,
    #[arg(
        long,
        short = 'b',
        value_name = "REF",
        help = "Base ref for new branches"
    )]
    pub base: Option<String>,
    #[arg(
        long,
        short = 'p',
        help = "Parent workspace (group:name or pins:name) to place the worktree inside as a contained child"
    )]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct WorktreeRmArgs {
    #[arg(help = "Worktree target (group:name or pins:name)")]
    pub target: String,
    #[arg(long, short = 'f', help = "Remove even with uncommitted changes")]
    pub force: bool,
    #[arg(long, help = "Preview the removal without mutating anything")]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct RmArgs {
    #[arg(help = "Workspace target (required; name it explicitly)")]
    pub target: Option<String>,
    #[arg(
        long,
        short = 'r',
        help = "Remove contained children before the workspace"
    )]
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
    #[arg(help = "Workspace target (group:name or pins:name)")]
    pub target: String,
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

    /// `worktree add` requires `--repo`: there is no cwd default,
    /// so a bare `worktree add <branch>` is a parse failure naming
    /// the missing flag on both front doors.
    #[test]
    fn worktree_add_requires_repo() {
        let failure = clap_err(&["worktree", "add", "feat"]);
        assert!(
            failure.rendered.contains("--repo"),
            "{:?}",
            failure.rendered
        );
        assert!(matches!(
            clap_cmd(&[
                "worktree",
                "add",
                "feat",
                "--repo",
                "work:api",
                "--parent",
                "work:task"
            ]),
            crate::cli_parse::Cmd::Worktree {
                cmd: crate::cli_parse::WorktreeCmd::Add(_)
            }
        ));
    }

    /// `rm`'s target is parser-optional by design: dispatch owns
    /// the diagnostic (see `cli_parse::execute`), so a bare
    /// `rm` parses to `None` on both front doors.
    #[test]
    fn rm_target_is_parser_optional() {
        match clap_cmd(&["rm"]) {
            crate::cli_parse::Cmd::Rm(a) => assert_eq!(a.target, None),
            _ => panic!("rm variant"),
        }
    }
}
