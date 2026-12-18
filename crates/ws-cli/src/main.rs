//! Standalone `ws` CLI: parses argv with clap (via `ws-commands`),
//! builds a core `Context`, executes through the transport
//! boundary, and renders results. Ordinary commands never touch
//! Rex and never require Nushell.

use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;

mod format;

use ws_commands::cli_parse::{self, CliParse, Cmd};
use ws_commands::handlers::CliError;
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

/// Execute one parsed command: the `path --pick` terminal
/// interaction is owned here (before dispatch), rex execution gets
/// this binary's own location, and everything else renders through
/// the shared outcome formatter. Domain errors return as
/// [`CliError`] with the parsed root `--json` flag attached.
fn run_cmd(json: bool, cmd: &Cmd) -> Result<i32, CliError> {
    let ctx = Context::from_process_env();
    let err = |e: WsError| CliError::from_error(e, json);
    // `path --pick` is terminal UI owned by this binary, not the
    // core (the `shell_owned` data flag on the leaf's spec).
    if let Cmd::Path(args) = cmd {
        if args.pick && args.target.is_some() {
            return Err(err(WsError::usage(
                "target and picker are mutually exclusive",
            )));
        }
        if args.pick {
            let picked = pick_interactive(&ctx).map_err(err)?;
            println!("{picked}");
            return Ok(0);
        }
    }
    // Only rex execution consumes the binary's own location; the
    // installer never calls `current_exe`.
    let exe = if matches!(cmd, Cmd::Rex { .. }) {
        std::env::current_exe().ok()
    } else {
        None
    };
    let outcome = cli_parse::execute(&ctx, exe, cmd).map_err(err)?;
    match outcome {
        ws_commands::handlers::CliOutcome::Standard(o) => render(&o, json),
        ws_commands::handlers::CliOutcome::Rex(o) => {
            // Execution returning Ok means inspection/setup
            // succeeded and the outcome is the result (stdout,
            // exit 0) — including a status report describing
            // broken bindings, whose health is in the payload.
            // Only execution errors (cannot inspect) take the
            // diagnostic path in `main`.
            if json {
                print_json(&ws_commands::handlers::rex_json_value(&o));
            } else {
                println!("{}", format::rex(&o));
            }
        }
    }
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
    let argv: Vec<String> = std::env::args().collect();
    // Help/version are stdout exit 0; parse failures bypass the
    // domain formatter entirely (raw clap text, or the adapter's
    // JSON diagnostic, exit 2); only post-parse domain errors go
    // through `CliError`/`format::error`.
    match cli_parse::parse(&argv) {
        Ok(CliParse::Help(text)) => {
            println!("{text}");
            ExitCode::from(0)
        }
        Ok(CliParse::Version) => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            ExitCode::from(0)
        }
        Ok(CliParse::Run { json, cmd }) => match run_cmd(json, &cmd) {
            Ok(code) => ExitCode::from(code as u8),
            Err(CliError { error, json }) => {
                if json {
                    eprintln!(
                        "{}",
                        serde_json::to_string(
                            &ws_commands::diagnostic::Diagnostic::from_error(&error).to_value()
                        )
                        .unwrap_or_default()
                    );
                } else {
                    eprintln!("{}", format::error(&error));
                }
                ExitCode::from(if error.is_usage() { 2 } else { 1 })
            }
        },
        Err(failure) => {
            if failure.json {
                eprintln!(
                    "{}",
                    serde_json::to_string(&failure.diagnostic.to_value()).unwrap_or_default()
                );
            } else {
                eprintln!("{}", failure.rendered);
            }
            ExitCode::from(2)
        }
    }
}
