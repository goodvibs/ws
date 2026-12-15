//! Standalone `ws` CLI: parses native flags, builds a core `Context`,
//! calls `ws-core`, and renders results. Ordinary commands never probe Rex,
//! require Nushell, or create a session registry.

use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;

use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::parse::{parse_args, ParseExt};
use ws_core::types::{ChildRmOutcome, FieldValue, Outcome, RemovalOutcome};

fn usage() -> String {
    ws_core::command_spec::usage_text()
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

fn run_help_topic(args: &[String], json_requested: bool) -> Result<i32, (WsError, bool)> {
    let err = |e: WsError| (e, json_requested);
    if args.is_empty() {
        println!("{}", usage());
        return Ok(0);
    }
    // Walk matched tree segments; an unmatched tail is ignored, matching
    // the historical `ws help child bogus` -> group help behavior.
    let mut path: Vec<&'static str> = Vec::new();
    for token in args {
        match ws_core::command_spec::tree_child_segment(&path, token) {
            Some(segment) => path.push(segment),
            None => break,
        }
    }
    if path.is_empty() {
        let topic = &args[0];
        let suggestion = ws_core::command_spec::suggest_command(topic)
            .map(|s| format!("\ndid you mean '{s}'?\n"))
            .unwrap_or_default();
        return Err(err(WsError::usage(format!(
            "unknown help topic: {topic}\n{suggestion}\n{}",
            usage()
        ))));
    }
    println!(
        "{}",
        ws_core::command_spec::help_text_for_path(&path).expect("matched path has help")
    );
    Ok(0)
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
    if let Some(topic) = ws_core::command_spec::help_topic_for(&argv) {
        let segments: Vec<&str> = topic.iter().map(|s| s.as_str()).collect();
        println!(
            "{}",
            ws_core::command_spec::help_text_for_path(&segments).unwrap_or_else(usage)
        );
        return Ok(0);
    }
    macro_rules! map_err {
        ($e:expr) => {
            $e.map_err(err)?
        };
    }
    // One tree walk resolves the command path; group/unknown diagnostics
    // keep their historical shapes (rex wording stays core-owned by
    // `RexAction::from_token`).
    let res = ws_core::command_spec::resolve_command_path(&argv);
    let Some(node) = res.node else {
        let group = res.path.join(" ");
        let segments: Vec<&str> = ws_core::command_spec::tree_children(&res.path)
            .iter()
            .map(|c| c.path[res.path.len()])
            .collect();
        if let Some(unknown) = &res.unknown {
            if res.path.is_empty() {
                let suggestion = ws_core::command_spec::suggest_command(unknown)
                    .map(|s| format!("\ndid you mean '{s}'?\n"))
                    .unwrap_or_default();
                return Err(err(WsError::usage(format!(
                    "unknown command: {unknown}\n{suggestion}\n{}",
                    usage()
                ))));
            }
            if group == "rex" {
                return Err(err(ws_core::rex_install::RexAction::from_token(Some(
                    unknown,
                ))
                .unwrap_err()));
            }
            let suggestion = ws_core::command_spec::suggest_from(unknown, &segments)
                .map(|s| format!(" (did you mean '{s}'?)"))
                .unwrap_or_default();
            return Err(err(WsError::usage(format!(
                "unknown {group} command: {unknown}{suggestion}"
            ))));
        }
        if group == "rex" {
            return Err(err(
                ws_core::rex_install::RexAction::from_token(None).unwrap_err()
            ));
        }
        return Err(err(WsError::usage(format!(
            "usage: ws {} {} ...",
            group,
            segments.join("|")
        ))));
    };
    if node.path[0] == "rex" {
        return rex_run(&ctx, node, res.rest, json_requested);
    }
    let name = node.spec.cli_name;
    let Some(entry) = ws_core::args::DISPATCH.iter().find(|d| d.name == name) else {
        let suggestion = ws_core::command_spec::suggest_command(name)
            .map(|s| format!("\ndid you mean '{s}'?\n"))
            .unwrap_or_default();
        return Err(err(WsError::usage(format!(
            "unknown command: {name}\n{suggestion}\n{}",
            usage()
        ))));
    };
    let p = map_err!(ws_core::parse::parse_args(res.rest, &node.parse_spec()));
    // `path --pick` is terminal UI owned by this binary, not the core
    // (the `shell_owned` data flag on the leaf's spec).
    if node.spec.shell_owned {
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
                // Column choice/widths are CLI presentation; cell values
                // come from the single core field table.
                let cell = |r: &ws_core::types::Workspace, name: &str| match r.field_value(name) {
                    FieldValue::Text(s) => s,
                    _ => "-".to_string(),
                };
                println!("{:<20} {:<12} {:<10} PATH", "NAME", "GROUP", "KIND");
                for r in rows {
                    println!(
                        "{:<20} {:<12} {:<10} {}",
                        cell(r, "name"),
                        cell(r, "group"),
                        cell(r, "kind"),
                        cell(r, "path")
                    );
                }
            }
        }
        Outcome::Workspace(rec) => {
            if json {
                print_json(rec);
            } else {
                let manifest_error = rec.field_value("manifest_error");
                for f in ws_core::types::WORKSPACE_FIELDS {
                    match (f.get)(rec) {
                        FieldValue::Text(s) => {
                            if f.name != "manifest_error" {
                                println!("{}: {}", f.name, s);
                            }
                        }
                        FieldValue::Nothing => {
                            if f.name == "group" {
                                println!("group: -");
                            }
                        }
                        FieldValue::DateTime(Some(m)) => {
                            println!("modified: {}", ws_core::paths::format_rfc3339(m));
                        }
                        FieldValue::DateTime(None) => {}
                        FieldValue::Children(Some(children)) => {
                            if children.is_empty() {
                                println!("children: (none)");
                            } else {
                                println!("children:");
                                for c in &children {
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
                        // Malformed manifest: the diagnostic rides in
                        // place of the children block.
                        FieldValue::Children(None) => {
                            if let FieldValue::Text(e) = &manifest_error {
                                println!("manifest_error: {e}");
                            }
                        }
                    }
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

/// `ws rex setup|status|unlink`: the lifecycle lives in
/// `ws_core::rex_install`; this binary owns argv, machine locations
/// (threaded via `InstallPaths` — core never calls `current_exe`),
/// rendering, and exit codes.
fn rex_run(
    ctx: &Context,
    node: &ws_core::command_spec::CommandNode,
    rest: &[String],
    json_requested: bool,
) -> Result<i32, (WsError, bool)> {
    let err = |e: WsError| (e, json_requested);
    let action = ws_core::rex_install::RexAction::from_token(Some(node.path[1]))
        .expect("tree leaf segment is a rex action");
    // Per-leaf flag sets reject `--force` outside setup at parse time;
    // keep the historical diagnostic wording for that rejection.
    let p = parse_args(rest, &node.parse_spec()).map_err(|e| {
        if e.message == "unknown option: --force" || e.message == "unknown option: -f" {
            err(WsError::usage("unexpected --force"))
        } else {
            err(e)
        }
    })?;
    p.exactly(0, "arguments").map_err(err)?;
    let json = p.has("json");
    let exe = std::env::current_exe().ok();
    let paths = ws_core::rex_install::InstallPaths {
        exe_dir: exe
            .as_ref()
            .and_then(|e| e.parent().map(|x| x.to_path_buf())),
        ws_bin: exe.as_ref().map(|e| ws_core::rex_install::absolute(e)),
    };
    let outcome =
        ws_core::rex_install::execute(ctx, &paths, action, p.get("config"), p.has("force"))
            .map_err(err)?;
    use ws_core::rex_install::RexOutcome;
    match &outcome {
        RexOutcome::Setup {
            already_linked,
            link,
            module,
            entry_file,
        } => {
            if json {
                print_json(&serde_json::json!({
                    "status": "ok",
                    "link": link.to_string_lossy(),
                    "module": module.to_string_lossy(),
                    "entry_file": entry_file.to_string_lossy(),
                }));
            } else {
                if *already_linked {
                    println!("Already linked: {} -> {}", link.display(), module.display());
                } else {
                    println!("Linked: {} -> {}", link.display(), module.display());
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
        RexOutcome::Status {
            link,
            module,
            entry_file,
            ws_bin,
            store_bin,
            ws_ok,
            store_ok,
        } => {
            if json {
                print_json(&serde_json::json!({
                    "status": "ok",
                    "link": link.to_string_lossy(),
                    "module": module.to_string_lossy(),
                    "entry_file": entry_file.to_string_lossy(),
                    "ws_bin": ws_bin,
                    "store_bin": store_bin,
                    "ws_ok": ws_ok,
                    "store_ok": store_ok,
                }));
            } else {
                println!("Module source:  {}", module.display());
                println!("Rex entry file: {}", entry_file.display());
                println!("Module link:    {} -> {}", link.display(), module.display());
                println!(
                    "WS_BIN:         {}",
                    ws_bin.as_deref().unwrap_or("not configured")
                );
                println!(
                    "STORE_BIN:      {}",
                    store_bin.as_deref().unwrap_or("not configured")
                );
            }
            if !ws_ok || !store_ok {
                return Err(err(WsError::io(
                    "module bindings point at missing executables (run ws rex setup)",
                )));
            }
        }
        RexOutcome::Unlink {
            removed,
            link,
            entry_file,
        } => {
            if json {
                print_json(&serde_json::json!({
                    "status": "ok",
                    "link": link.to_string_lossy(),
                    "removed": removed,
                }));
            } else if *removed {
                println!("Removed symlink: {}", link.display());
                println!(
                    "Note: remove any require(\"ws_rex\") calls from {} manually.",
                    entry_file.display()
                );
            } else {
                println!("No symlink at {}", link.display());
            }
        }
    }
    Ok(0)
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
