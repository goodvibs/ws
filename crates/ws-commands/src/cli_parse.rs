//! Clap adapter for the standalone binary: argv in, parsed command
//! (or rendered help / version / failure) out, and typed execution
//! dispatch over the hand-written tree in [`crate::cli`].
//!
//! This module owns the two things the tree cannot: the
//! error-kind mapping (help/version to stdout exit 0 at the front
//! door, everything else to the raw clap render on stderr — or one
//! JSON diagnostic when `--json` appears before `--`) and the
//! hand-written, exhaustive `execute` match. The match deliberately
//! has no wildcard arms: adding a `Cmd` variant fails to compile
//! here until its arm is written.

use clap::error::ErrorKind;
use clap::Parser;
use ws_core::context::Context;
use ws_core::error::{ErrorCode, WsResult};

use crate::diagnostic::Diagnostic;

pub use crate::cli::{ChildCmd, Cli, Cmd, WorktreeCmd};

/// The outcome of parsing one argv: rendered help text (front door
/// prints it to stdout, exit 0), a version request (front door
/// prints the bare version string), or a runnable command together
/// with the root global `--json` flag.
pub enum CliParse {
    Help(String),
    Version,
    Run { json: bool, cmd: Cmd },
}

/// A parse failure: the raw clap render for stderr, plus the JSON
/// diagnostic projection used when the user asked for JSON. The two
/// channels are deliberately separate — parse failures bypass the
/// domain-error formatter entirely.
pub struct CliFailure {
    /// Raw clap error text (no trailing newline).
    pub rendered: String,
    /// Single-diagnostic projection (`code: "usage"`).
    pub diagnostic: Diagnostic,
    /// `--json` appeared in argv before any `--` separator.
    pub json: bool,
}

/// Whether `--json` appears before the `--` separator (everything
/// after `--` is a positional value, never a flag). Isolated here
/// for parse failures only; successful parses read the root bool.
fn argv_requests_json(argv: &[String]) -> bool {
    argv.iter()
        .skip(1)
        .take_while(|token| token.as_str() != "--")
        .any(|token| token == "--json")
}

/// One-line message for the JSON diagnostic. Most clap errors render
/// an `error: …` first line; missing-subcommand renders help text
/// instead, so it gets the clean fixed message — never the help
/// text's first line. ANSI escapes are stripped before the first
/// line is taken (clap may render styled output even to pipes when
/// features unify). This mirrors `failure_message` in
/// `nu-bridge::clap_cmd` (the Nushell front door); the copies stay
/// separate because the dependency direction forbids sharing —
/// keep their normalization behaviour identical.
fn failure_message(err: &clap::Error) -> String {
    if err.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        return "missing required subcommand".to_string();
    }
    let rendered = err.render().to_string();
    let plain = strip_ansi(&rendered);
    let first = plain.lines().next().unwrap_or_default();
    first
        .strip_prefix("error: ")
        .unwrap_or(first)
        .trim()
        .to_string()
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip CSI sequence: ESC [ params final-byte.
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Parse full argv (including argv[0]) against the clap tree.
pub fn parse(argv: &[String]) -> Result<CliParse, CliFailure> {
    match Cli::try_parse_from(argv.iter().cloned()) {
        Ok(cli) => Ok(CliParse::Run {
            json: cli.json,
            cmd: cli.cmd,
        }),
        Err(err) => match err.kind() {
            ErrorKind::DisplayHelp => Ok(CliParse::Help(
                err.render().to_string().trim_end_matches('\n').to_string(),
            )),
            ErrorKind::DisplayVersion => Ok(CliParse::Version),
            _ => Err(CliFailure {
                rendered: err.render().to_string().trim_end_matches('\n').to_string(),
                diagnostic: Diagnostic {
                    code: ErrorCode::Usage,
                    message: failure_message(&err),
                    details: serde_json::json!({}),
                },
                json: argv_requests_json(argv),
            }),
        },
    }
}

/// Execute one parsed command by calling its handler directly —
/// the same handler functions the Nushell plugin dispatch reaches
/// after clap parses the reconstructed argv.
pub fn execute(ctx: &Context, cmd: &Cmd) -> WsResult<crate::Outcome> {
    match cmd {
        Cmd::List(args) => crate::handlers::list_workspaces(ctx, args),
        Cmd::Info(args) => crate::handlers::info(ctx, args),
        Cmd::Path(args) => crate::handlers::resolve_path(ctx, args),
        Cmd::Create(args) => crate::handlers::create_workspace(ctx, args),
        Cmd::Child { cmd } => match cmd {
            ChildCmd::Add(args) => crate::handlers::child_add(ctx, args),
            ChildCmd::Rm(args) => crate::handlers::child_remove(ctx, args),
        },
        Cmd::Worktree { cmd } => match cmd {
            WorktreeCmd::Add(args) => crate::handlers::worktree_add(ctx, args),
            WorktreeCmd::Rm(args) => crate::handlers::worktree_remove(ctx, args),
        },
        Cmd::Rm(args) => crate::handlers::remove_workspace(ctx, args),
        Cmd::Status(args) => crate::handlers::workspace_status(ctx, args),
        Cmd::Doctor(args) => crate::handlers::doctor(ctx, args),
        Cmd::Complete(args) => crate::handlers::complete(ctx, args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        std::iter::once("ws".to_string())
            .chain(parts.iter().map(|s| s.to_string()))
            .collect()
    }

    #[test]
    fn parse_maps_help_version_and_failures() {
        assert!(matches!(parse(&argv(&["--help"])), Ok(CliParse::Help(_))));
        assert!(matches!(
            parse(&argv(&["list", "--help"])),
            Ok(CliParse::Help(_))
        ));
        assert!(matches!(
            parse(&argv(&["help", "child", "add"])),
            Ok(CliParse::Help(_))
        ));
        assert!(matches!(
            parse(&argv(&["--version"])),
            Ok(CliParse::Version)
        ));
        assert!(matches!(parse(&argv(&["-V"])), Ok(CliParse::Version)));

        // Bare root and bare group are failures (stderr, exit 2 at
        // the front door), with the clean fixed JSON message.
        for parts in [&[] as &[&str], &["child"] as &[&str]] {
            let failure = parse(&argv(parts)).err().expect("bare invocation fails");
            assert!(!failure.json);
            assert_eq!(failure.diagnostic.code, ErrorCode::Usage);
            assert_eq!(failure.diagnostic.message, "missing required subcommand");
            assert!(failure.diagnostic.to_value()["message"]
                .as_str()
                .expect("message text")
                .starts_with("missing required subcommand"));
        }

        // Unknown flag with --json: JSON diagnostic, clap wording.
        let failure = parse(&argv(&["list", "--bogus", "--json"]))
            .err()
            .expect("unknown flag fails");
        assert!(failure.json);
        assert_eq!(failure.diagnostic.code.as_str(), "usage");
        assert!(
            failure.diagnostic.message.contains("--bogus"),
            "{:?}",
            failure.diagnostic.message
        );
        assert!(failure.rendered.contains("error:"));

        // `--json` after `--` is a positional value, not a flag:
        // the failure (too many positionals for `list`/create) is
        // not JSON.
        let failure = parse(&argv(&["create", "x", "--", "--json"]))
            .err()
            .expect("extra positional fails");
        assert!(!failure.json, "post-`--` --json must not flag JSON");
    }

    #[test]
    fn parse_accepts_global_json_anywhere() {
        for parts in [
            &["--json", "list"] as &[&str],
            &["list", "--json"] as &[&str],
            &["path", "--json"] as &[&str],
            &["child", "--json", "add", "kid"] as &[&str],
        ] {
            match parse(&argv(parts)) {
                Ok(CliParse::Run { json, .. }) => assert!(json, "{parts:?}"),
                _ => panic!("{parts:?} must parse as a run"),
            }
        }
        match parse(&argv(&["list"])) {
            Ok(CliParse::Run { json, .. }) => assert!(!json),
            _ => panic!("plain list must parse as a run"),
        }
    }
}
