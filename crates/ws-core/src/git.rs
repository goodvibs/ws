//! Running the installed Git with argv (never a shell) and parsing its
//! machine-readable output.

use crate::error::{WsError, WsResult};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct GitOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl GitOutput {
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

pub fn run_git_raw(dir: Option<&Path>, args: &[OsString], no_optional_locks: bool) -> GitOutput {
    let mut cmd = Command::new("git");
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
        },
        Err(e) => GitOutput {
            code: Some(127),
            stdout: Vec::new(),
            stderr: format!("could not run git: {e}").into_bytes(),
        },
    }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// Run git, requiring success; returns stdout with one trailing newline stripped.
pub fn git_line(dir: &Path, args: &[&str]) -> WsResult<String> {
    let out = run_git_raw(Some(dir), &os(args), false);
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

pub fn git_ok(dir: &Path, args: &[&str]) -> bool {
    run_git_raw(Some(dir), &os(args), false).success()
}

pub fn has_ref(dir: &Path, reference: &str) -> WsResult<bool> {
    let out = run_git_raw(
        Some(dir),
        &os(&["show-ref", "--verify", "--quiet", "--", reference]),
        false,
    );
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(WsError::git_failed(out.stderr_text())),
    }
}

pub fn rev_parse_commit(dir: &Path, rev: &str) -> WsResult<String> {
    git_line(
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
pub fn git_path(dir: &Path, expr: &str) -> WsResult<PathBuf> {
    let s = git_line(dir, &["rev-parse", "--path-format=absolute", expr])?;
    let p = PathBuf::from(s);
    Ok(std::fs::canonicalize(&p).unwrap_or(p))
}

pub fn is_inside_work_tree(dir: &Path) -> bool {
    match git_line(dir, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(v) => v == "true",
        Err(_) => false,
    }
}

/// The main checkout directory for any checkout inside the repository.
pub fn resolve_main_repo(repo_dir: &Path) -> WsResult<PathBuf> {
    if !is_inside_work_tree(repo_dir) {
        return Err(WsError::git_refused(format!(
            "not a git repository worktree: {}",
            repo_dir.display()
        )));
    }
    let common = git_path(repo_dir, "--git-common-dir")?;
    if common.file_name().map(|n| n == ".git").unwrap_or(false) {
        let main = common
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        Ok(std::fs::canonicalize(&main).unwrap_or(main))
    } else {
        let top = git_line(repo_dir, &["rev-parse", "--show-toplevel"])?;
        let p = PathBuf::from(top);
        Ok(std::fs::canonicalize(&p).unwrap_or(p))
    }
}

/// `origin` if present, else the only remote, else none.
pub fn remote_name(dir: &Path) -> WsResult<Option<String>> {
    let text = git_line(dir, &["remote"])?;
    let remotes: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    if remotes.contains(&"origin") {
        Ok(Some("origin".to_string()))
    } else if remotes.len() == 1 {
        Ok(Some(remotes[0].to_string()))
    } else {
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeRegistration {
    pub path: PathBuf,
    pub fields: Vec<String>,
    pub locked: bool,
    pub prunable: bool,
}

pub fn worktree_list(dir: &Path) -> WsResult<Vec<WorktreeRegistration>> {
    let out = run_git_raw(
        Some(dir),
        &os(&["worktree", "list", "--porcelain", "-z"]),
        false,
    );
    if !out.success() {
        return Err(WsError::git_failed(out.stderr_text()));
    }
    let text = out.stdout_text();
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
        result.push(WorktreeRegistration {
            locked: fields
                .iter()
                .any(|f| f == "locked" || f.starts_with("locked ")),
            prunable: fields
                .iter()
                .any(|f| f == "prunable" || f.starts_with("prunable ")),
            path,
            fields,
        });
    }
    Ok(result)
}

/// Snapshot `branch.<branch>.{remote,merge,rebase}` local config values.
pub fn tracking_snapshot(dir: &Path, branch: &str) -> Vec<(String, Vec<String>)> {
    ["remote", "merge", "rebase"]
        .iter()
        .map(|suffix| {
            let key = format!("branch.{branch}.{suffix}");
            let out = run_git_raw(
                Some(dir),
                &os(&["config", "--local", "--get-all", &key]),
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

pub fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn git_binary_path(env_path: Option<&std::ffi::OsStr>) -> Option<String> {
    let path_var = env_path?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join("git");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}
