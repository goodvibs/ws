//! Rex integration installation: entry-file selection, template and
//! helper location, binding render/parse-back, and the
//! setup/status/unlink lifecycle.
//!
//! The CLI binary owns argv, rendering, and machine locations: it
//! threads an [`InstallPaths`] value (its own exe directory and
//! absolute exe path) into [`execute`]. This module never calls
//! `current_exe`, so the whole lifecycle is unit-testable without a
//! Rex server or a real installation layout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use ws_core::command_spec::suggest_from;
use ws_core::context::{select_data_dir, Context};
use ws_core::error::{WsError, WsResult};
use ws_core::paths;

/// Machine locations supplied by the calling binary.
#[derive(Debug, Clone)]
pub struct InstallPaths {
    /// Directory containing the ws binary (template/helper search base).
    pub exe_dir: Option<PathBuf>,
    /// Absolute path of the ws binary, bound into the rendered module.
    pub ws_bin: Option<PathBuf>,
}

/// The `ws rex` lifecycle action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RexAction {
    Setup,
    Status,
    Unlink,
}

impl RexAction {
    /// Parse the subcommand token (the first token after `rex`).
    pub fn from_token(token: Option<&str>) -> WsResult<Self> {
        let Some(sub) = token else {
            return Err(WsError::usage(
                "usage: ws rex setup|status|unlink [--config PATH] [--force] [--json]",
            ));
        };
        match sub {
            "setup" => Ok(Self::Setup),
            "status" => Ok(Self::Status),
            "unlink" => Ok(Self::Unlink),
            _ => {
                let suggestion = suggest_from(sub, &["setup", "status", "unlink"])
                    .map(|s| format!(" (did you mean '{s}'?)"))
                    .unwrap_or_default();
                Err(WsError::usage(format!(
                    "unknown rex command: {sub} (expected setup, status, or unlink){suggestion}"
                )))
            }
        }
    }
}

/// Structured result of a [`execute`] call; front doors render it.
#[derive(Debug, Clone, PartialEq)]
pub enum RexOutcome {
    Setup {
        already_linked: bool,
        link: PathBuf,
        module: PathBuf,
        entry_file: PathBuf,
    },
    Status {
        link: PathBuf,
        module: PathBuf,
        entry_file: PathBuf,
        ws_bin: Option<String>,
        store_bin: Option<String>,
        ws_ok: bool,
        store_ok: bool,
    },
    Unlink {
        removed: bool,
        link: PathBuf,
        entry_file: PathBuf,
    },
}

/// The Rex entry file: explicit `--config` override, else `$REX_CONFIG`,
/// else `$XDG_CONFIG_HOME/rex/init.lua`, else `~/.config/rex/init.lua`.
pub fn entry_file(ctx: &Context, config_override: Option<&str>) -> PathBuf {
    if let Some(c) = config_override {
        return paths::absolutize_lexical(&paths::expand_tilde(c, &ctx.home), &ctx.cwd);
    }
    if let Some(rc) = ctx.env.get("REX_CONFIG").filter(|v| !v.trim().is_empty()) {
        return paths::absolutize_lexical(&paths::expand_tilde(rc, &ctx.home), &ctx.cwd);
    }
    if let Some(xdg) = ctx
        .env
        .get("XDG_CONFIG_HOME")
        .filter(|v| !v.trim().is_empty())
    {
        let base = paths::absolutize_lexical(&paths::expand_tilde(xdg, &ctx.home), &ctx.cwd);
        return base.join("rex").join("init.lua");
    }
    ctx.home.join(".config").join("rex").join("init.lua")
}

fn data_home(ctx: &Context) -> PathBuf {
    select_data_dir(&ctx.env, &ctx.home, &ctx.cwd)
}

fn module_path(ctx: &Context) -> PathBuf {
    data_home(ctx).join("ws").join("rex").join("ws.lua")
}

fn find_template(ctx: &Context, exe_dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(v) = ctx.env.get("WS_REX_LUA") {
        candidates.push(PathBuf::from(v));
    }
    candidates.push(exe_dir.join("../share/ws/rex/ws.lua"));
    candidates.push(exe_dir.join("../../integrations/rex/ws.lua"));
    candidates.push(exe_dir.join("ws.lua"));
    candidates.push(ctx.cwd.join("integrations/rex/ws.lua"));
    candidates.into_iter().find(|p| p.is_file())
}

fn find_helper(ctx: &Context, exe_dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(v) = ctx.env.get("WS_REX_HELPER") {
        candidates.push(PathBuf::from(v));
    }
    candidates.push(exe_dir.join("ws-rex-helper"));
    candidates.push(exe_dir.join("../libexec/ws-rex-helper"));
    candidates.push(exe_dir.join("../../target/debug/ws-rex-helper"));
    candidates.push(exe_dir.join("../../target/release/ws-rex-helper"));
    candidates.into_iter().find(|p| p.is_file())
}

/// Canonicalize when possible, else keep the spelling as given.
pub fn absolute(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn long_string_expr(path: &Path) -> WsResult<String> {
    let s = path.to_string_lossy();
    if !s.starts_with('/') || s.contains('\n') || s.contains('\r') || s.contains("]]") {
        return Err(WsError::io(format!(
            "cannot bind module path with special characters: {s}"
        )));
    }
    Ok(format!("[[{s}]]"))
}

// Binding convention: one prefix per binding. Rendering replaces the
// value on the binding line (nil placeholder or a previous render);
// parsing reads `[[...]]` values back from the same lines — one
// convention in both directions.
const WS_BINDING: &str = "local PACKAGED_WS_BIN = ";
const STORE_BINDING: &str = "local PACKAGED_STORE_BIN = ";
/// Template placeholder lines setup substitutes (also present verbatim
/// in `integrations/rex/ws.lua`). Unused in code: the cli.rs
/// source-text test pins these literals against the template.
#[allow(dead_code)]
const WS_BINDING_POINT: &str = "local PACKAGED_WS_BIN = nil";
#[allow(dead_code)]
const STORE_BINDING_POINT: &str = "local PACKAGED_STORE_BIN = nil";

fn replace_binding(text: &str, binding: &str, rendered_line: &str) -> Option<String> {
    let mut found = false;
    let mut out = String::with_capacity(text.len() + rendered_line.len());
    for line in text.split_inclusive('\n') {
        if !found && line.trim_start().starts_with(binding) {
            out.push_str(rendered_line);
            if line.ends_with('\n') {
                out.push('\n');
            }
            found = true;
        } else {
            out.push_str(line);
        }
    }
    found.then_some(out)
}

/// Render a module template's binding points to absolute paths.
pub fn render_module_text(text: &str, ws_bin: &Path, helper: &Path) -> WsResult<String> {
    let ws_line = format!("{WS_BINDING}{}", long_string_expr(ws_bin)?);
    let store_line = format!("{STORE_BINDING}{}", long_string_expr(helper)?);
    let text = replace_binding(text, WS_BINDING, &ws_line)
        .ok_or_else(|| WsError::io("Rex module template is missing its ws binding point"))?;
    let text = replace_binding(&text, STORE_BINDING, &store_line)
        .ok_or_else(|| WsError::io("Rex module template is missing its store binding point"))?;
    Ok(text)
}

fn render_module(template: &Path, ws_bin: &Path, helper: &Path) -> WsResult<String> {
    let text = std::fs::read_to_string(template)
        .map_err(|e| WsError::io(format!("could not read {}: {e}", template.display())))?;
    render_module_text(&text, ws_bin, helper)
}

/// Parse bound paths back from rendered module text, by binding name.
pub fn bound_paths_text(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (key, binding) in [
        ("PACKAGED_WS_BIN", WS_BINDING),
        ("PACKAGED_STORE_BIN", STORE_BINDING),
    ] {
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix(binding) {
                if let Some(inner) = rest.strip_prefix("[[") {
                    if let Some(end) = inner.find("]]") {
                        out.insert(key.to_string(), inner[..end].to_string());
                    }
                }
            }
        }
    }
    out
}

fn bound_paths(module: &Path) -> HashMap<String, String> {
    match std::fs::read_to_string(module) {
        Ok(text) => bound_paths_text(&text),
        Err(_) => HashMap::new(),
    }
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

fn path_exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Run one Rex lifecycle action. `force` is meaningful only for setup
/// (the caller rejects it elsewhere, as before).
pub fn execute(
    ctx: &Context,
    paths: &InstallPaths,
    action: RexAction,
    config_override: Option<&str>,
    force: bool,
) -> WsResult<RexOutcome> {
    let entry_file = entry_file(ctx, config_override);
    let entry_dir = entry_file.parent().unwrap_or(Path::new("/")).to_path_buf();
    let link_path = entry_dir.join("ws_rex.lua");
    let module = module_path(ctx);
    match action {
        RexAction::Setup => {
            let exe_dir = paths.exe_dir.clone().unwrap_or_else(|| PathBuf::from("."));
            let template = find_template(ctx, &exe_dir).ok_or_else(|| {
                WsError::io(
                    "could not locate the Rex Lua module template (integrations/rex/ws.lua); install the Rex integration or set WS_REX_LUA",
                )
            })?;
            let helper = find_helper(ctx, &exe_dir).ok_or_else(|| {
                WsError::io(
                    "could not locate ws-rex-helper; build the ws-rex crate or set WS_REX_HELPER",
                )
            })?;
            let ws_bin = paths
                .ws_bin
                .clone()
                .ok_or_else(|| WsError::io("could not locate the ws executable"))?;
            if std::fs::symlink_metadata(&link_path)
                .map(|m| m.is_dir())
                .unwrap_or(false)
            {
                return Err(WsError::protected(format!(
                    "refusing to replace directory: {}",
                    link_path.display()
                )));
            }
            let already = std::fs::read_link(&link_path)
                .map(|t| absolute(&entry_dir.join(&t)) == absolute(&module))
                .unwrap_or(false);
            // Refuse a foreign link/file BEFORE rewriting the module:
            // a refused setup must leave the previous installation intact.
            if path_exists(&link_path) && !already && !force {
                return Err(WsError::busy(format!(
                    "refusing to overwrite {} (use --force to replace it)",
                    link_path.display()
                )));
            }
            let rendered = render_module(&template, &ws_bin, &helper)?;
            if let Some(parent) = module.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    WsError::io(format!("could not create {}: {e}", parent.display()))
                })?;
            }
            let current = std::fs::read_to_string(&module).unwrap_or_default();
            if current != rendered {
                let tmp = module.with_extension("tmp");
                std::fs::write(&tmp, &rendered).map_err(|e| {
                    WsError::io(format!("could not write {}: {e}", module.display()))
                })?;
                std::fs::rename(&tmp, &module).map_err(|e| {
                    WsError::io(format!("could not install {}: {e}", module.display()))
                })?;
            }
            if !already {
                std::fs::create_dir_all(&entry_dir).map_err(|e| {
                    WsError::io(format!("could not create {}: {e}", entry_dir.display()))
                })?;
                let tmp_link = entry_dir.join(".ws-rex-link.tmp");
                let _ = std::fs::remove_file(&tmp_link);
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&module, &tmp_link).map_err(|e| {
                        WsError::io(format!("could not link {}: {e}", link_path.display()))
                    })?;
                    std::fs::rename(&tmp_link, &link_path).map_err(|e| {
                        WsError::io(format!("could not link {}: {e}", link_path.display()))
                    })?;
                }
                #[cfg(not(unix))]
                {
                    let _ = tmp_link;
                    return Err(WsError::io(
                        "Rex module linking unsupported on this platform",
                    ));
                }
            }
            Ok(RexOutcome::Setup {
                already_linked: already,
                link: link_path,
                module,
                entry_file,
            })
        }
        RexAction::Status => {
            let linked = std::fs::read_link(&link_path)
                .map(|t| absolute(&entry_dir.join(&t)) == absolute(&module))
                .unwrap_or(false);
            if !linked {
                return Err(WsError::io(
                    "module not linked to this installation (run ws rex setup)",
                ));
            }
            let bindings = bound_paths(&module);
            let ws_bin = bindings.get("PACKAGED_WS_BIN").cloned();
            let store_bin = bindings.get("PACKAGED_STORE_BIN").cloned();
            let ws_ok = ws_bin
                .as_deref()
                .map(|s| is_executable(Path::new(s)))
                .unwrap_or(false);
            let store_ok = store_bin
                .as_deref()
                .map(|s| is_executable(Path::new(s)))
                .unwrap_or(false);
            Ok(RexOutcome::Status {
                link: link_path,
                module,
                entry_file,
                ws_bin,
                store_bin,
                ws_ok,
                store_ok,
            })
        }
        RexAction::Unlink => {
            let mut removed = false;
            match std::fs::read_link(&link_path) {
                Ok(target) => {
                    if absolute(&entry_dir.join(&target)) != absolute(&module) {
                        return Err(WsError::protected(format!(
                            "{} points to an unrelated module; leaving it untouched",
                            link_path.display()
                        )));
                    }
                    std::fs::remove_file(&link_path).map_err(|e| {
                        WsError::io(format!("could not remove {}: {e}", link_path.display()))
                    })?;
                    removed = true;
                }
                Err(_) => {
                    if path_exists(&link_path) {
                        return Err(WsError::protected(format!(
                            "{} is not a symlink; leaving it untouched",
                            link_path.display()
                        )));
                    }
                }
            }
            Ok(RexOutcome::Unlink {
                removed,
                link: link_path,
                entry_file,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ws-rex-install-test-{}-{n}-{label}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn make_executable(p: &Path) {
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    const TEMPLATE: &str =
        "local PACKAGED_WS_BIN = nil\nlocal PACKAGED_STORE_BIN = nil\nreturn {}\n";

    #[test]
    fn render_then_parse_round_trips_both_bindings() {
        let rendered = render_module_text(
            TEMPLATE,
            Path::new("/opt/ws/bin/ws"),
            Path::new("/opt/ws/ws-rex-helper"),
        )
        .unwrap();
        let bound = bound_paths_text(&rendered);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/opt/ws/bin/ws");
        assert_eq!(
            bound.get("PACKAGED_STORE_BIN").unwrap(),
            "/opt/ws/ws-rex-helper"
        );
        // Re-rendering over an already-rendered module replaces in place.
        let rerendered = render_module_text(
            &rendered,
            Path::new("/other/ws"),
            Path::new("/other/ws-rex-helper"),
        )
        .unwrap();
        let rebound = bound_paths_text(&rerendered);
        assert_eq!(rebound.get("PACKAGED_WS_BIN").unwrap(), "/other/ws");
        assert_eq!(
            rebound.get("PACKAGED_STORE_BIN").unwrap(),
            "/other/ws-rex-helper"
        );
        // Unrendered placeholders parse as unbound.
        assert!(bound_paths_text(TEMPLATE).is_empty());
    }

    #[test]
    fn render_refuses_missing_binding_points_and_special_paths() {
        let err = render_module_text(
            "local PACKAGED_WS_BIN = nil\n",
            Path::new("/opt/ws"),
            Path::new("/opt/helper"),
        )
        .unwrap_err();
        assert!(
            err.message.contains("store binding point"),
            "{}",
            err.message
        );
        let err = render_module_text(TEMPLATE, Path::new("relative/ws"), Path::new("/opt/h"))
            .unwrap_err();
        assert!(
            err.message.contains("special characters"),
            "{}",
            err.message
        );
        let err =
            render_module_text(TEMPLATE, Path::new("/opt/w]]s"), Path::new("/opt/h")).unwrap_err();
        assert!(
            err.message.contains("special characters"),
            "{}",
            err.message
        );
    }

    #[test]
    fn entry_file_precedence_override_env_xdg_home() {
        let root = temp_root("entry");
        let home = root.join("home");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let ctx_with = |extra: &[(&str, &str)]| {
            let mut pairs: Vec<(String, String)> =
                vec![("HOME".to_string(), home.to_string_lossy().into_owned())];
            pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            Context::from_env_pairs(cwd.clone(), pairs)
        };
        // Explicit override beats everything, with tilde expansion.
        let ctx = ctx_with(&[("REX_CONFIG", "/env.lua"), ("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(
            entry_file(&ctx, Some("~/custom/init.lua")),
            home.join("custom").join("init.lua")
        );
        // REX_CONFIG beats XDG; relative values absolutize against cwd.
        assert_eq!(entry_file(&ctx, None), PathBuf::from("/env.lua"));
        let ctx = ctx_with(&[("REX_CONFIG", "rel.lua")]);
        assert_eq!(entry_file(&ctx, None), cwd.join("rel.lua"));
        // Blank REX_CONFIG falls through to XDG_CONFIG_HOME.
        let ctx = ctx_with(&[("REX_CONFIG", "  "), ("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(entry_file(&ctx, None), PathBuf::from("/xdg/rex/init.lua"));
        // Nothing set: ~/.config/rex/init.lua.
        let ctx = ctx_with(&[]);
        assert_eq!(
            entry_file(&ctx, None),
            home.join(".config").join("rex").join("init.lua")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    struct InstallFixture {
        root: PathBuf,
        ctx: Context,
        paths: InstallPaths,
        entry_dir: PathBuf,
        link_path: PathBuf,
    }

    fn install_fixture(label: &str) -> InstallFixture {
        let root = temp_root(label);
        let home = root.join("home");
        let xdg_config = root.join("xdg-config");
        let xdg_data = root.join("xdg-data");
        let cwd = root.join("cwd");
        let bin_dir = root.join("bin");
        for d in [&home, &xdg_config, &xdg_data, &cwd, &bin_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let ws_bin = bin_dir.join("ws");
        let helper = bin_dir.join("ws-rex-helper");
        make_executable(&ws_bin);
        make_executable(&helper);
        let template = bin_dir.join("ws.lua");
        std::fs::write(&template, TEMPLATE).unwrap();
        let ctx = Context::from_env_pairs(
            cwd,
            [
                ("HOME".to_string(), home.to_string_lossy().into_owned()),
                (
                    "XDG_CONFIG_HOME".to_string(),
                    xdg_config.to_string_lossy().into_owned(),
                ),
                (
                    "XDG_DATA_HOME".to_string(),
                    xdg_data.to_string_lossy().into_owned(),
                ),
                (
                    "WS_REX_LUA".to_string(),
                    template.to_string_lossy().into_owned(),
                ),
                (
                    "WS_REX_HELPER".to_string(),
                    helper.to_string_lossy().into_owned(),
                ),
            ],
        );
        let entry_dir = xdg_config.join("rex");
        InstallFixture {
            link_path: entry_dir.join("ws_rex.lua"),
            entry_dir,
            paths: InstallPaths {
                exe_dir: Some(bin_dir),
                ws_bin: Some(ws_bin),
            },
            ctx,
            root,
        }
    }

    #[test]
    fn setup_refuses_foreign_link_before_rewriting_the_module() {
        let f = install_fixture("foreign");
        std::fs::create_dir_all(&f.entry_dir).unwrap();
        std::fs::write(&f.link_path, "-- somebody else's module\n").unwrap();
        let module = module_path(&f.ctx);
        let err = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        // The refusal happens before any module rewrite.
        assert!(!module.exists(), "module must not be written on refusal");
        assert_eq!(
            std::fs::read_to_string(&f.link_path).unwrap(),
            "-- somebody else's module\n"
        );
        // With force, setup proceeds and links to the rendered module.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, true).unwrap();
        match outcome {
            RexOutcome::Setup {
                already_linked,
                ref module,
                ..
            } => {
                assert!(!already_linked);
                assert!(module.exists());
                let bound = bound_paths(module);
                assert!(bound.contains_key("PACKAGED_WS_BIN"));
            }
            other => panic!("expected setup outcome, got {other:?}"),
        }
        assert!(std::fs::symlink_metadata(&f.link_path)
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_status_unlink_round_trip() {
        let f = install_fixture("roundtrip");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        assert!(matches!(
            outcome,
            RexOutcome::Setup {
                already_linked: false,
                ..
            }
        ));
        // Second setup is a no-op link.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        assert!(matches!(
            outcome,
            RexOutcome::Setup {
                already_linked: true,
                ..
            }
        ));
        // Status reads the bindings back through the same convention.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap();
        match &outcome {
            RexOutcome::Status {
                ws_bin,
                store_bin,
                ws_ok,
                store_ok,
                ..
            } => {
                assert_eq!(
                    ws_bin.as_deref(),
                    Some(f.paths.ws_bin.as_ref().unwrap().to_str().unwrap())
                );
                assert!(store_bin.is_some());
                assert!(*ws_ok && *store_ok);
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        // Unlink removes only our link.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Unlink, None, false).unwrap();
        assert!(matches!(outcome, RexOutcome::Unlink { removed: true, .. }));
        assert!(!f.link_path.exists());
        let outcome = execute(&f.ctx, &f.paths, RexAction::Unlink, None, false).unwrap();
        assert!(matches!(outcome, RexOutcome::Unlink { removed: false, .. }));
        // Status now reports not-linked.
        let err = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap_err();
        assert!(err.message.contains("module not linked"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn unlink_leaves_foreign_files_untouched() {
        let f = install_fixture("unlinkforeign");
        std::fs::create_dir_all(&f.entry_dir).unwrap();
        std::fs::write(&f.link_path, "-- foreign\n").unwrap();
        let err = execute(&f.ctx, &f.paths, RexAction::Unlink, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "protected", "{}", err.message);
        assert!(f.link_path.exists());
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
