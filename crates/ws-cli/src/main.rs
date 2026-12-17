//! Standalone `ws` CLI: parses native flags, builds a core `Context`,
//! calls `ws-core`, and renders results. Ordinary commands never probe Rex,
//! require Nushell, or create a session registry.

use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;

mod format;
mod rex_install;

use ws_commands::parse::{parse_args, ParseExt};
use ws_commands::Outcome;
use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::types::{ChildRmOutcome, RemovalOutcome};

/// CLI failure channel: the diagnostic, whether `--json` was
/// requested (JSON diagnostic on stderr), and an optional human hint
/// rendered by the formatter (never part of the JSON payload).
type CliResult<T> = Result<T, (WsError, bool, Option<String>)>;

fn print_json<T: serde::Serialize>(value: &T) {
    let mut s = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    s.push('\n');
    print!("{s}");
}

fn pick_interactive(ctx: &Context) -> WsResult<String> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(WsError::usage("picker requires an interactive terminal"));
    }
    let rows = ws_core::ops::list_workspaces(
        ctx,
        &ws_core::requests::ListRequest {
            group: None,
            kind: None,
        },
    )?;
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

fn run_help_topic(args: &[String], json_requested: bool) -> CliResult<i32> {
    if args.is_empty() {
        println!("{}", format::usage());
        return Ok(0);
    }
    // Walk matched tree segments; an unmatched tail is ignored, matching
    // the historical `ws help child bogus` -> group help behavior.
    let mut path: Vec<&'static str> = Vec::new();
    for token in args {
        match ws_commands::command_spec::tree_child_segment(&path, token) {
            Some(segment) => path.push(segment),
            None => break,
        }
    }
    if path.is_empty() {
        let topic = &args[0];
        let hint = match ws_commands::command_spec::suggest_command(topic) {
            Some(s) => format!("did you mean '{s}'? Run 'ws help' for usage."),
            None => "Run 'ws help' for usage.".to_string(),
        };
        return Err((
            WsError::usage(format!("unknown help topic: {topic}")),
            json_requested,
            Some(hint),
        ));
    }
    println!(
        "{}",
        format::help_for_path(&path).expect("matched path has help")
    );
    Ok(0)
}

fn run() -> CliResult<i32> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let json_requested = argv.iter().any(|a| a == "--json");
    let ctx = Context::from_process_env();
    let err = |e: WsError| (e, json_requested, None);
    if argv.is_empty() || matches!(argv[0].as_str(), "-h" | "--help") {
        println!("{}", format::usage());
        return Ok(0);
    }
    if matches!(argv[0].as_str(), "-V" | "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    if argv[0] == "help" {
        return run_help_topic(&argv[1..], json_requested);
    }
    // Per-command help: `ws <cmd> --help` prints generated help, exit 0,
    // before any dispatch or argument parsing.
    if let Some(topic) = ws_commands::command_spec::help_topic_for(&argv) {
        let segments: Vec<&str> = topic.iter().map(|s| s.as_str()).collect();
        println!(
            "{}",
            format::help_for_path(&segments).unwrap_or_else(format::usage)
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
    let res = ws_commands::command_spec::resolve_command_path(&argv);
    let Some(node) = res.node else {
        let group = res.path.join(" ");
        let segments: Vec<&str> = ws_commands::command_spec::tree_children(&res.path)
            .iter()
            .map(|c| c.path[res.path.len()])
            .collect();
        if let Some(unknown) = &res.unknown {
            if res.path.is_empty() {
                let hint = match ws_commands::command_spec::suggest_command(unknown) {
                    Some(s) => format!("did you mean '{s}'? Run 'ws help' for usage."),
                    None => "Run 'ws help' for usage.".to_string(),
                };
                return Err((
                    WsError::usage(format!("unknown command: {unknown}")),
                    json_requested,
                    Some(hint),
                ));
            }
            if group == "rex" {
                return Err(err(
                    rex_install::RexAction::from_token(Some(unknown)).unwrap_err()
                ));
            }
            let suggestion = ws_commands::command_spec::suggest_from(unknown, &segments)
                .map(|s| format!(" (did you mean '{s}'?)"))
                .unwrap_or_default();
            return Err(err(WsError::usage(format!(
                "unknown {group} command: {unknown}{suggestion}"
            ))));
        }
        if group == "rex" {
            return Err(err(rex_install::RexAction::from_token(None).unwrap_err()));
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
    // Descriptor-owned dispatch: the leaf carries its handler
    // structurally. Only custom leaves (`rex *`, handled above)
    // lack one; reaching this with none is an internal mismatch.
    let Some(run) = node.handler else {
        let name = node.display_name();
        let hint = match ws_commands::command_spec::suggest_command(&name) {
            Some(s) => format!("did you mean '{s}'? Run 'ws help' for usage."),
            None => "Run 'ws help' for usage.".to_string(),
        };
        return Err((
            WsError::usage(format!("unknown command: {name}")),
            json_requested,
            Some(hint),
        ));
    };
    let p = map_err!(ws_commands::parse::parse_args(res.rest, &node.parse_spec()));
    // `path --pick` is terminal UI owned by this binary, not the core
    // (the `shell_owned` data flag on the leaf's spec).
    if node.spec.shell_owned {
        let a = ws_commands::args::PathArgs::from_parsed(&p).map_err(err)?;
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
    let outcome = map_err!(run(&ctx, &p));
    render(&outcome, p.has("json"));
    Ok(0)
}

/// Render one erased handler outcome: one JSON value with `--json`,
/// otherwise the formatter's human-readable text form.
fn render(outcome: &Outcome, json: bool) {
    if json {
        match outcome {
            Outcome::Workspaces(rows) => print_json(rows),
            Outcome::Workspace(rec) => print_json(rec),
            Outcome::Child(child) => print_json(child),
            Outcome::Statuses(rows) => print_json(rows),
            Outcome::Checks(checks) => print_json(checks),
            Outcome::Removal(RemovalOutcome::Preview(pr)) => print_json(pr),
            Outcome::Removal(RemovalOutcome::Done(r)) => print_json(r),
            Outcome::ChildRm(ChildRmOutcome::Preview(pr)) => print_json(pr),
            Outcome::ChildRm(ChildRmOutcome::Done(r)) => print_json(r),
            Outcome::Text(text) => println!("{text}"),
            Outcome::Completions(_) => {}
        }
    } else if !matches!(outcome, Outcome::Completions(_)) {
        println!("{}", format::outcome(outcome));
    }
}

/// `ws rex setup|status|unlink`: the lifecycle lives in
/// `rex_install`; this binary owns argv, machine locations
/// (threaded via `InstallPaths` — the installer never calls
/// `current_exe`), rendering, and exit codes.
fn rex_run(
    ctx: &Context,
    node: &ws_commands::command_spec::CommandNode,
    rest: &[String],
    json_requested: bool,
) -> CliResult<i32> {
    let err = |e: WsError| (e, json_requested, None);
    let action = rex_install::RexAction::from_token(Some(node.path[1]))
        .expect("tree leaf segment is a rex action");
    // Parse the full RexArgs spec for every leaf (per-leaf flag
    // filters still drive help/completion rendering), then apply
    // the structured applicability validation: `--force` parses
    // everywhere but is only meaningful for setup.
    let p = parse_args(rest, &ws_commands::args::RexArgs::SPEC.parse_spec()).map_err(err)?;
    rex_install::validate_force(action, p.has("force")).map_err(err)?;
    p.exactly(0, "arguments").map_err(err)?;
    let json = p.has("json");
    let exe = std::env::current_exe().ok();
    let paths = rex_install::InstallPaths {
        exe_dir: exe
            .as_ref()
            .and_then(|e| e.parent().map(|x| x.to_path_buf())),
        ws_bin: exe.as_ref().map(|e| rex_install::absolute(e)),
    };
    let outcome =
        rex_install::execute(ctx, &paths, action, p.get("config"), p.has("force")).map_err(err)?;
    use rex_install::RexOutcome;
    match &outcome {
        RexOutcome::Setup {
            already_linked: _,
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
                println!("{}", format::rex(&outcome));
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
            artifact,
            helper_protocol,
            helper_coordinator,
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
                    "artifact": {
                        "legacy": artifact.legacy,
                        "format": artifact.format,
                        "protocol": artifact.protocol,
                        "template_sha256": artifact.template_sha256,
                        "intact": artifact.intact,
                        "current": artifact.current,
                        "classification": artifact.classification.as_str(),
                    },
                    "helper_protocol": helper_protocol,
                    "helper_coordinator": helper_coordinator,
                }));
            } else {
                println!("{}", format::rex(&outcome));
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
            entry_file: _,
        } => {
            if json {
                print_json(&serde_json::json!({
                    "status": "ok",
                    "link": link.to_string_lossy(),
                    "removed": removed,
                }));
            } else {
                println!("{}", format::rex(&outcome));
            }
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code as u8),
        Err((e, json, hint)) => {
            if json {
                eprintln!(
                    "{}",
                    serde_json::to_string(
                        &ws_commands::diagnostic::Diagnostic::from_error(&e).to_value()
                    )
                    .unwrap_or_default()
                );
            } else {
                eprintln!("{}", format::error(&e, hint.as_deref()));
            }
            ExitCode::from(if e.is_usage() { 2 } else { 1 })
        }
    }
}
