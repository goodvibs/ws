//! Move: rename a workspace to a new qualified target — another
//! group, another name, or inside another workspace as a contained
//! child. Both spellings are exact qualified targets (`group:name`,
//! optional nested suffix); there is no path or bare-name form, and
//! `config.toml` is never edited.
//!
//! Structure mirrors removal's plan/preflight/execute shape:
//! - *Plan* — parse and validate both targets, inventory the moved
//!   subtree's registered graph, and derive the Git repair pass and
//!   manifest edits. Nothing mutates while planning; `--dry-run`
//!   projects the plan and stops.
//! - *Execute* — under the writer lock the plan is rebuilt (fresh
//!   identities and snapshots), then: `fs::rename`, a Git repair pass
//!   (`git worktree repair` with explicit post-move paths from each
//!   affected main), and manifest detach/register edits. The rename
//!   is the point of no return; failures after it report `partial`
//!   with a completed-steps ledger and the recovery action, never a
//!   fake rollback across filesystem, Git, and manifests.
//!
//! Mechanics are rename-only: a cross-device move is refused in
//! preflight. The moved root's own `.ws.toml` is never rewritten —
//! its child paths are relative and stay consistent at any depth.

use crate::config::{load_config, Config};
use crate::context::Context;
use crate::discovery::{parse_qualified_target, select_target};
use crate::error::{WsError, WsResult};
use crate::git;
use crate::manifest::{self, ChildEntry};
use crate::paths;
use crate::removal::{known_workspace_entries, protect};
use crate::requests::MoveRequest;
use crate::types::{MoveOutcome, MovePreview, MoveResult};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Plan.

/// The source's registration in its nearest registering ancestor
/// workspace's manifest, when one exists.
pub(crate) struct SourceParent {
    /// Canonical ancestor directory holding the manifest.
    pub(crate) canonical: PathBuf,
    /// Stored raw path of the source entry.
    pub(crate) raw_path: String,
    /// Manifest snapshot taken at plan build; detach is checked
    /// against it so a registration changed since planning refuses
    /// instead of detaching whatever is there now.
    pub(crate) snapshot: manifest::Snapshot,
}

/// One `git worktree repair` invocation: run from the post-move main
/// checkout over the post-move linked worktree paths.
struct Repair {
    main_new: PathBuf,
    worktrees_new: Vec<PathBuf>,
}

struct MovePlan {
    source: String,
    dest: String,
    source_fs: PathBuf,
    dest_fs: PathBuf,
    dest_entry: PathBuf,
    dest_parent_entry: PathBuf,
    dest_parent_fs: PathBuf,
    dest_base: String,
    source_parent: Option<SourceParent>,
    register_in_dest_parent: bool,
    repairs: Vec<Repair>,
    repair_lines: Vec<String>,
    manifest_edit_lines: Vec<String>,
}

// ---------------------------------------------------------------------------
// Helpers.

fn same_device(a: u64, b: u64) -> bool {
    a == b
}

/// Refuse a cross-device rename before anything mutates: `mv`
/// renames, it never copies.
fn check_same_device(
    src_parent: &Path,
    dst_parent: &Path,
    source: &str,
    dest: &str,
) -> WsResult<()> {
    let (Some(s), Some(d)) = (
        paths::identity_of(src_parent),
        paths::identity_of(dst_parent),
    ) else {
        return Err(WsError::io(format!(
            "cannot inspect move parents ({}) and ({})",
            src_parent.display(),
            dst_parent.display()
        )));
    };
    if !same_device(s.dev, d.dev) {
        return Err(WsError::io(format!(
            "refusing cross-device move {source} -> {dest}: parents ({}) and ({}) are on different filesystems; rename cannot cross devices and mv never copies",
            src_parent.display(),
            dst_parent.display()
        )));
    }
    Ok(())
}

/// The pre-move path mapped to its post-move location: paths inside
/// the moved tree shift by the rename; everything else is unchanged.
fn map_path(plan_source: &Path, plan_dest: &Path, old: &Path) -> PathBuf {
    if old == plan_source || paths::strictly_contains(plan_source, old) {
        match old.strip_prefix(plan_source) {
            Ok(rel) => plan_dest.join(rel),
            Err(_) => old.to_path_buf(),
        }
    } else {
        old.to_path_buf()
    }
}

/// The physical slot an entry spelling occupies, without following
/// its final component: canonical parent + basename. Two spellings
/// of the same directory compare equal here only when neither relies
/// on a final-component symlink — the distinction `absent_entry_identity`
/// cannot make (it canonicalizes existing entries outright).
fn physical_slot(entry: &Path) -> PathBuf {
    match (entry.file_name(), entry.parent()) {
        (Some(name), Some(parent)) => match std::fs::canonicalize(parent) {
            Ok(canon_parent) => canon_parent.join(name),
            Err(_) => entry.to_path_buf(),
        },
        _ => entry.to_path_buf(),
    }
}

/// Segments of a qualified entry below its group root
/// (`work:task/api` → `["task", "api"]`).
fn target_segments(root: &Path, entry: &Path) -> Vec<String> {
    match entry.strip_prefix(root) {
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Refuse symlink intermediate segments strictly below the group
/// root in a qualified spelling. Following one would let the
/// target escape the group root (or land in another root's tree)
/// while the spelling still claims group membership. The root
/// itself may be a symlink — walking starts below it. Shared with
/// nested `create`, which has the same escape hatch.
pub(crate) fn refuse_symlink_intermediates(
    root: &Path,
    segments: &[String],
    spelling: &str,
) -> WsResult<()> {
    let mut prefix = root.to_path_buf();
    for seg in segments.iter().take(segments.len().saturating_sub(1)) {
        prefix.push(seg);
        if let Ok(md) = std::fs::symlink_metadata(&prefix) {
            if md.file_type().is_symlink() {
                return Err(WsError::invalid_path(format!(
                    "refusing to follow symlink intermediate ({}) in target {spelling}; the target must stay inside the group root itself",
                    prefix.display()
                )));
            }
        }
    }
    Ok(())
}

/// Post-rename failure: the directory has moved, so report `partial`
/// with the completed-steps ledger and the recovery action instead
/// of pretending the move did not happen.
fn partial_after_move(cause: WsError, done: &[String], recovery: String) -> WsError {
    WsError::partial_with_message(
        cause,
        format!(
            "move partially completed ({}); recovery: {}",
            done.join("; "),
            recovery
        ),
        Vec::new(),
        Vec::new(),
        None,
    )
}

// ---------------------------------------------------------------------------
// Subtree inventory (bounded by the registered graph, like removal).

/// Collect canonical directories of the registered graph rooted at
/// `root`: the root, its contained registered children recursively,
/// and known scan entries physically inside the tree. Missing
/// registered children do not block a move (relative manifests stay
/// consistent at the new location) and are not collected.
fn collect_subtree(cfg: &Config, source_fs: &Path) -> WsResult<Vec<PathBuf>> {
    let mut visited: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = Vec::new();
    visit(source_fs, &mut stack, &mut visited)?;
    for known in known_workspace_entries(cfg)? {
        let Some(canon) = &known.canonical else {
            continue;
        };
        if canon.as_path() != source_fs && !paths::strictly_contains(source_fs, canon) {
            continue;
        }
        // An entry spelled outside the moved tree (an alias in some
        // group) that resolves inside it would dangle after the
        // rename: refuse until the alias is unlinked or retargeted.
        // The entry's physical slot (canonical parent + basename,
        // final component not followed) equals its canonical target
        // only when the entry truly lives there; a symlink alias's
        // slot is the alias path itself, which differs.
        let slot = physical_slot(&known.entry);
        if slot != *canon {
            return Err(WsError::protected(format!(
                "refusing to move ({}) containing known workspace entry ({}) spelled outside the moved tree; unlink or retarget that entry first",
                source_fs.display(),
                known.entry.display()
            )));
        }
        if !visited.contains(canon) {
            visit(canon, &mut stack, &mut visited)?;
        }
    }
    Ok(visited)
}

fn visit(dir: &Path, stack: &mut Vec<PathBuf>, visited: &mut Vec<PathBuf>) -> WsResult<()> {
    if stack.contains(&dir.to_path_buf()) {
        let mut chain: Vec<String> = stack.iter().map(|p| p.display().to_string()).collect();
        chain.push(dir.display().to_string());
        return Err(WsError::ownership(format!(
            "ownership cycle: ({})",
            chain.join(" -> ")
        )));
    }
    if visited.contains(&dir.to_path_buf()) {
        return Ok(());
    }
    stack.push(dir.to_path_buf());
    visited.push(dir.to_path_buf());
    let snapshot = manifest::Snapshot::take(dir)?;
    let parent_entry = paths::EntryPath::new(dir.to_path_buf());
    let parent_canonical = paths::CanonicalPath::new(dir.to_path_buf());
    for edge in snapshot.children()? {
        visit_child(&parent_entry, &parent_canonical, &edge, stack, visited)?;
    }
    stack.pop();
    Ok(())
}

fn visit_child(
    parent_entry: &paths::EntryPath,
    parent_canonical: &paths::CanonicalPath,
    edge: &ChildEntry,
    stack: &mut Vec<PathBuf>,
    visited: &mut Vec<PathBuf>,
) -> WsResult<()> {
    // Containment is re-derived, never trusted from the stored path.
    manifest::assert_contained(parent_entry, parent_canonical, &edge.child)?;
    if edge.child.missing {
        return Ok(());
    }
    // Never recurse through a symlink child: its manifest and Git
    // state belong to the target's own registration, not this tree.
    if paths::is_symlink_entry(&edge.entry) {
        return Ok(());
    }
    let Ok(child_fs) = std::fs::canonicalize(&edge.entry) else {
        return Ok(());
    };
    if !child_fs.is_dir() {
        return Ok(());
    }
    visit(&child_fs, stack, visited)
}

// ---------------------------------------------------------------------------
// Git inventory.

fn check_member(member: &git::WorktreeRegistration) -> WsResult<PathBuf> {
    if member.prunable {
        return Err(WsError::git_refused(format!(
            "refusing to move with prunable worktree registration ({}); prune or repair it first (git worktree prune)",
            member.path.display()
        )));
    }
    if member.locked {
        return Err(WsError::git_refused(format!(
            "refusing to move with locked worktree ({}); unlock it first (git worktree unlock)",
            member.path.display()
        )));
    }
    std::fs::canonicalize(&member.path).map_err(|e| {
        WsError::git_refused(format!(
            "linked worktree registration does not resolve ({}): {e}",
            member.path.display()
        ))
    })
}

/// The main checkout directory for a verified common dir: the parent
/// of a `.git` directory, or the bare repository directory itself
/// when the common dir is the bare repo.
fn main_dir(common: &Path) -> PathBuf {
    if common.file_name().is_some_and(|n| n == ".git") {
        common
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| common.to_path_buf())
    } else {
        common.to_path_buf()
    }
}

/// Derive the repair pass from the subtree inventory: for every main
/// checkout that is moving or has a linked worktree moving, record
/// the post-move `git worktree repair` invocation. Checkouts are
/// validated with `inspect_checkout`, which refuses separate-gitdir
/// and submodule checkouts (their `admin` is not under
/// `common/worktrees/`) and broken backlinks. Only registration
/// pairs where the main or the member actually moves enter the
/// pass — and only those pairs are checked for locked/prunable
/// state, so an unrelated stationary sibling never blocks a move.
fn git_repairs(
    ctx: &Context,
    nodes: &[PathBuf],
    source_fs: &Path,
    dest_fs: &Path,
) -> WsResult<Vec<Repair>> {
    // main_old (canonical) -> member_old (canonical) pairs that move.
    let mut pairs: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut mains_checked: HashSet<PathBuf> = HashSet::new();
    for node in nodes {
        if !git::dotgit_type_ok(node) {
            return Err(WsError::git_refused(format!(
                "unexpected .git entry at ({})",
                node.display()
            )));
        }
        let kind = git::classify_checkout(ctx, node)?;
        if !kind.is_checkout() {
            continue;
        }
        let insp = git::inspect_checkout(ctx, node, kind)?.ok_or_else(|| {
            WsError::git_refused(format!(
                "not a registered Git checkout: ({})",
                node.display()
            ))
        })?;
        let main_old = main_dir(&insp.common);
        if !mains_checked.insert(main_old.clone()) {
            continue;
        }
        let main_moves = map_path(source_fs, dest_fs, &main_old) != main_old;
        for member in &insp.members {
            let member_fs = std::fs::canonicalize(&member.path).ok();
            if member_fs.as_deref() == Some(main_old.as_path()) || member.path == main_old {
                continue;
            }
            let member_inside = member_fs
                .as_ref()
                .is_some_and(|p| p == source_fs || paths::strictly_contains(source_fs, p))
                || paths::contains(source_fs, &member.path);
            if !main_moves && !member_inside {
                continue;
            }
            // A pair that moves: locked/prunable state refuses here,
            // before anything mutates.
            let member_fs = check_member(member)?;
            pairs.entry(main_old.clone()).or_default().push(member_fs);
        }
    }
    let mut repairs: Vec<Repair> = Vec::new();
    for (main_old, member_olds) in pairs {
        let main_new = map_path(source_fs, dest_fs, &main_old);
        let mut worktrees_new: Vec<PathBuf> = member_olds
            .iter()
            .map(|m| map_path(source_fs, dest_fs, m))
            .collect();
        worktrees_new.sort();
        worktrees_new.dedup();
        if !worktrees_new.is_empty() {
            repairs.push(Repair {
                main_new,
                worktrees_new,
            });
        }
    }
    repairs.sort_by(|a, b| a.main_new.cmp(&b.main_new));
    Ok(repairs)
}

// ---------------------------------------------------------------------------
// Registration lookup.

/// The nearest ancestor workspace (walking up from the source's
/// parent) whose manifest registers the source. Only ancestors
/// strictly inside a configured group root are inspected — group
/// roots themselves are never workspaces, so their (stray) manifests
/// are not consulted, and the walk stops at the first ancestor that
/// is not strictly inside any root. Ancestors without a manifest
/// simply do not register it; an ancestor with an invalid manifest
/// refuses, since registration state there cannot be known.
///
/// Also refuses when any inspected ancestor registers a path
/// strictly inside the source (other than the source itself): the
/// rename would strand that registration.
pub(crate) fn find_registered_parent(
    cfg: &Config,
    source_fs: &Path,
) -> WsResult<Option<SourceParent>> {
    let roots: Vec<PathBuf> = cfg
        .groups
        .iter()
        .map(|(_, root)| {
            std::fs::canonicalize(root).unwrap_or_else(|_| paths::normalize_lexical(root))
        })
        .collect();
    for anc in source_fs.ancestors().skip(1) {
        if !roots.iter().any(|r| paths::strictly_contains(r, anc)) {
            break;
        }
        let snapshot = manifest::Snapshot::take(anc)?;
        for edge in snapshot.children()? {
            if paths::strictly_contains(source_fs, &edge.entry) {
                return Err(WsError::ownership(format!(
                    "refusing to move ({}) containing registered workspace ({}) in ({}); move the registered workspace itself or detach it first",
                    source_fs.display(),
                    edge.entry.display(),
                    anc.display()
                )));
            }
        }
        if let Some(reg) = snapshot.registration_for(source_fs)? {
            return Ok(Some(SourceParent {
                canonical: anc.to_path_buf(),
                raw_path: reg.raw_path,
                snapshot,
            }));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Plan construction.

fn build_plan(ctx: &Context, cfg: &Config, source: &str, dest: &str) -> WsResult<MovePlan> {
    let src_q = parse_qualified_target(cfg, source)?;
    let dst_q = parse_qualified_target(cfg, dest)?;

    // --- Source: must exist as a real directory (never a symlink).
    let sel = select_target(ctx, cfg, source, false)?;
    if sel.is_final_link {
        return Err(WsError::invalid_path(format!(
            "refusing to move a symlink workspace entry; name the real workspace target directly: {source}"
        )));
    }
    let source_fs = sel.canonical_required()?.into_path();
    protect(ctx, cfg, &source_fs)?;
    let src_root = cfg
        .group_root(&src_q.namespace)
        .expect("parse_qualified_target resolved the namespace");
    let src_segments = target_segments(&src_root, sel.entry.as_path());
    refuse_symlink_intermediates(&src_root, &src_segments, source)?;

    // --- Destination: parent chain must exist; final name absent.
    let dest_root = cfg
        .group_root(&dst_q.namespace)
        .expect("parse_qualified_target resolved the namespace");
    let dest_entry = paths::normalize_lexical(&dst_q.entry);
    let dst_segments = target_segments(&dest_root, &dest_entry);
    refuse_symlink_intermediates(&dest_root, &dst_segments, dest)?;
    let dest_parent_entry = dest_entry
        .parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| {
            WsError::invalid_path(format!("destination has no parent directory: {dest}"))
        })?;
    let dest_parent_fs = std::fs::canonicalize(&dest_parent_entry).map_err(|_| {
        WsError::not_found(format!(
            "destination parent does not exist for move target {dest}: ({})",
            dest_parent_entry.display()
        ))
    })?;
    if !dest_parent_fs.is_dir() {
        return Err(WsError::invalid_path(format!(
            "destination parent is not a directory for move target {dest}: ({})",
            dest_parent_entry.display()
        )));
    }
    if paths::entry_exists(&dest_entry)? {
        return Err(WsError::already_exists(format!(
            "destination already exists: {dest} ({})",
            dest_entry.display()
        )));
    }
    let dest_fs = dest_parent_fs.join(&dst_q.display_name);
    let dest_root_fs =
        std::fs::canonicalize(&dest_root).unwrap_or_else(|_| paths::normalize_lexical(&dest_root));

    // --- Cycles: equal, dest inside source, or source inside dest.
    if dest_fs == source_fs {
        return Err(WsError::invalid_path(format!(
            "cannot move a workspace onto itself: {source}"
        )));
    }
    if paths::strictly_contains(&source_fs, &dest_fs) {
        return Err(WsError::invalid_path(format!(
            "cannot move a workspace inside itself: {source} -> {dest}"
        )));
    }
    if paths::strictly_contains(&dest_fs, &source_fs) {
        return Err(WsError::invalid_path(format!(
            "cannot move a workspace onto an ancestor of itself: {source} -> {dest}"
        )));
    }

    // --- Same-filesystem rename only.
    let source_parent_fs = source_fs
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/"));
    check_same_device(&source_parent_fs, &dest_parent_fs, source, dest)?;
    // The rename and any manifest writes need writable parents;
    // surface that now instead of as a post-rename `partial`.
    paths::writable_dir(&dest_parent_fs)?;

    // --- Subtree Git inventory (also validates subtree manifests).
    let nodes = collect_subtree(cfg, &source_fs)?;
    let repairs = git_repairs(ctx, &nodes, &source_fs, &dest_fs)?;

    // --- Registration: detach from the registering ancestor, and
    // register in the dest parent when the dest is nested below its
    // group root (its parent is a workspace).
    let source_parent = find_registered_parent(cfg, &source_fs)?;
    if let Some(sp) = &source_parent {
        paths::writable_dir(&sp.canonical)?;
    }
    let register_in_dest_parent = dest_parent_fs != dest_root_fs;
    if register_in_dest_parent {
        // Surface an invalid dest-parent manifest (and any stale
        // duplicate registration of the destination) now, not after
        // the rename; execution re-takes a fresh snapshot anyway.
        let dest_snap = manifest::Snapshot::take(&dest_parent_fs)?;
        dest_snap.registration_for(&dest_fs)?;
    }

    let repair_lines: Vec<String> = repairs
        .iter()
        .map(|r| {
            let paths: Vec<String> = r
                .worktrees_new
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            format!(
                "git worktree repair -- {} (in {})",
                paths.join(" "),
                r.main_new.display()
            )
        })
        .collect();
    let mut manifest_edit_lines: Vec<String> = Vec::new();
    if let Some(sp) = &source_parent {
        manifest_edit_lines.push(format!(
            "detach {} from {}",
            sp.raw_path,
            sp.canonical.display()
        ));
    }
    if register_in_dest_parent {
        manifest_edit_lines.push(format!(
            "register {} in {}",
            dst_q.display_name,
            dest_parent_fs.display()
        ));
    }

    let _ = src_q;
    Ok(MovePlan {
        source: source.to_string(),
        dest: dest.to_string(),
        source_fs,
        dest_fs,
        dest_entry,
        dest_parent_entry,
        dest_parent_fs,
        dest_base: dst_q.display_name,
        source_parent,
        register_in_dest_parent,
        repairs,
        repair_lines,
        manifest_edit_lines,
    })
}

fn preview_of(plan: &MovePlan) -> MovePreview {
    MovePreview {
        source: plan.source.clone(),
        dest: plan.dest.clone(),
        repairs: plan.repair_lines.clone(),
        manifest_edits: plan.manifest_edit_lines.clone(),
    }
}

// ---------------------------------------------------------------------------
// Execution.

fn execute(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    plan: &MovePlan,
) -> WsResult<Vec<String>> {
    let mut done: Vec<String> = Vec::new();
    std::fs::rename(&plan.source_fs, &plan.dest_fs).map_err(|e| {
        WsError::io(format!(
            "could not move {} to {}: {e}",
            plan.source_fs.display(),
            plan.dest_fs.display()
        ))
    })?;
    done.push(format!(
        "renamed {} -> {}",
        plan.source_fs.display(),
        plan.dest_fs.display()
    ));

    for repair in &plan.repairs {
        if let Err(e) = git::repair_worktree(ctx, &repair.main_new, &repair.worktrees_new) {
            let paths: Vec<String> = repair
                .worktrees_new
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            return Err(partial_after_move(
                e,
                &done,
                format!(
                    "run `git -C {} worktree repair -- {}` (or move the directory back)",
                    repair.main_new.display(),
                    paths.join(" ")
                ),
            ));
        }
        done.push(format!(
            "repaired worktrees in {}",
            repair.main_new.display()
        ));
    }

    // Manifest edits. A stale snapshot here is a partial result:
    // the directory has moved, only the registration bookkeeping
    // remains, and the recovery is a manual .ws.toml edit (or
    // moving the directory back and retrying).
    let manifest_recovery = || {
        format!(
            "fix the registration manually in the parent manifest(s) under ({}) / ({}), or move the directory back to {} and retry",
            plan.source_parent
                .as_ref()
                .map(|sp| sp.canonical.display().to_string())
                .unwrap_or_else(|| "-".to_string()),
            plan.dest_parent_fs.display(),
            plan.source_fs.display()
        )
    };
    if let Some(sp) = &plan.source_parent {
        // Detach against the plan-build snapshot: if the parent
        // manifest changed since planning (only a non-ws writer
        // could, under the lock), the snapshot-checked edit refuses
        // as stale instead of detaching whatever is there now.
        let step = manifest::detach_registration(ctx, guard, &sp.snapshot, &sp.raw_path);
        if let Err(e) = step {
            return Err(partial_after_move(e, &done, manifest_recovery()));
        }
        done.push(format!(
            "detached {} from {}",
            sp.raw_path,
            sp.canonical.display()
        ));
    }
    if plan.register_in_dest_parent {
        let step = (|| -> WsResult<()> {
            let parent_entry = paths::EntryPath::new(plan.dest_parent_entry.clone());
            let parent_canonical = paths::CanonicalPath::new(plan.dest_parent_fs.clone());
            let child_entry = paths::EntryPath::new(plan.dest_entry.clone());
            let child_canonical = paths::CanonicalPath::new(std::fs::canonicalize(&plan.dest_fs)?);
            manifest::register_child(
                ctx,
                guard,
                &parent_entry,
                &parent_canonical,
                &child_entry,
                &child_canonical,
                &plan.dest_base,
            )?;
            Ok(())
        })();
        if let Err(e) = step {
            return Err(partial_after_move(e, &done, manifest_recovery()));
        }
        done.push(format!(
            "registered {} in {}",
            plan.dest_base,
            plan.dest_parent_fs.display()
        ));
    }
    Ok(done)
}

// ---------------------------------------------------------------------------
// Public operation.

pub fn move_workspace(ctx: &Context, args: &MoveRequest) -> WsResult<MoveOutcome> {
    let cfg = load_config(ctx)?;
    let plan = build_plan(ctx, &cfg, &args.source, &args.dest)?;
    if args.dry_run {
        return Ok(MoveOutcome::Preview(preview_of(&plan)));
    }
    // Rebuild under the writer lock: identities, snapshots, and the
    // Git inventory are re-observed from current state, exactly as
    // removal replans under its lock.
    let guard = crate::locking::acquire_writer(ctx)?;
    let plan = build_plan(ctx, &cfg, &args.source, &args.dest)?;
    let done = execute(ctx, &guard, &plan)?;
    // The directory has moved; a failure to re-resolve the dest is a
    // partial result, never a clean-looking error after mutation.
    let workspace = crate::discovery::resolve_workspace(ctx, &args.dest).map_err(|e| {
        partial_after_move(
            e,
            &done,
            format!(
                "the directory was moved to {}; verify with `ws info {}` once the cause is fixed",
                plan.dest_fs.display(),
                args.dest
            ),
        )
    })?;
    Ok(MoveOutcome::Done(MoveResult {
        workspace,
        source: plan.source_fs.to_string_lossy().into_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_device_predicate() {
        assert!(same_device(1, 1));
        assert!(!same_device(1, 2));
    }

    #[test]
    fn map_path_shifts_only_inside_paths() {
        let src = Path::new("/w/task");
        let dst = Path::new("/p/task");
        assert_eq!(
            map_path(src, dst, Path::new("/w/task")),
            Path::new("/p/task")
        );
        assert_eq!(
            map_path(src, dst, Path::new("/w/task/sub/x")),
            Path::new("/p/task/sub/x")
        );
        assert_eq!(
            map_path(src, dst, Path::new("/w/other")),
            Path::new("/w/other")
        );
        // A sibling sharing the prefix is not inside.
        assert_eq!(
            map_path(src, dst, Path::new("/w/task2")),
            Path::new("/w/task2")
        );
    }
}
