//! `worktree add`: validate, reserve missing directories, create branch if
//! needed, register/checkout via Git, copy includes, and publish the owned
//! child registration last. Failures clean up only this run's resources.

use crate::args::WorktreeAddArgs;
use crate::context::Context;
use crate::discovery::{make_record, resolve_target, select_target};
use crate::error::{Candidate, WsError, WsResult};
use crate::git;
use crate::includes;
use crate::manifest;
use crate::paths;
use crate::types::{Outcome, Workspace};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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

#[allow(clippy::too_many_arguments)]
fn cleanup_partial(
    ctx: &Context,
    main: &Path,
    reserved: &[Reserved],
    target: &Path,
    branch: &str,
    created_oid: &Option<String>,
    before: &[(String, Vec<String>)],
    after: &[(String, Vec<String>)],
) -> WsResult<()> {
    let registered = git::worktree_list(ctx, main)?;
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
        git::worktree_remove_cmd(ctx, main, target, true).map_err(WsError::git_failed)?;
    }
    if let Some(oid) = created_oid {
        let reference = format!("refs/heads/{branch}");
        let in_use = git::worktree_list(ctx, main)?
            .iter()
            .any(|w| w.fields.iter().any(|f| f == &format!("branch {reference}")));
        if in_use {
            return Err(WsError::io(format!("branch ({branch}) is in use; kept it")));
        }
        git::delete_ref(ctx, main, &reference, oid)?;
        // Restore tracking keys this run changed (only if still as we left them).
        if !after.is_empty() {
            let current = git::tracking_snapshot(ctx, main, branch);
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
                git::config_unset_all(ctx, main, key);
                for v in old_values {
                    git::config_add(ctx, main, key, v)?;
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

/// Pre-flight argument validation (pure): branch/base shape and the
/// `--dest`/`--parent` mutual exclusion, before any resolution or Git.
fn validate_add_args(args: &WorktreeAddArgs) -> WsResult<()> {
    let branch = &args.branch;
    if branch.trim().is_empty() {
        return Err(WsError::invalid_path("branch name cannot be empty"));
    }
    if branch.starts_with('-') {
        return Err(WsError::invalid_path(format!(
            "invalid git branch name: {branch}"
        )));
    }
    if args.dest.is_some() && args.parent.is_some() {
        return Err(WsError::usage("cannot specify both --dest and --parent"));
    }
    if let Some(b) = &args.base {
        if b.trim().is_empty() || b.starts_with('-') {
            return Err(WsError::invalid_path(format!("invalid git base: {b}")));
        }
    }
    Ok(())
}

/// Where a new branch starts from (pure decision over branch-state facts).
#[derive(Debug, PartialEq)]
enum StartPoint {
    ExistingLocal,
    Base(String),
    Remote(String),
    Head,
}

fn start_point(
    local: bool,
    on_remote: bool,
    base: Option<&str>,
    remote_ref: Option<&str>,
    branch: &str,
) -> WsResult<StartPoint> {
    if base.is_some() && (local || on_remote) {
        return Err(WsError::already_exists(format!(
            "cannot use --base when branch '{branch}' already exists"
        )));
    }
    Ok(if local {
        StartPoint::ExistingLocal
    } else if let Some(b) = base {
        StartPoint::Base(b.to_string())
    } else if on_remote {
        StartPoint::Remote(
            remote_ref
                .expect("on_remote implies a remote ref")
                .to_string(),
        )
    } else {
        StartPoint::Head
    })
}

/// Destination derivation (pure): explicit `--dest`, else inside the
/// `--parent` workspace, else a sibling named `<main><sep><slug>`.
fn candidate_path(
    args: &WorktreeAddArgs,
    parent_canonical: Option<&Path>,
    main_name: &str,
    separator: &str,
    home: &Path,
    cwd: &Path,
    sibling_root: &Path,
) -> WsResult<PathBuf> {
    if let Some(d) = &args.dest {
        return Ok(paths::absolutize_lexical(
            &paths::expand_tilde(d, home),
            cwd,
        ));
    }
    if let Some(parent) = parent_canonical {
        return Ok(parent.join(main_name));
    }
    let slug = slugify(&args.branch);
    if slug.is_empty() {
        return Err(WsError::invalid_path(format!(
            "could not derive a directory name for branch: {}",
            args.branch
        )));
    }
    Ok(sibling_root.join(format!("{main_name}{separator}{slug}")))
}

pub fn worktree_add(ctx: &Context, args: &WorktreeAddArgs) -> WsResult<Outcome> {
    let branch = args.branch.clone();
    validate_add_args(args)?;

    let (cfg, repo_sel) = resolve_target(ctx, args.repo.as_deref(), false)?;
    let repo_selected = repo_sel.canonical_required()?;
    let main = git::resolve_main_repo(ctx, &repo_selected)?;

    // Validate the branch name with Git itself.
    if !git::check_ref_format(ctx, &main, &branch) {
        return Err(WsError::invalid_path(format!(
            "invalid git branch name: {branch}"
        )));
    }

    let remote = git::remote_name(ctx, &main)?;
    let local_ref = format!("refs/heads/{branch}");
    let local = git::has_ref(ctx, &main, &local_ref)?;
    if !local && git::symbolic_ref_exists(ctx, &main, &local_ref) {
        return Err(WsError::git_refused(format!(
            "refusing to overwrite an existing symbolic branch ref: ({branch})"
        )));
    }
    let remote_ref = remote
        .as_ref()
        .map(|r| format!("refs/remotes/{r}/{branch}"));
    let on_remote = match &remote_ref {
        Some(r) => git::has_ref(ctx, &main, r)?,
        None => false,
    };
    // Start commit for a new branch: explicit base, else the same-name
    // remote branch, else the selected checkout's HEAD (the amended rule;
    // resolved in the selected checkout, not the main one).
    let start_oid: Option<String> = match start_point(
        local,
        on_remote,
        args.base.as_deref(),
        remote_ref.as_deref(),
        &branch,
    )? {
        StartPoint::ExistingLocal => None,
        StartPoint::Base(b) => Some(git::rev_parse_commit(ctx, &main, &b)?),
        StartPoint::Remote(r) => Some(git::rev_parse_commit(ctx, &main, &r)?),
        StartPoint::Head => Some(git::rev_parse_commit(ctx, &repo_selected, "HEAD")?),
    };

    let main_name = paths::base_name(&main)?;
    let parent_canonical: Option<PathBuf> = match &args.parent {
        Some(p) => {
            let sel = select_target(ctx, &cfg, Some(p), false)?;
            Some(sel.canonical_required()?)
        }
        None => None,
    };
    let candidate_lexical = candidate_path(
        args,
        parent_canonical.as_deref(),
        &main_name,
        &cfg.separator,
        &ctx.home,
        &ctx.cwd,
        main.parent().unwrap_or(Path::new("/")),
    )?;
    let dirs = missing_directories(&candidate_lexical)?;
    let target = dirs.last().cloned().unwrap();
    let common = git::git_path(ctx, &main, "--git-common-dir")?;
    if paths::contains(&common, &target) {
        return Err(WsError::protected(format!(
            "refusing destination inside Git metadata: {}",
            target.display()
        )));
    }
    if git::worktree_list(ctx, &main)?
        .iter()
        .any(|w| w.path == target)
    {
        return Err(WsError::already_exists(format!(
            "worktree already registered: {}",
            target.display()
        )));
    }
    let prior: Option<manifest::Snapshot> = match &parent_canonical {
        Some(parent) => Some(manifest::Snapshot::take(parent)?),
        None => None,
    };
    if let Some(prior_snap) = &prior {
        if prior_snap.matching(&ctx.home, &target).len() > 1 {
            return Err(WsError::ambiguous(
                format!("ambiguous existing child entry: {}", target.display()),
                vec![Candidate::entry(target.to_string_lossy().into_owned())],
            ));
        }
        if let Some(parent) = &parent_canonical {
            if let Some(prior_reg) = prior_snap.registration_for(&ctx.home, &target)? {
                let rec = manifest::child_record(parent, &ctx.home, &prior_reg.raw_path, true)?;
                manifest::assert_owned(&ctx.home, parent, parent, &rec.child)?;
            }
        }
    }

    let before = if local {
        Vec::new()
    } else {
        git::tracking_snapshot(ctx, &main, &branch)
    };
    let writer = crate::locking::acquire_writer(ctx)?;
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
            git::create_branch(ctx, &main, &branch, &oid)?;
            created_oid = Some(oid);
            after = git::tracking_snapshot(ctx, &main, &branch);
        }
        git::add_worktree(ctx, &main, &target, &branch)?;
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
        let rec = make_record(ctx, &cfg, &target, None, None, false)?;
        if let (Some(parent), Some(prior_snap)) = (&parent_canonical, &prior) {
            registering = true;
            let current = manifest::Snapshot::take(parent)?;
            if current.fingerprint(&ctx.home, &target) != prior_snap.fingerprint(&ctx.home, &target)
            {
                return Err(WsError::stale(format!(
                    "child registration changed during add: {}; retry",
                    target.display()
                )));
            }
            manifest::register_owned_child(ctx, &writer, &current, &target)?;
        }
        Ok(rec)
    })();

    match attempt {
        Ok(rec) => Ok(Outcome::Workspace(rec)),
        Err(err) => {
            let cleanup_result: WsResult<()> = (|| {
                if registering {
                    if let (Some(parent), Some(prior_snap)) = (&parent_canonical, &prior) {
                        let current = manifest::Snapshot::take(parent)?;
                        if current.fingerprint(&ctx.home, &target)
                            != prior_snap.fingerprint(&ctx.home, &target)
                        {
                            return Err(WsError::io(format!(
                                "parent registration changed; kept registered worktree ({}) and branch ({branch})",
                                target.display()
                            )));
                        }
                    }
                }
                cleanup_partial(
                    ctx,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn add_args(
        branch: &str,
        base: Option<&str>,
        dest: Option<&str>,
        parent: Option<&str>,
    ) -> WorktreeAddArgs {
        WorktreeAddArgs {
            branch: branch.to_string(),
            repo: None,
            base: base.map(str::to_string),
            dest: dest.map(str::to_string),
            parent: parent.map(str::to_string),
        }
    }

    #[test]
    fn slugify_table() {
        assert_eq!(slugify("feat/x"), "feat-x");
        assert_eq!(slugify("a//b"), "a-b");
        assert_eq!(slugify("-x-"), "x");
        assert_eq!(slugify("a.b_c-d"), "a.b_c-d");
        assert_eq!(slugify("///"), "");
        assert_eq!(slugify(""), "");
        assert_eq!(slugify("ünïcödé"), "n-c-d");
    }

    #[test]
    fn validate_add_args_table() {
        assert!(validate_add_args(&add_args("feat", None, None, None)).is_ok());
        assert!(validate_add_args(&add_args("feat", Some("main"), Some("/d"), None)).is_ok());
        for (args, needle) in [
            (add_args("", None, None, None), "cannot be empty"),
            (add_args("  ", None, None, None), "cannot be empty"),
            (add_args("-x", None, None, None), "invalid git branch name"),
            (
                add_args("feat", None, Some("/d"), Some("/p")),
                "cannot specify both --dest and --parent",
            ),
            (add_args("feat", Some(""), None, None), "invalid git base"),
            (
                add_args("feat", Some("-main"), None, None),
                "invalid git base",
            ),
        ] {
            let err = validate_add_args(&args).unwrap_err();
            assert!(err.message.contains(needle), "{} -> {err:?}", err.message);
        }
    }

    #[test]
    fn start_point_table() {
        assert_eq!(
            start_point(true, false, None, None, "x").unwrap(),
            StartPoint::ExistingLocal
        );
        assert_eq!(
            start_point(false, false, Some("dev"), None, "x").unwrap(),
            StartPoint::Base("dev".to_string())
        );
        assert_eq!(
            start_point(false, true, None, Some("refs/remotes/origin/x"), "x").unwrap(),
            StartPoint::Remote("refs/remotes/origin/x".to_string())
        );
        assert_eq!(
            start_point(false, false, None, None, "x").unwrap(),
            StartPoint::Head
        );
        for (local, on_remote) in [(true, false), (false, true), (true, true)] {
            let err = start_point(local, on_remote, Some("dev"), Some("r"), "x").unwrap_err();
            assert!(
                err.message
                    .contains("cannot use --base when branch 'x' already exists"),
                "{}",
                err.message
            );
        }
    }

    #[test]
    fn candidate_path_table() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        // Explicit dest: relative absolutized, tilde expanded.
        let a = add_args("feat", None, Some("rel/path"), None);
        assert_eq!(
            candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap(),
            PathBuf::from("/work/rel/path")
        );
        let a = add_args("feat", None, Some("~/x"), None);
        assert_eq!(
            candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap(),
            PathBuf::from("/home/u/x")
        );
        // Parent: inside the parent workspace under the main repo name.
        let a = add_args("feat", None, None, Some("/parent/ws"));
        assert_eq!(
            candidate_path(
                &a,
                Some(Path::new("/parent/ws")),
                "repo",
                "--",
                home,
                cwd,
                Path::new("/srv")
            )
            .unwrap(),
            PathBuf::from("/parent/ws/repo")
        );
        // Default: sibling `<main><sep><slug>`.
        let a = add_args("feat/x", None, None, None);
        assert_eq!(
            candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap(),
            PathBuf::from("/srv/repo--feat-x")
        );
        // Unslugifiable branch is an error.
        let a = add_args("///", None, None, None);
        let err = candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap_err();
        assert!(err.message.contains("could not derive a directory name"));
    }

    fn temp_root(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ws-worktree-test-{}-{n}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn missing_directories_table() {
        let root = temp_root("missing");
        std::fs::create_dir_all(root.join("a")).unwrap();
        assert_eq!(
            missing_directories(&root.join("a/b/c")).unwrap(),
            vec![root.join("a/b"), root.join("a/b/c")]
        );
        let err = missing_directories(&root.join("a")).unwrap_err();
        assert!(err.message.contains("target path already exists"));
        let err = missing_directories(&root.join("new/.git/wt")).unwrap_err();
        assert!(
            err.message.contains("inside Git metadata"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
