//! Removal: one planner/executor for `rm`, `worktree rm`, and
//! `child rm --delete`. Every invocation replans from current disk state;
//! there is no durable journal, retry receipt, or operation identity.

use crate::config::{load_config, Config};
use crate::context::Context;
use crate::discovery::select_target;
use crate::error::{WsError, WsResult};
use crate::git;
use crate::manifest::{self, ChildEntry};
use crate::paths;
use crate::types::{
    Child, ChildRmOutcome, ChildRmResult, Effect, Preview, RemovalOutcome, RemovalResult,
};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Writer lock (advisory, released by the OS on process death).

pub struct WriterLock {
    _file: Option<std::fs::File>,
}

pub fn writer_lock(ctx: &Context) -> WriterLock {
    let try_acquire = || -> Option<std::fs::File> {
        std::fs::create_dir_all(&ctx.state_dir).ok()?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(ctx.state_dir.join("writer.lock"))
            .ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if r != 0 {
                return None;
            }
        }
        Some(file)
    };
    WriterLock {
        _file: try_acquire(),
    }
}

// ---------------------------------------------------------------------------
// Identity / protection helpers.

fn removal_key(entry: &Path) -> WsResult<PathBuf> {
    if !entry.is_absolute() {
        return Err(WsError::invalid_path(format!(
            "expected an absolute removal entry without traversal: {}",
            entry.display()
        )));
    }
    for comp in entry.components() {
        let bad = match &comp {
            std::path::Component::ParentDir => true,
            std::path::Component::Normal(s) => {
                let s = s.to_string_lossy();
                s.len() >= 2 && s.chars().all(|c| c == '.')
            }
            _ => false,
        };
        if bad {
            return Err(WsError::invalid_path(format!(
                "expected an absolute removal entry without traversal: {}",
                entry.display()
            )));
        }
    }
    let selected = paths::normalize_lexical(entry);
    paths::check_ancestors(&selected)?;
    let is_real_dir = std::fs::symlink_metadata(&selected)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if is_real_dir {
        return std::fs::canonicalize(&selected)
            .map_err(|e| WsError::io(format!("cannot resolve {}: {e}", selected.display())));
    }
    match selected.parent() {
        Some(parent) => {
            let canon_parent = std::fs::canonicalize(parent)
                .map_err(|e| WsError::io(format!("cannot resolve {}: {e}", parent.display())))?;
            match selected.file_name() {
                Some(name) => Ok(canon_parent.join(name)),
                None => Ok(selected),
            }
        }
        None => Ok(selected),
    }
}

fn protect(ctx: &Context, cfg: &Config, entry: &Path) -> WsResult<()> {
    let link = paths::is_symlink_entry(entry);
    let cwd_check = if link {
        paths::normalize_lexical(&ctx.cwd)
    } else {
        std::fs::canonicalize(&ctx.cwd).unwrap_or_else(|_| paths::normalize_lexical(&ctx.cwd))
    };
    if paths::contains(entry, &cwd_check) {
        return Err(WsError::protected(format!(
            "refusing to remove current directory or ancestor: ({}); retry from outside the workspace",
            entry.display()
        )));
    }
    if !link {
        let mut roots: Vec<PathBuf> = vec![PathBuf::from("/"), ctx.home.clone()];
        for (_, root) in &cfg.groups {
            roots.push(
                std::fs::canonicalize(root).unwrap_or_else(|_| paths::normalize_lexical(root)),
            );
        }
        for root in &roots {
            if paths::contains(entry, root) {
                return Err(WsError::protected(format!(
                    "refusing to remove protected root ({}) or its ancestor: ({})",
                    root.display(),
                    entry.display()
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Git inspection for removal.

#[derive(Debug, Clone)]
struct GitInspect {
    common: PathBuf,
    admin: PathBuf,
    members: Vec<git::WorktreeRegistration>,
}

fn removal_kind(dir: &Path, kind: &str) -> WsResult<String> {
    if kind != "default" {
        return Ok(kind.to_string());
    }
    let is_file = |p: PathBuf| std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false);
    let is_dir = |p: PathBuf| std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false);
    if is_file(dir.join("HEAD")) && is_dir(dir.join("objects")) && is_dir(dir.join("refs")) {
        let bare = git::git_line(dir, &["rev-parse", "--is-bare-repository"])?;
        if bare == "true" {
            return Ok("repo".to_string());
        }
        return Err(WsError::git_refused(format!(
            "refusing to remove a Git administrative directory: ({})",
            dir.display()
        )));
    }
    Ok("default".to_string())
}

fn git_inspect(dir: &Path, kind: &str) -> WsResult<Option<GitInspect>> {
    if kind != "repo" && kind != "worktree" {
        return Ok(None);
    }
    let common = git::git_path(dir, "--git-common-dir")?;
    let admin = git::git_path(dir, "--absolute-git-dir")?;
    let bare = kind == "repo" && common == dir;
    let top = if bare {
        dir.to_path_buf()
    } else {
        git::git_path(dir, "--show-toplevel")?
    };
    let members = git::worktree_list(&common)?;
    let own: Vec<&git::WorktreeRegistration> = members.iter().filter(|m| m.path == dir).collect();
    if dir != top || own.len() != 1 {
        return Err(WsError::git_refused(format!(
            "not a registered Git ({kind}): ({})",
            dir.display()
        )));
    }
    if kind == "worktree" {
        let expected_parent = common.join("worktrees");
        if admin == common || admin.parent() != Some(expected_parent.as_path()) {
            return Err(WsError::git_refused(format!(
                "not a linked git worktree: ({})",
                dir.display()
            )));
        }
        let backlink_file = admin.join("gitdir");
        let back = std::fs::read_to_string(&backlink_file).map_err(|e| {
            WsError::git_refused(format!(
                "broken Git worktree backlink: ({}): {e}",
                dir.display()
            ))
        })?;
        let joined = paths::absolutize_lexical(Path::new(back.trim()), &admin);
        let resolved = std::fs::canonicalize(&joined).unwrap_or(joined);
        let expected = dir.join(".git");
        let expected_resolved = std::fs::canonicalize(&expected).unwrap_or(expected);
        if resolved != expected_resolved {
            return Err(WsError::git_refused(format!(
                "broken Git worktree backlink: ({})",
                dir.display()
            )));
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
    Ok(Some(GitInspect {
        common,
        admin,
        members,
    }))
}

fn covered(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| paths::contains(r, path))
}

/// Refuse dirty worktrees (without `--force`), allowing untracked entries
/// only inside planned child actions, and protecting tracked files that a
/// child action would dirty. Returns whether the disposable manifest must
/// be moved aside for Git's own final check.
fn check_clean(dir: &Path, roots: &[PathBuf], disposable: bool) -> WsResult<bool> {
    let read = |args: &[&str]| -> WsResult<String> {
        let full: Vec<std::ffi::OsString> = args.iter().map(|s| s.into()).collect();
        let out = git::run_git_raw(Some(dir), &full, true);
        if !out.success() {
            return Err(WsError::git_failed(format!(
                "could not inspect Git state at ({}): {}",
                dir.display(),
                out.stderr_text()
            )));
        }
        Ok(out.stdout_text())
    };
    let index = read(&["ls-files", "--stage", "-z"])?;
    for row in index.split('\0').filter(|r| !r.is_empty()) {
        let name = row.splitn(2, '\t').last().unwrap_or("");
        if row.starts_with("160000 ") {
            return Err(WsError::git_refused(format!(
                "worktree contains a submodule; use --force: ({})",
                dir.display()
            )));
        }
        if covered(&dir.join(name), roots) {
            return Err(WsError::git_refused(format!(
                "child removal would dirty tracked files in worktree: ({})",
                dir.display()
            )));
        }
    }
    let status = read(&[
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ])?;
    let mut move_manifest = false;
    for row in status.split('\0').filter(|r| !r.is_empty()) {
        if row == "?? .ws.toml" && disposable {
            move_manifest = true;
        } else if !(row.starts_with("?? ") && covered(&dir.join(&row[3..]), roots)) {
            return Err(WsError::git_refused(format!(
                "refusing to remove dirty worktree without --force: ({}) ({row})",
                dir.display()
            )));
        }
    }
    Ok(move_manifest)
}

fn git_worktree_remove(
    dir: &Path,
    common: &Path,
    dir_id: &paths::Identity,
    move_manifest: bool,
    force: bool,
) -> WsResult<()> {
    let manifest_file = dir.join(".ws.toml");
    let mut hold: Option<PathBuf> = None;
    if move_manifest {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let hold_dir = dir
            .parent()
            .unwrap_or(Path::new("/"))
            .join(format!(".ws-manifest-{}-{n}", std::process::id()));
        std::fs::create_dir(&hold_dir)
            .map_err(|e| WsError::io(format!("could not stage manifest aside: {e}")))?;
        std::fs::rename(&manifest_file, hold_dir.join(".ws.toml")).map_err(|e| {
            let _ = std::fs::remove_dir(&hold_dir);
            WsError::io(format!("could not stage manifest aside: {e}"))
        })?;
        hold = Some(hold_dir);
    }
    let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "remove".into()];
    if force {
        args.push("--force".into());
    }
    args.push("--".into());
    args.push(dir.as_os_str().into());
    let out = git::run_git_raw(Some(common), &args, false);
    if !out.success() {
        let failure = out.stderr_text();
        if let Some(hold_dir) = &hold {
            let original_ok = paths::check_ancestors(dir).is_ok()
                && paths::identity_of(dir).as_ref() == Some(dir_id)
                && !paths::entry_exists(&manifest_file);
            if original_ok {
                let _ = std::fs::rename(hold_dir.join(".ws.toml"), &manifest_file);
                if !paths::entry_exists(&manifest_file) {
                    let _ = std::fs::remove_dir(hold_dir);
                }
            }
            return Err(WsError::git_failed(format!(
                "git worktree remove failed for ({}): {failure}; original manifest preserved in ({})",
                dir.display(),
                hold_dir.display()
            )));
        }
        return Err(WsError::git_failed(format!(
            "git worktree remove failed for ({}): {failure}",
            dir.display()
        )));
    }
    if let Some(hold_dir) = hold {
        let _ = std::fs::remove_file(hold_dir.join(".ws.toml"));
        let _ = std::fs::remove_dir(&hold_dir);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Plan construction.

#[derive(Debug, Clone)]
struct Node {
    path: PathBuf,
    id: paths::Identity,
    kind: String,
    manifest_content: Option<String>,
    edges: Vec<ChildEntry>,
    disposable: bool,
    git: Option<GitInspect>,
    deps: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
struct Authorizer {
    parent_key: PathBuf,
    parent_id: paths::Identity,
    content: Option<String>,
    selected: ChildEntry,
}

#[allow(dead_code)]
struct Plan {
    root_key: PathBuf,
    root_kind: String,
    nodes: Vec<Node>,
    authorizer: Option<Authorizer>,
    child_delete: bool,
    child_before: Option<Child>,
}

fn dotgit_type_ok(dir: &Path) -> bool {
    match std::fs::metadata(dir.join(".git")) {
        Ok(md) => md.is_dir() || md.is_file(),
        Err(_) => std::fs::symlink_metadata(dir.join(".git"))
            .map(|md| !md.file_type().is_symlink())
            .unwrap_or(true),
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_node(
    ctx: &Context,
    cfg: &Config,
    key: &Path,
    recursive: bool,
    stack: &mut Vec<PathBuf>,
    known: &mut Vec<Node>,
) -> WsResult<()> {
    if stack.contains(&key.to_path_buf()) {
        let mut chain: Vec<String> = stack.iter().map(|p| p.display().to_string()).collect();
        chain.push(key.display().to_string());
        return Err(WsError::ownership(format!(
            "ownership cycle: ({})",
            chain.join(" -> ")
        )));
    }
    if known.iter().any(|n| n.path == key) {
        return Ok(());
    }
    protect(ctx, cfg, key)?;
    let Some(id) = paths::identity_of(key) else {
        return Err(WsError::not_found(format!(
            "workspace directory does not exist: ({})",
            key.display()
        )));
    };
    if id.ty != "dir" && id.ty != "symlink" {
        return Err(WsError::not_found(format!(
            "workspace directory does not exist: ({})",
            key.display()
        )));
    }
    let kind = if id.ty == "symlink" {
        "symlink".to_string()
    } else {
        let detected = manifest::detect_kind(key);
        let k = removal_kind(key, &detected)?;
        if !dotgit_type_ok(key) {
            return Err(WsError::git_refused(format!(
                "unexpected .git entry at ({})",
                key.display()
            )));
        }
        k
    };
    let (content, edges, disposable) = if kind == "symlink" {
        (None, Vec::new(), false)
    } else {
        let data = manifest::read_manifest(key)?;
        let (content, entries) = match &data {
            Some(d) => (Some(d.content.clone()), d.entries.clone()),
            None => (None, Vec::new()),
        };
        let disposable = match &content {
            Some(c) => manifest::is_disposable(c),
            None => false,
        };
        let mut edges = Vec::new();
        for e in &entries {
            edges.push(manifest::child_record(
                key,
                &ctx.home,
                &e.raw_path,
                e.owned,
            )?);
        }
        (content, edges, disposable)
    };
    if !recursive && !edges.is_empty() {
        return Err(WsError::with_details(
            "ownership",
            format!(
                "workspace has {} child registrations; deal with children first or pass --recursive: ({})",
                edges.len(),
                key.display()
            ),
            serde_json::json!({ "path": key.to_string_lossy(), "children": edges.len() }),
        ));
    }
    let git = git_inspect(key, &kind)?;
    let node = Node {
        path: key.to_path_buf(),
        id,
        kind,
        manifest_content: content,
        edges,
        disposable,
        git,
        deps: Vec::new(),
    };
    known.push(node);
    stack.push(key.to_path_buf());
    let owned_edges: Vec<ChildEntry> = known
        .iter()
        .find(|n| n.path == key)
        .map(|n| n.edges.iter().filter(|e| e.child.owned).cloned().collect())
        .unwrap_or_default();
    for edge in &owned_edges {
        manifest::assert_owned(&ctx.home, key, key, &edge.child)?;
        let ekey = removal_key(&edge.entry)?;
        if paths::entry_exists(&ekey) {
            collect_node(ctx, cfg, &ekey, recursive, stack, known)?;
        }
    }
    stack.pop();
    Ok(())
}

fn check_references(nodes: &[Node], edges: &[ChildEntry]) -> WsResult<()> {
    for c in edges.iter().filter(|e| !e.child.owned) {
        let dest = PathBuf::from(&c.child.path);
        let dest_is_dir = std::fs::metadata(&dest)
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if dest_is_dir {
            for n in nodes.iter().filter(|n| n.kind != "symlink") {
                if paths::contains(&n.path, &dest) {
                    return Err(WsError::ownership(format!(
                        "non-owned child would be destroyed: ({}) ({}); move it outside the removal footprint first",
                        c.child.raw_path, dest.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

fn order_nodes(nodes: &mut [Node], force: bool) -> WsResult<Vec<usize>> {
    let mut all_deps: Vec<Vec<usize>> = Vec::new();
    for i in 0..nodes.len() {
        let mut deps: Vec<usize> = Vec::new();
        for j in 0..nodes.len() {
            if i != j
                && paths::contains(&nodes[i].path, &nodes[j].path)
                && nodes[i].path != nodes[j].path
            {
                deps.push(j);
            }
        }
        if nodes[i].kind == "repo" {
            if !force {
                return Err(WsError::git_refused(format!(
                    "refusing to remove git repository without --force: ({})",
                    nodes[i].path.display()
                )));
            }
            let members: Vec<git::WorktreeRegistration> = nodes[i]
                .git
                .as_ref()
                .map(|g| g.members.clone())
                .unwrap_or_default();
            for m in members.iter().filter(|m| m.path != nodes[i].path) {
                let found = nodes.iter().position(|x| {
                    x.kind == "worktree"
                        && x.path == m.path
                        && x.git.as_ref().map(|g| &g.common)
                            == nodes[i].git.as_ref().map(|g| &g.common)
                });
                match found {
                    Some(idx) => {
                        if !deps.contains(&idx) {
                            deps.push(idx);
                        }
                    }
                    None => {
                        return Err(WsError::git_refused(format!(
                            "refusing to remove git repository with active linked worktree outside the plan: ({})",
                            m.path.display()
                        )))
                    }
                }
            }
        }
        all_deps.push(deps);
    }
    let dep_paths: Vec<Vec<PathBuf>> = all_deps
        .iter()
        .map(|deps| deps.iter().map(|&j| nodes[j].path.clone()).collect())
        .collect();
    for (i, node) in nodes.iter_mut().enumerate() {
        node.deps = dep_paths[i].clone();
    }
    let mut done: Vec<usize> = Vec::new();
    let mut ordered: Vec<usize> = Vec::new();
    let mut remaining: Vec<usize> = (0..nodes.len()).collect();
    while !remaining.is_empty() {
        let ready: Vec<usize> = remaining
            .iter()
            .cloned()
            .filter(|&i| all_deps[i].iter().all(|d| done.contains(d)))
            .collect();
        if ready.is_empty() {
            let paths: Vec<String> = remaining
                .iter()
                .map(|&i| nodes[i].path.display().to_string())
                .collect();
            return Err(WsError::ownership(format!(
                "unsatisfiable removal dependency cycle: ({})",
                paths.join(", ")
            )));
        }
        for &i in &ready {
            ordered.push(i);
            done.push(i);
        }
        remaining.retain(|i| !ready.contains(i));
    }
    Ok(ordered)
}

// ---------------------------------------------------------------------------
// Revalidation (before the first action and before every action).

fn revalidate(ctx: &Context, plan: &Plan, done: &[PathBuf]) -> WsResult<()> {
    if let Some(auth) = &plan.authorizer {
        paths::check_ancestors(&auth.parent_key)?;
        paths::writable_dir(&auth.parent_key)?;
        let current = manifest::read_manifest_content(&auth.parent_key)
            .ok()
            .flatten();
        if paths::identity_of(&auth.parent_key).as_ref() != Some(&auth.parent_id)
            || current != auth.content
        {
            return Err(WsError::stale(format!(
                "parent or registration changed during removal: ({})",
                auth.parent_key.display()
            )));
        }
        if !plan.nodes.is_empty() {
            manifest::assert_owned(
                &ctx.home,
                &auth.parent_key,
                &auth.parent_key,
                &auth.selected.child,
            )?;
        }
        let fresh = manifest::manifest_children(ctx, &auth.parent_key)?;
        check_references(&plan.nodes, &fresh)?;
    }
    for node in &plan.nodes {
        paths::check_ancestors(&node.path)?;
        if done.contains(&node.path) {
            if paths::entry_exists(&node.path) {
                return Err(WsError::stale(format!(
                    "removed entry was replaced: ({})",
                    node.path.display()
                )));
            }
            continue;
        }
        let cfg = crate::config::load_config(ctx)?;
        protect(ctx, &cfg, &node.path)?;
        if paths::identity_of(&node.path).as_ref() != Some(&node.id) {
            return Err(WsError::stale(format!(
                "removal target changed: ({})",
                node.path.display()
            )));
        }
        if node.kind == "symlink" {
            continue;
        }
        let current = manifest::read_manifest_content(&node.path).ok().flatten();
        if current != node.manifest_content {
            return Err(WsError::stale(format!(
                "manifest changed during removal: ({})",
                node.path.display()
            )));
        }
        let fresh_edges = manifest::manifest_children(ctx, &node.path)?;
        check_references(&plan.nodes, &fresh_edges)?;
        for edge in fresh_edges.iter().filter(|e| e.child.owned) {
            let ekey = removal_key(&edge.entry)?;
            if done.contains(&ekey) {
                continue;
            }
            let spent_link = !done.is_empty()
                && paths::is_symlink_entry(&ekey)
                && std::fs::canonicalize(&ekey).is_err();
            if !spent_link {
                manifest::assert_owned(&ctx.home, &node.path, &node.path, &edge.child)?;
            }
            if paths::entry_exists(&ekey) && !plan.nodes.iter().any(|n| n.path == ekey) {
                return Err(WsError::stale(format!(
                    "missing child appeared during removal: ({})",
                    ekey.display()
                )));
            }
        }
    }
    Ok(())
}

fn check_action(node: &Node, done: &[PathBuf], force: bool) -> WsResult<bool> {
    if let Some(parent) = node.path.parent() {
        paths::writable_dir(parent)?;
    }
    if node.kind == "symlink" {
        return Ok(false);
    }
    let detected = manifest::detect_kind(&node.path);
    let now_kind = removal_kind(&node.path, &detected)?;
    if now_kind != node.kind || !dotgit_type_ok(&node.path) {
        return Err(WsError::stale(format!(
            "workspace kind changed: ({})",
            node.path.display()
        )));
    }
    if let Some(stored) = &node.git {
        let fresh = git_inspect(&node.path, &node.kind)?.ok_or_else(|| {
            WsError::stale(format!(
                "Git inspection vanished: ({})",
                node.path.display()
            ))
        })?;
        let member_sig = |members: &[git::WorktreeRegistration]| -> Vec<(PathBuf, bool, bool)> {
            members
                .iter()
                .map(|m| (m.path.clone(), m.locked, m.prunable))
                .collect()
        };
        let expected: Vec<_> = stored
            .members
            .iter()
            .filter(|m| !done.contains(&m.path))
            .cloned()
            .collect();
        if fresh.common != stored.common
            || fresh.admin != stored.admin
            || member_sig(&fresh.members) != member_sig(&expected)
        {
            return Err(WsError::stale(format!(
                "Git worktree registration changed: ({})",
                node.path.display()
            )));
        }
        if node.kind == "worktree" {
            if let Some(admin_parent) = fresh.admin.parent() {
                paths::writable_dir(admin_parent)?;
            }
        }
    }
    if node.kind == "worktree" && !force {
        return check_clean(&node.path, &node.deps, node.disposable);
    }
    Ok(false)
}

fn node_effect(node: &Node) -> Effect {
    match node.kind.as_str() {
        "worktree" => Effect::new("remove_worktree", node.path.to_string_lossy().into_owned()),
        "symlink" => Effect::new("unlink_alias", node.path.to_string_lossy().into_owned()),
        _ => Effect::new("remove_dir", node.path.to_string_lossy().into_owned()),
    }
}

fn planned_effects(plan: &Plan) -> Vec<Effect> {
    let node_paths: Vec<PathBuf> = plan.nodes.iter().map(|n| n.path.clone()).collect();
    let mut out = Vec::new();
    for node in &plan.nodes {
        out.push(node_effect(node));
        for edge in &node.edges {
            let ekey = removal_key(&edge.entry).unwrap_or_else(|_| edge.entry.clone());
            if !node_paths.contains(&ekey) {
                out.push(Effect::detach(
                    edge.entry.to_string_lossy().into_owned(),
                    node.path.to_string_lossy().into_owned(),
                    edge.child.raw_path.clone(),
                ));
            }
        }
    }
    if let Some(auth) = &plan.authorizer {
        out.push(Effect::detach(
            auth.selected.entry.to_string_lossy().into_owned(),
            auth.parent_key.to_string_lossy().into_owned(),
            auth.selected.child.raw_path.clone(),
        ));
    }
    out
}

fn preview_of(plan: &Plan) -> Preview {
    let actions = planned_effects(plan);
    let consumes = actions.iter().any(|e| e.is_physical());
    Preview {
        target: plan.root_key.to_string_lossy().into_owned(),
        actions,
        consumes_contents: consumes,
    }
}

fn edge_key(edge: &ChildEntry) -> PathBuf {
    removal_key(&edge.entry).unwrap_or_else(|_| edge.entry.clone())
}

fn detach_selected(ctx: &Context, plan: &Plan, auth: &Authorizer) -> WsResult<()> {
    let _ = plan;
    let raw = auth.selected.child.raw_path.clone();
    manifest::update_manifest(ctx, &auth.parent_key, &auth.content, |doc| {
        let indices = manifest::doc_entry_indices(doc, &raw);
        if indices.len() != 1 {
            return Err(WsError::stale(format!(
                "selected child registration changed: ({raw}); no entry detached"
            )));
        }
        manifest::doc_remove_entry(doc, indices[0]);
        Ok(())
    })
}

fn execute_plan(ctx: &Context, plan: &Plan, force: bool) -> WsResult<Vec<Effect>> {
    let planned = planned_effects(plan);
    let mut effects: Vec<Effect> = Vec::new();
    let mut done: Vec<PathBuf> = Vec::new();
    let to_json = |list: &[Effect]| -> serde_json::Value {
        serde_json::to_value(list).unwrap_or(serde_json::Value::Null)
    };
    for node in &plan.nodes {
        let effect = node_effect(node);
        let this_pos = planned
            .iter()
            .position(|e| *e == effect)
            .unwrap_or(planned.len());
        let fail = |ctx_err: WsError, effects: &Vec<Effect>| -> WsError {
            let pending: Vec<Effect> = planned.iter().skip(this_pos + 1).cloned().collect();
            let uncertain = if effect.is_physical() {
                Some(serde_json::to_value(&effect).unwrap_or(serde_json::Value::Null))
            } else {
                None
            };
            let mut err = WsError::partial(
                ctx_err,
                parse_effects(&to_json(effects)),
                parse_effects(&to_json(&pending)),
                uncertain,
            );
            err.message = format!(
                "removal stopped: {}; completed: {}; pending: {}",
                err.details["cause"]["message"].as_str().unwrap_or(""),
                effect_paths(effects),
                effect_paths(&pending)
            );
            err
        };
        let disposable = match check_action(node, &done, force) {
            Ok(d) => d,
            Err(e) => return Err(fail(e, &effects)),
        };
        if let Err(e) = revalidate(ctx, plan, &done) {
            return Err(fail(e, &effects));
        }
        let op_result: WsResult<()> = match node.kind.as_str() {
            "worktree" => {
                let common = node
                    .git
                    .as_ref()
                    .map(|g| g.common.clone())
                    .unwrap_or_default();
                git_worktree_remove(&node.path, &common, &node.id, disposable, force)
            }
            "symlink" => std::fs::remove_file(&node.path).map_err(WsError::from),
            _ => std::fs::remove_dir_all(&node.path).map_err(WsError::from),
        };
        if let Err(e) = op_result {
            return Err(fail(e, &effects));
        }
        if paths::entry_exists(&node.path) {
            return Err(fail(
                WsError::io(format!(
                    "entry remains after removal: ({})",
                    node.path.display()
                )),
                &effects,
            ));
        }
        effects.push(effect);
        done.push(node.path.clone());
        for edge in &node.edges {
            let ekey = edge_key(edge);
            if !done.contains(&ekey) && !plan.nodes.iter().any(|n| n.path == ekey) {
                effects.push(Effect::detach(
                    edge.entry.to_string_lossy().into_owned(),
                    node.path.to_string_lossy().into_owned(),
                    edge.child.raw_path.clone(),
                ));
            }
        }
    }
    if let Some(auth) = &plan.authorizer {
        let physical_done = !plan.nodes.is_empty();
        let detach_effect = Effect::detach(
            auth.selected.entry.to_string_lossy().into_owned(),
            auth.parent_key.to_string_lossy().into_owned(),
            auth.selected.child.raw_path.clone(),
        );
        match detach_selected(ctx, plan, auth) {
            Ok(()) => effects.push(detach_effect),
            Err(e) => {
                if physical_done {
                    let pending = vec![serde_json::to_value(&detach_effect).unwrap_or_default()];
                    let mut err = WsError::partial(
                        WsError::with_details(
                            &e.code.clone(),
                            format!(
                                "child was deleted, but registration could not be detached: ({}); retry the detach: {}",
                                auth.selected.child.raw_path, e.message
                            ),
                            e.details.clone(),
                        ),
                        parse_effects(&to_json(&effects)),
                        parse_effects(&serde_json::Value::Array(pending)),
                        None,
                    );
                    err.message = format!(
                        "child was deleted, but registration could not be detached: ({}); retry: {}",
                        auth.selected.child.raw_path,
                        effects.last().map(|_| "").unwrap_or("")
                    );
                    return Err(err);
                }
                return Err(e);
            }
        }
    }
    Ok(effects)
}

fn parse_effects(v: &serde_json::Value) -> Vec<serde_json::Value> {
    match v {
        serde_json::Value::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

fn effect_paths(effects: &[Effect]) -> String {
    let paths: Vec<String> = effects.iter().map(|e| e.path.clone()).collect();
    format!("[{}]", paths.join(", "))
}

// ---------------------------------------------------------------------------
// Public operations.

fn build_rm_plan(
    ctx: &Context,
    cfg: &Config,
    target: Option<&str>,
    recursive: bool,
    force: bool,
    worktree_only: bool,
) -> WsResult<Plan> {
    let sel = select_target(ctx, cfg, target, true)?;
    let root_key = removal_key(&sel.entry)?;
    if worktree_only && paths::is_symlink_entry(&root_key) {
        return Err(WsError::protected(format!(
            "refusing worktree removal through a symlink; use the real path: ({})",
            root_key.display()
        )));
    }
    if !paths::entry_exists(&root_key) {
        return Err(WsError::not_found(format!(
            "workspace directory does not exist: ({})",
            root_key.display()
        )));
    }
    let mut nodes: Vec<Node> = Vec::new();
    collect_node(ctx, cfg, &root_key, recursive, &mut Vec::new(), &mut nodes)?;
    let root_kind = nodes
        .iter()
        .find(|n| n.path == root_key)
        .map(|n| n.kind.clone())
        .unwrap_or_default();
    if worktree_only && root_kind != "worktree" {
        return Err(WsError::git_refused(format!(
            "refusing to remove (not a linked git worktree): ({})",
            root_key.display()
        )));
    }
    let order = order_nodes(&mut nodes, force)?;
    let ordered: Vec<Node> = order.iter().map(|&i| nodes[i].clone()).collect();
    let plan = Plan {
        root_key: root_key.clone(),
        root_kind,
        nodes: ordered,
        authorizer: None,
        child_delete: false,
        child_before: None,
    };
    revalidate(ctx, &plan, &[])?;
    for node in &plan.nodes {
        check_action(node, &[], force)?;
    }
    Ok(plan)
}

fn summaries(plan: &Plan, effects: &[Effect]) -> (Vec<String>, Vec<String>) {
    let root_node = plan.nodes.iter().find(|n| n.path == plan.root_key);
    let removed_node_paths: Vec<PathBuf> = effects
        .iter()
        .filter(|e| e.is_physical())
        .map(|e| PathBuf::from(&e.path))
        .collect();
    match root_node {
        Some(node) => {
            let mut removed_children = Vec::new();
            let mut detached_children = Vec::new();
            for edge in &node.edges {
                let ekey = edge_key(edge);
                if removed_node_paths.contains(&ekey) {
                    removed_children.push(edge.entry.to_string_lossy().into_owned());
                } else {
                    detached_children.push(edge.entry.to_string_lossy().into_owned());
                }
            }
            (removed_children, detached_children)
        }
        None => (Vec::new(), Vec::new()),
    }
}

pub fn remove_workspace(
    ctx: &Context,
    target: Option<&str>,
    recursive: bool,
    force: bool,
    dry_run: bool,
) -> WsResult<RemovalOutcome> {
    let cfg = load_config(ctx)?;
    if dry_run {
        let plan = build_rm_plan(ctx, &cfg, target, recursive, force, false)?;
        return Ok(RemovalOutcome::Preview(preview_of(&plan)));
    }
    let _lock = writer_lock(ctx);
    let plan = build_rm_plan(ctx, &cfg, target, recursive, force, false)?;
    let effects = execute_plan(ctx, &plan, force)?;
    let (removed_children, detached_children) = summaries(&plan, &effects);
    Ok(RemovalOutcome::Done(RemovalResult {
        path: plan.root_key.to_string_lossy().into_owned(),
        kind: plan.root_kind.clone(),
        removed: true,
        removed_children,
        detached_children,
        effects,
    }))
}

pub fn worktree_remove(
    ctx: &Context,
    target: Option<&str>,
    force: bool,
    dry_run: bool,
) -> WsResult<RemovalOutcome> {
    let cfg = load_config(ctx)?;
    if dry_run {
        let plan = build_rm_plan(ctx, &cfg, target, false, force, true)?;
        return Ok(RemovalOutcome::Preview(preview_of(&plan)));
    }
    let _lock = writer_lock(ctx);
    let plan = build_rm_plan(ctx, &cfg, target, false, force, true)?;
    let effects = execute_plan(ctx, &plan, force)?;
    let (removed_children, detached_children) = summaries(&plan, &effects);
    Ok(RemovalOutcome::Done(RemovalResult {
        path: plan.root_key.to_string_lossy().into_owned(),
        kind: plan.root_kind.clone(),
        removed: true,
        removed_children,
        detached_children,
        effects,
    }))
}

// ---------------------------------------------------------------------------
// child rm

struct SelectedChild {
    entry: ChildEntry,
    content: Option<String>,
}

fn find_child(
    ctx: &Context,
    parent_canonical: &Path,
    reference: &str,
    hint_entry: Option<&Path>,
    hint_canonical: Option<&Path>,
) -> WsResult<SelectedChild> {
    let content = manifest::read_manifest_content(parent_canonical)?;
    let raw_entries = match &content {
        Some(text) => manifest::parse_manifest(text, &manifest::manifest_path(parent_canonical))?,
        None => Vec::new(),
    };
    if raw_entries.is_empty() {
        return Err(WsError::not_found(format!(
            "workspace has no children: ({})",
            parent_canonical.display()
        )));
    }
    if reference.trim().is_empty() {
        return Err(WsError::invalid_path("child reference must not be empty"));
    }
    let mut records: Vec<ChildEntry> = Vec::new();
    for e in &raw_entries {
        records.push(manifest::child_record(
            parent_canonical,
            &ctx.home,
            &e.raw_path,
            e.owned,
        )?);
    }
    let ref_entry = manifest::child_entry_path(parent_canonical, &ctx.home, reference);
    let ref_canonical = std::fs::canonicalize(&ref_entry)
        .ok()
        .or_else(|| hint_canonical.map(|p| p.to_path_buf()));
    let tiers: Vec<Vec<usize>> = vec![
        records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.child.raw_path == reference)
            .map(|(i, _)| i)
            .collect(),
        records
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.entry == ref_entry
                    || hint_entry
                        .map(|h| r.entry == paths::normalize_lexical(h))
                        .unwrap_or(false)
            })
            .map(|(i, _)| i)
            .collect(),
        records
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let base = r
                    .entry
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ref_canonical
                    .as_ref()
                    .map(|c| r.child.path == c.to_string_lossy())
                    .unwrap_or(false)
                    || r.child.name == reference
                    || base == reference
            })
            .map(|(i, _)| i)
            .collect(),
    ];
    for tier in &tiers {
        if tier.len() == 1 {
            let rec = records[tier[0]].clone();
            return Ok(SelectedChild {
                entry: rec,
                content,
            });
        }
        if tier.len() > 1 {
            let candidates: Vec<serde_json::Value> = tier
                .iter()
                .map(|&i| serde_json::json!({ "path": records[i].child.path }))
                .collect();
            let names: Vec<String> = tier
                .iter()
                .map(|&i| records[i].child.path.clone())
                .collect();
            return Err(WsError::ambiguous(
                format!(
                    "ambiguous child reference '{reference}': ({})",
                    names.join(", ")
                ),
                candidates,
            ));
        }
    }
    Err(WsError::not_found(format!(
        "child not found in ({}): ({reference})",
        parent_canonical.display()
    )))
}

fn build_child_plan(
    ctx: &Context,
    cfg: &Config,
    parent_target: Option<&str>,
    reference: &str,
    delete: bool,
    force: bool,
) -> WsResult<Plan> {
    let parent_sel = select_target(ctx, cfg, parent_target, false)?;
    let parent_entry = parent_sel.entry.clone();
    let parent_canonical = parent_sel.canonical_required()?;
    if delete && paths::is_symlink_entry(&parent_entry) {
        return Err(WsError::invalid_path(format!(
            "parent must be a real workspace directory: ({}); use the real path",
            parent_entry.display()
        )));
    }
    let hint = select_target(ctx, cfg, Some(reference), true).ok();
    let hint_entry = hint.as_ref().map(|h| h.entry.clone());
    let hint_canonical = hint.as_ref().and_then(|h| h.canonical.clone());
    let selected = find_child(
        ctx,
        &parent_canonical,
        reference,
        hint_entry.as_deref(),
        hint_canonical.as_deref(),
    )?;
    let child_before = selected.entry.child.clone();
    let parent_key = removal_key(&parent_entry).unwrap_or_else(|_| parent_canonical.clone());
    // The manifest snapshot / authorizer are anchored at the real parent.
    let parent_key = if delete {
        parent_key
    } else {
        parent_canonical.clone()
    };
    let parent_id = paths::identity_of(&parent_key).ok_or_else(|| {
        WsError::not_found(format!(
            "parent workspace directory does not exist: ({})",
            parent_key.display()
        ))
    })?;
    let authorizer = Authorizer {
        parent_key: parent_key.clone(),
        parent_id,
        content: selected.content.clone(),
        selected: selected.entry.clone(),
    };
    if !delete {
        return Ok(Plan {
            root_key: selected.entry.entry.clone(),
            root_kind: child_before.kind.clone(),
            nodes: Vec::new(),
            authorizer: Some(authorizer),
            child_delete: false,
            child_before: Some(child_before),
        });
    }
    if !child_before.owned {
        return Err(WsError::ownership(format!(
            "refusing to delete non-owned child: ({})",
            child_before.path
        )));
    }
    manifest::assert_owned(&ctx.home, &parent_entry, &parent_canonical, &child_before)?;
    let entry_key = removal_key(&selected.entry.entry)?;
    let present = paths::entry_exists(&entry_key);
    if present {
        let mut nodes: Vec<Node> = Vec::new();
        collect_node(ctx, cfg, &entry_key, false, &mut Vec::new(), &mut nodes)?;
        let order = order_nodes(&mut nodes, force)?;
        let ordered: Vec<Node> = order.iter().map(|&i| nodes[i].clone()).collect();
        let plan = Plan {
            root_key: entry_key,
            root_kind: child_before.kind.clone(),
            nodes: ordered,
            authorizer: Some(authorizer),
            child_delete: true,
            child_before: Some(child_before),
        };
        // The authorizer anchor for child deletion is the real parent path.
        let mut plan = plan;
        if let Some(auth) = &mut plan.authorizer {
            auth.parent_key = parent_canonical.clone();
            auth.parent_id =
                paths::identity_of(&parent_canonical).unwrap_or(auth.parent_id.clone());
        }
        revalidate(ctx, &plan, &[])?;
        for node in &plan.nodes {
            check_action(node, &[], force)?;
        }
        Ok(plan)
    } else {
        Ok(Plan {
            root_key: entry_key,
            root_kind: child_before.kind.clone(),
            nodes: Vec::new(),
            authorizer: Some({
                let mut a = authorizer;
                a.parent_key = parent_canonical.clone();
                a.parent_id = paths::identity_of(&parent_canonical).unwrap_or(a.parent_id.clone());
                a
            }),
            child_delete: true,
            child_before: Some(child_before),
        })
    }
}

pub fn child_remove(
    ctx: &Context,
    parent_target: Option<&str>,
    reference: &str,
    delete: bool,
    force: bool,
    dry_run: bool,
) -> WsResult<ChildRmOutcome> {
    let cfg = load_config(ctx)?;
    if dry_run {
        let plan = build_child_plan(ctx, &cfg, parent_target, reference, delete, force)?;
        return Ok(ChildRmOutcome::Preview(preview_of(&plan)));
    }
    let _lock = writer_lock(ctx);
    let plan = build_child_plan(ctx, &cfg, parent_target, reference, delete, force)?;
    let deleted = delete && !plan.nodes.is_empty();
    // Detach-only plans have no nodes; execute_plan handles the authorizer.
    let effects = execute_plan(ctx, &plan, force)?;
    Ok(ChildRmOutcome::Done(ChildRmResult {
        child: plan.child_before.clone().unwrap_or(Child {
            name: String::new(),
            path: String::new(),
            raw_path: String::new(),
            owned: false,
            kind: "missing".to_string(),
            missing: true,
        }),
        deleted,
        effects,
    }))
}
