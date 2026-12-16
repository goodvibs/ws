//! Running the installed Git with argv (never a shell) and parsing its
//! machine-readable output.

use crate::context::Context;
use crate::error::{WsError, WsResult};
use crate::paths;
use crate::types::Kind;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct GitOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// True when the process could not be launched at all (spawn
    /// failure), as opposed to Git running and exiting nonzero.
    /// `code` remains `Some(127)` for compatibility with existing
    /// failure handling; this flag is the internal distinction.
    pub launch_failed: bool,
}

impl GitOutput {
    pub fn new(code: i32, stdout: &str, stderr: &str) -> Self {
        GitOutput {
            code: Some(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
            launch_failed: false,
        }
    }
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// The Git execution seam. Production uses [`SubprocessGitRunner`];
/// tests inject [`FakeGitRunner`] through `Context::with_git_runner`.
pub trait GitRunner: Send + Sync {
    fn run(&self, dir: Option<&Path>, args: &[OsString], no_optional_locks: bool) -> GitOutput;
}

/// Runs the installed `git` binary with argv (never a shell).
/// Runs the installed Git as a subprocess. `program` is resolved by
/// the caller (see `Context::from_env_pairs`, which applies the
/// caller's `PATH` via [`git_binary_path`]) so the runner, doctor,
/// and tests all agree on which git runs.
pub struct SubprocessGitRunner {
    program: OsString,
}

impl SubprocessGitRunner {
    pub fn new() -> Self {
        Self {
            program: OsString::from("git"),
        }
    }

    pub fn with_program(program: OsString) -> Self {
        Self { program }
    }
}

impl Default for SubprocessGitRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl GitRunner for SubprocessGitRunner {
    fn run(&self, dir: Option<&Path>, args: &[OsString], no_optional_locks: bool) -> GitOutput {
        let mut cmd = Command::new(&self.program);
        if no_optional_locks {
            cmd.arg("--no-optional-locks");
        }
        if let Some(d) = dir {
            cmd.arg("-C").arg(d);
        }
        cmd.args(args);
        cmd.env_remove("GIT_DIR").env_remove("GIT_WORK_TREE");
        match cmd.output() {
            Ok(o) => GitOutput {
                code: o.status.code(),
                stdout: o.stdout,
                stderr: o.stderr,
                launch_failed: false,
            },
            Err(e) => GitOutput {
                code: Some(127),
                stdout: Vec::new(),
                stderr: format!("could not run git: {e}").into_bytes(),
                launch_failed: true,
            },
        }
    }
}

/// One invocation observed by [`FakeGitRunner`]: the directory Git
/// was run in (the directory-role choice callers make), the exact
/// argv, and the optional-locks flag.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedGitCall {
    pub dir: Option<PathBuf>,
    pub args: Vec<OsString>,
    pub no_optional_locks: bool,
}

/// One expected invocation for [`FakeGitRunner`]. Unset matchers do
/// not constrain the call; set matchers must match exactly.
#[derive(Debug, Clone)]
pub struct ExpectedGitCall {
    /// `None`: any directory. `Some(None)`: no directory.
    /// `Some(Some(p))`: exactly `p`.
    pub dir: Option<Option<PathBuf>>,
    pub args: Option<Vec<OsString>>,
    pub no_optional_locks: Option<bool>,
    pub output: GitOutput,
}

impl ExpectedGitCall {
    pub fn new(output: GitOutput) -> Self {
        ExpectedGitCall {
            dir: None,
            args: None,
            no_optional_locks: None,
            output,
        }
    }

    pub fn dir(mut self, dir: &Path) -> Self {
        self.dir = Some(Some(dir.to_path_buf()));
        self
    }

    pub fn args(mut self, args: &[&str]) -> Self {
        self.args = Some(args.iter().map(OsString::from).collect());
        self
    }

    pub fn locks(mut self, no_optional_locks: bool) -> Self {
        self.no_optional_locks = Some(no_optional_locks);
        self
    }
}

/// Strict deterministic runner for tests: expectations are consumed
/// in order, any unexpected invocation (including calls past the end
/// of the queue) panics, and mismatched directory/argv/locks-flag
/// expectations panic with both sides shown. Recording remains
/// available for assertions after the fact. This replaces the old
/// exhausted-queue-implicit-success behavior, under which an
/// unexpected Git mutation could silently pass a test.
pub struct FakeGitRunner {
    expectations: Mutex<VecDeque<ExpectedGitCall>>,
    calls: Arc<Mutex<Vec<RecordedGitCall>>>,
}

impl FakeGitRunner {
    pub fn new(outputs: Vec<GitOutput>) -> Self {
        Self::with_expectations(
            outputs
                .into_iter()
                .map(ExpectedGitCall::new)
                .collect::<Vec<_>>(),
        )
    }

    pub fn with_expectations(expectations: Vec<ExpectedGitCall>) -> Self {
        FakeGitRunner {
            expectations: Mutex::new(expectations.into()),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Strict empty fake: any Git invocation panics.
    pub fn succeeding() -> Self {
        Self::new(Vec::new())
    }

    pub fn arc(outputs: Vec<GitOutput>) -> Arc<dyn GitRunner> {
        Arc::new(Self::new(outputs))
    }

    pub fn arc_expectations(expectations: Vec<ExpectedGitCall>) -> Arc<dyn GitRunner> {
        Arc::new(Self::with_expectations(expectations))
    }

    /// A recording fake plus its runner handle: keep the first to
    /// assert on recorded calls after routing the second through
    /// `Context::with_git_runner`.
    pub fn recording_arc(outputs: Vec<GitOutput>) -> (Arc<FakeGitRunner>, Arc<dyn GitRunner>) {
        let fake = Arc::new(Self::new(outputs));
        let runner: Arc<dyn GitRunner> = fake.clone();
        (fake, runner)
    }

    pub fn recording_arc_expectations(
        expectations: Vec<ExpectedGitCall>,
    ) -> (Arc<FakeGitRunner>, Arc<dyn GitRunner>) {
        let fake = Arc::new(Self::with_expectations(expectations));
        let runner: Arc<dyn GitRunner> = fake.clone();
        (fake, runner)
    }

    pub fn calls(&self) -> Vec<RecordedGitCall> {
        self.calls.lock().unwrap().clone()
    }

    pub fn remaining(&self) -> usize {
        self.expectations.lock().unwrap().len()
    }

    /// Fail if scripted expectations were never consumed (the code
    /// under test made fewer Git calls than the test intended).
    pub fn assert_finished(&self) {
        let remaining = self.remaining();
        assert!(
            remaining == 0,
            "FakeGitRunner: {remaining} unconsumed expectation(s) remain"
        );
    }
}

impl GitRunner for FakeGitRunner {
    fn run(&self, dir: Option<&Path>, args: &[OsString], no_optional_locks: bool) -> GitOutput {
        let call = RecordedGitCall {
            dir: dir.map(|d| d.to_path_buf()),
            args: args.to_vec(),
            no_optional_locks,
        };
        self.calls.lock().unwrap().push(call.clone());
        let expected = self
            .expectations
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                panic!(
                    "FakeGitRunner: unexpected git call (no expectations left): dir={:?} args={:?} no_optional_locks={}",
                    call.dir, call.args, call.no_optional_locks
                )
            });
        if let Some(want_dir) = &expected.dir {
            assert_eq!(
                &call.dir, want_dir,
                "FakeGitRunner: git call directory mismatch"
            );
        }
        if let Some(want_args) = &expected.args {
            assert_eq!(
                &call.args, want_args,
                "FakeGitRunner: git call argv mismatch"
            );
        }
        if let Some(want_locks) = expected.no_optional_locks {
            assert_eq!(
                call.no_optional_locks, want_locks,
                "FakeGitRunner: git call --no-optional-locks mismatch"
            );
        }
        expected.output
    }
}

fn run(ctx: &Context, dir: Option<&Path>, args: &[&str], no_optional_locks: bool) -> GitOutput {
    let owned: Vec<OsString> = args.iter().map(OsString::from).collect();
    ctx.git_runner.run(dir, &owned, no_optional_locks)
}

/// Run git, requiring success; returns stdout with one trailing newline stripped.
pub fn git_line(ctx: &Context, dir: &Path, args: &[&str]) -> WsResult<String> {
    let out = run(ctx, Some(dir), args, false);
    if !out.success() {
        let detail = out.stderr_text();
        return Err(WsError::git_failed(if detail.is_empty() {
            format!(
                "git {} failed with status {}",
                args.join(" "),
                out.code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into())
            )
        } else {
            detail
        }));
    }
    let text = out.stdout_text();
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_string())
}

pub fn has_ref(ctx: &Context, dir: &Path, reference: &str) -> WsResult<bool> {
    let out = run(
        ctx,
        Some(dir),
        &["show-ref", "--verify", "--quiet", "--", reference],
        false,
    );
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(WsError::git_failed(out.stderr_text())),
    }
}

pub fn rev_parse_commit(ctx: &Context, dir: &Path, rev: &str) -> WsResult<String> {
    git_line(
        ctx,
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )
}

/// Canonical absolute path for a repo-relative Git path expression.
pub fn git_path(ctx: &Context, dir: &Path, expr: &str) -> WsResult<PathBuf> {
    let s = git_line(ctx, dir, &["rev-parse", "--path-format=absolute", expr])?;
    let p = PathBuf::from(s);
    Ok(std::fs::canonicalize(&p).unwrap_or(p))
}

pub fn is_inside_work_tree(ctx: &Context, dir: &Path) -> bool {
    match git_line(ctx, dir, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(v) => v == "true",
        Err(_) => false,
    }
}

/// The main checkout directory for any checkout inside the repository.
/// Add-source resolution only: it answers "which main checkout does
/// this source belong to" for `worktree add`. It does not prove
/// removal membership — that is [`inspect_checkout`]'s question.
pub fn resolve_main_repo(ctx: &Context, repo_dir: &Path) -> WsResult<PathBuf> {
    if !is_inside_work_tree(ctx, repo_dir) {
        return Err(WsError::git_refused(format!(
            "not a git repository worktree: {}",
            repo_dir.display()
        )));
    }
    let common = git_path(ctx, repo_dir, "--git-common-dir")?;
    if common.file_name().map(|n| n == ".git").unwrap_or(false) {
        let main = common
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        Ok(std::fs::canonicalize(&main).unwrap_or(main))
    } else {
        let top = git_line(ctx, repo_dir, &["rev-parse", "--show-toplevel"])?;
        let p = PathBuf::from(top);
        Ok(std::fs::canonicalize(&p).unwrap_or(p))
    }
}

/// `origin` if present, else the only remote, else none.
pub fn remote_name(ctx: &Context, dir: &Path) -> WsResult<Option<String>> {
    let text = git_line(ctx, dir, &["remote"])?;
    let remotes: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    if remotes.contains(&"origin") {
        Ok(Some("origin".to_string()))
    } else if remotes.len() == 1 {
        Ok(Some(remotes[0].to_string()))
    } else {
        Ok(None)
    }
}

/// One entry of `git worktree list --porcelain`, parsed into typed
/// facts so callers never re-interpret raw porcelain fields.
#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeRegistration {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Full branch ref (e.g. `refs/heads/main`), or `None` for a
    /// detached HEAD.
    pub branch_ref: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}

impl WorktreeRegistration {
    /// Whether two registrations describe the same worktree state:
    /// same path, HEAD, branch, detached/locked/prunable facts.
    pub fn same_registration(&self, other: &Self) -> bool {
        self.path == other.path
            && self.head == other.head
            && self.branch_ref == other.branch_ref
            && self.detached == other.detached
            && self.locked == other.locked
            && self.prunable == other.prunable
    }
}

/// Whether two registration lists are elementwise the same
/// registrations in the same order.
pub fn same_registrations(a: &[WorktreeRegistration], b: &[WorktreeRegistration]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same_registration(y))
}

pub fn worktree_list(ctx: &Context, dir: &Path) -> WsResult<Vec<WorktreeRegistration>> {
    let out = run(
        ctx,
        Some(dir),
        &["worktree", "list", "--porcelain", "-z"],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    let text = out.stdout_text();
    parse_worktree_list(&text, dir)
}

/// Parse `git worktree list --porcelain -z` output (paths canonicalized
/// when they exist on disk, as before).
fn parse_worktree_list(text: &str, dir: &Path) -> WsResult<Vec<WorktreeRegistration>> {
    let mut result = Vec::new();
    for block in text.split("\0\0") {
        if block.is_empty() {
            continue;
        }
        let fields: Vec<String> = block.split('\0').map(|s| s.to_string()).collect();
        let first = fields.first().cloned().unwrap_or_default();
        let Some(rest) = first.strip_prefix("worktree ") else {
            return Err(WsError::git_failed(format!(
                "invalid git worktree list at {}",
                dir.display()
            )));
        };
        let p = PathBuf::from(rest);
        let path = std::fs::canonicalize(&p).unwrap_or(p);
        let field = |prefix: &str| {
            fields
                .iter()
                .find_map(|f| f.strip_prefix(prefix))
                .map(|v| v.to_string())
        };
        result.push(WorktreeRegistration {
            head: field("HEAD "),
            branch_ref: field("branch "),
            detached: fields.iter().any(|f| f == "detached"),
            locked: fields
                .iter()
                .any(|f| f == "locked" || f.starts_with("locked ")),
            prunable: fields
                .iter()
                .any(|f| f == "prunable" || f.starts_with("prunable ")),
            path,
        });
    }
    Ok(result)
}

/// Before/after snapshot of one branch's tracking config
/// (`branch.<branch>.{remote,merge,rebase}`), owning the
/// capture → record-after → restore-if-unchanged sequence that
/// worktree-add rollback needs. Callers state only the branch;
/// pairing before/after/current entries by key, deciding which
/// keys this run changed, and refusing to restore over external
/// drift all live here.
#[derive(Debug, Clone)]
pub struct TrackingSnapshot {
    branch: String,
    before: Vec<(String, Vec<String>)>,
    after: Option<Vec<(String, Vec<String>)>>,
}

impl TrackingSnapshot {
    /// Capture the branch's tracking values before this run creates
    /// or resets the branch.
    pub fn capture(ctx: &Context, dir: &Path, branch: &str) -> Self {
        Self {
            branch: branch.to_string(),
            before: tracking_snapshot(ctx, dir, branch),
            after: None,
        }
    }

    /// Record the tracking values as this run left them (after
    /// branch creation), the baseline restore is allowed to expect.
    pub fn record_after(&mut self, ctx: &Context, dir: &Path) {
        self.after = Some(tracking_snapshot(ctx, dir, &self.branch));
    }

    /// Restore the captured values for keys this run changed, but
    /// only while current values still equal the recorded
    /// after-state. A key that drifted externally aborts with
    /// `io` naming the kept key, before that key is touched.
    /// No-op when [`TrackingSnapshot::record_after`] was never
    /// called.
    pub fn restore_if_unchanged(&self, ctx: &Context, dir: &Path) -> WsResult<()> {
        let Some(after) = &self.after else {
            return Ok(());
        };
        let current = tracking_snapshot(ctx, dir, &self.branch);
        for (key, old_values) in &self.before {
            let after_values = tracking_lookup(after, key);
            if after_values == Some(old_values) {
                continue;
            }
            if tracking_lookup(&current, key) != after_values {
                return Err(WsError::io(format!(
                    "tracking configuration changed; kept ({key})"
                )));
            }
            config_unset_all(ctx, dir, key);
            for v in old_values {
                config_add(ctx, dir, key, v)?;
            }
        }
        Ok(())
    }
}

fn tracking_lookup<'a>(entries: &'a [(String, Vec<String>)], key: &str) -> Option<&'a Vec<String>> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Snapshot `branch.<branch>.{remote,merge,rebase}` local config values.
fn tracking_snapshot(ctx: &Context, dir: &Path, branch: &str) -> Vec<(String, Vec<String>)> {
    ["remote", "merge", "rebase"]
        .iter()
        .map(|suffix| {
            let key = format!("branch.{branch}.{suffix}");
            let out = run(
                ctx,
                Some(dir),
                &["config", "--local", "--get-all", &key],
                false,
            );
            let values = if out.success() {
                out.stdout_text().lines().map(|l| l.to_string()).collect()
            } else {
                Vec::new()
            };
            (key, values)
        })
        .collect()
}

/// First `git` found on `env_path`. Relative PATH entries resolve
/// against `cwd` (the caller's working directory, not the process's),
/// and the returned path is absolute whenever `cwd` is.
pub fn git_binary_path(env_path: Option<&std::ffi::OsStr>, cwd: &Path) -> Option<String> {
    let path_var = env_path?;
    for dir in std::env::split_paths(path_var) {
        let candidate = if dir.is_absolute() {
            dir.join("git")
        } else {
            cwd.join(dir).join("git")
        };
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Checkout inspection: the one place that answers what a directory is
// and whether its Git metadata is sound.

/// Classify a directory by its `.git` entry: directory → main repo,
/// file → linked worktree, absent → plain directory, absent directory
/// itself → missing.
pub fn detect_kind(dir: &Path) -> Kind {
    match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        _ => return Kind::Missing,
    }
    match std::fs::metadata(dir.join(".git")) {
        Ok(m) if m.is_dir() => Kind::Repo,
        Ok(m) if m.is_file() => Kind::Worktree,
        _ => Kind::Default,
    }
}

/// Effective kind for removal: a plain directory that is itself a bare
/// repository administrative directory counts as a repo; a non-bare
/// administrative directory is refused outright.
pub fn effective_kind(ctx: &Context, dir: &Path, kind: Kind) -> WsResult<Kind> {
    if kind != Kind::Default {
        return Ok(kind);
    }
    let is_file = |p: PathBuf| std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false);
    let is_dir = |p: PathBuf| std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false);
    if is_file(dir.join("HEAD")) && is_dir(dir.join("objects")) && is_dir(dir.join("refs")) {
        let bare = git_line(ctx, dir, &["rev-parse", "--is-bare-repository"])?;
        if bare == "true" {
            return Ok(Kind::Repo);
        }
        return Err(WsError::git_refused(format!(
            "refusing to remove a Git administrative directory: ({})",
            dir.display()
        )));
    }
    Ok(Kind::Default)
}

/// Removal classification as one step: filesystem detection followed
/// by the effective-kind adjustment (bare-administrative promotion,
/// non-bare-administrative refusal). Removal callers must not
/// sequence [`detect_kind`] into [`effective_kind`] themselves; this
/// is the only classification removal policy consumes. Record
/// surfaces (`list`/`info`) deliberately keep using `detect_kind`
/// alone — their kind is the detected checkout shape, not the
/// removal-effective one.
pub fn classify_checkout(ctx: &Context, dir: &Path) -> WsResult<Kind> {
    effective_kind(ctx, dir, detect_kind(dir))
}

/// The `.git` entry is a directory or regular file, or absent without
/// being a symlink — anything else is unexpected Git metadata.
pub fn dotgit_type_ok(dir: &Path) -> bool {
    match std::fs::metadata(dir.join(".git")) {
        Ok(md) => md.is_dir() || md.is_file(),
        Err(_) => std::fs::symlink_metadata(dir.join(".git"))
            .map(|md| !md.file_type().is_symlink())
            .unwrap_or(true),
    }
}

#[derive(Debug)]
pub enum BacklinkProblem {
    /// The `gitdir` backlink file could not be read because it is absent.
    Missing(String),
    /// The backlink file exists but could not be read as text.
    Unreadable(String),
    /// The backlink resolves somewhere other than `<dir>/.git`.
    Mismatch(String),
}

/// Verify a linked worktree's `gitdir` backlink points at `<dir>/.git`.
pub fn verify_worktree_backlink(admin: &Path, dir: &Path) -> Result<(), BacklinkProblem> {
    let text = std::fs::read_to_string(admin.join("gitdir")).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BacklinkProblem::Missing(e.to_string())
        } else {
            BacklinkProblem::Unreadable(e.to_string())
        }
    })?;
    let joined = paths::absolutize_lexical(Path::new(text.trim()), admin);
    let resolved = std::fs::canonicalize(&joined).unwrap_or(joined);
    let expected = dir.join(".git");
    let expected_resolved = std::fs::canonicalize(&expected).unwrap_or(expected);
    if resolved != expected_resolved {
        return Err(BacklinkProblem::Mismatch(text.trim().to_string()));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct CheckoutInspection {
    pub common: PathBuf,
    pub admin: PathBuf,
    pub members: Vec<WorktreeRegistration>,
}

/// Validate that `dir` is a registered checkout of the given kind:
/// exact common/admin paths, exactly one registration, linked-worktree
/// backlink soundness, and no locked/prunable registration. This is
/// the verified-removal question ("is this exact directory a
/// registered member, safe to remove?"), distinct from add-source
/// resolution in [`resolve_main_repo`].
pub fn inspect_checkout(
    ctx: &Context,
    dir: &Path,
    kind: Kind,
) -> WsResult<Option<CheckoutInspection>> {
    if !kind.is_checkout() {
        return Ok(None);
    }
    let common = git_path(ctx, dir, "--git-common-dir")?;
    let admin = git_path(ctx, dir, "--absolute-git-dir")?;
    let bare = kind == Kind::Repo && common == dir;
    let top = if bare {
        dir.to_path_buf()
    } else {
        git_path(ctx, dir, "--show-toplevel")?
    };
    let members = worktree_list(ctx, &common)?;
    let own: Vec<&WorktreeRegistration> = members.iter().filter(|m| m.path == dir).collect();
    if dir != top || own.len() != 1 {
        return Err(WsError::git_refused(format!(
            "not a registered Git ({}): ({})",
            kind.as_str(),
            dir.display()
        )));
    }
    if kind == Kind::Worktree {
        let expected_parent = common.join("worktrees");
        if admin == common || admin.parent() != Some(expected_parent.as_path()) {
            return Err(WsError::git_refused(format!(
                "not a linked git worktree: ({})",
                dir.display()
            )));
        }
        match verify_worktree_backlink(&admin, dir) {
            Ok(()) => {}
            Err(BacklinkProblem::Missing(e) | BacklinkProblem::Unreadable(e)) => {
                return Err(WsError::git_refused(format!(
                    "broken Git worktree backlink: ({}): {e}",
                    dir.display()
                )));
            }
            Err(BacklinkProblem::Mismatch(_)) => {
                return Err(WsError::git_refused(format!(
                    "broken Git worktree backlink: ({})",
                    dir.display()
                )));
            }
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
    Ok(Some(CheckoutInspection {
        common,
        admin,
        members,
    }))
}

// ---------------------------------------------------------------------------
// Typed operations: argv construction and output parsing live here so
// callers state policy only.

/// `git init -b main` in a freshly created workspace directory.
pub fn init_repo(ctx: &Context, dir: &Path) -> WsResult<()> {
    let out = run(ctx, Some(dir), &["init", "-b", "main"], false);
    if !out.success() {
        return Err(WsError::git_failed(format!(
            "git init failed: {}",
            out.stderr_text()
        )));
    }
    Ok(())
}

/// True when Git itself accepts `branch` as a branch name (and echoes it).
pub fn check_ref_format(ctx: &Context, dir: &Path, branch: &str) -> bool {
    let out = run(
        ctx,
        Some(dir),
        &["check-ref-format", "--branch", branch],
        false,
    );
    out.success() && out.stdout_text().trim_end_matches('\n') == branch
}

/// True when `reference` currently exists as a symbolic ref.
pub fn symbolic_ref_exists(ctx: &Context, dir: &Path, reference: &str) -> bool {
    run(
        ctx,
        Some(dir),
        &["symbolic-ref", "--quiet", reference],
        false,
    )
    .success()
}

/// Create branch `branch` pointing at `oid`.
pub fn create_branch(ctx: &Context, dir: &Path, branch: &str, oid: &str) -> WsResult<()> {
    let out = run(ctx, Some(dir), &["branch", "--", branch, oid], false);
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

/// Delete ref `reference` only if it still points at `oid` (the update is
/// a compare-and-delete, so a moved ref is refused by Git itself).
pub fn delete_ref(ctx: &Context, dir: &Path, reference: &str, oid: &str) -> WsResult<()> {
    let out = run(
        ctx,
        Some(dir),
        &["update-ref", "--no-deref", "-d", reference, oid],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

/// `git worktree add -- <target> <branch>` from the main checkout.
pub fn add_worktree(ctx: &Context, main: &Path, target: &Path, branch: &str) -> WsResult<()> {
    let out = ctx.git_runner.run(
        Some(main),
        &[
            "worktree".into(),
            "add".into(),
            "--".into(),
            target.as_os_str().into(),
            OsString::from(branch),
        ],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

fn worktree_remove_at(
    ctx: &Context,
    run_dir: &Path,
    dir: &Path,
    force: bool,
) -> Result<(), String> {
    let mut args: Vec<OsString> = vec!["worktree".into(), "remove".into()];
    if force {
        args.push("--force".into());
    }
    args.push("--".into());
    args.push(dir.as_os_str().into());
    let out = ctx.git_runner.run(Some(run_dir), &args, false);
    if out.success() {
        Ok(())
    } else {
        Err(out.stderr_text())
    }
}

/// Remove a verified linked worktree (removal): Git runs from the
/// repository common directory, which removal inspection proved is
/// this checkout's own. On failure, the Git stderr.
pub fn remove_registered_worktree(
    ctx: &Context,
    common: &Path,
    dir: &Path,
    force: bool,
) -> Result<(), String> {
    worktree_remove_at(ctx, common, dir, force)
}

/// Roll back a just-created linked worktree (worktree-add cleanup):
/// Git runs from the main checkout the add resolved. On failure,
/// the Git stderr.
pub fn remove_created_worktree(
    ctx: &Context,
    main: &Path,
    dir: &Path,
    force: bool,
) -> Result<(), String> {
    worktree_remove_at(ctx, main, dir, force)
}

/// Unset every local config value for `key` (result deliberately ignored,
/// mirroring the tracking-restore cleanup path).
fn config_unset_all(ctx: &Context, dir: &Path, key: &str) {
    let _ = run(
        ctx,
        Some(dir),
        &["config", "--local", "--unset-all", key],
        false,
    );
}

/// Append one local config value for `key`.
fn config_add(ctx: &Context, dir: &Path, key: &str, value: &str) -> WsResult<()> {
    let out = run(
        ctx,
        Some(dir),
        &["config", "--local", "--add", key, value],
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    Ok(())
}

fn read_or_err(ctx: &Context, dir: &Path, args: &[&str]) -> WsResult<String> {
    let out = run(ctx, Some(dir), args, true);
    if !out.success() {
        return Err(WsError::git_failed(format!(
            "could not inspect Git state at ({}): {}",
            dir.display(),
            out.stderr_text()
        )));
    }
    Ok(out.stdout_text())
}

/// One tracked index entry from `git ls-files --stage -z`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedFile {
    /// Index mode (`100644`, `160000` for a submodule, …).
    pub mode: String,
    /// Repository-relative path joined onto the checkout directory.
    pub path: PathBuf,
}

impl TrackedFile {
    /// Whether this entry is a submodule (gitlink, index mode `160000`).
    /// The raw mode stays on the struct for diagnostics; removal policy
    /// asks this predicate instead of comparing mode strings itself.
    pub fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// Tracked files with index modes, parsed once here so cleanliness
/// policy never re-reads raw `ls-files` rows.
pub fn tracked_files(ctx: &Context, dir: &Path) -> WsResult<Vec<TrackedFile>> {
    let text = read_or_err(ctx, dir, &["ls-files", "--stage", "-z"])?;
    let mut out = Vec::new();
    for row in text.split('\0').filter(|r| !r.is_empty()) {
        let (meta, name) = row.split_once('\t').unwrap_or((row, ""));
        let mode = meta.split(' ').next().unwrap_or("").to_string();
        out.push(TrackedFile {
            mode,
            path: dir.join(name),
        });
    }
    Ok(out)
}

/// One entry of NUL-separated porcelain v1 status.
#[derive(Debug, Clone, PartialEq)]
pub struct PorcelainEntry {
    /// Two-column XY code (`??`, ` M`, `A `, …).
    pub code: String,
    /// Repository-relative path (renames are disabled, so there is
    /// never a second path field).
    pub path: String,
}

impl PorcelainEntry {
    pub fn is_untracked(&self) -> bool {
        self.code == "??"
    }

    /// The entry as a porcelain row (`XY path`), for diagnostics.
    pub fn row(&self) -> String {
        format!("{} {}", self.code, self.path)
    }
}

/// Porcelain v1 status entries, parsed once here so cleanliness
/// policy never re-reads raw status rows.
pub fn porcelain_status(ctx: &Context, dir: &Path) -> WsResult<Vec<PorcelainEntry>> {
    let text = read_or_err(
        ctx,
        dir,
        &[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    let mut out = Vec::new();
    for row in text.split('\0').filter(|r| !r.is_empty()) {
        let (code, path) = if row.len() >= 3 {
            (row[..2].to_string(), row[3..].to_string())
        } else {
            (row.to_string(), String::new())
        };
        out.push(PorcelainEntry { code, path });
    }
    Ok(out)
}

/// Parsed `git status --porcelain=v2 --branch --ahead-behind` for one row.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusInfo {
    pub branch: Option<String>,
    pub dirty: Option<bool>,
    pub changes: Option<i64>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub error: Option<String>,
}

pub fn status_info(ctx: &Context, dir: &Path, kind: Kind) -> StatusInfo {
    if !kind.is_checkout() {
        return StatusInfo {
            branch: None,
            dirty: Some(false),
            changes: Some(0),
            ahead: Some(0),
            behind: Some(0),
            error: None,
        };
    }
    let out = run(
        ctx,
        Some(dir),
        &["status", "--porcelain=v2", "--branch", "--ahead-behind"],
        true,
    );
    if !out.success() {
        return StatusInfo {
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
    let (branch, ahead, behind, changes) = parse_status_porcelain(&out.stdout_text());
    StatusInfo {
        dirty: Some(changes > 0),
        changes: Some(changes),
        ahead: Some(ahead),
        behind: Some(behind),
        branch,
        error: None,
    }
}

fn parse_status_porcelain(text: &str) -> (Option<String>, i64, i64, i64) {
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
    (branch, ahead, behind, changes)
}

/// Doctor's per-directory Git health issue, if any. Reuses the same
/// checkout facts as removal inspection (inside-work-tree, admin dir,
/// worktree backlink) instead of re-deriving them.
pub fn health_error(ctx: &Context, dir: &Path, kind: Kind) -> Option<String> {
    let out = run(
        ctx,
        Some(dir),
        &["rev-parse", "--is-inside-work-tree"],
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
    let admin = match git_path(ctx, dir, "--absolute-git-dir") {
        Ok(p) => p,
        Err(e) => return Some(e.message),
    };
    if !admin.join("commondir").exists() {
        return None;
    }
    if !admin.join("gitdir").is_file() {
        return Some("missing or invalid worktree backlink".to_string());
    }
    match verify_worktree_backlink(&admin, dir) {
        Ok(()) => None,
        Err(BacklinkProblem::Mismatch(text)) => {
            Some(format!("worktree backlink points elsewhere: {text}"))
        }
        // Read failures after the is_file gate reported nothing before.
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ws-git-test-{}-{n}-{label}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tracked_file_is_submodule_only_for_gitlink_mode() {
        let entry = |mode: &str| TrackedFile {
            mode: mode.to_string(),
            path: PathBuf::from("p"),
        };
        assert!(entry("160000").is_submodule());
        for mode in ["100644", "100755", "120000", "040000", ""] {
            assert!(!entry(mode).is_submodule(), "mode {mode}");
        }
    }

    #[test]
    fn detect_kind_classifies_dotgit() {
        let plain = temp_dir("plain");
        assert_eq!(detect_kind(&plain), Kind::Default);

        let repo = temp_dir("repo");
        std::fs::create_dir(repo.join(".git")).unwrap();
        assert_eq!(detect_kind(&repo), Kind::Repo);

        let wt = temp_dir("wt");
        std::fs::write(wt.join(".git"), "gitdir: /nowhere\n").unwrap();
        assert_eq!(detect_kind(&wt), Kind::Worktree);

        assert_eq!(detect_kind(&wt.join("absent")), Kind::Missing);
        for d in [&plain, &repo, &wt] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
    #[test]
    fn parse_worktree_list_reads_fields() {
        let text = "worktree /a/b\0HEAD abc\0branch refs/heads/main\0\0worktree /c\0HEAD def\0locked some reason\0prunable gone\0\0";
        let list = parse_worktree_list(text, Path::new("/a")).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, PathBuf::from("/a/b"));
        assert_eq!(list[0].head.as_deref(), Some("abc"));
        assert_eq!(list[0].branch_ref.as_deref(), Some("refs/heads/main"));
        assert!(!list[0].detached && !list[0].locked && !list[0].prunable);
        assert_eq!(list[1].head.as_deref(), Some("def"));
        assert_eq!(list[1].branch_ref, None);
        assert!(list[1].locked && list[1].prunable);

        // Typed comparison: identical facts match; a changed HEAD,
        // branch, or lock fact does not.
        assert!(same_registrations(&list, &list));
        let mut changed = list.clone();
        changed[0].head = Some("other".to_string());
        assert!(!same_registrations(&list, &changed));
        let mut relocked = list.clone();
        relocked[0].locked = true;
        assert!(!same_registrations(&list, &relocked));
        assert!(!same_registrations(&list, &list[..1]));
    }

    #[test]
    fn parse_index_and_status_rows() {
        let dir = Path::new("/wt");
        // tracked_files/porcelain_status parse through the runner;
        // drive them with queued output and assert typed facts.
        let ctx_for = |outputs: Vec<GitOutput>| {
            Context::from_env_pairs(dir.to_path_buf(), [("HOME".to_string(), "/wt".to_string())])
                .with_git_runner(FakeGitRunner::arc(outputs))
        };
        let ctx = ctx_for(vec![GitOutput::new(0, "100644 abc 0\tfile.rs\0", "")]);
        let tracked = tracked_files(&ctx, dir).unwrap();
        assert_eq!(
            tracked,
            vec![TrackedFile {
                mode: "100644".to_string(),
                path: dir.join("file.rs"),
            }]
        );

        let ctx = ctx_for(vec![GitOutput::new(0, "?? .ws.toml\0 M src/main.rs\0", "")]);
        let entries = porcelain_status(&ctx, dir).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_untracked());
        assert_eq!(entries[0].row(), "?? .ws.toml");
        assert!(!entries[1].is_untracked());
        assert_eq!(entries[1].code, " M");
        assert_eq!(entries[1].path, "src/main.rs");
    }

    #[test]
    fn remove_wrappers_run_from_their_directory_role() {
        let dir = temp_dir("rmroles");
        let common = dir.join("common");
        let main = dir.join("main");
        let target = dir.join("wt");
        let (fake, runner) = FakeGitRunner::recording_arc(vec![
            GitOutput::new(0, "", ""),
            GitOutput::new(0, "", ""),
        ]);
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        )
        .with_git_runner(runner);
        remove_registered_worktree(&ctx, &common, &target, false).unwrap();
        remove_created_worktree(&ctx, &main, &target, true).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].dir.as_deref(), Some(common.as_path()));
        assert_eq!(
            calls[0].args,
            vec![
                OsString::from("worktree"),
                OsString::from("remove"),
                OsString::from("--"),
                target.as_os_str().to_os_string(),
            ]
        );
        assert_eq!(calls[1].dir.as_deref(), Some(main.as_path()));
        assert_eq!(calls[1].args[2], OsString::from("--force"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_status_porcelain_reads_branch_and_counts() {
        let text = "# branch.head main\n# branch.ab +2 -1\n1 .M N... 1 2 3 file.rs\n? new.txt\n";
        assert_eq!(
            parse_status_porcelain(text),
            (Some("main".to_string()), 2, 1, 2)
        );
    }

    #[test]
    fn fake_runner_drives_typed_methods() {
        let dir = temp_dir("fake");
        let fake_ctx = |outputs: Vec<GitOutput>| {
            Context::from_env_pairs(
                dir.clone(),
                [("HOME".to_string(), dir.to_string_lossy().into_owned())],
            )
            .with_git_runner(FakeGitRunner::arc(outputs))
        };

        let ctx = fake_ctx(vec![GitOutput::new(0, "", "")]);
        assert!(has_ref(&ctx, &dir, "refs/heads/main").unwrap());

        let ctx = fake_ctx(vec![GitOutput::new(1, "", "")]);
        assert!(!has_ref(&ctx, &dir, "refs/heads/nope").unwrap());

        let ctx = fake_ctx(vec![GitOutput::new(128, "", "fatal: bad ref")]);
        assert!(has_ref(&ctx, &dir, "refs/heads/bad").is_err());

        let ctx = fake_ctx(vec![GitOutput::new(
            0,
            "# branch.head feat\n# branch.ab +1 -0\n1 .M N... 1 2 3 f.rs\n",
            "",
        )]);
        let info = status_info(&ctx, &dir, Kind::Repo);
        assert_eq!(info.branch.as_deref(), Some("feat"));
        assert_eq!(info.dirty, Some(true));
        assert_eq!(info.error, None);

        let ctx = fake_ctx(vec![GitOutput::new(128, "", "fatal: not a repo")]);
        let info = status_info(&ctx, &dir, Kind::Repo);
        assert!(info.error.unwrap().contains("git status failed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_runner_records_dir_argv_and_locks_flag() {
        let dir = temp_dir("record");
        let (fake, runner) = FakeGitRunner::recording_arc(vec![
            GitOutput::new(0, "", ""),
            GitOutput::new(0, "", ""),
        ]);
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        )
        .with_git_runner(runner);
        assert!(has_ref(&ctx, &dir, "refs/heads/main").unwrap());
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].dir.as_deref(), Some(dir.as_path()));
        assert_eq!(
            calls[0].args,
            vec![
                OsString::from("show-ref"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                OsString::from("--"),
                OsString::from("refs/heads/main"),
            ]
        );
        assert!(!calls[0].no_optional_locks);

        // Inspection-style reads run with optional locks disabled;
        // the recording must show that choice too.
        let info = status_info(&ctx, &dir, Kind::Repo);
        assert_eq!(info.error, None);
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[1].no_optional_locks);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[should_panic(expected = "unexpected git call")]
    fn fake_runner_panics_on_unexpected_call() {
        let fake = FakeGitRunner::succeeding();
        let _ = fake.run(None, &[OsString::from("status")], false);
    }

    #[test]
    #[should_panic(expected = "argv mismatch")]
    fn fake_runner_panics_on_argv_mismatch() {
        let fake =
            FakeGitRunner::with_expectations(vec![
                ExpectedGitCall::new(GitOutput::new(0, "", "")).args(&["status"])
            ]);
        let _ = fake.run(None, &[OsString::from("fetch")], false);
    }

    #[test]
    fn fake_runner_expectations_match_and_finish() {
        let dir = temp_dir("expect");
        let (fake, runner) = FakeGitRunner::recording_arc_expectations(vec![ExpectedGitCall::new(
            GitOutput::new(0, "", ""),
        )
        .dir(&dir)
        .args(&["show-ref", "--verify", "--quiet", "--", "refs/heads/main"])
        .locks(false)]);
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        )
        .with_git_runner(runner);
        assert!(has_ref(&ctx, &dir, "refs/heads/main").unwrap());
        fake.assert_finished();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[should_panic(expected = "unconsumed expectation")]
    fn fake_runner_assert_finished_flags_leftovers() {
        let fake = FakeGitRunner::new(vec![GitOutput::new(0, "", "")]);
        fake.assert_finished();
    }

    #[test]
    fn tracking_snapshot_restore_discipline() {
        let dir = temp_dir("tracking");
        // One snapshot = three `config --get-all` calls in
        // remote/merge/rebase order. Empty value lists answer with
        // failure (key absent), as real git does.
        fn snap(specs: [&[&str]; 3]) -> Vec<GitOutput> {
            specs
                .iter()
                .map(|values| {
                    if values.is_empty() {
                        GitOutput::new(1, "", "")
                    } else {
                        GitOutput::new(0, &format!("{}\n", values.join("\n")), "")
                    }
                })
                .collect()
        }
        fn args_of(call: &RecordedGitCall) -> Vec<String> {
            call.args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        }
        fn ctx_with(dir: &Path, outputs: Vec<GitOutput>) -> (Arc<FakeGitRunner>, Context) {
            let (fake, runner) = FakeGitRunner::recording_arc(outputs);
            let ctx = Context::from_env_pairs(
                dir.to_path_buf(),
                [("HOME".to_string(), dir.to_string_lossy().into_owned())],
            )
            .with_git_runner(runner);
            (fake, ctx)
        }
        let writes = |calls: &[RecordedGitCall]| {
            calls
                .iter()
                .filter(|c| {
                    let a = args_of(c);
                    a.iter().any(|x| x == "--unset-all" || x == "--add")
                })
                .count()
        };

        // (a) record_after never called: restore runs zero commands.
        let (fake, ctx) = ctx_with(&dir, snap([&[], &[], &[]]));
        let tracking = TrackingSnapshot::capture(&ctx, &dir, "feat");
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        assert_eq!(fake.calls().len(), 3);

        // (b) before == after for every key: no unset/add calls.
        let same = [&["origin"][..], &["refs/heads/main"][..], &[][..]];
        let mut outputs = snap(same);
        outputs.extend(snap(same));
        outputs.extend(snap(same));
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat");
        tracking.record_after(&ctx, &dir);
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        assert_eq!(fake.calls().len(), 9);
        assert_eq!(writes(&fake.calls()), 0);

        // (c) before empty, after gains a remote, current == after:
        // unset-all only, no adds.
        let mut outputs = snap([&[], &[], &[]]);
        outputs.extend(snap([&["origin"], &[], &[]]));
        outputs.extend(snap([&["origin"], &[], &[]]));
        outputs.push(GitOutput::new(0, "", "")); // the single unset-all
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat");
        tracking.record_after(&ctx, &dir);
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 10);
        assert_eq!(
            args_of(&calls[9]),
            vec!["config", "--local", "--unset-all", "branch.feat.remote"]
        );
        assert_eq!(writes(&calls), 1);

        // (d) multi-value before, one key changed, current == after:
        // unset then re-add in original order; unchanged key untouched.
        let before = [
            &["origin", "upstream"][..],
            &["refs/heads/main"][..],
            &[][..],
        ];
        let after = [&["fork"][..], &["refs/heads/main"][..], &[][..]];
        let mut outputs = snap(before);
        outputs.extend(snap(after));
        outputs.extend(snap(after));
        outputs.extend([
            GitOutput::new(0, "", ""), // unset-all
            GitOutput::new(0, "", ""), // re-add origin
            GitOutput::new(0, "", ""), // re-add upstream
        ]);
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat");
        tracking.record_after(&ctx, &dir);
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 12);
        assert_eq!(
            args_of(&calls[9]),
            vec!["config", "--local", "--unset-all", "branch.feat.remote"]
        );
        assert_eq!(
            args_of(&calls[10]),
            vec!["config", "--local", "--add", "branch.feat.remote", "origin"]
        );
        assert_eq!(
            args_of(&calls[11]),
            vec![
                "config",
                "--local",
                "--add",
                "branch.feat.remote",
                "upstream"
            ]
        );

        // (e) current drifted from after: io error naming the key,
        // and that key is not unset.
        let mut outputs = snap([&["origin"], &[], &[]]);
        outputs.extend(snap([&["fork"], &[], &[]]));
        outputs.extend(snap([&["evil"], &[], &[]]));
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat");
        tracking.record_after(&ctx, &dir);
        let err = tracking.restore_if_unchanged(&ctx, &dir).unwrap_err();
        assert_eq!(err.code.as_str(), "io");
        assert!(
            err.message
                .contains("tracking configuration changed; kept (branch.feat.remote)"),
            "{}",
            err.message
        );
        assert_eq!(fake.calls().len(), 9);
        assert_eq!(writes(&fake.calls()), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
