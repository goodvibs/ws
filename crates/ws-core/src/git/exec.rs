//! Git execution: the runner seam, output type, and the scriptable
//! fake used by tests. Production runs the installed `git` binary
//! with argv (never a shell).

use crate::context::Context;
use crate::error::{WsError, WsResult};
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
    /// `code` is `None` when no process produced an exit status
    /// (spawn failure, or death by signal); this flag marks the
    /// spawn-failure case specifically.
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
                code: None,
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
/// available for assertions after the fact. Calls past the end
/// of the queue panic rather than implicitly succeeding, so an
/// unexpected Git mutation cannot silently pass a test.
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
    pub fn expect_no_calls() -> Self {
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

pub(crate) fn run(
    ctx: &Context,
    dir: Option<&Path>,
    args: &[&str],
    no_optional_locks: bool,
) -> GitOutput {
    let owned: Vec<OsString> = args.iter().map(OsString::from).collect();
    ctx.git_runner.run(dir, &owned, no_optional_locks)
}

pub(crate) fn read_or_err(ctx: &Context, dir: &Path, args: &[&str]) -> WsResult<String> {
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
