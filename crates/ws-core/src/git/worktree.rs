//! Worktree and branch operations: registration listing, branch
//! create/delete, worktree add/remove, and branch tracking-config
//! snapshots.

use crate::context::Context;
use crate::error::{WsError, WsResult};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::exec::run;
use super::parse::parse_worktree_list;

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

pub fn worktree_list(ctx: &Context, dir: &Path) -> WsResult<Vec<WorktreeRegistration>> {
    let out = run(
        ctx,
        Some(dir),
        &["worktree", "list", "--porcelain", "-z"],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    let text = out.stdout_text();
    parse_worktree_list(&text, dir)
}

/// Parse `git worktree list --porcelain -z` output (paths canonicalized
/// when they exist on disk, as before).
/// Before/after snapshot of one branch's tracking config
/// (`branch.<branch>.{remote,merge,rebase}`), owning the
/// capture → record-after → restore-if-unchanged sequence that
/// worktree-add rollback needs. Callers state only the branch;
/// pairing before/after/current entries by key, deciding which
/// keys this run changed, and refusing to restore over external
/// drift all live here.
#[derive(Debug, Clone)]
pub struct TrackingSnapshot {
    pub(crate) branch: String,
    pub(crate) before: Vec<(String, Vec<String>)>,
    pub(crate) after: Option<Vec<(String, Vec<String>)>>,
}

impl TrackingSnapshot {
    /// Capture the branch's tracking values before this run creates
    /// or resets the branch.
    pub fn capture(ctx: &Context, dir: &Path, branch: &str) -> WsResult<Self> {
        Ok(Self {
            branch: branch.to_string(),
            before: tracking_snapshot(ctx, dir, branch)?,
            after: None,
        })
    }

    /// Record the tracking values as this run left them (after
    /// branch creation), the baseline restore is allowed to expect.
    pub fn record_after(&mut self, ctx: &Context, dir: &Path) -> WsResult<()> {
        self.after = Some(tracking_snapshot(ctx, dir, &self.branch)?);
        Ok(())
    }

    /// Restore the captured values for keys this run changed, but
    /// only while current values still equal the recorded
    /// after-state. Every pending restore is validated against
    /// current values before any of them is written: a key that
    /// drifted externally aborts with `io` naming the kept key,
    /// with all tracking configuration left exactly as found.
    /// No-op when [`TrackingSnapshot::record_after`] was never
    /// called.
    pub fn restore_if_unchanged(&self, ctx: &Context, dir: &Path) -> WsResult<()> {
        let Some(after) = &self.after else {
            return Ok(());
        };
        let current = tracking_snapshot(ctx, dir, &self.branch)?;
        // Validate all pending restores before writing any of them.
        let mut pending: Vec<(&String, &Vec<String>)> = Vec::new();
        for (key, old_values) in &self.before {
            let after_values = tracking_lookup(after, key);
            if after_values == Some(old_values) {
                continue;
            }
            if tracking_lookup(&current, key) != after_values {
                return Err(WsError::io(format!(
                    "tracking configuration changed; kept ({key})"
                )));
            }
            pending.push((key, old_values));
        }
        for (key, old_values) in pending {
            config_unset_all(ctx, dir, key)?;
            for v in old_values {
                config_add(ctx, dir, key, v)?;
            }
        }
        Ok(())
    }
}

fn tracking_lookup<'a>(entries: &'a [(String, Vec<String>)], key: &str) -> Option<&'a Vec<String>> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Snapshot `branch.<branch>.{remote,merge,rebase}` local config values.
/// A missing key (`git config` exit 1) snapshots as empty; a launch
/// failure or any other nonzero exit is an error — never silently
/// read as "no tracking configured".
fn tracking_snapshot(
    ctx: &Context,
    dir: &Path,
    branch: &str,
) -> WsResult<Vec<(String, Vec<String>)>> {
    ["remote", "merge", "rebase"]
        .iter()
        .map(|suffix| {
            let key = format!("branch.{branch}.{suffix}");
            let out = run(
                ctx,
                Some(dir),
                &["config", "--local", "--get-all", &key],
                false,
            );
            if out.success() {
                Ok((
                    key,
                    out.stdout_text().lines().map(|l| l.to_string()).collect(),
                ))
            } else if out.code == Some(1) && !out.launch_failed {
                // Exit 1 with Git actually running: the key is unset.
                Ok((key, Vec::new()))
            } else {
                Err(WsError::git_failed(format!(
                    "could not read tracking configuration ({key}): {}",
                    out.stderr_text()
                )))
            }
        })
        .collect()
}

/// Create branch `branch` pointing at `oid`.
pub fn create_branch(ctx: &Context, dir: &Path, branch: &str, oid: &str) -> WsResult<()> {
    let out = run(ctx, Some(dir), &["branch", "--", branch, oid], false);
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

/// Delete ref `reference` only if it still points at `oid` (the update is
/// a compare-and-delete, so a moved ref is refused by Git itself).
pub fn delete_ref(ctx: &Context, dir: &Path, reference: &str, oid: &str) -> WsResult<()> {
    let out = run(
        ctx,
        Some(dir),
        &["update-ref", "--no-deref", "-d", reference, oid],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

/// `git worktree add -- <target> <branch>` from the main checkout.
pub fn add_worktree(ctx: &Context, main: &Path, target: &Path, branch: &str) -> WsResult<()> {
    let out = ctx.git_runner.run(
        Some(main),
        &[
            "worktree".into(),
            "add".into(),
            "--".into(),
            target.as_os_str().into(),
            OsString::from(branch),
        ],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

fn worktree_remove_at(
    ctx: &Context,
    run_dir: &Path,
    dir: &Path,
    force: bool,
) -> Result<(), String> {
    let mut args: Vec<OsString> = vec!["worktree".into(), "remove".into()];
    if force {
        args.push("--force".into());
    }
    args.push("--".into());
    args.push(dir.as_os_str().into());
    let out = ctx.git_runner.run(Some(run_dir), &args, false);
    if out.success() {
        Ok(())
    } else {
        Err(out.stderr_text())
    }
}

/// Remove a verified linked worktree (removal): Git runs from the
/// repository common directory, which removal inspection proved is
/// this checkout's own. On failure, the Git stderr.
pub fn remove_registered_worktree(
    ctx: &Context,
    common: &Path,
    dir: &Path,
    force: bool,
) -> Result<(), String> {
    worktree_remove_at(ctx, common, dir, force)
}

/// Roll back a just-created linked worktree (worktree-add cleanup):
/// Git runs from the main checkout the add resolved. On failure,
/// the Git stderr.
pub fn remove_created_worktree(
    ctx: &Context,
    main: &Path,
    dir: &Path,
    force: bool,
) -> Result<(), String> {
    worktree_remove_at(ctx, main, dir, force)
}

/// Unset every local config value for `key`. Exit 5 ("no key") is
/// success — the values are already gone; launch failures and other
/// exits are errors.
fn config_unset_all(ctx: &Context, dir: &Path, key: &str) -> WsResult<()> {
    let out = run(
        ctx,
        Some(dir),
        &["config", "--local", "--unset-all", key],
        false,
    );
    if out.success() || (out.code == Some(5) && !out.launch_failed) {
        Ok(())
    } else {
        Err(WsError::git_failed(format!(
            "could not unset configuration ({key}): {}",
            out.stderr_text()
        )))
    }
}

/// Append one local config value for `key`.
fn config_add(ctx: &Context, dir: &Path, key: &str, value: &str) -> WsResult<()> {
    let out = run(
        ctx,
        Some(dir),
        &["config", "--local", "--add", key, value],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}
