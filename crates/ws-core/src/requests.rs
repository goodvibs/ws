//! Typed domain requests: the transport-independent inputs of each
//! core operation.
//!
//! Front doors parse their own surfaces into these structs (the CLI
//! and Nushell transport argument types live in `ws-commands` and
//! convert here). Core operations take `&XRequest` and return concrete
//! result types — never an erased dispatch outcome.
//!
//! Every workspace target is a required qualified spelling
//! (`group:name` or `pins:name`, optional nested suffix): there is
//! no cwd default anywhere, so an operation means the same thing
//! from every directory. The one exception is `rm`, whose target
//! stays optional here so its handler owns the usage diagnostic
//! (see `removal::remove_workspace`).

use crate::types::{CompletionKind, Kind};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListRequest {
    pub group: Option<String>,
    pub kind: Option<Kind>,
}

/// The shared single-target input of `info`, `path`, and `status`
/// (and absent-identity resolution): one required qualified target
/// spelling. Transport-only surface choices (the interactive
/// `pick` flag, the absent-workspace `lenient` mode) are
/// deliberately absent: adapters pick between the strict
/// [`crate::ops::resolve_path`] and the explicitly named
/// [`crate::ops::resolve_absent_workspace_identity`] operations.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TargetRequest {
    pub target: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateRequest {
    pub target: String,
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildAddRequest {
    /// Child directory: a path relative to the parent, or a
    /// qualified target that lies inside the parent. Registration
    /// is contained-only — the stored path is always relative and
    /// strictly inside the parent workspace.
    pub target: String,
    pub parent: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildRmRequest {
    /// Child reference relative to the parent (its stored path, a
    /// nested relative path, or its name).
    pub target: String,
    pub parent: String,
    pub delete: bool,
    pub force: bool,
    pub dry_run: bool,
}

/// Where `worktree add` places the new worktree. The transport
/// `--parent` flag selects the contained placement; there is no
/// free-form destination path.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum WorktreePlacement {
    /// Sibling of the source checkout, named `<main><sep><slug>`.
    #[default]
    Default,
    /// Inside the named parent workspace, registered as a
    /// contained child (`--parent`).
    Parent(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeAddRequest {
    pub branch: String,
    pub repo: String,
    pub base: Option<String>,
    pub placement: WorktreePlacement,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorktreeRmRequest {
    pub target: String,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RmRequest {
    pub target: Option<String>,
    pub recursive: bool,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompleteRequest {
    pub kind: CompletionKind,
}
