use crate::git::GitRunner;
use crate::paths;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Environment keys adapters collect per call. Selection logic lives in
/// this module; adapters only gather values (Nu from its engine, CLI from
/// its process, tests from a map).
pub const ENV_KEYS: &[&str] = &[
    "HOME",
    "WS_CONFIG",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_DATA_HOME",
    "PATH",
    "REX_CONFIG",
    "WS_REX_LUA",
    "WS_REX_HELPER",
];

/// The logical caller context for one operation. Adapters build it per call
/// (CLI from its process, Nu from the call's engine environment). The
/// selection logic here never reads process globals; [`Context::from_process_env`]
/// is the one documented process-reading edge.
#[derive(Clone)]
pub struct Context {
    /// Caller working directory (absolute, logical spelling preserved).
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub config_path: PathBuf,
    /// State root for lock files (`$XDG_STATE_HOME/ws` or `~/.local/state/ws`).
    pub state_dir: PathBuf,
    pub env: HashMap<String, String>,
    /// Git execution seam: the real subprocess runner by default;
    /// tests substitute a fake (see `with_git_runner`).
    pub git_runner: Arc<dyn GitRunner>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("cwd", &self.cwd)
            .field("home", &self.home)
            .field("config_path", &self.config_path)
            .field("state_dir", &self.state_dir)
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}

impl Context {
    /// The single constructor: adapters supply cwd plus collected env pairs
    /// (typically exactly [`ENV_KEYS`]); all selection happens here.
    pub fn from_env_pairs(cwd: PathBuf, env: impl IntoIterator<Item = (String, String)>) -> Self {
        let env: HashMap<String, String> = env.into_iter().collect();
        let home = env
            .get("HOME")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let config_path = select_config_path(&env, &home, &cwd);
        let state_dir = select_state_dir(&env, &home, &cwd);
        let cwd_abs = paths::absolutize_lexical(&cwd, &PathBuf::from("/"));
        let git_program = resolve_git_program(&env, &cwd_abs);
        Context {
            cwd: cwd_abs,
            home,
            config_path,
            state_dir,
            env,
            git_runner: Arc::new(crate::git::SubprocessGitRunner::with_program(git_program)),
        }
    }

    /// Substitute the Git runner (tests inject failure deterministically).
    pub fn with_git_runner(mut self, runner: Arc<dyn GitRunner>) -> Self {
        self.git_runner = runner;
        self
    }

    pub fn from_process_env() -> Self {
        let env: HashMap<String, String> = std::env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        Self::from_env_pairs(cwd, env)
    }

    pub fn with_cwd(&self, cwd: PathBuf) -> Self {
        let mut next = self.clone();
        next.cwd = paths::absolutize_lexical(&cwd, &PathBuf::from("/"));
        next
    }
}

/// Resolve the git program from the caller's `PATH` once, at context
/// build: per-call `-C dir` chdirs in the runner would re-root a
/// relative result, so absolutize against `cwd` now. Fallback is the
/// bare name (the process PATH decides at spawn).
fn resolve_git_program(env: &HashMap<String, String>, cwd: &Path) -> std::ffi::OsString {
    match crate::git::git_binary_path(env.get("PATH").map(std::ffi::OsStr::new), cwd) {
        // git_binary_path absolutizes against cwd already; the guard
        // here is belt-and-braces for a relative cwd input.
        Some(p) => {
            let pb = PathBuf::from(&p);
            if pb.is_absolute() {
                pb.into_os_string()
            } else {
                cwd.join(pb).into_os_string()
            }
        }
        None => std::ffi::OsString::from("git"),
    }
}

/// Config selection: nonblank `WS_CONFIG`, else `$XDG_CONFIG_HOME/ws/config.toml`
/// when XDG is set and nonblank, else `$HOME/.config/ws/config.toml`.
/// The selected path is used as-is; there is no fall-through and no seeding.
fn select_config_path(env: &HashMap<String, String>, home: &Path, cwd: &Path) -> PathBuf {
    let nonblank = |k: &str| env.get(k).filter(|v| !v.trim().is_empty());
    if let Some(sel) = nonblank("WS_CONFIG") {
        return paths::absolutize_lexical(&paths::expand_tilde(sel, home), cwd);
    }
    if let Some(xdg) = nonblank("XDG_CONFIG_HOME") {
        let base = paths::absolutize_lexical(&paths::expand_tilde(xdg, home), cwd);
        return base.join("ws").join("config.toml");
    }
    home.join(".config").join("ws").join("config.toml")
}

fn select_state_dir(env: &HashMap<String, String>, home: &Path, cwd: &Path) -> PathBuf {
    if let Some(xdg) = env.get("XDG_STATE_HOME").filter(|v| v.starts_with('/')) {
        return PathBuf::from(xdg).join("ws");
    }
    let _ = cwd;
    home.join(".local").join("state").join("ws")
}

/// State home without the `ws` suffix: absolute `$XDG_STATE_HOME`, else
/// `~/.local/state`. For adapters with their own state subdirectory (the
/// Rex session registry).
pub fn state_home_for(env: &HashMap<String, String>, home: &Path) -> PathBuf {
    if let Some(xdg) = env.get("XDG_STATE_HOME").filter(|v| v.starts_with('/')) {
        return PathBuf::from(xdg);
    }
    home.join(".local").join("state")
}

/// Data home: nonblank `$XDG_DATA_HOME` (tilde-expanded, absolutized),
/// else `~/.local/share`.
pub fn select_data_dir(env: &HashMap<String, String>, home: &Path, cwd: &Path) -> PathBuf {
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|v| !v.trim().is_empty()) {
        return paths::absolutize_lexical(&paths::expand_tilde(xdg, home), cwd);
    }
    home.join(".local").join("share")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn config_selection_precedence_and_fallthrough() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        // WS_CONFIG wins over XDG and HOME.
        let e = env(&[
            ("WS_CONFIG", "/abs/c.toml"),
            ("XDG_CONFIG_HOME", "/xdg"),
            ("HOME", "/home/u"),
        ]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/abs/c.toml")
        );
        // Relative WS_CONFIG is absolutized against cwd; tilde expands.
        let e = env(&[("WS_CONFIG", "rel/c.toml")]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/work/rel/c.toml")
        );
        let e = env(&[("WS_CONFIG", "~/c.toml")]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/home/u/c.toml")
        );
        // Blank WS_CONFIG falls through to XDG; blank XDG falls to HOME.
        let e = env(&[("WS_CONFIG", "  "), ("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/xdg/ws/config.toml")
        );
        let e = env(&[("XDG_CONFIG_HOME", " ")]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/home/u/.config/ws/config.toml")
        );
        let e = env(&[]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/home/u/.config/ws/config.toml")
        );
        // Relative XDG is absolutized against cwd.
        let e = env(&[("XDG_CONFIG_HOME", "xdg-rel")]);
        assert_eq!(
            select_config_path(&e, home, cwd),
            PathBuf::from("/work/xdg-rel/ws/config.toml")
        );
    }

    #[test]
    fn state_and_data_selection() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        let e = env(&[("XDG_STATE_HOME", "/state")]);
        assert_eq!(select_state_dir(&e, home, cwd), PathBuf::from("/state/ws"));
        assert_eq!(state_home_for(&e, home), PathBuf::from("/state"));
        // Relative XDG_STATE_HOME is ignored (absolute-only rule).
        let e = env(&[("XDG_STATE_HOME", "rel/state")]);
        assert_eq!(
            select_state_dir(&e, home, cwd),
            PathBuf::from("/home/u/.local/state/ws")
        );
        assert_eq!(
            state_home_for(&e, home),
            PathBuf::from("/home/u/.local/state")
        );
        let e = env(&[]);
        assert_eq!(
            select_state_dir(&e, home, cwd),
            PathBuf::from("/home/u/.local/state/ws")
        );

        let e = env(&[("XDG_DATA_HOME", "/data")]);
        assert_eq!(select_data_dir(&e, home, cwd), PathBuf::from("/data"));
        let e = env(&[("XDG_DATA_HOME", "rel")]);
        assert_eq!(select_data_dir(&e, home, cwd), PathBuf::from("/work/rel"));
        let e = env(&[("XDG_DATA_HOME", "~/data")]);
        assert_eq!(
            select_data_dir(&e, home, cwd),
            PathBuf::from("/home/u/data")
        );
        let e = env(&[("XDG_DATA_HOME", "  ")]);
        assert_eq!(
            select_data_dir(&e, home, cwd),
            PathBuf::from("/home/u/.local/share")
        );
    }

    #[test]
    fn from_env_pairs_applies_selection() {
        let ctx = Context::from_env_pairs(
            PathBuf::from("/work"),
            env(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/xdg")]),
        );
        assert_eq!(ctx.home, PathBuf::from("/home/u"));
        assert_eq!(ctx.config_path, PathBuf::from("/xdg/ws/config.toml"));
        assert_eq!(ctx.state_dir, PathBuf::from("/home/u/.local/state/ws"));
        // Blank HOME collapses to "/".
        let ctx = Context::from_env_pairs(PathBuf::from("/work"), env(&[("HOME", " ")]));
        assert_eq!(ctx.home, PathBuf::from("/"));
    }

    #[test]
    fn git_program_resolution_absolutizes_relative_path_entries() {
        let root = std::env::temp_dir().join(format!("ws-git-resolve-test-{}", std::process::id()));
        let rel_bin = root.join("relbin");
        std::fs::create_dir_all(&rel_bin).unwrap();
        std::fs::write(rel_bin.join("git"), "").unwrap();
        // Relative PATH entry: absolutized against cwd, not left to
        // re-root at the runner's per-call `-C dir`.
        let e = env(&[("PATH", "relbin")]);
        assert_eq!(
            resolve_git_program(&e, &root),
            rel_bin.join("git").into_os_string()
        );
        // No hit: bare-name fallback.
        let e = env(&[("PATH", "relbin-missing")]);
        assert_eq!(resolve_git_program(&e, &root), "git");
        let _ = std::fs::remove_dir_all(&root);
    }
}
