//! Behavioral fixtures for core operations, against temporary real
//! filesystems and Git repositories. Removal retry semantics are
//! fresh-replan: rerunning a command replans from current disk state.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use ws_core::context::Context;
use ws_core::discovery::make_record;
use ws_core::error::{WsError, WsResult};
use ws_core::requests::{
    ChildAddRequest as ChildAddArgs, ChildRmRequest as ChildRmArgs, CreateRequest as CreateArgs,
    ListRequest as ListArgs, RmRequest as RmArgs, TargetRequest,
    WorktreeAddRequest as WorktreeAddArgs, WorktreePlacement, WorktreeRmRequest as WorktreeRmArgs,
};

/// The merged target request under the per-operation local names the
/// fixtures below use (one domain shape, three operation views).
type InfoArgs = TargetRequest;
type PathArgs = TargetRequest;
type StatusArgs = TargetRequest;
use ws_core::types::{
    Check, Child, ChildRmOutcome, EffectKind, Kind, RemovalOutcome, StatusRole, StatusRow,
    Workspace,
};

/// Test-local wrappers over the typed core operations: each takes
/// the command's domain request and returns the concrete result
/// shape a given test asserts on (no erased outcome to peel).
fn list_workspaces(ctx: &Context, args: &ListArgs) -> WsResult<Vec<Workspace>> {
    ws_core::ops::list_workspaces(ctx, args)
}

fn info(ctx: &Context, args: &InfoArgs) -> WsResult<Workspace> {
    ws_core::ops::info(ctx, args)
}

fn resolve_path(ctx: &Context, args: &PathArgs) -> WsResult<PathBuf> {
    let text = ws_core::ops::resolve_path(ctx, args)?;
    Ok(PathBuf::from(text))
}

fn create_workspace(ctx: &Context, args: &CreateArgs) -> WsResult<Workspace> {
    ws_core::ops::create_workspace(ctx, args)
}

fn child_add(ctx: &Context, args: &ChildAddArgs) -> WsResult<Child> {
    ws_core::ops::child_add(ctx, args)
}

fn workspace_status(ctx: &Context, args: &StatusArgs) -> WsResult<Vec<StatusRow>> {
    ws_core::ops::workspace_status(ctx, args)
}

fn doctor(ctx: &Context) -> Vec<Check> {
    ws_core::ops::doctor(ctx).unwrap()
}

fn remove_workspace(ctx: &Context, args: &RmArgs) -> WsResult<RemovalOutcome> {
    ws_core::removal::remove_workspace(ctx, args)
}

fn worktree_remove(ctx: &Context, args: &WorktreeRmArgs) -> WsResult<RemovalOutcome> {
    ws_core::removal::worktree_remove(ctx, args)
}

fn child_remove(ctx: &Context, args: &ChildRmArgs) -> WsResult<ChildRmOutcome> {
    ws_core::removal::child_remove(ctx, args)
}

fn worktree_add(ctx: &Context, args: &WorktreeAddArgs) -> WsResult<Workspace> {
    ws_core::worktree::worktree_add(ctx, args)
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

    /// Qualified `work:<relative>` spelling for a path under the
    /// work group root — the only target syntax core accepts.
    fn q(&self, path: &Path) -> String {
        let rel = path.strip_prefix(&self.work).unwrap_or_else(|_| {
            panic!(
                "test path {} is not under work root {}",
                path.display(),
                self.work.display()
            )
        });
        format!("work:{}", rel.to_string_lossy())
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
    let ctx = fx.ctx.clone().with_config_path(link.clone());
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
    let checks = doctor(&ctx);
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
            target: "work:editor".into(),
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
            target: Some("work:editor".into()),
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
            target: Some("work:editor".into()),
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
fn two_aliases_one_row_but_both_qualified_names_resolve() {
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
    // (Bare names are not targets anymore; qualified names are.)
    let mine: Vec<_> = rows.iter().filter(|r| r.path.contains("real")).collect();
    assert_eq!(mine.len(), 1);
    // Bare name matches two entries -> ambiguous even though same directory.
    #[cfg(unix)]
    {
        let dup = fx.work.join("dup");
        std::os::unix::fs::symlink(&src, dup).unwrap();
        std::os::unix::fs::symlink(&src, fx.work.join("dup2")).unwrap();
        // Qualified aliases resolve distinctly (same canonical path).
        let a = resolve_path(
            &fx.ctx,
            &PathArgs {
                target: "work:dup".into(),
            },
        )
        .unwrap();
        let b = resolve_path(
            &fx.ctx,
            &PathArgs {
                target: "work:dup2".into(),
            },
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            info(
                &fx.ctx,
                &InfoArgs {
                    target: "work:dup".into(),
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
    let mk = |target: &str| CreateArgs {
        target: target.into(),
        git: false,
    };
    create_workspace(&fx.ctx, &mk("work:proj")).unwrap();
    let e = create_workspace(&fx.ctx, &mk("work:proj")).unwrap_err();
    assert_eq!(e.code.as_str(), "already_exists");
    let e = create_workspace(&fx.ctx, &mk("work:a/b")).unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_path");
    let e = create_workspace(&fx.ctx, &mk("nope:x")).unwrap_err();
    assert_eq!(e.code.as_str(), "not_found");
}

#[test]
fn create_requires_group_qualified_target() {
    let fx = Fixture::new();
    let mk = |target: &str| CreateArgs {
        target: target.into(),
        git: false,
    };
    // Bare names, explicit paths, and malformed qualified spellings are
    // refused: create never falls back to literal-path/mkdir semantics.
    for target in [
        "proj",
        "/tmp/proj",
        "~/proj",
        "./proj",
        "a/b",
        ":proj",
        "work:",
        "",
    ] {
        let e = create_workspace(&fx.ctx, &mk(target)).unwrap_err();
        assert_eq!(e.code.as_str(), "invalid_path", "target: {target:?}");
    }
    assert!(!fx.home.join("proj").exists());
    // A second colon belongs to the entry name (split at the first
    // separator, mirroring target resolution).
    let rec = create_workspace(&fx.ctx, &mk("work:a:b")).unwrap();
    assert_eq!(rec.name, "a:b");
    assert!(fx.work.join("a:b").is_dir());
}

#[test]
fn concurrent_creates_of_the_same_target_exactly_one_wins() {
    let fx = Fixture::new();
    let ctx_a = fx.ctx.clone();
    let ctx_b = fx.ctx.clone();
    let mk = || CreateArgs {
        target: "work:race".into(),
        git: false,
    };
    let results: Vec<WsResult<Workspace>> = std::thread::scope(|s| {
        let ha = s.spawn(move || create_workspace(&ctx_a, &mk()));
        let hb = s.spawn(move || create_workspace(&ctx_b, &mk()));
        vec![ha.join().unwrap(), hb.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "exactly one concurrent create may win: {results:?}"
    );
    let err = results.iter().find_map(|r| r.as_ref().err()).unwrap();
    assert_eq!(err.code.as_str(), "already_exists");
    assert!(fx.work.join("race").is_dir());
}

/// A Git runner that drops a foreign file into the fresh directory
/// and then fails init, simulating a non-ws actor populating the
/// directory between acquisition and compensation.
struct InsertForeignThenFail {
    target: PathBuf,
}

impl ws_core::git::GitRunner for InsertForeignThenFail {
    fn run(
        &self,
        _dir: Option<&Path>,
        _args: &[std::ffi::OsString],
        _no_optional_locks: bool,
    ) -> ws_core::git::GitOutput {
        let _ = std::fs::write(self.target.join("foreign.txt"), "keep me");
        ws_core::git::GitOutput::new(1, "", "init failed")
    }
}

struct FailInit;

impl ws_core::git::GitRunner for FailInit {
    fn run(
        &self,
        _dir: Option<&Path>,
        _args: &[std::ffi::OsString],
        _no_optional_locks: bool,
    ) -> ws_core::git::GitOutput {
        ws_core::git::GitOutput::new(1, "", "init failed")
    }
}

#[test]
fn failed_git_init_keeps_foreign_contents_and_cleans_own_remnants() {
    // Foreign file inserted during init: retained, never recursively deleted.
    let fx = Fixture::new();
    let target = fx.work.join("boom");
    let ctx = fx
        .ctx
        .clone()
        .with_git_runner(std::sync::Arc::new(InsertForeignThenFail {
            target: target.clone(),
        }));
    let e = create_workspace(
        &ctx,
        &CreateArgs {
            target: "work:boom".into(),
            git: true,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_failed");
    assert_eq!(
        std::fs::read_to_string(target.join("foreign.txt")).unwrap(),
        "keep me"
    );

    // No foreign contents: the directory this run created is cleaned up.
    let fx = Fixture::new();
    let ctx = fx
        .ctx
        .clone()
        .with_git_runner(std::sync::Arc::new(FailInit));
    assert!(create_workspace(
        &ctx,
        &CreateArgs {
            target: "work:boom".into(),
            git: true,
        },
    )
    .is_err());
    assert!(!fx.work.join("boom").exists());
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
            target: "work:bad".into(),
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_manifest");
    let _ = good;
}

#[test]
fn child_add_contained_and_readd_is_idempotent() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let inner = parent.join("api");
    std::fs::create_dir_all(&inner).unwrap();
    let ext = fx.make_repo("shared");

    // Parent-relative spelling registers a contained child.
    let c = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "api".to_string(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    assert_eq!(c.raw_path, "api");
    let text = fx.manifest_text(&parent);
    assert!(
        text.contains("[[children]]") && text.contains("path = \"api\""),
        "manifest:\n{text}"
    );

    // Re-adding (by qualified spelling this time) does not duplicate.
    let c2 = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: fx.q(&inner),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    assert_eq!(c2.raw_path, "api");
    let text2 = fx.manifest_text(&parent);
    assert_eq!(
        text2.matches("[[children]]").count(),
        1,
        "manifest:\n{text2}"
    );

    // External directories cannot be registered: children are
    // contained-only, so there is no reference mode to fall back to.
    let e = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: fx.q(&ext),
            parent: fx.q(&parent),
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_path", "{e:?}");

    let rec = info(
        &fx.ctx,
        &InfoArgs {
            target: fx.q(&parent),
        },
    )
    .unwrap();
    assert_eq!(rec.children.unwrap().len(), 1);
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
            target: "x".to_string(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    let text = fx.manifest_text(&parent);
    assert!(text.contains("# keep me"), "comment lost:\n{text}");
    assert!(text.contains("title = \"mine\""), "top-level lost:\n{text}");
    assert!(text.contains("note = \"hello\""), "per-child lost:\n{text}");
    assert!(text.contains("path = \"x\""), "path lost:\n{text}");
}

// ---------------------------------------------------------------------------
// Worktree add

#[test]
fn worktree_add_parent_registers_contained_and_copies_includes() {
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
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Parent(fx.q(&parent)),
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
    assert!(text.contains("path = \"api\""), "manifest:\n{text}");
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
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Default,
        },
    )
    .unwrap();
    assert_eq!(
        fx.git(Path::new(&rec.path), &["rev-parse", "HEAD"]),
        main_head
    );

    // --repo points at a linked worktree on release: new branch from ITS HEAD.
    let rel_wt = fx.work.join("wt-release-src");
    fx.git(
        &repo,
        &["worktree", "add", "-q", rel_wt.to_str().unwrap(), "release"],
    );
    let rec2 = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/from-release".into(),
            repo: fx.q(&rel_wt),
            base: None,
            placement: WorktreePlacement::Default,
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

fn make_task_with_contained_worktree(fx: &Fixture) -> (PathBuf, PathBuf, PathBuf) {
    let repo = fx.make_repo("api");
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/task".into(),
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Parent(fx.q(&parent)),
        },
    )
    .unwrap();
    let wt = parent.join("api");
    (repo, parent, wt)
}

#[test]
fn removal_requires_recursive_and_preview_orders_children_first() {
    let fx = Fixture::new();
    let (repo, parent, wt) = make_task_with_contained_worktree(&fx);
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:task".into()),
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
            target: Some("work:task".into()),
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
            target: Some("work:task".into()),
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
fn removal_retry_replans_replacement_at_contained_path() {
    let fx = Fixture::new();
    let (repo, parent, wt) = make_task_with_contained_worktree(&fx);
    // Remove only the child worktree via worktree rm, then recreate a plain
    // directory at the contained path (simulating a recreated replacement).
    worktree_remove(
        &fx.ctx,
        &WorktreeRmArgs {
            target: fx.q(&wt),
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join("new.txt"), "replacement\n").unwrap();
    // Fresh recursive removal plans from current disk state: the registered
    // contained path is removed again, no receipt consulted.
    let outcome = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:task".into()),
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
            target: Some("work:ghost".into()),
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
            target: Some("work:task".into()),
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
            target: Some("work:task".into()),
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
    // Each protected root is named by an explicit-entry target;
    // removal as target-or-ancestor of home or a group root is
    // refused regardless of spelling. (`/` itself has no basename
    // so it can never be an explicit entry; the ancestor case
    // below exercises the same protected-root branch.)
    let outer = fx.root.join("outer");
    let grp = outer.join("grp");
    std::fs::create_dir_all(&grp).unwrap();
    let cfg_dir = fx.home.join(".config").join("ws");
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "[groups]\nwork = \"{}\"\npins = [\"{}\", \"{}\", \"{}\"]\n",
            grp.display(),
            fx.home.display(),
            outer.display(),
            grp.display()
        ),
    )
    .unwrap();
    for name in ["home", "outer", "grp"] {
        let e = remove_workspace(
            &fx.ctx,
            &RmArgs {
                target: Some(format!("pins:{name}")),
                recursive: true,
                force: true,
                dry_run: false,
            },
        )
        .unwrap_err();
        assert_eq!(e.code.as_str(), "protected", "explicit entry {name}");
    }
    assert!(fx.home.exists() && outer.exists() && grp.exists());
}

#[test]
fn dirty_worktree_needs_force_and_branch_survives() {
    let fx = Fixture::new();
    let (repo, _parent, wt) = make_task_with_contained_worktree(&fx);
    std::fs::write(wt.join("file.txt"), "dirty\n").unwrap();
    let e = worktree_remove(
        &fx.ctx,
        &WorktreeRmArgs {
            target: fx.q(&wt),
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
            target: fx.q(&wt),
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
            target: Some(fx.q(&repo)),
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
            target: Some(fx.q(&repo)),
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
fn child_rm_detach_then_delete_contained() {
    let fx = Fixture::new();
    let (_repo, parent, wt) = make_task_with_contained_worktree(&fx);
    // Plain detach leaves the directory.
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: fx.q(&parent),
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
    // Re-register contained, then delete.
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "api".to_string(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: fx.q(&parent),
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
fn child_rm_delete_missing_child_detaches_without_delete() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let inner = parent.join("gone");
    std::fs::create_dir_all(&inner).unwrap();
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "gone".to_string(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    std::fs::remove_dir_all(&inner).unwrap();
    let outcome = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "gone".into(),
            parent: fx.q(&parent),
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
    let e2 = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:holder/link/sub".to_string()),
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
            target: Some(fx.q(&target)),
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
            target: fx.q(&plain),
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
            target: fx.q(&repo),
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
            target: fx.q(&broken),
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
    let bad_cfg = fx.root.join("bad.toml");
    std::fs::write(&bad_cfg, "groups = 5\n").unwrap();
    let ctx = fx.ctx.clone().with_config_path(bad_cfg);
    let checks = doctor(&ctx);
    assert!(checks.iter().any(|c| c.check == "config" && !c.ok));
    assert!(checks.iter().any(|c| c.check == "binary"));
}

#[test]
fn info_record_for_child_parent_links() {
    let fx = Fixture::new();
    let (_repo, parent, _wt) = make_task_with_contained_worktree(&fx);
    let cfg = ws_core::config::load_config(&fx.ctx).unwrap();
    let rec = make_record(&fx.ctx, &cfg, &parent, None, None, true).unwrap();
    let children = rec.children.expect("children");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].kind, Kind::Worktree);
    assert_eq!(children[0].raw_path, "api");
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
    let dest = fx.work.join("api--feat-hook");
    let e = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/hook".into(),
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Default,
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
fn worktree_add_attempted_dirty_checkout_is_retained_with_diagnostic() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    // The hook dirties a tracked file and then fails: the checkout
    // landed (attempted authority reconciles it as ours), but
    // removal without force is refused — retention, with details.
    let hook = repo.join(".git").join("hooks").join("post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nprintf 'dirty\\n' >> file.txt\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let dest = fx.work.join("api--feat-dirty");
    let e = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/dirty".into(),
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Default,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_failed", "{}", e.message);
    match &e.details {
        ws_core::error::Details::RetainedResources(d) => {
            assert_eq!(d.paths, vec![dest.to_string_lossy().into_owned()]);
            assert_eq!(d.branch.as_deref(), Some("feat/dirty"));
            assert!(
                d.action.contains("git worktree remove --force"),
                "{}",
                d.action
            );
        }
        other => panic!("expected retained-resources details, got {other:?}"),
    }
    assert!(dest.exists(), "dirtied checkout retained");
    assert!(fx
        .git(&repo, &["branch", "--list", "feat/dirty"])
        .contains("feat/dirty"));
    assert_eq!(
        fx.git(&repo, &["worktree", "list", "--porcelain"])
            .matches("api--feat-dirty")
            .count(),
        1,
        "registration retained"
    );
}

#[test]
fn worktree_add_confirmed_dirty_checkout_is_retained_with_diagnostic() {
    let fx = Fixture::new();
    let repo = fx.make_repo("api");
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    // Hook dirties a tracked file but succeeds: the checkout is
    // confirmed dirty. Registration publication then fails on the
    // broken manifest lock, and Confirmed compensation must retain
    // (no force) rather than broaden cleanup.
    let hook = repo.join(".git").join("hooks").join("post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nprintf 'dirty\\n' >> file.txt\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let locks = fx.ctx.state_dir().join("locks");
    let _ = std::fs::remove_dir_all(&locks);
    std::fs::create_dir_all(fx.ctx.state_dir()).unwrap();
    std::fs::write(&locks, "not a directory").unwrap();
    let wt = parent.join("api");
    let e = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/task".into(),
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Parent(fx.q(&parent)),
        },
    )
    .unwrap_err();
    assert!(
        e.message.contains("cleanup incomplete"),
        "primary preserved, cleanup amended: {}",
        e.message
    );
    match &e.details {
        ws_core::error::Details::RetainedResources(d) => {
            assert_eq!(d.paths, vec![wt.to_string_lossy().into_owned()]);
            assert_eq!(d.branch.as_deref(), Some("feat/task"));
        }
        other => panic!("expected retained-resources details, got {other:?}"),
    }
    assert!(wt.exists(), "dirtied confirmed checkout retained");
    assert!(fx
        .git(&repo, &["branch", "--list", "feat/task"])
        .contains("feat/task"));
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
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Default,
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
fn legacy_external_child_manifest_is_invalid() {
    // Pre-containment manifests could store an absolute path with
    // `owned = true`. The contained-only format cannot represent
    // that state: parsing rejects it as an invalid manifest, strict
    // reads surface the diagnostic, and doctor reports it — the fix
    // is to hand-edit the registration out of `.ws.toml` (or
    // re-register any genuinely contained children with `ws`).
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let ext = fx.make_repo("ext");
    std::fs::write(
        parent.join(".ws.toml"),
        format!("[[children]]\npath = \"{}\"\nowned = true\n", ext.display()),
    )
    .unwrap();
    let e = info(
        &fx.ctx,
        &InfoArgs {
            target: fx.q(&parent),
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_manifest", "{e:?}");
    let e = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "ext".into(),
            parent: fx.q(&parent),
            delete: true,
            force: true,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_manifest", "{e:?}");
    assert!(ext.exists());
    let checks = doctor(&fx.ctx);
    assert!(
        checks
            .iter()
            .any(|c| c.check == "manifest" && !c.ok && c.target.contains(".ws.toml")),
        "{checks:?}"
    );
}

#[test]
fn child_delete_partial_when_detach_fails_then_retry_detaches() {
    let fx = Fixture::new();
    let (_repo, parent, wt) = make_task_with_contained_worktree(&fx);
    // Break manifest locking deterministically: state/locks is a file.
    let locks = fx.ctx.state_dir().join("locks");
    let _ = std::fs::remove_dir_all(&locks);
    std::fs::create_dir_all(fx.ctx.state_dir()).unwrap();
    std::fs::write(&locks, "not a directory").unwrap();
    let e = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "api".into(),
            parent: fx.q(&parent),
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
            parent: fx.q(&parent),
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

fn add_pin(fx: &Fixture, pin: &Path) {
    // Pinned workspaces are an explicit group named `pins`;
    // the entry name is the path's basename.
    let cfg_dir = fx.home.join(".config").join("ws");
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "[groups]\nwork = \"{}\"\npins = [\"{}\"]\n",
            fx.work.display(),
            pin.display()
        ),
    )
    .unwrap();
}

#[test]
fn removal_refuses_pin_reaching_inside_footprint_through_alias() {
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    let inner = proj.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("keep.txt"), "keep\n").unwrap();
    // The pin reaches the nested workspace only through an external
    // alias; the canonical target is strictly inside the footprint.
    let alias = fx.root.join("alias-into");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&inner, &alias).unwrap();
    add_pin(&fx, &alias);
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:proj".into()),
            recursive: false,
            force: true,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "protected", "{}", e.message);
    assert!(
        e.message.contains(alias.to_string_lossy().as_ref()),
        "{}",
        e.message
    );
    assert!(inner.join("keep.txt").exists(), "nothing was deleted");
    assert!(proj.exists());
}

#[test]
fn removal_allows_pinned_alias_inside_pointing_outside() {
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let outside = fx.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "keep\n").unwrap();
    let alias = proj.join("alias-out");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &alias).unwrap();
    add_pin(&fx, &alias);
    // The pinned alias entry sits inside the footprint, but its
    // canonical target is outside: consuming the alias consumes
    // nothing protected.
    remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:proj".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!proj.exists(), "footprint removed (alias link with it)");
    assert!(outside.join("keep.txt").exists(), "alias target untouched");
}

#[cfg(unix)]
#[test]
fn removal_refuses_when_a_pin_cannot_be_inspected() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let locked = fx.root.join("locked");
    let pin_target = locked.join("pin");
    std::fs::create_dir_all(&pin_target).unwrap();
    add_pin(&fx, &pin_target);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:proj".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    let e = result.unwrap_err();
    assert_eq!(e.code.as_str(), "io", "{}", e.message);
    assert!(e.message.contains("explicit"), "{}", e.message);
    assert!(proj.exists(), "nothing was deleted");
}

#[test]
fn removal_still_consumes_unregistered_nested_clone() {
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    let clone = proj.join("clone");
    std::fs::create_dir_all(&clone).unwrap();
    std::fs::write(clone.join("file.txt"), "x\n").unwrap();
    // Never pinned, never a direct group entry: not a known entry,
    // so ordinary footprint consumption applies.
    remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:proj".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!proj.exists());
}

#[test]
fn pinned_contained_descendant_is_authorized_but_git_checks_still_apply() {
    let fx = Fixture::new();
    let (_repo, parent, wt) = make_task_with_contained_worktree(&fx);
    add_pin(&fx, &wt);
    // Clean: the pinned contained descendant is an authorized node, so
    // recursive removal proceeds.
    remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:task".into()),
            recursive: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!parent.exists() && !wt.exists());
}

#[test]
fn pinned_contained_descendant_dirty_worktree_still_needs_force() {
    let fx = Fixture::new();
    let (_repo, parent, wt) = make_task_with_contained_worktree(&fx);
    add_pin(&fx, &wt);
    // Dirty a tracked file: protection authorizes the node, but the
    // ordinary Git cleanliness gate must still refuse.
    let tracked = wt.join("file.txt");
    let original = std::fs::read_to_string(&tracked).unwrap();
    std::fs::write(&tracked, format!("{original}dirty\n")).unwrap();
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:task".into()),
            recursive: true,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "git_refused", "{}", e.message);
    assert!(wt.exists() && parent.exists());
}

#[test]
fn child_delete_refuses_pinned_nested_workspace_in_child_footprint() {
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    let inner = proj.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("keep.txt"), "keep\n").unwrap();
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "inner".to_string(),
            parent: fx.q(&proj),
        },
    )
    .unwrap();
    let deep = inner.join("deep");
    std::fs::create_dir_all(&deep).unwrap();
    let alias = fx.root.join("alias-deep");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&deep, &alias).unwrap();
    add_pin(&fx, &alias);
    let e = child_remove(
        &fx.ctx,
        &ChildRmArgs {
            target: "inner".into(),
            parent: fx.q(&proj),
            delete: true,
            force: true,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "protected", "{}", e.message);
    assert!(
        e.message.contains(alias.to_string_lossy().as_ref()),
        "{}",
        e.message
    );
    assert!(inner.join("keep.txt").exists(), "nothing was deleted");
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
            target: "gone".to_string(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    std::fs::remove_dir_all(&inner).unwrap();
    let rows = workspace_status(
        &fx.ctx,
        &StatusArgs {
            target: fx.q(&parent),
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
    let ctx = fx.ctx.clone().with_state_dir(bad_state);
    assert!(ws_core::locking::writer_lock(&ctx).is_err());
}

#[test]
fn writer_lock_blocks_until_released() {
    let fx = Fixture::new();
    let held = ws_core::locking::writer_lock(&fx.ctx).unwrap();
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
            target: "work:ghost".into(),
        },
    );
    assert_eq!(err_code(&e), "not_found");
}

// ---------------------------------------------------------------------------
// Explicit-group regressions: create rejection, doctor checks, footprint
// protection for missing entries, symlink authorization, cwd independence.

#[test]
fn create_rejects_explicit_group() {
    let fx = Fixture::new();
    add_pin(&fx, &fx.work.join("pinned-one"));
    let e = create_workspace(
        &fx.ctx,
        &CreateArgs {
            target: "pins:newplace".into(),
            git: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_path", "{e:?}");
    assert!(e.message.contains("explicit"), "{}", e.message);
    assert!(!fx.work.join("newplace").exists());
}

#[test]
fn doctor_reports_explicit_entries_without_double_reporting() {
    let fx = Fixture::new();
    let present = fx.work.join("here");
    std::fs::create_dir_all(&present).unwrap();
    let ghost = fx.root.join("ghost");
    let cfg_dir = fx.home.join(".config").join("ws");
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "[groups]\nwork = \"{}\"\npins = [\"{}\", \"{}\"]\n",
            fx.work.display(),
            present.display(),
            ghost.display()
        ),
    )
    .unwrap();
    let checks = doctor(&fx.ctx);
    let here = checks
        .iter()
        .find(|c| c.check == "entry" && c.target.contains("pins:here"))
        .expect("present explicit entry check");
    assert!(here.ok, "{here:?}");
    let ghost_checks: Vec<_> = checks
        .iter()
        .filter(|c| c.target.contains("ghost"))
        .collect();
    assert_eq!(ghost_checks.len(), 1, "{checks:?}");
    assert!(!ghost_checks[0].ok, "{:?}", ghost_checks[0]);
    assert!(
        ghost_checks[0].message.contains("missing"),
        "{}",
        ghost_checks[0].message
    );
}

#[test]
fn removal_from_inside_workspace_succeeds() {
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("file.txt"), "x\n").unwrap();
    // The cwd guard is gone: removal behaves the same from inside
    // the workspace being removed.
    let inside = fx.ctx.with_cwd(proj.clone());
    let outcome = remove_workspace(
        &inside,
        &RmArgs {
            target: Some("work:proj".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap();
    assert!(matches!(outcome, RemovalOutcome::Done(_)), "{outcome:?}");
    assert!(!proj.exists());
}

#[test]
fn worktree_parent_collision_is_already_exists() {
    let fx = Fixture::new();
    let (repo, parent, _wt) = make_task_with_contained_worktree(&fx);
    let e = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/task".into(),
            repo: fx.q(&repo),
            base: None,
            placement: WorktreePlacement::Parent(fx.q(&parent)),
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "already_exists", "{e:?}");
}

#[test]
fn removal_blocked_by_missing_explicit_entry_in_footprint() {
    let fx = Fixture::new();
    let proj = fx.work.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let ghost = proj.join("ghost");
    // Spell the missing entry through the /var -> /private/var
    // symlink so only canonical-identity comparison can catch it.
    let spelled = ghost
        .to_string_lossy()
        .strip_prefix("/private")
        .map(PathBuf::from)
        .unwrap_or_else(|| ghost.clone());
    let cfg_dir = fx.home.join(".config").join("ws");
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "[groups]\nwork = \"{}\"\npins = [\"{}\"]\n",
            fx.work.display(),
            spelled.display()
        ),
    )
    .unwrap();
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some("work:proj".into()),
            recursive: false,
            force: false,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "protected", "{e:?}");
    assert!(proj.exists());
}

#[test]
fn symlink_child_does_not_authorize_its_explicit_target() {
    let fx = Fixture::new();
    let parent = fx.work.join("parent");
    let secret = parent.join("secret");
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(secret.join("sentinel.txt"), "keep\n").unwrap();
    std::os::unix::fs::symlink("secret", parent.join("link")).unwrap();
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "link".into(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    add_pin(&fx, &secret);
    let e = remove_workspace(
        &fx.ctx,
        &RmArgs {
            target: Some(fx.q(&parent)),
            recursive: true,
            force: true,
            dry_run: false,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "protected", "{e:?}");
    assert!(secret.join("sentinel.txt").exists());
}

#[test]
fn child_readd_via_symlink_alias_keeps_stored_spelling() {
    let fx = Fixture::new();
    let parent = fx.work.join("parent");
    let real = parent.join("real_kid");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink("real_kid", parent.join("link")).unwrap();
    let first = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "real_kid".into(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    assert_eq!(first.raw_path, "real_kid");
    let second = child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "link".into(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    assert_eq!(second.raw_path, "real_kid");
    let text = fx.manifest_text(&parent);
    assert_eq!(text.matches("real_kid").count(), 1, "{text}");
    assert!(!text.contains("\"link\""), "{text}");
}

#[test]
fn legacy_owned_true_relative_entry_parses_and_is_preserved() {
    let fx = Fixture::new();
    let parent = fx.work.join("task");
    std::fs::create_dir_all(parent.join("x")).unwrap();
    std::fs::create_dir_all(parent.join("y")).unwrap();
    std::fs::write(
        parent.join(".ws.toml"),
        "[[children]]\npath = \"x\"\nowned = true\n",
    )
    .unwrap();
    let rec = info(
        &fx.ctx,
        &InfoArgs {
            target: fx.q(&parent),
        },
    )
    .unwrap();
    assert_eq!(rec.children.as_ref().unwrap().len(), 1);
    child_add(
        &fx.ctx,
        &ChildAddArgs {
            target: "y".into(),
            parent: fx.q(&parent),
        },
    )
    .unwrap();
    let text = fx.manifest_text(&parent);
    assert!(text.contains("owned = true"), "{text}");
    assert!(text.contains("path = \"x\""), "{text}");
}

#[test]
fn worktree_sibling_of_explicit_repo_requires_parent() {
    let fx = Fixture::new();
    // A repo outside every scan root, listed in an explicit group.
    let outside = fx.root.join("outside-api");
    std::fs::create_dir_all(&outside).unwrap();
    fx.git(&outside, &["init", "-q", "-b", "main"]);
    std::fs::write(outside.join("file.txt"), "content\n").unwrap();
    fx.git(&outside, &["add", "."]);
    fx.git(&outside, &["commit", "-qm", "init"]);
    add_pin(&fx, &outside);
    let e = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/x".into(),
            repo: "pins:outside-api".into(),
            base: None,
            placement: WorktreePlacement::Default,
        },
    )
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_path", "{e:?}");
    assert!(e.message.contains("--parent"), "{}", e.message);
    // Nothing was created: no sibling directory, no branch.
    assert!(!fx.root.join("outside-api--feat-x").exists());
    // The --parent placement the error guides to works.
    let parent = fx.work.join("task");
    std::fs::create_dir_all(&parent).unwrap();
    let rec = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/x".into(),
            repo: "pins:outside-api".into(),
            base: None,
            placement: WorktreePlacement::Parent(fx.q(&parent)),
        },
    )
    .unwrap();
    assert!(parent.join("outside-api").exists());
    assert_eq!(
        rec.path,
        resolve_path(
            &fx.ctx,
            &PathArgs {
                target: fx.q(&parent.join("outside-api"))
            }
        )
        .unwrap()
        .to_string_lossy()
    );
}

#[test]
fn worktree_sibling_of_scan_rooted_explicit_entry_is_allowed() {
    let fx = Fixture::new();
    // Explicit entry that also lives directly under a scan root:
    // its sibling lands in the scan root and stays addressable.
    let repo = fx.make_repo("api2");
    add_pin(&fx, &repo);
    let rec = worktree_add(
        &fx.ctx,
        &WorktreeAddArgs {
            branch: "feat/two".into(),
            repo: "pins:api2".into(),
            base: None,
            placement: WorktreePlacement::Default,
        },
    )
    .unwrap();
    let sibling = fx.work.join("api2--feat-two");
    assert!(sibling.exists());
    assert_eq!(rec.group.as_deref(), Some("work"));
    info(
        &fx.ctx,
        &InfoArgs {
            target: "work:api2--feat-two".into(),
        },
    )
    .unwrap();
}
