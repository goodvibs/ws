//! Hand-written root clap tree: the standalone binary's `Parser`
//! root and subcommand enums over the typed leaf argument structs
//! in [`crate::args`]. This is the single clap surface the CLI
//! parses with, front doors inspect at generation time, and
//! `ws-gen` projects into shell completions — declared once here,
//! never mirrored. Host adjustments over this tree (excluded
//! flags, completion sources, output kinds) live with the front
//! doors in `ws-surface`, not here.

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
