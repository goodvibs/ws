//! `worktree add`: validate, reserve missing directories, create branch if
//! needed, register/checkout via Git, copy includes, and publish the owned
//! child registration last. Failures clean up only this run's resources.

use crate::config::load_config;
use crate::context::Context;
use crate::discovery::{make_record, select_target};
use crate::error::{WsError, WsResult};
use crate::git;
use crate::includes;
use crate::manifest;
use crate::paths;
use crate::types::Workspace;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub struct WorktreeAddRequest {
    pub branch: String,
    pub repo: Option<String>,
    pub base: Option<String>,
    pub dest: Option<String>,
    pub parent: Option<String>,
}

fn slugify(branch: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in branch.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
            out.push(c);
            last_dash = c == '-';
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.starts_with('-') {
        out.remove(0);
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(unix)]
fn dir_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(p).ok()?;
    if !md.is_dir() || std::fs::canonicalize(p).ok()? != p {
        return None;
    }
    Some((md.dev(), md.ino()))
}
#[cfg(not(unix))]
fn dir_id(p: &Path) -> Option<(u64, u64)> {
    if std::fs::canonicalize(p).ok()? != p {
        return None;
    }
    Some((0, 0))
}

struct Reserved {
    path: PathBuf,
    id: Option<(u64, u64)>,
}

/// Missing directories on the way to `dest` (lexical), resolved against the
/// canonical existing ancestor, mirroring the legacy reservation scheme.
fn missing_directories(dest_lexical: &Path) -> WsResult<Vec<PathBuf>> {
    if paths::entry_exists(dest_lexical) {
        return Err(WsError::already_exists(format!(
            "target path already exists: {}",
            dest_lexical.display()
        )));
    }
    let mut suffix: Vec<OsString> = Vec::new();
    let mut cursor = dest_lexical.to_path_buf();
    while !paths::entry_exists(&cursor) {
        match cursor.file_name() {
            Some(n) => suffix.push(n.to_os_string()),
            None => break,
        }
        match cursor.parent() {
            Some(p) => cursor = p.to_path_buf(),
            None => break,
        }
    }
    let ancestor = std::fs::canonicalize(&cursor).map_err(|_| {
        WsError::invalid_path(format!("not a destination directory: {}", cursor.display()))
    })?;
    if !ancestor.is_dir() {
        return Err(WsError::invalid_path(format!(
            "not a destination directory: {}",
            cursor.display()
        )));
    }
    let mut paths_out = Vec::new();
    let mut dir = ancestor;
    for comp in suffix.iter().rev() {
        dir = dir.join(comp);
        paths_out.push(dir.clone());
    }
    if paths_out
        .iter()
        .next_back()
        .map(|t| {
            t.components()
                .any(|c| c.as_os_str().to_string_lossy().to_lowercase() == ".git")
        })
        .unwrap_or(false)
    {
        return Err(WsError::protected(format!(
            "refusing destination inside Git metadata: {}",
            paths_out.last().unwrap().display()
        )));
    }
    Ok(paths_out)
}

fn cleanup_partial(
    main: &Path,
    reserved: &[Reserved],
    target: &Path,
    branch: &str,
    created_oid: &Option<String>,
    before: &[(String, Vec<String>)],
    after: &[(String, Vec<String>)],
) -> WsResult<()> {
    let registered = git::worktree_list(main)?;
    if registered.iter().any(|w| w.path == target) {
        let own = reserved.iter().find(|r| r.path == target);
        let reg = registered.iter().find(|w| w.path == target).unwrap();
        let branch_field = format!("branch refs/heads/{branch}");
        let own_matches = own
            .map(|o| o.id.is_some() && o.id == dir_id(target))
            .unwrap_or(false);
        if !own_matches || !reg.fields.iter().any(|f| f == &branch_field) {
            return Err(WsError::io(format!(
                "worktree identity changed; kept {} and branch ({branch})",
                target.display()
            )));
        }
        let out = git::run_git_raw(
            Some(main),
            &[
                "worktree".into(),
                "remove".into(),
                "--force".into(),
                "--".into(),
                target.as_os_str().into(),
            ],
            false,
        );
        if !out.success() {
            return Err(WsError::git_failed(out.stderr_text()));
        }
    }
    if let Some(oid) = created_oid {
        let reference = format!("refs/heads/{branch}");
        let in_use = git::worktree_list(main)?
            .iter()
            .any(|w| w.fields.iter().any(|f| f == &format!("branch {reference}")));
        if in_use {
            return Err(WsError::io(format!("branch ({branch}) is in use; kept it")));
        }
        let out = git::run_git_raw(
            Some(main),
            &[
                "update-ref".into(),
                "--no-deref".into(),
                "-d".into(),
                reference.into(),
                oid.into(),
            ],
            false,
        );
        if !out.success() {
            return Err(WsError::git_failed(out.stderr_text()));
        }
        // Restore tracking keys this run changed (only if still as we left them).
        if !after.is_empty() {
            let current = git::tracking_snapshot(main, branch);
            for (i, (key, old_values)) in before.iter().enumerate() {
                let after_entry = &after[i];
                if *old_values == after_entry.1 {
                    continue;
                }
                if current.get(i).map(|c| &c.1) != Some(&after_entry.1) {
                    return Err(WsError::io(format!(
                        "tracking configuration changed; kept ({key})"
                    )));
                }
                let _ = git::run_git_raw(
                    Some(main),
                    &[
                        "config".into(),
                        "--local".into(),
                        "--unset-all".into(),
                        key.into(),
                    ],
                    false,
                );
                for v in old_values {
                    let r = git::run_git_raw(
                        Some(main),
                        &[
                            "config".into(),
                            "--local".into(),
                            "--add".into(),
                            key.into(),
                            v.into(),
                        ],
                        false,
                    );
                    if !r.success() {
                        return Err(WsError::git_failed(r.stderr_text()));
                    }
                }
            }
        }
    }
    for d in reserved.iter().rev() {
        if !paths::entry_exists(&d.path) {
            continue;
        }
        if d.id != dir_id(&d.path) {
            return Err(WsError::io(format!(
                "directory identity changed; kept ({})",
                d.path.display()
            )));
        }
        // Empty directories only: never recursively clean up unknown files.
        std::fs::remove_dir(&d.path)
            .map_err(|e| WsError::io(format!("could not remove {}: {e}", d.path.display())))?;
    }
    Ok(())
}

pub fn worktree_add(ctx: &Context, req: WorktreeAddRequest) -> WsResult<Workspace> {
    let cfg = load_config(ctx)?;
    let branch = req.branch.clone();
    if branch.trim().is_empty() {
        return Err(WsError::invalid_path("branch name cannot be empty"));
    }
    if branch.starts_with('-') {
        return Err(WsError::invalid_path(format!(
            "invalid git branch name: {branch}"
        )));
    }
    if req.dest.is_some() && req.parent.is_some() {
        return Err(WsError::usage("cannot specify both --dest and --parent"));
    }
    if let Some(b) = &req.base {
        if b.trim().is_empty() || b.starts_with('-') {
            return Err(WsError::invalid_path(format!("invalid git base: {b}")));
        }
    }

    let repo_sel = select_target(ctx, &cfg, req.repo.as_deref(), false)?;
    let repo_selected = repo_sel.canonical_required()?;
    let main = git::resolve_main_repo(&repo_selected)?;

    // Validate the branch name with Git itself.
    let check = git::run_git_raw(
        Some(&main),
        &[
            "check-ref-format".into(),
            "--branch".into(),
            branch.clone().into(),
        ],
        false,
    );
    if !check.success() || check.stdout_text().trim_end_matches('\n') != branch {
        return Err(WsError::invalid_path(format!(
            "invalid git branch name: {branch}"
        )));
    }

    let remote = git::remote_name(&main)?;
    let local_ref = format!("refs/heads/{branch}");
    let local = git::has_ref(&main, &local_ref)?;
    if !local
        && git::run_git_raw(
            Some(&main),
            &[
                "symbolic-ref".into(),
                "--quiet".into(),
                local_ref.clone().into(),
            ],
            false,
        )
        .success()
    {
        return Err(WsError::git_refused(format!(
            "refusing to overwrite an existing symbolic branch ref: ({branch})"
        )));
    }
    let remote_ref = remote
        .as_ref()
        .map(|r| format!("refs/remotes/{r}/{branch}"));
    let on_remote = match &remote_ref {
        Some(r) => git::has_ref(&main, r)?,
        None => false,
    };
    if req.base.is_some() && (local || on_remote) {
        return Err(WsError::already_exists(format!(
            "cannot use --base when branch '{branch}' already exists"
        )));
    }
    // Start commit for a new branch: explicit base, else the same-name
    // remote branch, else the selected checkout's HEAD (the amended rule;
    // resolved in the selected checkout, not the main one).
    let start_oid: Option<String> = if local {
        None
    } else if let Some(b) = &req.base {
        Some(git::rev_parse_commit(&main, b)?)
    } else if on_remote {
        Some(git::rev_parse_commit(&main, remote_ref.as_ref().unwrap())?)
    } else {
        Some(git::rev_parse_commit(&repo_selected, "HEAD")?)
    };

    let main_name = paths::base_name(&main)?;
    let parent_canonical: Option<PathBuf> = match &req.parent {
        Some(p) => {
            let sel = select_target(ctx, &cfg, Some(p), false)?;
            Some(sel.canonical_required()?)
        }
        None => None,
    };
    let candidate_lexical: PathBuf = if let Some(d) = &req.dest {
        paths::absolutize_lexical(&paths::expand_tilde(d, &ctx.home), &ctx.cwd)
    } else if let Some(parent) = &parent_canonical {
        parent.join(&main_name)
    } else {
        let slug = slugify(&branch);
        if slug.is_empty() {
            return Err(WsError::invalid_path(format!(
                "could not derive a directory name for branch: {branch}"
            )));
        }
        main.parent()
            .unwrap_or(Path::new("/"))
            .join(format!("{main_name}{}{slug}", cfg.separator))
    };
    let dirs = missing_directories(&candidate_lexical)?;
    let target = dirs.last().cloned().unwrap();
    let common = git::git_path(&main, "--git-common-dir")?;
    if paths::contains(&common, &target) {
        return Err(WsError::protected(format!(
            "refusing destination inside Git metadata: {}",
            target.display()
        )));
    }
    if git::worktree_list(&main)?.iter().any(|w| w.path == target) {
        return Err(WsError::already_exists(format!(
            "worktree already registered: {}",
            target.display()
        )));
    }
    let prior_entries: Vec<manifest::RawEntry> = match &parent_canonical {
        Some(parent) => {
            let content = manifest::read_manifest_content(parent)?;
            let all = match &content {
                Some(text) => manifest::parse_manifest(text, &manifest::manifest_path(parent))?,
                None => Vec::new(),
            };
            all.into_iter()
                .filter(|e| manifest::child_entry_path(parent, &ctx.home, &e.raw_path) == target)
                .collect()
        }
        None => Vec::new(),
    };
    if prior_entries.len() > 1 {
        return Err(WsError::ambiguous(
            format!("ambiguous existing child entry: {}", target.display()),
            vec![serde_json::json!({ "entry": target.to_string_lossy() })],
        ));
    }
    if let Some(parent) = &parent_canonical {
        if let Some(prior) = prior_entries.first() {
            let rec = manifest::child_record(parent, &ctx.home, &prior.raw_path, true)?;
            manifest::assert_owned(&ctx.home, parent, parent, &rec.child)?;
        }
    }

    let before = if local {
        Vec::new()
    } else {
        git::tracking_snapshot(&main, &branch)
    };
    let _writer = crate::removal::writer_lock(ctx);
    let mut reserved: Vec<Reserved> = Vec::new();
    let mut created_oid: Option<String> = None;
    let mut after: Vec<(String, Vec<String>)> = Vec::new();
    let mut registering = false;

    let attempt = (|| -> WsResult<Workspace> {
        for d in &dirs {
            std::fs::create_dir(d)
                .map_err(|e| WsError::io(format!("could not create {}: {e}", d.display())))?;
            reserved.push(Reserved {
                path: d.clone(),
                id: dir_id(d),
            });
        }
        if !local {
            let oid = start_oid.clone().unwrap();
            let out = git::run_git_raw(
                Some(&main),
                &[
                    "branch".into(),
                    "--".into(),
                    branch.clone().into(),
                    oid.clone().into(),
                ],
                false,
            );
            if !out.success() {
                return Err(WsError::git_failed(out.stderr_text()));
            }
            created_oid = Some(oid);
            after = git::tracking_snapshot(&main, &branch);
        }
        let out = git::run_git_raw(
            Some(&main),
            &[
                "worktree".into(),
                "add".into(),
                "--".into(),
                target.as_os_str().into(),
                OsString::from(&branch),
            ],
            false,
        );
        if !out.success() {
            return Err(WsError::git_failed(out.stderr_text()));
        }
        if reserved
            .last()
            .map(|r| r.id != dir_id(&target))
            .unwrap_or(false)
        {
            return Err(WsError::stale(format!(
                "worktree identity changed: {}",
                target.display()
            )));
        }
        includes::copy_includes(&main, &target, &cfg.include_file)?;
        let rec = make_record(ctx, &cfg, &target, None, false)?;
        if let Some(parent) = &parent_canonical {
            registering = true;
            let current_content = manifest::read_manifest_content(parent)?;
            let current_entries = match &current_content {
                Some(text) => manifest::parse_manifest(text, &manifest::manifest_path(parent))?,
                None => Vec::new(),
            };
            let current_prior: Vec<_> = current_entries
                .iter()
                .filter(|e| manifest::child_entry_path(parent, &ctx.home, &e.raw_path) == target)
                .cloned()
                .collect();
            let prior_sig: Vec<(String, bool)> = prior_entries
                .iter()
                .map(|e| (e.raw_path.clone(), e.owned))
                .collect();
            let current_sig: Vec<(String, bool)> = current_prior
                .iter()
                .map(|e| (e.raw_path.clone(), e.owned))
                .collect();
            if current_sig != prior_sig {
                return Err(WsError::stale(format!(
                    "child registration changed during add: {}; retry",
                    target.display()
                )));
            }
            crate::ops::register_owned_child(ctx, parent, &target, &current_content)?;
        }
        Ok(rec)
    })();

    match attempt {
        Ok(rec) => Ok(rec),
        Err(err) => {
            let cleanup_result: WsResult<()> = (|| {
                if registering {
                    if let Some(parent) = &parent_canonical {
                        let content = manifest::read_manifest_content(parent)?;
                        let entries = match &content {
                            Some(text) => {
                                manifest::parse_manifest(text, &manifest::manifest_path(parent))?
                            }
                            None => Vec::new(),
                        };
                        let current: Vec<(String, bool)> = entries
                            .iter()
                            .filter(|e| {
                                manifest::child_entry_path(parent, &ctx.home, &e.raw_path) == target
                            })
                            .map(|e| (e.raw_path.clone(), e.owned))
                            .collect();
                        let prior_sig: Vec<(String, bool)> = prior_entries
                            .iter()
                            .map(|e| (e.raw_path.clone(), e.owned))
                            .collect();
                        if current != prior_sig {
                            return Err(WsError::io(format!(
                                "parent registration changed; kept registered worktree ({}) and branch ({branch})",
                                target.display()
                            )));
                        }
                    }
                }
                cleanup_partial(
                    &main,
                    &reserved,
                    &target,
                    &branch,
                    &created_oid,
                    &before,
                    &after,
                )
            })();
            match cleanup_result {
                Ok(()) => Err(err),
                Err(cleanup_err) => Err(WsError::with_details(
                    &err.code.clone(),
                    format!(
                        "{}; cleanup incomplete for ({}), branch ({branch}): {}",
                        err.message,
                        target.display(),
                        cleanup_err.message
                    ),
                    err.details.clone(),
                )),
            }
        }
    }
}
