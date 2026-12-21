//! Read operations and the simpler mutations: list/info/path/create,
//! child add, status, doctor.

use crate::config::{inspect_config, load_config};
use crate::context::Context;
use crate::discovery::{
    make_record, qualified_namespace_known, resolve_target, resolve_workspace, select_target,
    split_group_qualified, Discovery,
};
use crate::error::{WsError, WsResult};
use crate::git;
use crate::manifest;
use crate::paths;
use crate::requests::{ChildAddRequest, CreateRequest, ListRequest, TargetRequest};
use crate::types::{Check, Child, CompletionKind, Kind, StatusRole, StatusRow, Workspace};
use std::path::{Path, PathBuf};

/// Deduplicated workspace rows: first representative by group order, then
/// entry name; final sort by case-insensitive name, then path.
pub fn list_workspaces(ctx: &Context, args: &ListRequest) -> WsResult<Vec<Workspace>> {
    let disc = Discovery::build(ctx, args.group.as_deref())?;
    let mut seen: std::collections::HashSet<paths::CanonicalPath> =
        std::collections::HashSet::new();
    let mut rows: Vec<Workspace> = Vec::new();
    for e in disc.dirs() {
        let Some(canonical) = &e.canonical else {
            continue;
        };
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let mut rec = make_record(
            ctx,
            disc.cfg(),
            &e.entry.entry,
            Some(canonical.as_path()),
            e.entry.group.clone(),
            false,
        )?;
        rec.name = e.entry.name.clone();
        rows.push(rec);
    }
    if let Some(k) = args.kind {
        rows.retain(|r| r.kind == k);
    }
    rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(rows)
}

pub fn info(ctx: &Context, args: &TargetRequest) -> WsResult<Workspace> {
    resolve_workspace(ctx, &args.target)
}

/// Canonical path for a required qualified target.
pub fn resolve_path(ctx: &Context, args: &TargetRequest) -> WsResult<String> {
    let (_, sel) = resolve_target(ctx, &args.target, false)?;
    Ok(sel
        .canonical_required()?
        .as_path()
        .to_string_lossy()
        .into_owned())
}

/// Absent-workspace identity resolution: the canonical identity of a
/// target whose directory may already be deleted (close-after-delete),
/// canonicalizing the surviving prefix and re-appending any missing
/// tail. A distinct operation from strict [`resolve_path`], selected
/// explicitly by adapters — never a permissive flag on it.
pub fn resolve_absent_workspace_identity(ctx: &Context, args: &TargetRequest) -> WsResult<String> {
    let resolved = crate::discovery::resolve_absent_workspace_path(ctx, &args.target)?;
    Ok(resolved.to_string_lossy().into_owned())
}

pub fn create_workspace(ctx: &Context, args: &CreateRequest) -> WsResult<Workspace> {
    let cfg = load_config(ctx)?;
    let clean = args.target.trim();
    if clean.is_empty() {
        return Err(WsError::invalid_path(
            "workspace target cannot be empty; expected group:name",
        ));
    }
    // Creation is group-qualified only: a workspace outside a configured
    // scan group would be undiscoverable (discovery enumerates scan
    // group children and explicit config listings, and create never
    // edits config), so bare names and paths are rejected rather than
    // treated as literal directories.
    let Some((group, name)) = split_group_qualified(clean) else {
        let available = cfg.group_names();
        return Err(WsError::invalid_path(if available.is_empty() {
            format!("create requires a group:name target; no groups are configured: {clean}")
        } else {
            format!(
                "create requires a group:name target (configured groups: {}): {clean}",
                available.join(", ")
            )
        }));
    };
    if group.is_empty() {
        return Err(WsError::invalid_path(format!(
            "malformed group:name target (empty group): {clean}"
        )));
    }
    let root = match cfg.group_kind(group) {
        Some(crate::config::GroupKind::Explicit(_)) => {
            return Err(WsError::invalid_path(format!(
                "cannot create into explicit group '{group}' ({clean}); explicit groups list existing directories in config — create under a scan group:name target instead"
            )));
        }
        Some(crate::config::GroupKind::Scan(root)) => root.clone(),
        None => return Err(WsError::unknown_group(group, cfg.namespaces())),
    };
    if !paths::is_direct_name(name) {
        return Err(WsError::invalid_path(format!(
            "workspace name in group:name must be a simple directory name: {clean}"
        )));
    }
    let target: PathBuf = root.join(name);
    // Acquire the writer lock BEFORE observing existence: the lock
    // serializes cooperating writers, making check-then-create atomic
    // against them. (Probing first and then create_dir_all afterwards
    // let a competitor's directory be adopted — and recursively
    // deleted again if Git init then failed.)
    let _lock = crate::locking::writer_lock(ctx)?;
    if paths::entry_exists(&target)? {
        return Err(WsError::already_exists(format!(
            "workspace path already exists: {}",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| WsError::io(format!("could not create {}: {e}", parent.display())))?;
    }
    match std::fs::create_dir(&target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(WsError::already_exists(format!(
                "workspace path already exists: {}",
                target.display()
            )));
        }
        Err(e) => {
            return Err(WsError::io(format!(
                "could not create {}: {e}",
                target.display()
            )));
        }
    }
    let reserved_id = paths::dir_identity(&target);
    if args.git {
        if let Err(e) = git::init_repo(ctx, &target) {
            cleanup_created_workspace_dir(&target, reserved_id);
            return Err(e);
        }
    }
    make_record(ctx, &cfg, &target, None, None, false)
}

/// Compensation for a failed Git init in a directory this call just
/// created: remove it only while its identity still matches and it
/// contains nothing beyond this run's own `.git` remnants. Anything
/// else inside means ownership of the contents is uncertain — retain
/// the directory and let the caller report the original init failure.
fn cleanup_created_workspace_dir(target: &Path, reserved_id: Option<(u64, u64)>) {
    if reserved_id.is_none() || paths::dir_identity(target) != reserved_id {
        return;
    }
    if std::fs::remove_dir(target).is_ok() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(target) else {
        return;
    };
    let names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
    if names.len() == 1 && names[0] == ".git" {
        let _ = std::fs::remove_dir_all(target.join(".git"));
        let _ = std::fs::remove_dir(target);
    }
}

/// Resolve a `child add` candidate to its entry/canonical/name.
///
/// Two spellings, both cwd-free: a qualified target
/// (`group:name`, optional nested suffix) that lies
/// inside the parent, or a path relative to the parent entry
/// (`api`, `sub/api`). Registration is contained-only, so either
/// way the entry must sit strictly inside the parent spelling;
/// `register_child` re-checks that plus canonical containment.
fn resolve_child_candidate(
    ctx: &Context,
    cfg: &crate::config::Config,
    parent_entry: &Path,
    target: &str,
) -> WsResult<(paths::EntryPath, paths::CanonicalPath, String)> {
    if qualified_namespace_known(cfg, target) {
        let sel = select_target(ctx, cfg, target, false)?;
        let canonical = sel.canonical_required()?;
        return Ok((sel.entry.clone(), canonical, sel.name.clone()));
    }
    if !manifest::valid_child_path(target) {
        return Err(WsError::invalid_path(format!(
            "child must be a path relative to the parent or a qualified group:name inside it: {target}"
        )));
    }
    let entry = paths::normalize_lexical(&parent_entry.join(target));
    let canonical = paths::canonicalized(&entry).map_err(|_| {
        WsError::not_found(format!(
            "child not found inside parent ({}): {target}",
            parent_entry.display()
        ))
    })?;
    if !canonical.as_path().is_dir() {
        return Err(WsError::not_found(format!(
            "child not found inside parent ({}): {target}",
            parent_entry.display()
        )));
    }
    let name = paths::base_name(&entry)?;
    Ok((paths::EntryPath::new(entry), canonical, name))
}

/// Register `target` under `parent` (both required qualified
/// spellings for the parent; the child is parent-relative or a
/// qualified spelling inside the parent) in `.ws.toml`.
pub fn child_add(ctx: &Context, args: &ChildAddRequest) -> WsResult<Child> {
    let (cfg, parent_sel) = resolve_target(ctx, &args.parent, false)?;
    let parent_entry = parent_sel.entry.clone();
    let parent_canonical = parent_sel.canonical_required()?;
    let (child_entry, child_canonical, child_name) =
        resolve_child_candidate(ctx, &cfg, parent_sel.entry.as_path(), &args.target)?;
    if parent_canonical == child_canonical {
        return Err(WsError::invalid_path(format!(
            "workspace cannot be a child of itself: {}",
            parent_canonical
        )));
    }
    let guard = crate::locking::acquire_writer(ctx)?;
    manifest::register_child(
        ctx,
        &guard,
        &parent_entry,
        &parent_canonical,
        &child_entry,
        &child_canonical,
        &child_name,
    )
}

// ---------------------------------------------------------------------------
// status

fn status_row(ctx: &Context, rec: &Workspace, child: Option<&Child>) -> StatusRow {
    let (name, path, kind, missing) = match child {
        Some(c) => (c.name.clone(), c.path.clone(), c.kind, c.missing),
        None => (rec.name.clone(), rec.path.clone(), rec.kind, false),
    };
    let gs = git::status_info(ctx, Path::new(&path), kind);
    StatusRow {
        role: if child.is_some() {
            StatusRole::Child
        } else {
            StatusRole::Workspace
        },
        name,
        path,
        kind,
        missing,
        branch: gs.branch,
        dirty: gs.dirty,
        changes: gs.changes,
        ahead: gs.ahead,
        behind: gs.behind,
        error: gs.error,
        group: rec.group.clone(),
    }
}

pub fn workspace_status(ctx: &Context, args: &TargetRequest) -> WsResult<Vec<StatusRow>> {
    let rec = crate::discovery::resolve_workspace(ctx, &args.target)?;
    let mut rows = vec![status_row(ctx, &rec, None)];
    if let Some(children) = &rec.children {
        for c in children {
            rows.push(status_row(ctx, &rec, Some(c)));
        }
    }
    Ok(rows)
}

// ---------------------------------------------------------------------------
// doctor

fn check(name: &str, target: String, ok: bool, message: String) -> Check {
    Check {
        check: name.to_string(),
        target,
        ok,
        message,
    }
}

fn workspace_checks(roots: Vec<PathBuf>, has_git: bool, ctx: &Context) -> Vec<Check> {
    let mut checks = Vec::new();
    let mut pending: Vec<PathBuf> = roots;
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    while let Some(dir) = pending.pop() {
        let canonical = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let kind = git::detect_kind(&canonical);
        if kind == Kind::Missing {
            continue;
        }
        if has_git && kind.is_checkout() {
            if let Some(issue) = git::health_error(ctx, &canonical, kind) {
                checks.push(check(
                    kind.as_str(),
                    canonical.to_string_lossy().into_owned(),
                    false,
                    format!("broken {kind} .git metadata: {issue}"),
                ));
            }
        }
        let snapshot = match manifest::Snapshot::take(&canonical) {
            Ok(s) => s,
            Err(e) => {
                checks.push(check(
                    "manifest",
                    manifest::manifest_path(&canonical)
                        .to_string_lossy()
                        .into_owned(),
                    false,
                    format!("invalid .ws.toml: {}", e.message),
                ));
                continue;
            }
        };
        let children = match snapshot.children() {
            Ok(c) => c,
            Err(e) => {
                checks.push(check(
                    "manifest",
                    manifest::manifest_path(&canonical)
                        .to_string_lossy()
                        .into_owned(),
                    false,
                    format!("invalid .ws.toml: {}", e.message),
                ));
                continue;
            }
        };
        for c in &children {
            let child = &c.child;
            let edge_label = format!("{} -> {}", canonical.display(), child.raw_path);
            // Doctor canonicalized `canonical` itself above, so it
            // is honestly both the entry spelling and the canonical
            // observation here.
            let entry = paths::EntryPath::new(canonical.clone());
            let canon = paths::CanonicalPath::new(canonical.clone());
            if let Err(e) = manifest::assert_contained(&entry, &canon, child) {
                checks.push(check("ownership", edge_label.clone(), false, e.message));
            }
            if child.missing {
                checks.push(check(
                    "child",
                    edge_label,
                    false,
                    format!("missing child directory: {}", child.path),
                ));
            } else {
                pending.push(PathBuf::from(&child.path));
            }
        }
    }
    checks
}

pub fn doctor(ctx: &Context) -> WsResult<Vec<Check>> {
    let insp = inspect_config(ctx);
    let valid = insp.errors.is_empty();
    let message = if !valid {
        insp.errors.join("; ")
    } else if insp.exists == Some(true) {
        "config file valid".to_string()
    } else {
        "config file not found (using empty defaults)".to_string()
    };
    let git_path_env = ctx.env_value("PATH").map(std::ffi::OsString::from);
    // One PATH source (the call's collected env) decides both the
    // availability check and the reported binary path.
    let has_git = git::git_binary_path(git_path_env.as_deref(), &ctx.cwd).is_some();
    let mut checks = vec![
        check(
            "config",
            insp.path.to_string_lossy().into_owned(),
            valid,
            message,
        ),
        check(
            "binary",
            "git".to_string(),
            has_git,
            match git::git_binary_path(git_path_env.as_deref(), &ctx.cwd) {
                Some(p) if has_git => p,
                _ => "git not found on PATH".to_string(),
            },
        ),
    ];
    let cfg = &insp.config;
    // Enumeration comes from the same per-call snapshot every other
    // surface uses; doctor keeps only the check policy (which roots
    // must exist, string labels, pass/fail wording). Group-filtered
    // enumeration cannot fail here (no filter), so a build error would
    // only mean an unreadable config — already reported above.
    let disc = Discovery::from_config(insp.config.clone(), None).ok();
    for (name, kind) in &cfg.groups {
        match kind {
            crate::config::GroupKind::Scan(root) => {
                let target = format!("{name} -> {}", root.display());
                let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                if !canonical.is_dir() {
                    checks.push(check(
                        "group",
                        target,
                        false,
                        "group directory missing".to_string(),
                    ));
                    continue;
                }
                checks.push(check("group", target, true, "directory exists".to_string()));
            }
            crate::config::GroupKind::Explicit(paths) => {
                for path in paths {
                    let entry_name = crate::config::explicit_entry_name(path).unwrap_or_default();
                    let resolved = disc
                        .as_ref()
                        .and_then(|d| d.lookup(path))
                        .and_then(|e| e.canonical.clone());
                    let is_dir = resolved.as_ref().is_some_and(|c| c.as_path().is_dir());
                    let message = if is_dir {
                        "directory exists".to_string()
                    } else if std::fs::symlink_metadata(path).is_ok() {
                        "entry is not a directory".to_string()
                    } else {
                        "entry directory missing".to_string()
                    };
                    checks.push(check(
                        "entry",
                        format!("{name}:{entry_name} -> {}", path.display()),
                        is_dir,
                        message,
                    ));
                }
            }
        }
    }
    // Workspace-check roots, in snapshot enumeration order: scan
    // entries as enumerated (the snapshot enumeration already
    // applied the dir-or-symlink filter), explicit entries only
    // when they resolve to a directory — minus duplicate spellings.
    // (Missing explicit entries already failed their "entry" check
    // above; re-reporting them here would double-count.)
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(disc) = &disc {
        for e in disc.entries() {
            let is_pin = e
                .entry
                .group
                .as_deref()
                .is_some_and(|g| cfg.is_explicit_group(g));
            if is_pin && !e.is_dir() {
                continue;
            }
            roots.push(e.entry.entry.clone());
        }
    }
    checks.extend(workspace_checks(roots, has_git, ctx));
    Ok(checks)
}

/// Completion candidates for a `--completion` kind argument (Nushell only
/// as a command; the enumeration logic is core logic).
pub fn complete(ctx: &Context, args: &crate::requests::CompleteRequest) -> WsResult<Vec<String>> {
    let items = match args.kind {
        CompletionKind::Groups => crate::discovery::group_completions(ctx),
        CompletionKind::ScanGroups => crate::discovery::scan_group_completions(ctx),
        CompletionKind::Kinds => Kind::ALL.iter().map(|k| k.as_str().to_string()).collect(),
        CompletionKind::Targets => crate::discovery::target_completions(ctx),
    };
    Ok(items)
}
