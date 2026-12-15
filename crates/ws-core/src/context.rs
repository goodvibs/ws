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
        Context {
            cwd: paths::absolutize_lexical(&cwd, &PathBuf::from("/")),
            home,
            config_path,
            state_dir,
            env,
            git_runner: Arc::new(crate::git::SubprocessGitRunner),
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
