//! Read operations and the simpler mutations: list/info/path/create,
//! child add, status, doctor.

use crate::args::{ChildAddArgs, CreateArgs, DoctorArgs, InfoArgs, ListArgs, PathArgs, StatusArgs};
use crate::config::{inspect_config, load_config};
use crate::context::Context;
use crate::discovery::{
    entries, make_record, resolve_target, resolve_workspace, select_target, Entry,
};
use crate::error::{WsError, WsResult};
use crate::git;
use crate::manifest;
use crate::paths;
use crate::types::{Check, Child, Kind, Outcome, StatusRow, Workspace};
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
pub fn list_workspaces(ctx: &Context, args: &ListArgs) -> WsResult<Outcome> {
    let cfg = load_config(ctx)?;
    let dirs = directory_entries(ctx, &cfg, args.group.as_deref())?;
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut rows: Vec<Workspace> = Vec::new();
    for e in &dirs {
        let canonical = std::fs::canonicalize(&e.entry).unwrap();
        if !seen.insert(canonical) {
            continue;
        }
        rows.push(make_record(ctx, &cfg, &e.entry, e.group.clone(), false)?);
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
    Ok(Outcome::Workspaces(rows))
}

pub fn info(ctx: &Context, args: &InfoArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(resolve_workspace(
        ctx,
        args.target.as_deref(),
    )?))
}

/// Canonical path for a target (defaults to the caller cwd).
pub fn resolve_path(ctx: &Context, args: &PathArgs) -> WsResult<Outcome> {
    let (_, sel) = resolve_target(ctx, args.target.as_deref(), false)?;
    Ok(Outcome::Text(
        sel.canonical_required()?.to_string_lossy().into_owned(),
    ))
}

pub fn create_workspace(ctx: &Context, args: &CreateArgs) -> WsResult<Outcome> {
    let cfg = load_config(ctx)?;
    let name_or_path = args.name_or_path.as_str();
    let group = args.group.as_deref();
    let clean = name_or_path.trim();
    if clean.is_empty() {
        return Err(WsError::invalid_path(
            "workspace name or path cannot be empty",
        ));
    }
    let target: PathBuf = if let Some(g) = group {
        let Some(root) = cfg.group_root(g) else {
            return Err(WsError::unknown_group(g, cfg.group_names()));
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
    let _lock = crate::locking::writer_lock(ctx)?;
    std::fs::create_dir_all(&target)
        .map_err(|e| WsError::io(format!("could not create {}: {e}", target.display())))?;
    if args.git {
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
    Ok(Outcome::Workspace(make_record(
        ctx, &cfg, &target, None, false,
    )?))
}

/// Register `target` under `parent` (defaults to caller cwd) in `.ws.toml`.
pub fn child_add(ctx: &Context, args: &ChildAddArgs) -> WsResult<Outcome> {
    let (cfg, parent_sel) = resolve_target(ctx, args.parent.as_deref(), false)?;
    let parent_entry = parent_sel.entry.clone();
    let parent_canonical = parent_sel.canonical_required()?;
    let child_sel = select_target(ctx, &cfg, Some(args.target.as_str()), false)?;
    let child_entry = child_sel.entry.clone();
    let child_canonical = child_sel.canonical_required()?;
    if parent_canonical == child_canonical {
        return Err(WsError::invalid_path(format!(
            "workspace cannot be a child of itself: {}",
            parent_canonical.display()
        )));
    }
    let guard = crate::locking::acquire_writer(ctx)?;
    Ok(Outcome::Child(manifest::register_child(
        ctx,
        &guard,
        &parent_entry,
        &parent_canonical,
        &child_entry,
        &child_canonical,
        &child_sel.name,
        args.owned,
    )?))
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

fn git_status(dir: &Path, kind: Kind) -> GitStatus {
    if !kind.is_checkout() {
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
        Some(c) => (c.name.clone(), c.path.clone(), c.kind, c.owned, c.missing),
        None => (rec.name.clone(), rec.path.clone(), rec.kind, false, false),
    };
    let gs = git_status(Path::new(&path), kind);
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

pub fn workspace_status(ctx: &Context, args: &StatusArgs) -> WsResult<Outcome> {
    let (cfg, sel) = resolve_target(ctx, args.target.as_deref(), false)?;
    let rec = make_record(ctx, &cfg, &sel.entry, sel.group.clone(), true)?;
    let mut rows = vec![status_row("self", &rec, None)];
    if let Some(children) = &rec.children {
        for c in children {
            rows.push(status_row("child", &rec, Some(c)));
        }
    }
    Ok(Outcome::Statuses(rows))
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

fn git_health_error(dir: &Path, kind: Kind) -> Option<String> {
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
    if kind != Kind::Worktree {
        return None;
    }
    let admin = match git::git_path(dir, "--absolute-git-dir") {
        Ok(p) => p,
        Err(e) => return Some(e.message),
    };
    if !admin.join("commondir").exists() {
        return None;
    }
    if !admin.join("gitdir").is_file() {
        return Some("missing or invalid worktree backlink".to_string());
    }
    match git::verify_worktree_backlink(&admin, dir) {
        Ok(()) => None,
        Err(git::BacklinkProblem::Mismatch(text)) => {
            Some(format!("worktree backlink points elsewhere: {text}"))
        }
        // Read failures after the is_file gate reported nothing before.
        Err(_) => None,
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
            if let Some(issue) = git_health_error(&canonical, kind) {
                checks.push(check(
                    kind.as_str(),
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

pub fn doctor(ctx: &Context, _args: &DoctorArgs) -> WsResult<Outcome> {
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
    Ok(Outcome::Checks(checks))
}

/// Completion candidates for a `--completion` kind argument (Nushell only
/// as a command; the enumeration logic is core logic).
pub fn complete(ctx: &Context, args: &crate::args::CompleteArgs) -> WsResult<Outcome> {
    let items = match args.kind.as_str() {
        "groups" => crate::discovery::group_completions(ctx),
        "kinds" => KINDS.iter().map(|k| (*k).to_string()).collect(),
        _ => crate::discovery::target_completions(ctx),
    };
    Ok(Outcome::Completions(items))
}
