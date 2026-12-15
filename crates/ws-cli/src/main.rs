//! Standalone `ws` CLI: parses native flags, builds a core `Context`,
//! calls `ws-core`, and renders results. Ordinary commands never probe Rex,
//! require Nushell, or create a session registry.

use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::parse::{parse_args, WsArgs};
use ws_core::types::{ChildRmOutcome, Outcome, RemovalOutcome};

fn usage() -> String {
    ws_core::command_spec::usage_text()
}

/// Parse flags per `spec`: (long name, short char, takes_value).
/// Tokenization is delegated to `lexopt`; spec lookup, duplicate detection,
/// and every diagnostic message/exit-code mapping stay here.
/// Flag spec for a command, from the core command inventory.
fn spec_for(name: &str) -> Vec<(&'static str, Option<char>, bool)> {
    ws_core::command_spec::find(name)
        .expect("command in inventory")
        .parse_spec()
}

fn print_json<T: serde::Serialize>(value: &T) {
    let mut s = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    s.push('\n');
    print!("{s}");
}

fn print_preview(p: &ws_core::types::Preview, dry_label: bool) {
    if dry_label {
        println!("dry-run: {}", p.target);
    }
    for a in &p.actions {
        println!("{} {}", a.kind, a.path);
    }
    if p.consumes_contents {
        println!("(consumes directory contents)");
    }
}

fn print_removal(outcome: &RemovalOutcome) {
    match outcome {
        RemovalOutcome::Preview(p) => print_preview(p, true),
        RemovalOutcome::Done(r) => {
            for e in &r.effects {
                println!("{} {}", e.kind, e.path);
            }
            if r.effects.is_empty() {
                println!("removed {}", r.path);
            }
        }
    }
}

fn emit_json_or<T: serde::Serialize>(value: T, json: bool, human: impl FnOnce(&T)) {
    if json {
        print_json(&value);
    } else {
        human(&value);
    }
}

fn pick_interactive(ctx: &Context) -> WsResult<String> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(WsError::usage("picker requires an interactive terminal"));
    }
    let rows = match ws_core::ops::list_workspaces(
        ctx,
        &ws_core::args::ListArgs {
            group: None,
            kind: None,
        },
    )? {
        Outcome::Workspaces(rows) => rows,
        _ => unreachable!(),
    };
    if rows.is_empty() {
        return Err(WsError::not_found(
            "no workspaces discovered from configured groups or pins",
        ));
    }
    let mut err = std::io::stderr();
    for (i, r) in rows.iter().enumerate() {
        let grp = match &r.group {
            Some(g) => format!("[{g}] "),
            None => String::new(),
        };
        let _ = writeln!(
            err,
            "{}. {}{} ({}) — {}",
            i + 1,
            grp,
            r.name,
            r.kind,
            r.path
        );
    }
    let _ = write!(err, "Select workspace: ");
    let _ = err.flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    let choice = line.trim();
    if choice.is_empty() {
        return Err(WsError::io("selection cancelled"));
    }
    if let Ok(n) = choice.parse::<usize>() {
        if n >= 1 && n <= rows.len() {
            return Ok(rows[n - 1].path.clone());
        }
        return Err(WsError::io("selection cancelled"));
    }
    for r in &rows {
        let qualified = match &r.group {
            Some(g) => format!("{g}/{}", r.name),
            None => r.name.clone(),
        };
        if choice == r.name || choice == qualified || choice == r.path || choice == r.entry {
            return Ok(r.path.clone());
        }
    }
    Err(WsError::io(format!(
        "no workspace matches selection: {choice}"
    )))
}

/// The command path for `argv` (`list`, `child add`, `rex`, …) when a
/// `--help`/`-h` token follows the command path.
fn help_topic(argv: &[String]) -> Option<String> {
    let cmd = argv.first()?.as_str();
    let (topic, consumed) = match cmd {
        "child" | "worktree" => {
            let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("");
            if matches!(sub, "add" | "rm") {
                (format!("{cmd} {sub}"), 2)
            } else {
                (cmd.to_string(), 1)
            }
        }
        "rex" => {
            let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("");
            if matches!(sub, "setup" | "status" | "unlink") {
                ("rex".to_string(), 2)
            } else {
                ("rex".to_string(), 1)
            }
        }
        _ => (cmd.to_string(), 1),
    };
    if argv[consumed..].iter().any(|a| a == "--help" || a == "-h") {
        Some(topic)
    } else {
        None
    }
}

fn run_help_topic(args: &[String], json_requested: bool) -> Result<i32, (WsError, bool)> {
    let err = |e: WsError| (e, json_requested);
    let Some(first) = args.first().map(|s| s.as_str()) else {
        println!("{}", usage());
        return Ok(0);
    };
    let topic = if matches!(first, "child" | "worktree") {
        match args.get(1).map(|s| s.as_str()) {
            Some(sub @ ("add" | "rm")) => format!("{first} {sub}"),
            _ => first.to_string(),
        }
    } else {
        first.to_string()
    };
    match ws_core::command_spec::help_text(&topic) {
        Some(text) => {
            println!("{text}");
            Ok(0)
        }
        None => {
            let suggestion = ws_core::command_spec::suggest_command(&topic)
                .map(|s| format!("\ndid you mean '{s}'?\n"))
                .unwrap_or_default();
            Err(err(WsError::usage(format!(
                "unknown help topic: {topic}\n{suggestion}\n{}",
                usage()
            ))))
        }
    }
}

fn run() -> Result<i32, (WsError, bool)> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let json_requested = argv.iter().any(|a| a == "--json");
    let ctx = Context::from_process_env();
    let err = |e: WsError| (e, json_requested);
    if argv.is_empty() || matches!(argv[0].as_str(), "-h" | "--help") {
        println!("{}", usage());
        return Ok(0);
    }
    if argv[0] == "help" {
        return run_help_topic(&argv[1..], json_requested);
    }
    // Per-command help: `ws <cmd> --help` prints generated help, exit 0,
    // before any dispatch or argument parsing.
    if let Some(topic) = help_topic(&argv) {
        println!(
            "{}",
            ws_core::command_spec::help_text(&topic).unwrap_or_else(usage)
        );
        return Ok(0);
    }
    let cmd = argv[0].clone();
    let rest = &argv[1..];
    macro_rules! map_err {
        ($e:expr) => {
            $e.map_err(err)?
        };
    }
    // Resolve group subcommands (`child add`, `worktree rm`, ...) to their
    // registered names. `rex` keeps its bespoke handler in this binary.
    let (name, args): (String, &[String]) = match cmd.as_str() {
        "child" | "worktree" => {
            let Some(sub) = rest.first() else {
                return Err(err(WsError::usage(format!("usage: ws {cmd} add|rm ..."))));
            };
            if !matches!(sub.as_str(), "add" | "rm") {
                let suggestion = ws_core::command_spec::suggest_from(sub, &["add", "rm"])
                    .map(|s| format!(" (did you mean '{s}'?)"))
                    .unwrap_or_default();
                return Err(err(WsError::usage(format!(
                    "unknown {cmd} command: {sub}{suggestion}"
                ))));
            }
            (format!("{cmd} {sub}"), &rest[1..])
        }
        "rex" => return rex::run(&ctx, rest, json_requested),
        _ => (cmd.clone(), rest),
    };
    let Some(entry) = ws_core::args::DISPATCH
        .iter()
        .find(|d| d.name == name && ws_core::command_spec::find(&name).is_some_and(|c| c.cli))
    else {
        let suggestion = ws_core::command_spec::suggest_command(&name)
            .map(|s| format!("\ndid you mean '{s}'?\n"))
            .unwrap_or_default();
        return Err(err(WsError::usage(format!(
            "unknown command: {name}\n{suggestion}\n{}",
            usage()
        ))));
    };
    let p = map_err!(ws_core::parse::parse_args(args, &spec_for(&name)));
    // `path --pick` is terminal UI owned by this binary, not the core.
    if name == "path" {
        let a = ws_core::args::PathArgs::from_parsed(&p).map_err(err)?;
        if a.pick && a.target.is_some() {
            return Err(err(WsError::usage(
                "target and picker are mutually exclusive",
            )));
        }
        if a.pick {
            let picked = pick_interactive(&ctx).map_err(err)?;
            println!("{picked}");
            return Ok(0);
        }
    }
    let outcome = map_err!((entry.run)(&ctx, &p));
    render(&outcome, p.has("json"));
    Ok(0)
}

/// Render one erased handler outcome: one JSON value with `--json`,
/// otherwise the command's human-readable text form.
fn render(outcome: &Outcome, json: bool) {
    match outcome {
        Outcome::Workspaces(rows) => {
            if json {
                print_json(rows);
            } else {
                println!("{:<20} {:<12} {:<10} PATH", "NAME", "GROUP", "KIND");
                for r in rows {
                    println!(
                        "{:<20} {:<12} {:<10} {}",
                        r.name,
                        r.group.as_deref().unwrap_or("-"),
                        r.kind,
                        r.path
                    );
                }
            }
        }
        Outcome::Workspace(rec) => {
            if json {
                print_json(rec);
            } else {
                println!("name: {}", rec.name);
                println!("entry: {}", rec.entry);
                println!("path: {}", rec.path);
                println!("group: {}", rec.group.as_deref().unwrap_or("-"));
                println!("kind: {}", rec.kind);
                if let Some(m) = &rec.modified {
                    println!("modified: {}", ws_core::paths::format_rfc3339(*m));
                }
                match (&rec.children, &rec.manifest_error) {
                    (Some(children), _) => {
                        if children.is_empty() {
                            println!("children: (none)");
                        } else {
                            println!("children:");
                            for c in children {
                                println!(
                                    "  - {} ({}{}) {}",
                                    c.name,
                                    c.kind,
                                    if c.owned { ", owned" } else { "" },
                                    c.path
                                );
                            }
                        }
                    }
                    (None, Some(e)) => println!("manifest_error: {e}"),
                    _ => {}
                }
            }
        }
        Outcome::Child(child) => {
            emit_json_or(child.clone(), json, |c| println!("{}", c.path));
        }
        Outcome::Text(text) => println!("{text}"),
        Outcome::Statuses(rows) => {
            if json {
                print_json(rows);
            } else {
                for r in rows {
                    let dirty = match r.dirty {
                        Some(true) => "dirty",
                        Some(false) => "clean",
                        None => "unknown",
                    };
                    println!(
                        "{} {} {} {} {}",
                        r.role,
                        r.name,
                        r.kind,
                        dirty,
                        if r.missing { "(missing)" } else { &r.path }
                    );
                    if let Some(e) = &r.error {
                        println!("  error: {e}");
                    }
                }
            }
        }
        Outcome::Checks(checks) => {
            if json {
                print_json(checks);
            } else {
                for c in checks {
                    println!(
                        "{} {} {}: {}",
                        if c.ok { "ok" } else { "FAIL" },
                        c.check,
                        c.target,
                        c.message
                    );
                }
            }
        }
        Outcome::Removal(outcome) => {
            if json {
                match outcome {
                    RemovalOutcome::Preview(pr) => print_json(pr),
                    RemovalOutcome::Done(r) => print_json(r),
                }
            } else {
                print_removal(outcome);
            }
        }
        Outcome::ChildRm(outcome) => {
            if json {
                match outcome {
                    ChildRmOutcome::Preview(pr) => print_json(pr),
                    ChildRmOutcome::Done(r) => print_json(r),
                }
            } else {
                match outcome {
                    ChildRmOutcome::Preview(pr) => print_preview(pr, true),
                    ChildRmOutcome::Done(r) => {
                        println!("{}", r.child.path);
                        println!("deleted: {}", r.deleted);
                    }
                }
            }
        }
        // Nushell-only command; never reached through the CLI table.
        Outcome::Completions(_) => {}
    }
}

mod rex {
    use super::*;

    fn rex_entry_file(ctx: &Context, config_override: Option<&str>) -> PathBuf {
        if let Some(c) = config_override {
            return ws_core::paths::absolutize_lexical(
                &ws_core::paths::expand_tilde(c, &ctx.home),
                &ctx.cwd,
            );
        }
        if let Some(rc) = ctx.env.get("REX_CONFIG").filter(|v| !v.trim().is_empty()) {
            return ws_core::paths::absolutize_lexical(
                &ws_core::paths::expand_tilde(rc, &ctx.home),
                &ctx.cwd,
            );
        }
        if let Some(xdg) = ctx
            .env
            .get("XDG_CONFIG_HOME")
            .filter(|v| !v.trim().is_empty())
        {
            let base = ws_core::paths::absolutize_lexical(
                &ws_core::paths::expand_tilde(xdg, &ctx.home),
                &ctx.cwd,
            );
            return base.join("rex").join("init.lua");
        }
        ctx.home.join(".config").join("rex").join("init.lua")
    }

    fn data_home(ctx: &Context) -> PathBuf {
        ws_core::context::select_data_dir(&ctx.env, &ctx.home, &ctx.cwd)
    }

    fn module_path(ctx: &Context) -> PathBuf {
        data_home(ctx).join("ws").join("rex").join("ws.lua")
    }

    fn exe_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn find_template(ctx: &Context) -> Option<PathBuf> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(v) = ctx.env.get("WS_REX_LUA") {
            candidates.push(PathBuf::from(v));
        }
        let dir = exe_dir();
        candidates.push(dir.join("../share/ws/rex/ws.lua"));
        candidates.push(dir.join("../../integrations/rex/ws.lua"));
        candidates.push(dir.join("ws.lua"));
        candidates.push(ctx.cwd.join("integrations/rex/ws.lua"));
        candidates.into_iter().find(|p| p.is_file())
    }

    fn find_helper(ctx: &Context) -> Option<PathBuf> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(v) = ctx.env.get("WS_REX_HELPER") {
            candidates.push(PathBuf::from(v));
        }
        let dir = exe_dir();
        candidates.push(dir.join("ws-rex-helper"));
        candidates.push(dir.join("../libexec/ws-rex-helper"));
        candidates.push(dir.join("../../target/debug/ws-rex-helper"));
        candidates.push(dir.join("../../target/release/ws-rex-helper"));
        candidates.into_iter().find(|p| p.is_file())
    }

    fn absolute(p: &Path) -> PathBuf {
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

    fn render_module(template: &Path, ws_bin: &Path, helper: &Path) -> WsResult<String> {
        let text = std::fs::read_to_string(template)
            .map_err(|e| WsError::io(format!("could not read {}: {e}", template.display())))?;
        let ws_line = format!("local PACKAGED_WS_BIN = {}", long_string_expr(ws_bin)?);
        let store_line = format!("local PACKAGED_STORE_BIN = {}", long_string_expr(helper)?);
        if !text.contains("local PACKAGED_WS_BIN = nil") {
            return Err(WsError::io(
                "Rex module template is missing its ws binding point",
            ));
        }
        if !text.contains("local PACKAGED_STORE_BIN = nil") {
            return Err(WsError::io(
                "Rex module template is missing its store binding point",
            ));
        }
        Ok(text
            .replace("local PACKAGED_WS_BIN = nil", &ws_line)
            .replace("local PACKAGED_STORE_BIN = nil", &store_line))
    }

    fn bound_paths(module: &Path) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let Ok(text) = std::fs::read_to_string(module) else {
            return out;
        };
        for line in text.lines() {
            for key in ["PACKAGED_WS_BIN", "PACKAGED_STORE_BIN"] {
                let prefix = format!("local {key} = [[");
                if let Some(rest) = line.trim().strip_prefix(&prefix) {
                    if let Some(end) = rest.find("]]") {
                        out.insert(key.to_string(), rest[..end].to_string());
                    }
                }
            }
        }
        out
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

    pub fn run(
        ctx: &Context,
        rest: &[String],
        json_requested: bool,
    ) -> Result<i32, (WsError, bool)> {
        let err = |e: WsError| (e, json_requested);
        let Some(sub) = rest.first() else {
            return Err(err(WsError::usage(
                "usage: ws rex setup|status|unlink [--config PATH] [--force] [--json]",
            )));
        };
        if !matches!(sub.as_str(), "setup" | "status" | "unlink") {
            let suggestion =
                ws_core::command_spec::suggest_from(sub, &["setup", "status", "unlink"])
                    .map(|s| format!(" (did you mean '{s}'?)"))
                    .unwrap_or_default();
            return Err(err(WsError::usage(format!(
                "unknown rex command: {sub} (expected setup, status, or unlink){suggestion}"
            ))));
        }
        let p = parse_args(&rest[1..], &spec_for("rex")).map_err(err)?;
        p.exactly(0, "arguments").map_err(err)?;
        if p.has("force") && sub != "setup" {
            return Err(err(WsError::usage("unexpected --force")));
        }
        let json = p.has("json");
        let entry_file = rex_entry_file(ctx, p.get("config"));
        let entry_dir = entry_file.parent().unwrap_or(Path::new("/")).to_path_buf();
        let link_path = entry_dir.join("ws_rex.lua");
        let module = module_path(ctx);
        match sub.as_str() {
            "setup" => {
                let template = find_template(ctx).ok_or_else(|| {
                    err(WsError::io(
                        "could not locate the Rex Lua module template (integrations/rex/ws.lua); install the Rex integration or set WS_REX_LUA",
                    ))
                })?;
                let helper = find_helper(ctx).ok_or_else(|| {
                    err(WsError::io(
                        "could not locate ws-rex-helper; build the ws-rex crate or set WS_REX_HELPER",
                    ))
                })?;
                let ws_bin = absolute(&std::env::current_exe().map_err(|e| {
                    err(WsError::io(format!(
                        "could not locate the ws executable: {e}"
                    )))
                })?);
                if std::fs::symlink_metadata(&link_path)
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
                {
                    return Err(err(WsError::protected(format!(
                        "refusing to replace directory: {}",
                        link_path.display()
                    ))));
                }
                let rendered = render_module(&template, &ws_bin, &helper).map_err(err)?;
                if let Some(parent) = module.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        err(WsError::io(format!(
                            "could not create {}: {e}",
                            parent.display()
                        )))
                    })?;
                }
                let current = std::fs::read_to_string(&module).unwrap_or_default();
                if current != rendered {
                    let tmp = module.with_extension("tmp");
                    std::fs::write(&tmp, &rendered).map_err(|e| {
                        err(WsError::io(format!(
                            "could not write {}: {e}",
                            module.display()
                        )))
                    })?;
                    std::fs::rename(&tmp, &module).map_err(|e| {
                        err(WsError::io(format!(
                            "could not install {}: {e}",
                            module.display()
                        )))
                    })?;
                }
                let already = std::fs::read_link(&link_path)
                    .map(|t| absolute(&entry_dir.join(&t)) == absolute(&module))
                    .unwrap_or(false);
                if paths_exists(&link_path) && !already && !p.has("force") {
                    return Err(err(WsError::busy(format!(
                        "refusing to overwrite {} (use --force to replace it)",
                        link_path.display()
                    ))));
                }
                if !already {
                    std::fs::create_dir_all(&entry_dir).map_err(|e| {
                        err(WsError::io(format!(
                            "could not create {}: {e}",
                            entry_dir.display()
                        )))
                    })?;
                    let tmp_link = entry_dir.join(".ws-rex-link.tmp");
                    let _ = std::fs::remove_file(&tmp_link);
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&module, &tmp_link).map_err(|e| {
                        err(WsError::io(format!(
                            "could not link {}: {e}",
                            link_path.display()
                        )))
                    })?;
                    #[cfg(not(unix))]
                    {
                        let _ = tmp_link;
                        return Err(err(WsError::io(
                            "Rex module linking unsupported on this platform",
                        )));
                    }
                    std::fs::rename(&tmp_link, &link_path).map_err(|e| {
                        err(WsError::io(format!(
                            "could not link {}: {e}",
                            link_path.display()
                        )))
                    })?;
                }
                if json {
                    print_json(&serde_json::json!({
                        "status": "ok",
                        "link": link_path.to_string_lossy(),
                        "module": module.to_string_lossy(),
                        "entry_file": entry_file.to_string_lossy(),
                    }));
                } else {
                    if already {
                        println!(
                            "Already linked: {} -> {}",
                            link_path.display(),
                            module.display()
                        );
                    } else {
                        println!("Linked: {} -> {}", link_path.display(), module.display());
                    }
                    println!(
                        "\nNext steps (ws rex setup does not modify {}):",
                        entry_file.display()
                    );
                    println!("  1. Add this line to {}:", entry_file.display());
                    println!("       require(\"ws_rex\").setup()");
                    println!("  2. Verify and reload Rex:");
                    println!("       rex config check");
                    println!("       rex config reload");
                }
            }
            "status" => {
                let linked = std::fs::read_link(&link_path)
                    .map(|t| absolute(&entry_dir.join(&t)) == absolute(&module))
                    .unwrap_or(false);
                if !linked {
                    return Err(err(WsError::io(
                        "module not linked to this installation (run ws rex setup)",
                    )));
                }
                let bindings = bound_paths(&module);
                let ws_ok = bindings
                    .get("PACKAGED_WS_BIN")
                    .map(|s| is_executable(Path::new(s)))
                    .unwrap_or(false);
                let store_ok = bindings
                    .get("PACKAGED_STORE_BIN")
                    .map(|s| is_executable(Path::new(s)))
                    .unwrap_or(false);
                if json {
                    print_json(&serde_json::json!({
                        "status": "ok",
                        "link": link_path.to_string_lossy(),
                        "module": module.to_string_lossy(),
                        "entry_file": entry_file.to_string_lossy(),
                        "ws_bin": bindings.get("PACKAGED_WS_BIN"),
                        "store_bin": bindings.get("PACKAGED_STORE_BIN"),
                        "ws_ok": ws_ok,
                        "store_ok": store_ok,
                    }));
                } else {
                    println!("Module source:  {}", module.display());
                    println!("Rex entry file: {}", entry_file.display());
                    println!(
                        "Module link:    {} -> {}",
                        link_path.display(),
                        module.display()
                    );
                    println!(
                        "WS_BIN:         {}",
                        bindings
                            .get("PACKAGED_WS_BIN")
                            .map(|s| s.as_str())
                            .unwrap_or("not configured")
                    );
                    println!(
                        "STORE_BIN:      {}",
                        bindings
                            .get("PACKAGED_STORE_BIN")
                            .map(|s| s.as_str())
                            .unwrap_or("not configured")
                    );
                }
                if !ws_ok || !store_ok {
                    return Err(err(WsError::io(
                        "module bindings point at missing executables (run ws rex setup)",
                    )));
                }
            }
            "unlink" => {
                let mut removed = false;
                match std::fs::read_link(&link_path) {
                    Ok(target) => {
                        if absolute(&entry_dir.join(&target)) != absolute(&module) {
                            return Err(err(WsError::protected(format!(
                                "{} points to an unrelated module; leaving it untouched",
                                link_path.display()
                            ))));
                        }
                        std::fs::remove_file(&link_path).map_err(|e| {
                            err(WsError::io(format!(
                                "could not remove {}: {e}",
                                link_path.display()
                            )))
                        })?;
                        removed = true;
                    }
                    Err(_) => {
                        if paths_exists(&link_path) {
                            return Err(err(WsError::protected(format!(
                                "{} is not a symlink; leaving it untouched",
                                link_path.display()
                            ))));
                        }
                    }
                }
                if json {
                    print_json(&serde_json::json!({
                        "status": "ok",
                        "link": link_path.to_string_lossy(),
                        "removed": removed,
                    }));
                } else if removed {
                    println!("Removed symlink: {}", link_path.display());
                    println!(
                        "Note: remove any require(\"ws_rex\") calls from {} manually.",
                        entry_file.display()
                    );
                } else {
                    println!("No symlink at {}", link_path.display());
                }
            }
            _ => unreachable!(),
        }
        Ok(0)
    }

    fn paths_exists(p: &Path) -> bool {
        std::fs::symlink_metadata(p).is_ok()
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code as u8),
        Err((e, json)) => {
            if json {
                eprintln!(
                    "{}",
                    serde_json::to_string(&e.to_json()).unwrap_or_default()
                );
            } else {
                eprintln!("{}", e.message);
            }
            ExitCode::from(if e.is_usage() { 2 } else { 1 })
        }
    }
}
