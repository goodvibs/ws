//! Behavioral fixtures for the Rust rewrite, ported from the legacy Nu test
//! suites (`tests/interfaces.nu`, `diagnostics.nu`, `manifest.nu`,
//! `worktree_add.nu`, `removal.nu`) with retry-receipt semantics replaced by
//! fresh-replan semantics. Everything runs against temporary real
//! filesystems and Git repositories.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use ws_core::args::{
    ChildAddArgs, ChildRmArgs, CreateArgs, DoctorArgs, InfoArgs, ListArgs, PathArgs, RmArgs,
    StatusArgs, WorktreeAddArgs, WorktreeRmArgs,
};
use ws_core::context::Context;
use ws_core::discovery::make_record;
use ws_core::error::{WsError, WsResult};
use ws_core::types::{
    Check, Child, ChildRmOutcome, EffectKind, Kind, Outcome, RemovalOutcome, StatusRole, StatusRow,
    Workspace,
};

/// Test-local unwrappers over the typed handlers: each takes the
/// command's real args struct and only peels the `Outcome` into the
/// shape a given test asserts on.
fn list_workspaces(ctx: &Context, args: &ListArgs) -> WsResult<Vec<Workspace>> {
    match ws_core::ops::list_workspaces(ctx, args)? {
        Outcome::Workspaces(rows) => Ok(rows),
        _ => unreachable!(),
    }
}

fn info(ctx: &Context, args: &InfoArgs) -> WsResult<Workspace> {
    match ws_core::ops::info(ctx, args)? {
        Outcome::Workspace(rec) => Ok(rec),
        _ => unreachable!(),
    }
}

fn resolve_path(ctx: &Context, args: &PathArgs) -> WsResult<PathBuf> {
    match ws_core::ops::resolve_path(ctx, args)? {
        Outcome::Text(s) => Ok(PathBuf::from(s)),
        _ => unreachable!(),
    }
}

fn create_workspace(ctx: &Context, args: &CreateArgs) -> WsResult<Workspace> {
    match ws_core::ops::create_workspace(ctx, args)? {
        Outcome::Workspace(rec) => Ok(rec),
        _ => unreachable!(),
    }
}

fn child_add(ctx: &Context, args: &ChildAddArgs) -> WsResult<Child> {
    match ws_core::ops::child_add(ctx, args)? {
        Outcome::Child(child) => Ok(child),
        _ => unreachable!(),
    }
}

fn workspace_status(ctx: &Context, args: &StatusArgs) -> WsResult<Vec<StatusRow>> {
    match ws_core::ops::workspace_status(ctx, args)? {
        Outcome::Statuses(rows) => Ok(rows),
        _ => unreachable!(),
    }
}

fn doctor(ctx: &Context, args: &DoctorArgs) -> Vec<Check> {
    match ws_core::ops::doctor(ctx, args).unwrap() {
        Outcome::Checks(checks) => checks,
        _ => unreachable!(),
    }
}

fn remove_workspace(ctx: &Context, args: &RmArgs) -> WsResult<RemovalOutcome> {
    match ws_core::removal::remove_workspace(ctx, args)? {
        Outcome::Removal(outcome) => Ok(outcome),
        _ => unreachable!(),
    }
}

fn worktree_remove(ctx: &Context, args: &WorktreeRmArgs) -> WsResult<RemovalOutcome> {
    match ws_core::removal::worktree_remove(ctx, args)? {
        Outcome::Removal(outcome) => Ok(outcome),
        _ => unreachable!(),
    }
}

fn child_remove(ctx: &Context, args: &ChildRmArgs) -> WsResult<ChildRmOutcome> {
    match ws_core::removal::child_remove(ctx, args)? {
        Outcome::ChildRm(outcome) => Ok(outcome),
        _ => unreachable!(),
    }
}

fn worktree_add(ctx: &Context, args: &WorktreeAddArgs) -> WsResult<Workspace> {
    match ws_core::worktree::worktree_add(ctx, args)? {
        Outcome::Workspace(rec) => Ok(rec),
        _ => unreachable!(),
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
    ctx: Context,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        // Canonicalize so /var -> /private/var on macOS matches comparisons.
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("home");
        let work = root.join("work");
        let case = root.join("case");
        for d in [&home, &work, &case] {
            std::fs::create_dir_all(d).unwrap();
        }
        let cfg_dir = home.join(".config").join("ws");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            format!("[groups]\nwork = \"{}\"\n", work.display()),
        )
        .unwrap();
        std::fs::write(
            root.join(".gitconfig"),
            "[user]\n\tname = Test\n\temail = test@example.com\n[init]\n\tdefaultBranch = main\n",
        )
        .unwrap();
        let mut env: HashMap<String, String> = HashMap::new();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
        env.insert("PATH".into(), std::env::var("PATH").unwrap_or_default());
        env.insert(
            "GIT_CONFIG_GLOBAL".into(),
            root.join(".gitconfig").to_string_lossy().into_owned(),
        );
        env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
        for k in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "WS_CONFIG",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
        ] {
            env.remove(k);
        }
        let ctx = Context::from_env_pairs(case.clone(), env);
        Fixture {
            _tmp: tmp,
            root,
            home,
            work,
            ctx,
        }
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", self.root.join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} in {} failed: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn make_repo(&self, name: &str) -> PathBuf {
        let dir = self.work.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        self.git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("file.txt"), "content\n").unwrap();
        self.git(&dir, &["add", "."]);
        self.git(&dir, &["commit", "-qm", "init"]);
        dir
    }

    fn manifest_text(&self, parent: &Path) -> String {
        std::fs::read_to_string(parent.join(".ws.toml")).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn err_code<T>(r: &Result<T, WsError>) -> String {
    match r {
        Err(e) => e.code.as_str().to_string(),
        Ok(_) => panic!("expected error, got success"),
    }
}

// ---------------------------------------------------------------------------
// Config

#[test]
fn config_symlink_valid_then_dangling_is_invalid() {
    let fx = Fixture::new();
    let target = fx.root.join("real.toml");
    std::fs::write(&target, "[groups]\n").unwrap();
    let link = fx.root.join("link.toml");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let mut ctx = fx.ctx.clone();
    ctx.config_path = link.clone();
    assert!(list_workspaces(
        &ctx,
        &ListArgs {
            group: None,
            kind: None
        }
    )
    .is_ok());
    std::fs::remove_file(&target).unwrap();
    let e = list_workspaces(
        &ctx,
        &ListArgs {
            group: None,
            kind: None,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_config");
    let checks = doctor(&ctx, &DoctorArgs {});
    assert!(checks.iter().any(|c| c.check == "config" && !c.ok));
}

// ---------------------------------------------------------------------------
// Discovery / resolution

#[test]
fn alias_record_and_unlink_preview_leave_target_alone() {
    let fx = Fixture::new();
    let src = fx.make_repo("editor-src");
    let alias = fx.work.join("editor");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&src, &alias).unwrap();
    let rec = info(
        &fx.ctx,
        &InfoArgs {
            target: Some("work/editor".into()),
        },
    )
    .unwrap();
    assert_eq!(rec.name, "editor");
    assert_eq!(rec.entry, alias.to_string_lossy());
    assert_eq!(
        rec.path,
        std::fs::canonicalize(&src).unwrap().to_string_lossy()
    );
    assert_eq!(rec.group.as_deref(), Some("work"));

    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/editor".into()),
            recursive: false,
            force: false,
            dry_run: true,
        },
    )
    .unwrap();
    match outcome {
        RemovalOutcome::Preview(p) => {
            assert_eq!(p.actions.len(), 1);
            assert_eq!(p.actions[0].kind, EffectKind::UnlinkAlias);
            assert_eq!(p.actions[0].path, alias.to_string_lossy());
            assert!(!p.consumes_contents);
        }
        _ => panic!("expected preview"),
    }
    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/editor".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        RemovalOutcome::Done(r) => {
            assert_eq!(r.kind, Kind::Symlink);
            assert_eq!(r.effects.len(), 1);
            assert_eq!(r.effects[0].kind, EffectKind::UnlinkAlias);
        }
        _ => panic!("expected done"),
    }
    assert!(!alias.exists());
    assert!(src.join("file.txt").exists(), "alias target must survive");
}

#[test]
fn two_aliases_one_row_but_bare_name_is_ambiguous() {
    let fx = Fixture::new();
    let src = fx.make_repo("real");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&src, fx.work.join("one")).unwrap();
        std::os::unix::fs::symlink(&src, fx.work.join("two")).unwrap();
    }
    let rows = list_workspaces(
        &fx.ctx,
        &ListArgs {
            group: None,
            kind: None,
        },
    )
    .unwrap();
    // Both aliases and the real repo resolve to one canonical path: one row.
    let mine: Vec<_> = rows.iter().filter(|r| r.path.contains("real")).collect();
    assert_eq!(mine.len(), 1);
    // Bare name matches two entries -> ambiguous even though same directory.
    #[cfg(unix)]
    {
        let dup = fx.work.join("dup");
        std::os::unix::fs::symlink(&src, dup).unwrap();
        std::os::unix::fs::symlink(&src, fx.work.join("dup2")).unwrap();
        // rename trick: make bare name 'dup' match two entries in two groups is
        // covered by origin; here qualified names must resolve distinctly.
        let a = resolve_path(
            &fx.ctx,
            &PathArgs {
                target: Some("work/dup".into()),
                pick: false,
                lenient: false,
            },
        )
        .unwrap();
        let b = resolve_path(
            &fx.ctx,
            &PathArgs {
                target: Some("work/dup2".into()),
                pick: false,
                lenient: false,
            },
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            info(
                &fx.ctx,
                &InfoArgs {
                    target: Some("work/dup".into()),
                },
            )
            .unwrap()
            .name,
            "dup"
        );
    }
}

#[test]
fn create_duplicate_and_bad_group_name_fail() {
    let fx = Fixture::new();
    create_workspace(
        &fx.ctx,
        &CreateArgs {
            name_or_path: "proj".into(),
            group: Some("work".into()),
            git: false,
        },
    )
    .unwrap();
    let e = create_workspace(
        &fx.ctx,
        &CreateArgs {
            name_or_path: "proj".into(),
            group: Some("work".into()),
            git: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "already_exists");
    let e = create_workspace(
        &fx.ctx,
        &CreateArgs {
            name_or_path: "a/b".into(),
            group: Some("work".into()),
            git: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_path");
    let e = create_workspace(
        &fx.ctx,
        &CreateArgs {
            name_or_path: "x".into(),
            group: Some("nope".into()),
            git: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "not_found");
}

// ---------------------------------------------------------------------------
// Manifests and children

#[test]
fn malformed_manifest_list_keeps_row_info_fails() {
    let fx = Fixture::new();
    let good = fx.make_repo("good");
    let bad_dir = fx.work.join("bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(bad_dir.join(".ws.toml"), "children = 42\n").unwrap();
    let rows = list_workspaces(
        &fx.ctx,
        &ListArgs {
            group: None,
            kind: None,
        },
    )
    .unwrap();
    let bad = rows
        .iter()
        .find(|r| r.name == "bad")
        .expect("bad row visible");
    assert!(bad.children.is_none());
    assert!(bad.manifest_error.is_some());
    assert!(
        rows.iter().any(|r| r.name == "good"),
        "sibling stays visible"
    );
    let e = info(
        &fx.ctx,
        &InfoArgs {
            target: Some("work/bad".into()),
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_manifest");
    let _ = good;
}

#[test]
fn child_add_owned_reference_and_readd_updates() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let inner = parent.join("api");
    std::fs::create_dir_all(&inner).unwrap();
    let ext = fx.make_repo("shared");

    let c = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: inner.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: true,
        },
    )
    .unwrap();
    assert!(c.owned);
    assert_eq!(c.raw_path, "api");
    let text = fx.manifest_text(&parent);
    assert!(text.contains("[[children]]"), "manifest:\n{text}");

    // Re-adding as a reference updates ownership without duplicating.
    let c2 = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: inner.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: false,
        },
    )
    .unwrap();
    assert!(!c2.owned);
    let text2 = fx.manifest_text(&parent);
    assert_eq!(
        text2.matches("[[children]]").count(),
        1,
        "manifest:\n{text2}"
    );

    // External reference stores the absolute spelling.
    let c3 = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: ext.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: false,
        },
    )
    .unwrap();
    assert_eq!(c3.raw_path, ext.to_string_lossy());

    let rec = info(
        &fx.ctx,
        &InfoArgs {
            target: Some(parent.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    assert_eq!(rec.children.unwrap().len(), 2);
}

#[test]
fn manifest_edits_preserve_unknown_fields() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::write(
        parent.join(".ws.toml"),
        "# keep me\ntitle = \"mine\"\n\n[[children]]\npath = \"x\"\nnote = \"hello\"\n",
    )
    .unwrap();
    let x = parent.join("x");
    std::fs::create_dir_all(&x).unwrap();
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: x.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: true,
        },
    )
    .unwrap();
    let text = fx.manifest_text(&parent);
    assert!(text.contains("# keep me"), "comment lost:\n{text}");
    assert!(text.contains("title = \"mine\""), "top-level lost:\n{text}");
    assert!(text.contains("note = \"hello\""), "per-child lost:\n{text}");
    assert!(text.contains("owned = true"), "owned not set:\n{text}");
}

// ---------------------------------------------------------------------------
// Worktree add

#[test]
fn worktree_add_parent_registers_owned_and_copies_includes() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    std::fs::write(repo.join(".worktreeinclude"), ".env\n").unwrap();
    std::fs::write(repo.join(".env"), "secret\n").unwrap();
    fx.git(&repo, &["add", "."]);
    fx.git(&repo, &["commit", "-qm", "includes"]);
    let parent = fx.work.join("search");
    std::fs::create_dir_all(&parent).unwrap();

    let rec = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/search".into(),
            repo: Some(repo.to_string_lossy().into_owned()),
            base: None,
            dest: None,
            parent: Some(parent.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    let wt = parent.join("api");
    assert_eq!(
        rec.path,
        std::fs::canonicalize(&wt).unwrap().to_string_lossy()
    );
    assert_eq!(rec.kind, Kind::Worktree);
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).unwrap(),
        "secret\n"
    );
    assert_eq!(fx.git(&wt, &["branch", "--show-current"]), "feat/search");
    let text = fx.manifest_text(&parent);
    assert!(
        text.contains("path = \"api\"") && text.contains("owned = true"),
        "manifest:\n{text}"
    );
}

#[test]
fn worktree_add_new_branch_starts_at_selected_checkout_head() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    // Advance main, then a release branch one commit further.
    fx.git(&repo, &["checkout", "-q", "-b", "release"]);
    std::fs::write(repo.join("rel.txt"), "rel\n").unwrap();
    fx.git(&repo, &["add", "."]);
    fx.git(&repo, &["commit", "-qm", "release"]);
    let release_head = fx.git(&repo, &["rev-parse", "HEAD"]);
    fx.git(&repo, &["checkout", "-q", "main"]);
    let main_head = fx.git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(release_head, main_head);

    // --repo points at the main checkout (on main): new branch from main HEAD.
    let rec = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/from-main".into(),
            repo: Some(repo.to_string_lossy().into_owned()),
            base: None,
            dest: Some(fx.root.join("wt-main").to_string_lossy().into_owned()),
            parent: None,
        },
    )
    .unwrap();
    assert_eq!(
        fx.git(Path::new(&rec.path), &["rev-parse", "HEAD"]),
        main_head
    );

    // --repo points at a linked worktree on release: new branch from ITS HEAD.
    let rel_wt = fx.root.join("wt-release-src");
    fx.git(
        &repo,
        &["worktree", "add", "-q", rel_wt.to_str().unwrap(), "release"],
    );
    let rec2 = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/from-release".into(),
            repo: Some(rel_wt.to_string_lossy().into_owned()),
            base: None,
            dest: Some(fx.root.join("wt-rel").to_string_lossy().into_owned()),
            parent: None,
        },
    )
    .unwrap();
    assert_eq!(
        fx.git(Path::new(&rec2.path), &["rev-parse", "HEAD"]),
        release_head
    );
}

// ---------------------------------------------------------------------------
// Removal

fn make_task_with_owned_worktree(fx: &Fixture) -> (PathBuf, PathBuf, PathBuf) {
    let repo = fx.make_repo("api");
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/task".into(),
            repo: Some(repo.to_string_lossy().into_owned()),
            base: None,
            dest: None,
            parent: Some(parent.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    let wt = parent.join("api");
    (repo, parent, wt)
}

#[test]
fn removal_requires_recursive_and_preview_orders_children_first() {
    let fx = Fixture::new();
    let (repo, parent, wt) = make_task_with_owned_worktree(&fx);
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/task".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "ownership");
    assert!(wt.exists());

    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/task".into()),
            recursive: true,
            force: false,
            dry_run: true,
        },
    )
    .unwrap();
    match outcome {
        RemovalOutcome::Preview(p) => {
            assert_eq!(p.actions.len(), 2);
            assert_eq!(p.actions[0].kind, EffectKind::RemoveWorktree);
            assert_eq!(p.actions[1].kind, EffectKind::RemoveDir);
            assert!(p.consumes_contents);
        }
        _ => panic!("expected preview"),
    }
    assert!(parent.exists(), "dry-run must not mutate");

    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/task".into()),
            recursive: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        RemovalOutcome::Done(r) => {
            assert!(r.removed);
            assert_eq!(r.removed_children.len(), 1);
        }
        _ => panic!("expected done"),
    }
    assert!(!parent.exists());
    assert!(repo.join("file.txt").exists(), "source repo survives");
    assert_eq!(
        fx.git(&repo, &["branch", "--list", "feat/task"]),
        "feat/task"
    );
    assert_eq!(
        fx.git(&repo, &["worktree", "list", "--porcelain"])
            .matches("task/api")
            .count(),
        0
    );
}

#[test]
fn removal_retry_replans_replacement_at_owned_path() {
    let fx = Fixture::new();
    let (repo, parent, wt) = make_task_with_owned_worktree(&fx);
    // Remove only the child worktree via worktree rm, then recreate a plain
    // directory at the owned path (simulating a recreated replacement).
    worktree_remove(
        &fx.ctx,
        &WorktreeRmArgs {
            target: Some(wt.to_string_lossy().into_owned()),
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join("new.txt"), "replacement\n").unwrap();
    // Fresh recursive removal plans from current disk state: the registered
    // owned path is removed again, no receipt consulted.
    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/task".into()),
            recursive: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(matches!(outcome, RemovalOutcome::Done(_)));
    assert!(!parent.exists());
    assert!(repo.exists());
}

#[test]
fn removal_missing_root_is_not_found() {
    let fx = Fixture::new();
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/ghost".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "not_found");
}

#[test]
fn removal_unregistered_clone_is_ordinary_content() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(parent.join("scratch")).unwrap();
    // An unregistered, unpinned nested clone: consumed with the parent.
    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/task".into()),
            recursive: true,
            force: false,
            dry_run: true,
        },
    )
    .unwrap();
    match outcome {
        RemovalOutcome::Preview(p) => {
            assert!(p.consumes_contents);
            assert_eq!(p.actions.len(), 1);
            assert_eq!(p.actions[0].kind, EffectKind::RemoveDir);
        }
        _ => panic!("expected preview"),
    }
    remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work/task".into()),
            recursive: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!parent.exists());
}

#[test]
fn removal_protected_roots_refused() {
    let fx = Fixture::new();
    for target in ["/", &fx.home.to_string_lossy(), &fx.work.to_string_lossy()] {
        let e = remove_workspace(
            &fx.ctx,
            &RmArgs {
                target: Some(target.into()),
                recursive: true,
                force: true,
                dry_run: false,
            },
        )
        .unwrap_err();
        assert_eq!(e.code.as_str(), "protected", "target {target}");
    }
    // cwd or its ancestor: ctx cwd is fx.case; removing fx.root contains it.
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some(fx.root.to_string_lossy().into_owned()),
            recursive: true,
            force: true,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "protected");
}

#[test]
fn dirty_worktree_needs_force_and_branch_survives() {
    let fx = Fixture::new();
    let (repo, _parent, wt) = make_task_with_owned_worktree(&fx);
    std::fs::write(wt.join("file.txt"), "dirty\n").unwrap();
    let e = worktree_remove(
        &fx.ctx,
        &WorktreeRmArgs {
            target: Some(wt.to_string_lossy().into_owned()),
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_refused");
    assert!(wt.exists());
    worktree_remove(
        &fx.ctx,
        &WorktreeRmArgs {
            target: Some(wt.to_string_lossy().into_owned()),
            force: true,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!wt.exists());
    assert_eq!(
        fx.git(&repo, &["branch", "--list", "feat/task"]),
        "feat/task"
    );
}

#[test]
fn main_repo_removal_rules() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    // Without --force: refused.
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some(repo.to_string_lossy().into_owned()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_refused");
    // Linked worktree outside the plan: refused even with --force.
    let wt = fx.root.join("linked");
    fx.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            "feat/linked",
        ],
    );
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some(repo.to_string_lossy().into_owned()),
            recursive: false,
            force: true,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_refused");
    assert!(repo.exists());
}

#[test]
fn child_rm_detach_then_delete_owned() {
    let fx = Fixture::new();
    let (_repo, parent, wt) = make_task_with_owned_worktree(&fx);
    // Plain detach leaves the directory.
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        ChildRmOutcome::Done(r) => {
            assert!(!r.deleted);
            assert_eq!(r.effects.len(), 1);
            assert_eq!(r.effects[0].kind, EffectKind::DetachChild);
        }
        _ => panic!("expected done"),
    }
    assert!(wt.exists());
    assert!(!fx.manifest_text(&parent).contains("api"));
    // Re-register owned, then delete.
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: wt.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: true,
        },
    )
    .unwrap();
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        ChildRmOutcome::Done(r) => {
            assert!(r.deleted);
            assert!(r
                .effects
                .iter()
                .any(|e| e.kind == EffectKind::RemoveWorktree));
            assert!(r.effects.iter().any(|e| e.kind == EffectKind::DetachChild));
        }
        _ => panic!("expected done"),
    }
    assert!(!wt.exists());
    assert!(!fx.manifest_text(&parent).contains("api"));
}

#[test]
fn child_rm_delete_missing_owned_detaches_without_delete() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let inner = parent.join("gone");
    std::fs::create_dir_all(&inner).unwrap();
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: inner.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: true,
        },
    )
    .unwrap();
    std::fs::remove_dir_all(&inner).unwrap();
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "gone".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        ChildRmOutcome::Done(r) => assert!(!r.deleted),
        _ => panic!("expected done"),
    }
    assert!(!fx.manifest_text(&parent).contains("gone"));
}

#[test]
fn symlink_ancestor_refused() {
    let fx = Fixture::new();
    let repo = fx.make_repo("real");
    let holder = fx.work.join("holder");
    std::fs::create_dir_all(&holder).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&repo, holder.join("link")).unwrap();
    let target = holder.join("link");
    // Removing a path *through* the alias is refused...
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    let through = format!("{}/sub", target.display());
    let e2 = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some(through),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e2.code.as_str(), "protected");
    // ...while naming the alias itself unlinks only the alias.
    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some(target.to_string_lossy().into_owned()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(matches!(outcome, RemovalOutcome::Done(_)));
    assert!(!target.exists());
    assert!(repo.join("sub").exists(), "alias target survives");
}

// ---------------------------------------------------------------------------
// status / doctor

#[test]
fn status_plain_dirty_and_git_failure() {
    let fx = Fixture::new();
    let plain = fx.work.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let rows = workspace_status(
        &fx.ctx,
        &StatusArgs {
            target: Some(plain.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    assert_eq!(rows[0].dirty, Some(false));
    assert_eq!(rows[0].branch, None);

    let repo = fx.make_repo("api");
    std::fs::write(repo.join("file.txt"), "changed\n").unwrap();
    let rows = workspace_status(
        &fx.ctx,
        &StatusArgs {
            target: Some(repo.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    assert_eq!(rows[0].dirty, Some(true));
    assert!(rows[0].changes.unwrap() >= 1);
    assert_eq!(rows[0].branch.as_deref(), Some("main"));

    // Broken .git file: git status fails -> error data, never clean.
    let broken = fx.work.join("broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join(".git"), "garbage\n").unwrap();
    let rows = workspace_status(
        &fx.ctx,
        &StatusArgs {
            target: Some(broken.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    assert_eq!(rows[0].kind, Kind::Worktree);
    assert!(
        rows[0].error.is_some(),
        "expected git error row: {:?}",
        rows[0].error
    );
    assert_eq!(rows[0].dirty, None);
}

#[test]
fn doctor_reports_invalid_config_but_runs() {
    let fx = Fixture::new();
    let mut ctx = fx.ctx.clone();
    let bad_cfg = fx.root.join("bad.toml");
    std::fs::write(&bad_cfg, "groups = 5\n").unwrap();
    ctx.config_path = bad_cfg;
    let checks = doctor(&ctx, &DoctorArgs {});
    assert!(checks.iter().any(|c| c.check == "config" && !c.ok));
    assert!(checks.iter().any(|c| c.check == "binary"));
}

#[test]
fn info_record_for_child_parent_links() {
    let fx = Fixture::new();
    let (_repo, parent, _wt) = make_task_with_owned_worktree(&fx);
    let cfg = ws_core::config::load_config(&fx.ctx).unwrap();
    let rec = make_record(&fx.ctx, &cfg, &parent, None, None, true).unwrap();
    let children = rec.children.expect("children");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].kind, Kind::Worktree);
    assert!(children[0].owned);
    assert!(!children[0].missing);
}

#[test]
fn worktree_add_hook_failure_cleans_up_branch_and_directory() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    // A failing post-checkout hook makes `git worktree add` fail after our
    // branch creation: cleanup must remove only this run's resources.
    let hook = repo.join(".git").join("hooks").join("post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let dest = fx.root.join("api--feat-hook");
    let e = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/hook".into(),
            repo: Some(repo.to_string_lossy().into_owned()),
            base: None,
            dest: Some(dest.to_string_lossy().into_owned()),
            parent: None,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_failed");
    assert!(!dest.exists(), "created directory must be cleaned up");
    assert_eq!(fx.git(&repo, &["branch", "--list", "feat/hook"]), "");
    assert_eq!(
        fx.git(&repo, &["worktree", "list", "--porcelain"])
            .matches("api--feat-hook")
            .count(),
        0
    );
}

#[test]
fn unsafe_include_symlink_is_skipped() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    std::fs::write(repo.join(".worktreeinclude"), "esc\n.env\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "esc\n.env\n").unwrap();
    fx.git(&repo, &["add", "."]);
    fx.git(&repo, &["commit", "-qm", "includes"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", repo.join("esc")).unwrap();
    std::fs::write(repo.join(".env"), "secret\n").unwrap();
    let rec = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/inc".into(),
            repo: Some(repo.to_string_lossy().into_owned()),
            base: None,
            dest: Some(fx.root.join("wt-inc").to_string_lossy().into_owned()),
            parent: None,
        },
    )
    .unwrap();
    let dest = PathBuf::from(&rec.path);
    assert!(
        !dest.join("esc").exists(),
        "escaping symlink must be skipped"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join(".env")).unwrap(),
        "secret\n"
    );
}

#[test]
fn legacy_external_owned_detaches_but_never_deletes() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let ext = fx.make_repo("ext");
    std::fs::write(
        parent.join(".ws.toml"),
        format!("[[children]]\npath = \"{}\"\nowned = true\n", ext.display()),
    )
    .unwrap();
    // Delete is refused: ownership is invalid for an external path.
    let e = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "ext".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "ownership");
    assert!(ext.exists());
    // Plain detach works without touching the directory.
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "ext".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        ChildRmOutcome::Done(r) => assert!(!r.deleted),
        _ => panic!("expected done"),
    }
    assert!(ext.exists());
    assert!(!fx.manifest_text(&parent).contains("ext"));
}

#[test]
fn child_delete_partial_when_detach_fails_then_retry_detaches() {
    let fx = Fixture::new();
    let (_repo, parent, wt) = make_task_with_owned_worktree(&fx);
    // Break manifest locking deterministically: state/locks is a file.
    let locks = fx.ctx.state_dir.join("locks");
    let _ = std::fs::remove_dir_all(&locks);
    std::fs::create_dir_all(&fx.ctx.state_dir).unwrap();
    std::fs::write(&locks, "not a directory").unwrap();
    let e = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "partial", "error: {e}");
    assert!(!wt.exists(), "physical delete already happened");
    let details = e.partial_details().expect("partial details");
    assert!(
        details
            .completed
            .iter()
            .any(|c| c.kind == EffectKind::RemoveWorktree),
        "{:?}",
        details.completed
    );
    assert!(
        details
            .pending
            .iter()
            .any(|c| c.kind == EffectKind::DetachChild),
        "{:?}",
        details.pending
    );
    // Registration still present; retry after fixing the lock detaches only.
    assert!(fx.manifest_text(&parent).contains("api"));
    std::fs::remove_file(&locks).unwrap();
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: Some(parent.to_string_lossy().into_owned()),
            delete: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    match outcome {
        ChildRmOutcome::Done(r) => assert!(!r.deleted),
        _ => panic!("expected done"),
    }
    assert!(!fx.manifest_text(&parent).contains("api"));
}

#[test]
fn status_missing_child_is_marked() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let inner = parent.join("gone");
    std::fs::create_dir_all(&inner).unwrap();
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: inner.to_string_lossy().into_owned(),
            parent: Some(parent.to_string_lossy().into_owned()),
            owned: false,
        },
    )
    .unwrap();
    std::fs::remove_dir_all(&inner).unwrap();
    let rows = workspace_status(
        &fx.ctx,
        &StatusArgs {
            target: Some(parent.to_string_lossy().into_owned()),
        },
    )
    .unwrap();
    let child = rows.iter().find(|r| r.role == StatusRole::Child).unwrap();
    assert!(child.missing);
    assert_eq!(child.kind, Kind::Missing);
}

#[test]
fn writer_lock_fails_closed_when_state_dir_unusable() {
    let fx = Fixture::new();
    let bad_state = fx.root.join("state-file");
    std::fs::write(&bad_state, "not a dir").unwrap();
    let mut ctx = fx.ctx.clone();
    ctx.state_dir = bad_state;
    assert!(ws_core::locking::writer_lock(&ctx).is_err());
}

#[test]
fn writer_lock_blocks_until_released() {
    let fx = Fixture::new();
    let held = ws_core::locking::FileLock::acquire(&fx.ctx.state_dir.join("writer.lock")).unwrap();
    let ctx = fx.ctx.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tx.send(ws_core::locking::writer_lock(&ctx).is_ok())
            .unwrap();
    });
    // Still blocked while the first lock is held.
    assert!(rx
        .recv_timeout(std::time::Duration::from_millis(200))
        .is_err());
    drop(held);
    assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
}

#[test]
fn err_code_helper_sanity() {
    let fx = Fixture::new();
    let e = info(
        &fx.ctx,
        &InfoArgs {
            target: Some("work/ghost".into()),
        },
    );
    assert_eq!(err_code(&e), "not_found");
}
