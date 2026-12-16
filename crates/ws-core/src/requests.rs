//! Typed domain requests: the transport-independent inputs of each
//! core operation.
//!
//! Front doors parse their own surfaces into these structs (the CLI
//! and Nushell transport argument types live in `ws-commands` and
//! convert here). Core operations take `&XRequest` and return concrete
//! result types — never an erased dispatch outcome.

use crate::types::{CompletionKind, Kind};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListRequest {
    pub group: Option<String>,
    pub kind: Option<Kind>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InfoRequest {
    pub target: Option<String>,
}

/// Path resolution inputs. The interactive `pick` flag and the
/// absent-workspace (`lenient`) mode are adapter-owned surface
/// choices, deliberately absent here: adapters pick between the
/// strict [`crate::ops::resolve_path`] and the explicitly named
/// [`crate::ops::resolve_absent_workspace_identity`] operations.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PathRequest {
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateRequest {
    pub name_or_path: String,
    pub group: Option<String>,
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildAddRequest {
    pub target: String,
    pub parent: Option<String>,
    pub owned: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildRmRequest {
    pub target: String,
    pub parent: Option<String>,
    pub delete: bool,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeAddRequest {
    pub branch: String,
    pub repo: Option<String>,
    pub base: Option<String>,
    pub dest: Option<String>,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorktreeRmRequest {
    pub target: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatusRequest {
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DoctorRequest {}

#[derive(Debug, Clone, PartialEq)]
pub struct CompleteRequest {
    pub kind: CompletionKind,
}
