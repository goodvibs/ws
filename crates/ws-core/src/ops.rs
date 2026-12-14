//! Read operations and the simpler mutations: list/info/path/create,
//! child add, status, doctor.

use crate::config::{inspect_config, load_config};
use crate::context::Context;
use crate::discovery::{entries, make_record, select_target, Entry};
use crate::error::{WsError, WsResult};
use crate::git;
use crate::manifest;
use crate::paths;
use crate::types::{Check, Child, StatusRow, Workspace};
use std::path::{Path, PathBuf};

pub const KINDS: [&str; 3] = ["default", "repo", "worktree"];

fn directory_entries(
    ctx: &Context,
    cfg: &crate::config::Config,
    group: Option<&str>,
) -> WsResult<Vec<Entry>> {
    let all = entries(ctx, cfg, group)?;
    Ok(all
        .into_iter()
        .filter(|e| {
            std::fs::canonicalize(&e.entry)
                .map(|c| c.is_dir())
                .unwrap_or(false)
        })
        .collect())
}

/// Deduplicated workspace rows: first representative by group order, then
/// entry name, then pins; final sort by case-insensitive name, then path.
pub fn list_workspaces(
    ctx: &Context,
    group: Option<&str>,
    kind: Option<&str>,
) -> WsResult<Vec<Workspace>> {
    if let Some(k) = kind {
        if !KINDS.contains(&k) {
            return Err(WsError::usage(format!(
                "invalid kind '{k}' (expected: default, repo, worktree)"
            )));
        }
    }
    let cfg = load_config(ctx)?;
    let dirs = directory_entries(ctx, &cfg, group)?;
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut rows: Vec<Workspace> = Vec::new();
    for e in &dirs {
        let canonical = std::fs::canonicalize(&e.entry).unwrap();
        if !seen.insert(canonical) {
            continue;
        }
        rows.push(make_record(ctx, &cfg, &e.entry, e.group.clone(), false)?);
    }
    if let Some(k) = kind {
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

pub fn info(ctx: &Context, target: Option<&str>) -> WsResult<Workspace> {
    let cfg = load_config(ctx)?;
    let sel = select_target(ctx, &cfg, target, false)?;
    make_record(ctx, &cfg, &sel.entry, sel.group.clone(), true)
}

/// Canonical path for a target (defaults to the caller cwd).
pub fn resolve_path(ctx: &Context, target: Option<&str>) -> WsResult<PathBuf> {
    let cfg = load_config(ctx)?;
    let sel = select_target(ctx, &cfg, target, false)?;
    sel.canonical_required()
}

pub fn create_workspace(
    ctx: &Context,
    name_or_path: &str,
    group: Option<&str>,
    git_init: bool,
) -> WsResult<Workspace> {
    let cfg = load_config(ctx)?;
    let clean = name_or_path.trim();
    if clean.is_empty() {
        return Err(WsError::invalid_path(
            "workspace name or path cannot be empty",
        ));
    }
    let target: PathBuf = if let Some(g) = group {
        let Some(root) = cfg.group_root(g) else {
            let available = cfg.group_names().join(", ");
            return Err(WsError::with_details(
                "not_found",
                format!("unknown group '{g}' (available: {available})"),
                serde_json::json!({ "available": cfg.group_names() }),
            ));
        };
        if !paths::is_direct_name(clean) {
            return Err(WsError::invalid_path(format!(
                "workspace name with --group must be a simple directory name: {clean}"
            )));
        }
        root.join(clean)
    } else {
        paths::absolutize_lexical(&paths::expand_tilde(clean, &ctx.home), &ctx.cwd)
    };
    if paths::entry_exists(&target) {
        return Err(WsError::already_exists(format!(
            "workspace path already exists: {}",
            target.display()
        )));
    }
    let _lock = crate::removal::writer_lock(ctx);
    std::fs::create_dir_all(&target)
        .map_err(|e| WsError::io(format!("could not create {}: {e}", target.display())))?;
    if git_init {
        let out = git::run_git_raw(
            Some(&target),
            &["init".into(), "-b".into(), "main".into()],
            false,
        );
        if !out.success() {
            let _ = std::fs::remove_dir_all(&target);
            return Err(WsError::git_failed(format!(
                "git init failed: {}",
                out.stderr_text()
            )));
        }
    }
    make_record(ctx, &cfg, &target, None, false)
}

/// Register `target` under `parent` (defaults to caller cwd) in `.ws.toml`.
pub fn child_add(
    ctx: &Context,
    target: &str,
    parent: Option<&str>,
    owned: bool,
) -> WsResult<Child> {
    let cfg = load_config(ctx)?;
    let parent_sel = select_target(ctx, &cfg, parent, false)?;
    let parent_entry = parent_sel.entry.clone();
    let parent_canonical = parent_sel.canonical_required()?;
    let child_sel = select_target(ctx, &cfg, Some(target), false)?;
    let child_entry = child_sel.entry.clone();
    let child_canonical = child_sel.canonical_required()?;
    if parent_canonical == child_canonical {
        return Err(WsError::invalid_path(format!(
            "workspace cannot be a child of itself: {}",
            parent_canonical.display()
        )));
    }
    let content = manifest::read_manifest_content(&parent_canonical)?;
    let entries = match &content {
        Some(text) => manifest::parse_manifest(text, &manifest::manifest_path(&parent_canonical))?,
        None => Vec::new(),
    };
    if owned {
        let synthetic = Child {
            name: child_sel.name.clone(),
            path: paths::path_to_string(&child_canonical)?,
            raw_path: child_entry.to_string_lossy().into_owned(),
            owned: true,
            kind: manifest::detect_kind(&child_canonical),
            missing: false,
        };
        manifest::assert_owned(&ctx.home, &parent_entry, &parent_canonical, &synthetic)?;
    }
    let raw_store = if paths::strictly_contains(&parent_entry, &child_entry) {
        child_entry
            .strip_prefix(&parent_entry)
            .unwrap()
            .to_path_buf()
    } else {
        child_entry.clone()
    };
    let raw_string = paths::path_to_string(&raw_store)?;
    let mut match_idx: Option<usize> = None;
    for (i, e) in entries.iter().enumerate() {
        if manifest::child_entry_path(&parent_entry, &ctx.home, &e.raw_path) == child_entry {
            if match_idx.is_some() {
                return Err(WsError::ambiguous(
                    format!("ambiguous existing child entry: {}", child_entry.display()),
                    vec![serde_json::json!({ "entry": child_entry.to_string_lossy() })],
                ));
            }
            match_idx = Some(i);
        }
    }
    // The record exactly as it will be stored.
    let result = manifest::child_record(&parent_entry, &ctx.home, &raw_string, owned)?;
    if result.child.path != paths::path_to_string(&child_canonical)? || result.child.missing {
        return Err(WsError::invalid_path(format!(
            "selected entry does not resolve to the requested child: {}",
            child_entry.display()
        )));
    }
    if owned {
        manifest::assert_owned(&ctx.home, &parent_entry, &parent_canonical, &result.child)?;
    }
    let raw_clone = raw_string.clone();
    manifest::update_manifest(ctx, &parent_canonical, &content, |doc| {
        match match_idx {
            Some(idx) => manifest::doc_set_owned(doc, idx, owned),
            None => manifest::doc_add_entry(doc, &raw_clone, owned),
        }
        Ok(())
    })?;
    Ok(result.child)
}

/// Register `target` as an owned child of `parent_canonical` (used as the
/// final step of worktree add). `content` is the manifest snapshot the
/// caller just verified.
pub fn register_owned_child(
    ctx: &Context,
    parent_canonical: &Path,
    target_canonical: &Path,
    content: &Option<String>,
) -> WsResult<Child> {
    let entries = match content {
        Some(text) => manifest::parse_manifest(text, &manifest::manifest_path(parent_canonical))?,
        None => Vec::new(),
    };
    let mut match_idx: Option<usize> = None;
    for (i, e) in entries.iter().enumerate() {
        if manifest::child_entry_path(parent_canonical, &ctx.home, &e.raw_path) == target_canonical
        {
            if match_idx.is_some() {
                return Err(WsError::ambiguous(
                    format!(
                        "ambiguous existing child entry: {}",
                        target_canonical.display()
                    ),
                    vec![serde_json::json!({ "entry": target_canonical.to_string_lossy() })],
                ));
            }
            match_idx = Some(i);
        }
    }
    let raw_string = match match_idx {
        Some(idx) => entries[idx].raw_path.clone(),
        None => match target_canonical.strip_prefix(parent_canonical) {
            Ok(rel) => paths::path_to_string(rel)?,
            Err(_) => paths::path_to_string(target_canonical)?,
        },
    };
    let result = manifest::child_record(parent_canonical, &ctx.home, &raw_string, true)?;
    manifest::assert_owned(&ctx.home, parent_canonical, parent_canonical, &result.child)?;
    let raw_clone = raw_string.clone();
    manifest::update_manifest(ctx, parent_canonical, content, |doc| {
        match match_idx {
            Some(idx) => manifest::doc_set_owned(doc, idx, true),
            None => manifest::doc_add_entry(doc, &raw_clone, true),
        }
        Ok(())
    })?;
    Ok(result.child)
}

// ---------------------------------------------------------------------------
// status

struct GitStatus {
    branch: Option<String>,
    dirty: Option<bool>,
    changes: Option<i64>,
    ahead: Option<i64>,
    behind: Option<i64>,
    error: Option<String>,
}

fn git_status(dir: &Path, kind: &str) -> GitStatus {
    if kind != "repo" && kind != "worktree" {
        return GitStatus {
            branch: None,
            dirty: Some(false),
            changes: Some(0),
            ahead: Some(0),
            behind: Some(0),
            error: None,
        };
    }
    let out = git::run_git_raw(
        Some(dir),
        &[
            "status".into(),
            "--porcelain=v2".into(),
            "--branch".into(),
            "--ahead-behind".into(),
        ],
        true,
    );
    if !out.success() {
        return GitStatus {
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
    let text = out.stdout_text();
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
    GitStatus {
        dirty: Some(changes > 0),
        changes: Some(changes),
        ahead: Some(ahead),
        behind: Some(behind),
        branch,
        error: None,
    }
}

fn status_row(role: &str, rec: &Workspace, child: Option<&Child>) -> StatusRow {
    let (name, path, kind, owned, missing) = match child {
        Some(c) => (
            c.name.clone(),
            c.path.clone(),
            c.kind.clone(),
            c.owned,
            c.missing,
        ),
        None => (
            rec.name.clone(),
            rec.path.clone(),
            rec.kind.clone(),
            false,
            false,
        ),
    };
    let gs = git_status(Path::new(&path), &kind);
    StatusRow {
        role: role.to_string(),
        name,
        path,
        kind,
        owned,
        missing,
        branch: gs.branch,
        dirty: gs.dirty,
        changes: gs.changes,
        ahead: gs.ahead,
        behind: gs.behind,
        error: gs.error,
    }
}

pub fn workspace_status(ctx: &Context, target: Option<&str>) -> WsResult<Vec<StatusRow>> {
    let cfg = load_config(ctx)?;
    let sel = select_target(ctx, &cfg, target, false)?;
    let rec = make_record(ctx, &cfg, &sel.entry, sel.group.clone(), true)?;
    let mut rows = vec![status_row("self", &rec, None)];
    if let Some(children) = &rec.children {
        for c in children {
            rows.push(status_row("child", &rec, Some(c)));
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

fn git_health_error(dir: &Path, kind: &str) -> Option<String> {
    let out = git::run_git_raw(
        Some(dir),
        &["rev-parse".into(), "--is-inside-work-tree".into()],
        true,
    );
    if !out.success() {
        return Some(out.stderr_text());
    }
    if out.stdout_text().trim() != "true" {
        return Some("not inside a work tree".to_string());
    }
    if kind != "worktree" {
        return None;
    }
    let admin = match git::git_path(dir, "--absolute-git-dir") {
        Ok(p) => p,
        Err(e) => return Some(e.message),
    };
    if !admin.join("commondir").exists() {
        return None;
    }
    let backlink = admin.join("gitdir");
    if !backlink.is_file() {
        return Some("missing or invalid worktree backlink".to_string());
    }
    let text = std::fs::read_to_string(&backlink).ok()?;
    let joined = paths::absolutize_lexical(Path::new(text.trim()), &admin);
    let resolved = std::fs::canonicalize(&joined).unwrap_or(joined);
    let expected = dir.join(".git");
    let expected_resolved = std::fs::canonicalize(&expected).unwrap_or(expected);
    if resolved != expected_resolved {
        return Some(format!(
            "worktree backlink points elsewhere: {}",
            text.trim()
        ));
    }
    None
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
        let kind = manifest::detect_kind(&canonical);
        if kind == "missing" {
            continue;
        }
        if has_git && (kind == "worktree" || kind == "repo") {
            if let Some(issue) = git_health_error(&canonical, &kind) {
                checks.push(check(
                    &kind,
                    canonical.to_string_lossy().into_owned(),
                    false,
                    format!("broken {kind} .git metadata: {issue}"),
                ));
            }
        }
        if let Some(problem) = manifest::manifest_problem(&canonical) {
            checks.push(check(
                "manifest",
                manifest::manifest_path(&canonical)
                    .to_string_lossy()
                    .into_owned(),
                false,
                format!("invalid .ws.toml: {problem}"),
            ));
            continue;
        }
        let children = manifest::manifest_children(ctx, &canonical).unwrap_or_default();
        for c in &children {
            let child = &c.child;
            let edge_label = format!("{} -> {}", canonical.display(), child.raw_path);
            if child.owned {
                if let Err(e) = manifest::assert_owned(&ctx.home, &canonical, &canonical, child) {
                    checks.push(check("ownership", edge_label.clone(), false, e.message));
                }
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

pub fn doctor(ctx: &Context) -> Vec<Check> {
    let insp = inspect_config(ctx);
    let valid = insp.errors.is_empty();
    let message = if !valid {
        insp.errors.join("; ")
    } else if insp.exists == Some(true) {
        "config file valid".to_string()
    } else {
        "config file not found (using empty defaults)".to_string()
    };
    let has_git = git::git_available();
    let git_path_env = ctx.env.get("PATH").map(std::ffi::OsString::from);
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
            match git::git_binary_path(git_path_env.as_deref()) {
                Some(p) if has_git => p,
                _ => "git not found on PATH".to_string(),
            },
        ),
    ];
    let cfg = &insp.config;
    let mut roots: Vec<PathBuf> = Vec::new();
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
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut names: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    std::fs::symlink_metadata(p)
                        .map(|m| m.file_type().is_dir() || m.file_type().is_symlink())
                        .unwrap_or(false)
                })
                .collect();
            names.sort();
            roots.extend(names);
        }
    }
    for pin in &cfg.pins {
        let canonical = std::fs::canonicalize(pin).unwrap_or_else(|_| pin.clone());
        if !canonical.is_dir() {
            checks.push(check(
                "pin",
                pin.to_string_lossy().into_owned(),
                false,
                "pin directory missing".to_string(),
            ));
            continue;
        }
        checks.push(check(
            "pin",
            pin.to_string_lossy().into_owned(),
            true,
            "directory exists".to_string(),
        ));
        roots.push(pin.clone());
    }
    checks.extend(workspace_checks(roots, has_git, ctx));
    checks
}
