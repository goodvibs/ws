//! Standalone `ws` CLI: resolves argv via `ws-commands`, builds a
//! core `Context`, executes through the transport boundary, and
//! renders results. Ordinary commands never touch Rex and never
//! require Nushell.

use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;

mod format;

use ws_commands::handlers::{CliError, Invocation};
use ws_commands::parse::ParseExt;
use ws_commands::Outcome;
use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::types::{ChildRmOutcome, RemovalOutcome};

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

fn run() -> Result<i32, CliError> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let ctx = Context::from_process_env();
    let err = |e: WsError| CliError::from_error(&argv, e);
    // One resolver walk classifies argv (usage / version / help
    // topic / parsed command); this binary owns only terminal
    // rendering, the picker interaction, and exit codes.
    match ws_commands::handlers::resolve_invocation(&argv)
        .map_err(|e| CliError::from_invocation(&argv, e))?
    {
        Invocation::Usage => {
            println!("{}", format::usage());
            Ok(0)
        }
        Invocation::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Invocation::HelpTopic(segments) => {
            let refs: Vec<&str> = segments.iter().map(|s| s.as_str()).collect();
            println!(
                "{}",
                format::help_for_path(&refs).unwrap_or_else(format::usage)
            );
            Ok(0)
        }
        Invocation::Command { node, parsed: p } => {
            // `path --pick` is terminal UI owned by this binary,
            // not the core (the `shell_owned` data flag on the
            // leaf's spec).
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
            // Only rex execution consumes the binary's own
            // location; the installer never calls `current_exe`.
            let exe = if matches!(
                node.dispatch,
                Some(ws_commands::command_spec::DispatchTarget::Rex(_))
            ) {
                std::env::current_exe().ok()
            } else {
                None
            };
            let cli_ctx = ws_commands::handlers::CliContext { core: &ctx, exe };
            let outcome = ws_commands::handlers::execute_cli(&cli_ctx, node, &p).map_err(err)?;
            match outcome {
                ws_commands::handlers::CliOutcome::Standard(o) => render(&o, p.has("json")),
                ws_commands::handlers::CliOutcome::Rex(o) => {
                    // Execution returning Ok means
                    // inspection/setup succeeded and the outcome is
                    // the result (stdout, exit 0) — including a
                    // status report describing broken bindings,
                    // whose health is in the payload. Only
                    // execution errors (cannot inspect) take the
                    // diagnostic path in `main`.
                    if p.has("json") {
                        print_json(&ws_commands::handlers::rex_json_value(&o));
                    } else {
                        println!("{}", format::rex(&o));
                    }
                }
            }
            Ok(0)
        }
    }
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
            Outcome::Completions(items) => print_json(items),
        }
    } else if let Outcome::Completions(items) = outcome {
        // Hidden `complete` data source: one candidate per line for
        // the generated shell-completion scripts to consume.
        for item in items {
            println!("{item}");
        }
    } else {
        println!("{}", format::outcome(outcome));
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code as u8),
        Err(CliError { error, json, hint }) => {
            if json {
                eprintln!(
                    "{}",
                    serde_json::to_string(
                        &ws_commands::diagnostic::Diagnostic::from_error(&error).to_value()
                    )
                    .unwrap_or_default()
                );
            } else {
                eprintln!("{}", format::error(&error, hint.as_deref()));
            }
            ExitCode::from(if error.is_usage() { 2 } else { 1 })
        }
    }
}
