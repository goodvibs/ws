//! Hand-written root clap tree: the standalone binary's `Parser`
//! root and subcommand enums over the typed leaf argument structs
//! in [`crate::args`]. This is the single clap surface the CLI
//! parses with, the Nushell bridge inspects at build time, and
//! `ws-gen` projects into shell completions — declared once here,
//! never mirrored.

#[derive(Debug, PartialEq, clap::Parser)]
#[command(name = "ws", version, arg_required_else_help = true, term_width = 100)]
pub struct Cli {
    #[arg(long, global = true, help = "Emit one JSON value on stdout")]
    pub json: bool,
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Debug, PartialEq, clap::Subcommand)]
pub enum Cmd {
    #[command(name = "list", about = "List discovered workspaces")]
    List(crate::args::ListArgs),
    #[command(name = "info", about = "Inspect a workspace and its children")]
    Info(crate::args::InfoArgs),
    #[command(
        name = "path",
        about = "Resolve a workspace target to its canonical path"
    )]
    Path(crate::args::PathArgs),
    #[command(name = "create", about = "Create a new workspace directory")]
    Create(crate::args::CreateArgs),
    #[command(name = "child", about = "Manage child workspaces")]
    Child {
        #[command(subcommand)]
        cmd: ChildCmd,
    },
    #[command(name = "worktree", about = "Manage git worktrees")]
    Worktree {
        #[command(subcommand)]
        cmd: WorktreeCmd,
    },
    #[command(
        name = "rm",
        about = "Remove a workspace with child and repository guardrails",
        after_long_help = "Removing a workspace consumes its ordinary contents, including\nunregistered directories inside it; registered children are checked."
    )]
    Rm(crate::args::RmArgs),
    #[command(
        name = "status",
        about = "Show structured git status for a workspace and children"
    )]
    Status(crate::args::StatusArgs),
    #[command(
        name = "doctor",
        about = "Run health checks on configuration and workspaces"
    )]
    Doctor(crate::args::DoctorArgs),
    #[command(
        name = "complete",
        about = "Completion candidates for shells (hidden data source)",
        hide = true
    )]
    Complete(crate::args::CompleteArgs),
}

#[derive(Debug, PartialEq, clap::Subcommand)]
pub enum ChildCmd {
    #[command(name = "add", about = "Attach an existing directory as a child")]
    Add(crate::args::ChildAddArgs),
    #[command(
        name = "rm",
        about = "Detach (and optionally delete) a child workspace"
    )]
    Rm(crate::args::ChildRmArgs),
}

#[derive(Debug, PartialEq, clap::Subcommand)]
pub enum WorktreeCmd {
    #[command(name = "add", about = "Create a linked git worktree")]
    Add(crate::args::WorktreeAddArgs),
    #[command(name = "rm", about = "Remove a linked git worktree (branch kept)")]
    Rm(crate::args::WorktreeRmArgs),
}

/// Host-supplied Nushell overlay data for the compile-time bridge:
/// the adjustments the plugin surface needs on top of the clap tree
/// (excluded flags, completion sources, output kinds). Plain data —
/// `ws-commands` must not depend on `nu-bridge-build`; the build
/// script in `ws-nu` and the generator in `ws-gen` map it onto
/// `nu_bridge_build::Overlays`. Every entry is validated against the
/// inspected tree at build time; a stale entry fails the build.
pub struct NuOverlayData {
    /// Global flag ids hidden from the plugin (the `--json` CLI
    /// global stays CLI-only; the plugin returns native values).
    pub exclude_global_flags: &'static [&'static str],
    /// `(cli path, arg id)` flags hidden from the plugin surface
    /// (terminal-only interactions the plugin cannot perform).
    pub exclude_flags: &'static [(&'static str, &'static str)],
    /// CLI command paths omitted from the plugin entirely.
    pub exclude_commands: &'static [&'static str],
    /// `(cli path, arg id, completion tag)` dynamic-completion
    /// sources resolved through `ws-core-complete` shell-side.
    pub completions: &'static [(&'static str, &'static str, &'static str)],
    /// `(cli path, is_text)` output-kind overrides.
    pub output_kinds: &'static [(&'static str, bool)],
}

/// The `ws` Nushell overlay (see [`NuOverlayData`]).
pub const NU_OVERLAYS: NuOverlayData = NuOverlayData {
    exclude_global_flags: &["json"],
    exclude_flags: &[("path", "pick"), ("path", "lenient")],
    exclude_commands: &[],
    completions: &[
        ("list", "group", "groups"),
        ("list", "kind", "kinds"),
        ("info", "target", "targets"),
        ("path", "target", "targets"),
        ("create", "target", "groups"),
        ("child add", "target", "targets"),
        ("child add", "parent", "targets"),
        ("child rm", "target", "targets"),
        ("child rm", "parent", "targets"),
        ("worktree add", "repo", "targets"),
        ("worktree add", "parent", "targets"),
        ("worktree rm", "target", "targets"),
        ("rm", "target", "targets"),
        ("status", "target", "targets"),
    ],
    output_kinds: &[("path", true)],
};

/// Plugin command-name prefix: registration forms
/// `ws-core-<slug>` per leaf, and `ws-gen` formats wrapper calls
/// with the same rule.
pub const PLUGIN_PREFIX: &str = "ws-core-";
