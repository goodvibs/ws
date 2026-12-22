//! Checkout inspection and read-only queries: kind classification,
//! verified-removal inspection, status/health summaries, and small
//! predicates over the main repository.

use crate::context::Context;
use crate::error::{WsError, WsResult};
use crate::paths;
use crate::types::Kind;
use std::path::{Path, PathBuf};

use super::exec::run;
use super::parse::{parse_status_porcelain, same_registrations, WorktreeRegistration};
use super::worktree::worktree_list;

pub fn git_line(ctx: &Context, dir: &Path, args: &[&str]) -> WsResult<String> {
    let out = run(ctx, Some(dir), args, false);
    if !out.success() {
        let detail = out.stderr_text();
        return Err(WsError::git_failed(if detail.is_empty() {
            format!(
                "git {} failed with status {}",
                args.join(" "),
                out.code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into())
            )
        } else {
            detail
        }));
    }
    let text = out.stdout_text();
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_string())
}

pub fn has_ref(ctx: &Context, dir: &Path, reference: &str) -> WsResult<bool> {
    let out = run(
        ctx,
        Some(dir),
        &["show-ref", "--verify", "--quiet", "--", reference],
        false,
    );
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(WsError::git_failed(out.stderr_text())),
    }
}

pub fn rev_parse_commit(ctx: &Context, dir: &Path, rev: &str) -> WsResult<String> {
    git_line(
        ctx,
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )
}

/// Canonical absolute path for a repo-relative Git path expression.
pub fn git_path(ctx: &Context, dir: &Path, expr: &str) -> WsResult<PathBuf> {
    let s = git_line(ctx, dir, &["rev-parse", "--path-format=absolute", expr])?;
    let p = PathBuf::from(s);
    Ok(std::fs::canonicalize(&p).unwrap_or(p))
}

pub fn is_inside_work_tree(ctx: &Context, dir: &Path) -> bool {
    match git_line(ctx, dir, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(v) => v == "true",
        Err(_) => false,
    }
}

/// The main checkout directory for any checkout inside the repository.
/// Add-source resolution only: it answers "which main checkout does
/// this source belong to" for `add-worktree`. It does not prove
/// removal membership — that is [`inspect_checkout`]'s question.
pub fn resolve_main_repo(ctx: &Context, repo_dir: &Path) -> WsResult<PathBuf> {
    if !is_inside_work_tree(ctx, repo_dir) {
        return Err(WsError::git_refused(format!(
            "not a git repository worktree: {}",
            repo_dir.display()
        )));
    }
    let common = git_path(ctx, repo_dir, "--git-common-dir")?;
    if common.file_name().map(|n| n == ".git").unwrap_or(false) {
        let main = common
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        Ok(std::fs::canonicalize(&main).unwrap_or(main))
    } else {
        let top = git_line(ctx, repo_dir, &["rev-parse", "--show-toplevel"])?;
        let p = PathBuf::from(top);
        Ok(std::fs::canonicalize(&p).unwrap_or(p))
    }
}

/// `origin` if present, else the only remote, else none.
pub fn remote_name(ctx: &Context, dir: &Path) -> WsResult<Option<String>> {
    let text = git_line(ctx, dir, &["remote"])?;
    let remotes: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    if remotes.contains(&"origin") {
        Ok(Some("origin".to_string()))
    } else if remotes.len() == 1 {
        Ok(Some(remotes[0].to_string()))
    } else {
        Ok(None)
    }
}

/// Classify a directory by its `.git` entry: directory → main repo,
/// file → linked worktree, absent → plain directory, absent directory
/// itself → missing.
pub fn detect_kind(dir: &Path) -> Kind {
    match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        _ => return Kind::Missing,
    }
    match std::fs::metadata(dir.join(".git")) {
        Ok(m) if m.is_dir() => Kind::Repo,
        Ok(m) if m.is_file() => Kind::Worktree,
        _ => Kind::Default,
    }
}

/// Effective kind for removal: a plain directory that is itself a bare
/// repository administrative directory counts as a repo; a non-bare
/// administrative directory is refused outright.
pub fn effective_kind(ctx: &Context, dir: &Path, kind: Kind) -> WsResult<Kind> {
    if kind != Kind::Default {
        return Ok(kind);
    }
    let is_file = |p: PathBuf| std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false);
    let is_dir = |p: PathBuf| std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false);
    if is_file(dir.join("HEAD")) && is_dir(dir.join("objects")) && is_dir(dir.join("refs")) {
        let bare = git_line(ctx, dir, &["rev-parse", "--is-bare-repository"])?;
        if bare == "true" {
            return Ok(Kind::Repo);
        }
        return Err(WsError::git_refused(format!(
            "refusing to remove a Git administrative directory: ({})",
            dir.display()
        )));
    }
    Ok(Kind::Default)
}

/// Removal classification as one step: filesystem detection followed
/// by the effective-kind adjustment (bare-administrative promotion,
/// non-bare-administrative refusal). Removal callers must not
/// sequence [`detect_kind`] into [`effective_kind`] themselves; this
/// is the only classification removal policy consumes. Record
/// surfaces (`list`/`info`) deliberately keep using `detect_kind`
/// alone — their kind is the detected checkout shape, not the
/// removal-effective one.
pub fn classify_checkout(ctx: &Context, dir: &Path) -> WsResult<Kind> {
    effective_kind(ctx, dir, detect_kind(dir))
}

/// The `.git` entry is a directory or regular file, or absent without
/// being a symlink — anything else is unexpected Git metadata.
pub fn dotgit_type_ok(dir: &Path) -> bool {
    match std::fs::metadata(dir.join(".git")) {
        Ok(md) => md.is_dir() || md.is_file(),
        Err(_) => std::fs::symlink_metadata(dir.join(".git"))
            .map(|md| !md.file_type().is_symlink())
            .unwrap_or(true),
    }
}

#[derive(Debug)]
pub enum BacklinkProblem {
    /// The `gitdir` backlink file could not be read because it is absent.
    Missing(String),
    /// The backlink file exists but could not be read as text.
    Unreadable(String),
    /// The backlink resolves somewhere other than `<dir>/.git`.
    Mismatch(String),
}

/// Verify a linked worktree's `gitdir` backlink points at `<dir>/.git`.
pub fn verify_worktree_backlink(admin: &Path, dir: &Path) -> Result<(), BacklinkProblem> {
    let text = std::fs::read_to_string(admin.join("gitdir")).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BacklinkProblem::Missing(e.to_string())
        } else {
            BacklinkProblem::Unreadable(e.to_string())
        }
    })?;
    let joined = paths::absolutize_lexical(Path::new(text.trim()), admin);
    let resolved = std::fs::canonicalize(&joined).unwrap_or(joined);
    let expected = dir.join(".git");
    let expected_resolved = std::fs::canonicalize(&expected).unwrap_or(expected);
    if resolved != expected_resolved {
        return Err(BacklinkProblem::Mismatch(text.trim().to_string()));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct CheckoutInspection {
    pub common: PathBuf,
    pub admin: PathBuf,
    pub members: Vec<WorktreeRegistration>,
}

impl CheckoutInspection {
    /// Whether this (fresh) inspection still describes the baseline
    /// checkout: same common/admin paths, and the fresh registration
    /// list equals the baseline's once `done` paths (already removed
    /// by this run) are excluded from the baseline side. Direction
    /// matters — filtering the baseline is what makes a `done` path
    /// reappearing in the fresh list a mismatch, not a pass.
    pub fn matches_baseline(&self, baseline: &CheckoutInspection, done: &[PathBuf]) -> bool {
        if self.common != baseline.common || self.admin != baseline.admin {
            return false;
        }
        let expected: Vec<_> = baseline
            .members
            .iter()
            .filter(|m| !done.contains(&m.path))
            .cloned()
            .collect();
        same_registrations(&self.members, &expected)
    }
}

/// Validate that `dir` is a registered checkout of the given kind:
/// exact common/admin paths, exactly one registration, linked-worktree
/// backlink soundness, and no locked/prunable registration. This is
/// the verified-removal question ("is this exact directory a
/// registered member, safe to remove?"), distinct from add-source
/// resolution in [`resolve_main_repo`].
pub fn inspect_checkout(
    ctx: &Context,
    dir: &Path,
    kind: Kind,
) -> WsResult<Option<CheckoutInspection>> {
    if !kind.is_checkout() {
        return Ok(None);
    }
    let common = git_path(ctx, dir, "--git-common-dir")?;
    let admin = git_path(ctx, dir, "--absolute-git-dir")?;
    let bare = kind == Kind::Repo && common == dir;
    let top = if bare {
        dir.to_path_buf()
    } else {
        git_path(ctx, dir, "--show-toplevel")?
    };
    let members = worktree_list(ctx, &common)?;
    let own: Vec<&WorktreeRegistration> = members.iter().filter(|m| m.path == dir).collect();
    if dir != top || own.len() != 1 {
        return Err(WsError::git_refused(format!(
            "not a registered Git ({}): ({})",
            kind.as_str(),
            dir.display()
        )));
    }
    if kind == Kind::Worktree {
        let expected_parent = common.join("worktrees");
        if admin == common || admin.parent() != Some(expected_parent.as_path()) {
            return Err(WsError::git_refused(format!(
                "not a linked git worktree: ({})",
                dir.display()
            )));
        }
        match verify_worktree_backlink(&admin, dir) {
            Ok(()) => {}
            Err(BacklinkProblem::Missing(e) | BacklinkProblem::Unreadable(e)) => {
                return Err(WsError::git_refused(format!(
                    "broken Git worktree backlink: ({}): {e}",
                    dir.display()
                )));
            }
            Err(BacklinkProblem::Mismatch(_)) => {
                return Err(WsError::git_refused(format!(
                    "broken Git worktree backlink: ({})",
                    dir.display()
                )));
            }
        }
        if own[0].locked || own[0].prunable {
            return Err(WsError::git_refused(format!(
                "locked or prunable worktree cannot be removed: ({})",
                dir.display()
            )));
        }
    } else {
        let dotgit = dir.join(".git");
        let dotgit_resolved = std::fs::canonicalize(&dotgit).unwrap_or(dotgit);
        if (!bare && common != dotgit_resolved) || admin != common {
            return Err(WsError::git_refused(format!(
                "unexpected Git common directory for main repository: ({})",
                dir.display()
            )));
        }
    }
    Ok(Some(CheckoutInspection {
        common,
        admin,
        members,
    }))
}

// ---------------------------------------------------------------------------
// Typed operations: argv construction and output parsing live here so
// callers state policy only.

/// `git init -b main` in a freshly created workspace directory.
pub fn init_repo(ctx: &Context, dir: &Path) -> WsResult<()> {
    let out = run(ctx, Some(dir), &["init", "-b", "main"], false);
    if !out.success() {
        return Err(WsError::git_failed(format!(
            "git init failed: {}",
            out.stderr_text()
        )));
    }
    Ok(())
}

/// True when Git itself accepts `branch` as a branch name (and echoes it).
pub fn check_ref_format(ctx: &Context, dir: &Path, branch: &str) -> bool {
    let out = run(
        ctx,
        Some(dir),
        &["check-ref-format", "--branch", branch],
        false,
    );
    out.success() && out.stdout_text().trim_end_matches('\n') == branch
}

/// True when `reference` currently exists as a symbolic ref.
pub fn symbolic_ref_exists(ctx: &Context, dir: &Path, reference: &str) -> bool {
    run(
        ctx,
        Some(dir),
        &["symbolic-ref", "--quiet", reference],
        false,
    )
    .success()
}

/// Parsed `git status --porcelain=v2 --branch --ahead-behind` for one row.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusInfo {
    pub branch: Option<String>,
    pub dirty: Option<bool>,
    pub changes: Option<i64>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub error: Option<String>,
}

pub fn status_info(ctx: &Context, dir: &Path, kind: Kind) -> StatusInfo {
    if !kind.is_checkout() {
        return StatusInfo {
            branch: None,
            dirty: Some(false),
            changes: Some(0),
            ahead: Some(0),
            behind: Some(0),
            error: None,
        };
    }
    let out = run(
        ctx,
        Some(dir),
        &["status", "--porcelain=v2", "--branch", "--ahead-behind"],
        true,
    );
    if !out.success() {
        return StatusInfo {
            branch: None,
            dirty: None,
            changes: None,
            ahead: None,
            behind: None,
            error: Some(format!(
                "git status failed at {} (exit {}): {}",
                dir.display(),
                out.code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into()),
                out.stderr_text()
            )),
        };
    }
    let (branch, ahead, behind, changes) = parse_status_porcelain(&out.stdout_text());
    StatusInfo {
        dirty: Some(changes > 0),
        changes: Some(changes),
        ahead: Some(ahead),
        behind: Some(behind),
        branch,
        error: None,
    }
}

/// Doctor's per-directory Git health issue, if any. Reuses the same
/// checkout facts as removal inspection (inside-work-tree, admin dir,
/// worktree backlink) instead of re-deriving them.
pub fn health_error(ctx: &Context, dir: &Path, kind: Kind) -> Option<String> {
    let out = run(
        ctx,
        Some(dir),
        &["rev-parse", "--is-inside-work-tree"],
        true,
    );
    if !out.success() {
        return Some(out.stderr_text());
    }
    if out.stdout_text().trim() != "true" {
        return Some("not inside a work tree".to_string());
    }
    if kind != Kind::Worktree {
        return None;
    }
    let admin = match git_path(ctx, dir, "--absolute-git-dir") {
        Ok(p) => p,
        Err(e) => return Some(e.message),
    };
    if !admin.join("commondir").exists() {
        return None;
    }
    if !admin.join("gitdir").is_file() {
        return Some("missing or invalid worktree backlink".to_string());
    }
    match verify_worktree_backlink(&admin, dir) {
        Ok(()) => None,
        Err(BacklinkProblem::Mismatch(text)) => {
            Some(format!("worktree backlink points elsewhere: {text}"))
        }
        // Read failures after the is_file gate report nothing.
        Err(_) => None,
    }
}
