//! Read operations and the simpler mutations: list/info/path/create,
//! status, doctor.

use crate::config::{inspect_config, load_config};
use crate::context::Context;
use crate::discovery::{make_record, resolve_target, resolve_workspace, Discovery};
use crate::error::{WsError, WsResult};
use crate::git;
use crate::manifest;
use crate::paths;
use crate::requests::{CreateRequest, ListRequest, TargetRequest};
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
    // group root would be undiscoverable (discovery enumerates scan
    // group children, and create never edits config), so bare names
    // and paths are rejected rather than treated as literal directories.
    // A nested target (`group:task/api`) creates the leaf inside the
    // named parent workspace and registers it in the parent's
    // manifest; the parent chain must already exist — create never
    // fabricates intermediate workspaces.
    let q = crate::discovery::parse_qualified_target(&cfg, clean)?;
    let root = cfg
        .group_root(&q.namespace)
        .expect("parse_qualified_target resolved the namespace");
    let target: PathBuf = paths::normalize_lexical(&q.entry);
    let segments: Vec<String> = target
        .strip_prefix(&root)
        .map(|rel| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let nested = segments.len() > 1;
    // Acquire the writer lock BEFORE observing existence: the lock
    // serializes cooperating writers, making check-then-create atomic
    // against them. (Probing first and then create_dir_all afterwards
    // let a competitor's directory be adopted — and recursively
    // deleted again if Git init then failed.) The guard (not the
    // bare lock) also authorizes the nested registration's manifest
    // edit below.
    let guard = crate::locking::acquire_writer(ctx)?;
    if paths::entry_exists(&target)? {
        return Err(WsError::already_exists(format!(
            "workspace path already exists: {}",
            target.display()
        )));
    }
    // Nested preflight, all before creating anything: no symlink
    // intermediates below the root, the parent chain exists as real
    // directories, and the parent manifest is valid with no stale
    // duplicate registration for the leaf.
    let mut parent_entry: Option<PathBuf> = None;
    let mut parent_canonical: Option<paths::CanonicalPath> = None;
    if nested {
        crate::move_workspace::refuse_symlink_intermediates(&root, &segments, clean)?;
        let p_entry = target.parent().map(|p| p.to_path_buf()).ok_or_else(|| {
            WsError::invalid_path(format!("create target has no parent directory: {clean}"))
        })?;
        let p_canonical = std::fs::canonicalize(&p_entry).map_err(|_| {
            WsError::not_found(format!(
                "parent workspace does not exist for create target {clean}: ({})",
                p_entry.display()
            ))
        })?;
        if !p_canonical.is_dir() {
            return Err(WsError::invalid_path(format!(
                "parent workspace is not a directory for create target {clean}: ({})",
                p_entry.display()
            )));
        }
        let parent_snap = manifest::Snapshot::take(&p_canonical)?;
        let leaf = segments.last().expect("nested target has a leaf segment");
        parent_snap.registration_for(&p_canonical.join(leaf))?;
        paths::writable_dir(&p_canonical)?;
        parent_entry = Some(p_entry);
        parent_canonical = Some(paths::CanonicalPath::new(p_canonical));
    } else if let Some(parent) = target.parent() {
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
    if nested {
        // Register the leaf in the immediate parent's manifest as
        // part of the same operation; on failure the just-created
        // directory is compensated away (only our own remnants are
        // removed) and create reports the registration error.
        let parent_entry = parent_entry.expect("nested create resolved the parent entry");
        let parent_canonical =
            parent_canonical.expect("nested create resolved the parent canonical");
        let leaf = segments.last().expect("nested target has a leaf segment");
        let register = (|| -> WsResult<()> {
            let child_canonical =
                paths::CanonicalPath::new(std::fs::canonicalize(&target).map_err(|e| {
                    WsError::io(format!("cannot resolve {}: {e}", target.display()))
                })?);
            manifest::register_child(
                ctx,
                &guard,
                &paths::EntryPath::new(parent_entry),
                &parent_canonical,
                &paths::EntryPath::new(target.clone()),
                &child_canonical,
                leaf,
            )?;
            Ok(())
        })();
        if let Err(e) = register {
            cleanup_created_workspace_dir(&target, reserved_id);
            return Err(e);
        }
    }
    make_record(ctx, &cfg, &target, None, Some(q.namespace), false)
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
    for (name, root) in &cfg.groups {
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
    // Workspace-check roots, in snapshot enumeration order: scan
    // entries as enumerated (the snapshot enumeration already
    // applied the dir-or-symlink filter), minus duplicate spellings.
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(disc) = &disc {
        for e in disc.entries() {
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
        CompletionKind::Kinds => Kind::ALL.iter().map(|k| k.as_str().to_string()).collect(),
        CompletionKind::Targets => crate::discovery::target_completions(ctx),
    };
    Ok(items)
}
