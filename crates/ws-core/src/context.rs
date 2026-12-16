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

/// Typed snapshot of the environment variables core selection reads.
/// Adapters capture exactly [`ENV_KEYS`] per call (Nu engine env wins
/// over process env) and normalize once, here; nothing downstream
/// re-reads process globals or re-interprets raw pairs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedEnv {
    pub home: Option<String>,
    pub ws_config: Option<String>,
    pub xdg_config_home: Option<String>,
    pub xdg_state_home: Option<String>,
    pub xdg_data_home: Option<String>,
    pub path: Option<String>,
    pub rex_config: Option<String>,
    pub ws_rex_lua: Option<String>,
    pub ws_rex_helper: Option<String>,
}

impl CapturedEnv {
    pub fn from_pairs<I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut captured = CapturedEnv::default();
        for (key, value) in pairs {
            match key.as_str() {
                "HOME" => captured.home = Some(value),
                "WS_CONFIG" => captured.ws_config = Some(value),
                "XDG_CONFIG_HOME" => captured.xdg_config_home = Some(value),
                "XDG_STATE_HOME" => captured.xdg_state_home = Some(value),
                "XDG_DATA_HOME" => captured.xdg_data_home = Some(value),
                "PATH" => captured.path = Some(value),
                "REX_CONFIG" => captured.rex_config = Some(value),
                "WS_REX_LUA" => captured.ws_rex_lua = Some(value),
                "WS_REX_HELPER" => captured.ws_rex_helper = Some(value),
                _ => {}
            }
        }
        captured
    }

    pub fn from_map(env: &HashMap<String, String>) -> Self {
        Self::from_pairs(env.iter().map(|(k, v)| (k.clone(), v.clone())))
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        match key {
            "HOME" => self.home.as_deref(),
            "WS_CONFIG" => self.ws_config.as_deref(),
            "XDG_CONFIG_HOME" => self.xdg_config_home.as_deref(),
            "XDG_STATE_HOME" => self.xdg_state_home.as_deref(),
            "XDG_DATA_HOME" => self.xdg_data_home.as_deref(),
            "PATH" => self.path.as_deref(),
            "REX_CONFIG" => self.rex_config.as_deref(),
            "WS_REX_LUA" => self.ws_rex_lua.as_deref(),
            "WS_REX_HELPER" => self.ws_rex_helper.as_deref(),
            _ => None,
        }
    }

    fn nonblank(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.trim().is_empty())
    }
}

/// Immutable result of applying selection precedence to a
/// [`CapturedEnv`]: the resolved home, config path, and state/data
/// roots. Pure data — resolving it never constructs a Git runner or
/// any other runtime service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub home: PathBuf,
    pub config_path: PathBuf,
    /// State root for lock files (`$XDG_STATE_HOME/ws` or `~/.local/state/ws`).
    pub state_dir: PathBuf,
    /// State home without the `ws` suffix, for adapters with their own
    /// state subdirectory (the Rex session registry).
    pub state_home: PathBuf,
    /// Data home (`$XDG_DATA_HOME` or `~/.local/share`).
    pub data_dir: PathBuf,
}

impl Settings {
    pub fn resolve(captured: &CapturedEnv, cwd: &Path) -> Self {
        let home = captured
            .home
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let config_path = select_config_path(captured, &home, cwd);
        let state_home = state_home_for(captured, &home);
        let state_dir = select_state_dir(captured, &home, cwd);
        let data_dir = select_data_dir(captured, &home, cwd);
        Settings {
            home,
            config_path,
            state_dir,
            state_home,
            data_dir,
        }
    }
}

/// The logical caller context for one operation. Adapters build it per
/// call (CLI from its process, Nu from the call's engine environment)
/// at a composition root: captured env is normalized to
/// [`CapturedEnv`], settings are resolved purely, and the Git runner
/// is assembled explicitly. Selection logic here never reads process
/// globals; [`Context::from_process_env`] is the one documented
/// process-reading edge.
#[derive(Clone)]
pub struct Context {
    /// Caller working directory (absolute, logical spelling preserved).
    pub cwd: PathBuf,
    settings: Settings,
    captured: CapturedEnv,
    /// Git execution seam: the real subprocess runner by default;
    /// tests substitute a fake (see `with_git_runner`).
    pub git_runner: Arc<dyn GitRunner>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("cwd", &self.cwd)
            .field("settings", &self.settings)
            .field("captured", &self.captured)
            .finish_non_exhaustive()
    }
}

impl Context {
    /// Composition-root constructor: normalize cwd, resolve settings
    /// purely from the captured env, and assemble the Git runner once
    /// from the captured `PATH`.
    pub fn from_captured(cwd: PathBuf, captured: CapturedEnv) -> Self {
        let cwd_abs = paths::absolutize_lexical(&cwd, &PathBuf::from("/"));
        let settings = Settings::resolve(&captured, &cwd_abs);
        let git_program = resolve_git_program(&captured, &cwd_abs);
        Context {
            cwd: cwd_abs,
            settings,
            captured,
            git_runner: Arc::new(crate::git::SubprocessGitRunner::with_program(git_program)),
        }
    }

    /// Boundary constructor for adapters/tests supplying raw env pairs
    /// (typically exactly [`ENV_KEYS`]); pairs normalize into
    /// [`CapturedEnv`] immediately. Prefer [`Context::from_captured`]
    /// at real composition roots.
    pub fn from_env_pairs(cwd: PathBuf, env: impl IntoIterator<Item = (String, String)>) -> Self {
        Self::from_captured(cwd, CapturedEnv::from_pairs(env))
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn captured(&self) -> &CapturedEnv {
        &self.captured
    }

    pub fn home(&self) -> &Path {
        &self.settings.home
    }

    pub fn config_path(&self) -> &Path {
        &self.settings.config_path
    }

    pub fn state_dir(&self) -> &Path {
        &self.settings.state_dir
    }

    pub fn state_home(&self) -> &Path {
        &self.settings.state_home
    }

    pub fn data_dir(&self) -> &Path {
        &self.settings.data_dir
    }

    pub fn env_value(&self, key: &str) -> Option<&str> {
        self.captured.get(key)
    }

    /// Substitute the Git runner (tests inject failure deterministically).
    pub fn with_git_runner(mut self, runner: Arc<dyn GitRunner>) -> Self {
        self.git_runner = runner;
        self
    }

    /// Override the resolved config path (tests/composition roots).
    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.settings.config_path = path;
        self
    }

    /// Override the resolved state dir (tests/composition roots).
    pub fn with_state_dir(mut self, path: PathBuf) -> Self {
        self.settings.state_dir = path;
        self
    }

    pub fn from_process_env() -> Self {
        let captured = CapturedEnv::from_pairs(std::env::vars_os().map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        }));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        Self::from_captured(cwd, captured)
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
fn resolve_git_program(captured: &CapturedEnv, cwd: &Path) -> std::ffi::OsString {
    match crate::git::git_binary_path(captured.path.as_deref().map(std::ffi::OsStr::new), cwd) {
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
fn select_config_path(captured: &CapturedEnv, home: &Path, cwd: &Path) -> PathBuf {
    if let Some(sel) = captured.nonblank("WS_CONFIG") {
        return paths::absolutize_lexical(&paths::expand_tilde(sel, home), cwd);
    }
    if let Some(xdg) = captured.nonblank("XDG_CONFIG_HOME") {
        let base = paths::absolutize_lexical(&paths::expand_tilde(xdg, home), cwd);
        return base.join("ws").join("config.toml");
    }
    home.join(".config").join("ws").join("config.toml")
}

fn select_state_dir(captured: &CapturedEnv, home: &Path, cwd: &Path) -> PathBuf {
    let _ = cwd;
    state_home_for(captured, home).join("ws")
}

/// State home without the `ws` suffix: absolute `$XDG_STATE_HOME`, else
/// `~/.local/state`. For adapters with their own state subdirectory (the
/// Rex session registry).
pub fn state_home_for(captured: &CapturedEnv, home: &Path) -> PathBuf {
    if let Some(xdg) = captured
        .xdg_state_home
        .as_deref()
        .filter(|v| v.starts_with('/'))
    {
        return PathBuf::from(xdg);
    }
    home.join(".local").join("state")
}

/// Data home: nonblank `$XDG_DATA_HOME` (tilde-expanded, absolutized),
/// else `~/.local/share`.
pub fn select_data_dir(captured: &CapturedEnv, home: &Path, cwd: &Path) -> PathBuf {
    if let Some(xdg) = captured.nonblank("XDG_DATA_HOME") {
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
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/abs/c.toml")
        );
        // Relative WS_CONFIG is absolutized against cwd; tilde expands.
        let e = env(&[("WS_CONFIG", "rel/c.toml")]);
        assert_eq!(
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/work/rel/c.toml")
        );
        let e = env(&[("WS_CONFIG", "~/c.toml")]);
        assert_eq!(
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/c.toml")
        );
        // Blank WS_CONFIG falls through to XDG; blank XDG falls to HOME.
        let e = env(&[("WS_CONFIG", "  "), ("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/xdg/ws/config.toml")
        );
        let e = env(&[("XDG_CONFIG_HOME", " ")]);
        assert_eq!(
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/.config/ws/config.toml")
        );
        let e = env(&[]);
        assert_eq!(
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/.config/ws/config.toml")
        );
        // Relative XDG is absolutized against cwd.
        let e = env(&[("XDG_CONFIG_HOME", "xdg-rel")]);
        assert_eq!(
            select_config_path(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/work/xdg-rel/ws/config.toml")
        );
    }

    #[test]
    fn state_and_data_selection() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        let e = env(&[("XDG_STATE_HOME", "/state")]);
        assert_eq!(
            select_state_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/state/ws")
        );
        assert_eq!(
            state_home_for(&CapturedEnv::from_map(&e), home),
            PathBuf::from("/state")
        );
        // Relative XDG_STATE_HOME is ignored (absolute-only rule).
        let e = env(&[("XDG_STATE_HOME", "rel/state")]);
        assert_eq!(
            select_state_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/.local/state/ws")
        );
        assert_eq!(
            state_home_for(&CapturedEnv::from_map(&e), home),
            PathBuf::from("/home/u/.local/state")
        );
        let e = env(&[]);
        assert_eq!(
            select_state_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/.local/state/ws")
        );

        let e = env(&[("XDG_DATA_HOME", "/data")]);
        assert_eq!(
            select_data_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/data")
        );
        let e = env(&[("XDG_DATA_HOME", "rel")]);
        assert_eq!(
            select_data_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/work/rel")
        );
        let e = env(&[("XDG_DATA_HOME", "~/data")]);
        assert_eq!(
            select_data_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/data")
        );
        let e = env(&[("XDG_DATA_HOME", "  ")]);
        assert_eq!(
            select_data_dir(&CapturedEnv::from_map(&e), home, cwd),
            PathBuf::from("/home/u/.local/share")
        );
    }

    #[test]
    fn from_env_pairs_applies_selection() {
        let ctx = Context::from_env_pairs(
            PathBuf::from("/work"),
            env(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/xdg")]),
        );
        assert_eq!(ctx.home(), Path::new("/home/u"));
        assert_eq!(ctx.config_path(), Path::new("/xdg/ws/config.toml"));
        assert_eq!(ctx.state_dir(), Path::new("/home/u/.local/state/ws"));
        assert_eq!(ctx.state_home(), Path::new("/home/u/.local/state"));
        assert_eq!(ctx.data_dir(), Path::new("/home/u/.local/share"));
        // Blank HOME collapses to "/".
        let ctx = Context::from_env_pairs(PathBuf::from("/work"), env(&[("HOME", " ")]));
        assert_eq!(ctx.home(), Path::new("/"));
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
            resolve_git_program(&CapturedEnv::from_map(&e), &root),
            rel_bin.join("git").into_os_string()
        );
        // No hit: bare-name fallback.
        let e = env(&[("PATH", "relbin-missing")]);
        assert_eq!(
            resolve_git_program(&CapturedEnv::from_map(&e), &root),
            "git"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
