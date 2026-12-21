//! Parsing of Git's machine-readable output: worktree lists,
//! status porcelain, and the tracked-file index.

use crate::context::Context;
use crate::error::{WsError, WsResult};
use std::path::{Path, PathBuf};

use super::exec::read_or_err;

/// One entry of `git worktree list --porcelain`, parsed into typed
/// facts so callers never re-interpret raw porcelain fields.
#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeRegistration {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Full branch ref (e.g. `refs/heads/main`), or `None` for a
    /// detached HEAD.
    pub branch_ref: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}

impl WorktreeRegistration {
    /// Whether two registrations describe the same worktree state:
    /// same path, HEAD, branch, detached/locked/prunable facts.
    pub fn same_registration(&self, other: &Self) -> bool {
        self.path == other.path
            && self.head == other.head
            && self.branch_ref == other.branch_ref
            && self.detached == other.detached
            && self.locked == other.locked
            && self.prunable == other.prunable
    }
}

/// Whether two registration lists are elementwise the same
/// registrations in the same order.
pub fn same_registrations(a: &[WorktreeRegistration], b: &[WorktreeRegistration]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same_registration(y))
}

pub(crate) fn parse_worktree_list(text: &str, dir: &Path) -> WsResult<Vec<WorktreeRegistration>> {
    let mut result = Vec::new();
    for block in text.split("\0\0") {
        if block.is_empty() {
            continue;
        }
        let fields: Vec<String> = block.split('\0').map(|s| s.to_string()).collect();
        let first = fields.first().cloned().unwrap_or_default();
        let Some(rest) = first.strip_prefix("worktree ") else {
            return Err(WsError::git_failed(format!(
                "invalid git worktree list at {}",
                dir.display()
            )));
        };
        let p = PathBuf::from(rest);
        let path = std::fs::canonicalize(&p).unwrap_or(p);
        let field = |prefix: &str| {
            fields
                .iter()
                .find_map(|f| f.strip_prefix(prefix))
                .map(|v| v.to_string())
        };
        result.push(WorktreeRegistration {
            head: field("HEAD "),
            branch_ref: field("branch "),
            detached: fields.iter().any(|f| f == "detached"),
            locked: fields
                .iter()
                .any(|f| f == "locked" || f.starts_with("locked ")),
            prunable: fields
                .iter()
                .any(|f| f == "prunable" || f.starts_with("prunable ")),
            path,
        });
    }
    Ok(result)
}

/// One tracked index entry from `git ls-files --stage -z`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedFile {
    /// Index mode (`100644`, `160000` for a submodule, …).
    pub mode: String,
    /// Repository-relative path joined onto the checkout directory.
    pub path: PathBuf,
}

impl TrackedFile {
    /// Whether this entry is a submodule (gitlink, index mode `160000`).
    /// The raw mode stays on the struct for diagnostics; removal policy
    /// asks this predicate instead of comparing mode strings itself.
    pub fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// Tracked files with index modes, parsed once here so cleanliness
/// policy never re-reads raw `ls-files` rows.
pub fn tracked_files(ctx: &Context, dir: &Path) -> WsResult<Vec<TrackedFile>> {
    let text = read_or_err(ctx, dir, &["ls-files", "--stage", "-z"])?;
    let mut out = Vec::new();
    for row in text.split('\0').filter(|r| !r.is_empty()) {
        let (meta, name) = row.split_once('\t').unwrap_or((row, ""));
        let mode = meta.split(' ').next().unwrap_or("").to_string();
        out.push(TrackedFile {
            mode,
            path: dir.join(name),
        });
    }
    Ok(out)
}

/// One entry of NUL-separated porcelain v1 status.
#[derive(Debug, Clone, PartialEq)]
pub struct PorcelainEntry {
    /// Two-column XY code (`??`, ` M`, `A `, …).
    pub code: String,
    /// Repository-relative path (renames are disabled, so there is
    /// never a second path field).
    pub path: String,
}

impl PorcelainEntry {
    pub fn is_untracked(&self) -> bool {
        self.code == "??"
    }

    /// The entry as a porcelain row (`XY path`), for diagnostics.
    pub fn row(&self) -> String {
        format!("{} {}", self.code, self.path)
    }
}

/// Porcelain v1 status entries, parsed once here so cleanliness
/// policy never re-reads raw status rows.
pub fn porcelain_status(ctx: &Context, dir: &Path) -> WsResult<Vec<PorcelainEntry>> {
    let text = read_or_err(
        ctx,
        dir,
        &[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    let mut out = Vec::new();
    for row in text.split('\0').filter(|r| !r.is_empty()) {
        let (code, path) = if row.len() >= 3 {
            (row[..2].to_string(), row[3..].to_string())
        } else {
            (row.to_string(), String::new())
        };
        out.push(PorcelainEntry { code, path });
    }
    Ok(out)
}

pub(crate) fn parse_status_porcelain(text: &str) -> (Option<String>, i64, i64, i64) {
    let mut branch = None;
    let mut ahead: i64 = 0;
    let mut behind: i64 = 0;
    let mut changes: i64 = 0;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# branch.head ") {
            branch = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
            let parts: Vec<&str> = rest.split(' ').collect();
            if parts.len() >= 2 {
                ahead = parts[0].trim_start_matches('+').parse().unwrap_or(0);
                behind = parts[1].trim_start_matches('-').parse().unwrap_or(0);
            }
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            changes += 1;
        }
    }
    (branch, ahead, behind, changes)
}
