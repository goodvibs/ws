//! Clap adapter for the standalone binary: argv in, parsed command
//! (or rendered help / version / failure) out, and typed execution
//! dispatch over the generated tree.
//!
//! The tree itself is generated (`cli_tree.gen.rs`, byte-pinned by
//! `ws-gen`); this module owns the two things codegen cannot: the
//! error-kind mapping (help/version to stdout exit 0 at the front
//! door, everything else to the raw clap render on stderr — or one
//! JSON diagnostic when `--json` appears before `--`) and the
//! hand-written, exhaustive `execute` match. The match deliberately
//! has no wildcard arms: adding an inventory leaf regenerates a new
//! variant and this module fails to compile until its arm is
//! written, which is the drift alarm between the generated tree and
//! dispatch.
//!
//! Everything here is behind the `cli` feature (the same gate as
//! the optional clap dependency and the leaf `Args` derives), so
//! `ws-nu`/`ws-gen` never compile clap — and `ws-gen` can regenerate
//! the tree without compiling its own output.

use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::Parser;
use nu_bridge::HandleArgs;
use ws_core::context::Context;
use ws_core::error::{ErrorCode, WsResult};

use crate::command_spec::RexAction;
use crate::diagnostic::Diagnostic;
use crate::handlers::{execute_rex, CliContext, CliOutcome};

#[rustfmt::skip]
mod generated {
    include!("cli_tree.gen.rs");
}

pub use generated::{ChildCmd, Cli, Cmd, RexCmd, WorktreeCmd};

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
/// text's first line.
fn failure_message(err: &clap::Error) -> String {
    if err.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        return "missing required subcommand".to_string();
    }
    let rendered = err.render().to_string();
    let first = rendered.lines().next().unwrap_or_default();
    first
        .strip_prefix("error: ")
        .unwrap_or(first)
        .trim()
        .to_string()
}

/// Parse full argv (including argv[0]) against the generated tree.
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

/// Execute one parsed command: shared variants go through the same
/// `HandleArgs` impls the Nushell plugin uses; rex variants call the
/// typed installer entry with their payload fields. `exe` is the
/// calling binary's own location (only rex execution consumes it).
pub fn execute(ctx: &Context, exe: Option<PathBuf>, cmd: &Cmd) -> WsResult<CliOutcome> {
    let cli_ctx = CliContext { core: ctx, exe };
    let standard = |outcome: WsResult<crate::Outcome>| outcome.map(CliOutcome::Standard);
    match cmd {
        Cmd::List(args) => standard(args.handle(ctx)),
        Cmd::Info(args) => standard(args.handle(ctx)),
        Cmd::Path(args) => standard(args.handle(ctx)),
        Cmd::Create(args) => standard(args.handle(ctx)),
        Cmd::Child { cmd } => match cmd {
            generated::ChildCmd::Add(args) => standard(args.handle(ctx)),
            generated::ChildCmd::Rm(args) => standard(args.handle(ctx)),
        },
        Cmd::Worktree { cmd } => match cmd {
            generated::WorktreeCmd::Add(args) => standard(args.handle(ctx)),
            generated::WorktreeCmd::Rm(args) => standard(args.handle(ctx)),
        },
        Cmd::Rm(args) => standard(args.handle(ctx)),
        Cmd::Status(args) => standard(args.handle(ctx)),
        Cmd::Doctor(args) => standard(args.handle(ctx)),
        Cmd::Complete(args) => standard(args.handle(ctx)),
        Cmd::Rex { cmd } => match cmd {
            generated::RexCmd::Setup(args) => {
                execute_rex(&cli_ctx, RexAction::Setup, args.config.clone(), args.force)
            }
            generated::RexCmd::Status(args) => {
                execute_rex(&cli_ctx, RexAction::Status, args.config.clone(), false)
            }
            generated::RexCmd::Unlink(args) => {
                execute_rex(&cli_ctx, RexAction::Unlink, args.config.clone(), false)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command_spec::{CommandNode, COMMAND_TREE};
    use clap::{ArgAction, Command, CommandFactory};

    fn argv(parts: &[&str]) -> Vec<String> {
        std::iter::once("ws".to_string())
            .chain(parts.iter().map(|s| s.to_string()))
            .collect()
    }

    /// The built clap command (built-ins and the help subcommand
    /// exist only after `build`), debug-asserted clean.
    fn built_root() -> Command {
        Cli::command().debug_assert();
        let mut cmd = Cli::command();
        cmd.build();
        cmd
    }

    struct SeenLeaf {
        path: Vec<String>,
        command: Command,
    }

    fn walk(cmd: &Command, path: &mut Vec<String>, leaves: &mut Vec<SeenLeaf>) {
        for sub in cmd.get_subcommands() {
            // The generated `help` subcommand is a clap built-in,
            // not an inventory leaf.
            if sub.get_name() == "help" {
                continue;
            }
            path.push(sub.get_name().to_string());
            if sub.get_subcommands().next().is_some() {
                walk(sub, path, leaves);
            } else {
                leaves.push(SeenLeaf {
                    path: path.clone(),
                    command: sub.clone(),
                });
            }
            path.pop();
        }
    }

    fn built_ins(id: &str) -> bool {
        matches!(id, "help" | "version")
    }

    /// Sorted `(long, short, takes_value)` for one leaf's own flags:
    /// built-ins and the propagated global `json` are excluded (the
    /// root assertion pins `json` itself).
    fn leaf_flags(cmd: &Command) -> Vec<(String, Option<char>, bool)> {
        let mut flags: Vec<(String, Option<char>, bool)> = cmd
            .get_arguments()
            .filter(|a| !built_ins(a.get_id().as_str()) && a.get_id().as_str() != "json")
            .filter_map(|a| {
                a.get_long().map(|long| {
                    (
                        long.to_string(),
                        a.get_short(),
                        matches!(a.get_action(), ArgAction::Set),
                    )
                })
            })
            .collect();
        flags.sort();
        flags
    }

    fn spec_flags(node: &CommandNode) -> Vec<(String, Option<char>, bool)> {
        let mut flags: Vec<(String, Option<char>, bool)> = node
            .spec
            .flags
            .iter()
            .filter(|f| node.allows_flag(f.long))
            .map(|f| (f.long.to_string(), f.short, f.takes_value))
            .collect();
        flags.sort();
        flags
    }

    /// Sorted `(id, index, required)` for one leaf's positionals.
    fn leaf_positionals(cmd: &Command) -> Vec<(String, usize, bool)> {
        let mut positionals: Vec<(String, usize, bool)> = cmd
            .get_arguments()
            .filter_map(|a| {
                a.get_index()
                    .map(|index| (a.get_id().to_string(), index, a.is_required_set()))
            })
            .collect();
        positionals.sort_by_key(|(_, index, _)| *index);
        positionals
    }

    /// The generated clap tree and the inventory must describe the
    /// same CLI surface: paths (including hidden visibility), leaf
    /// abouts, flag longs/shorts/arity, positional ids/index/
    /// requiredness, and mutual-exclusion group membership. Any
    /// drift in either direction fails here even before the
    /// exhaustive execute match weighs in.
    #[test]
    fn clap_tree_agrees_with_command_tree() {
        let root = built_root();
        assert_eq!(root.get_name(), "ws");
        let json = root
            .get_arguments()
            .find(|a| a.get_id().as_str() == "json")
            .expect("root global json arg");
        assert_eq!(json.get_long(), Some("json"));
        assert!(matches!(json.get_action(), ArgAction::SetTrue));

        let mut leaves: Vec<SeenLeaf> = Vec::new();
        walk(&root, &mut Vec::new(), &mut leaves);

        let expected: Vec<&CommandNode> = COMMAND_TREE.iter().filter(|n| n.spec.cli).collect();
        assert_eq!(
            leaves.len(),
            expected.len(),
            "clap leaves: {:?}",
            leaves.iter().map(|l| l.path.join(" ")).collect::<Vec<_>>()
        );
        for node in &expected {
            let display = node.display_name();
            let leaf = leaves
                .iter()
                .find(|l| l.path.join(" ") == display)
                .unwrap_or_else(|| panic!("clap tree missing leaf {display}"));
            let sub = &leaf.command;
            assert_eq!(sub.is_hide_set(), node.spec.hidden, "{display} visibility");
            assert_eq!(
                sub.get_about().map(|s| s.to_string()).as_deref(),
                Some(node.spec.description),
                "{display} about"
            );
            if let Some(note) = node.spec.note {
                assert_eq!(
                    sub.get_after_long_help().map(|s| s.to_string()).as_deref(),
                    Some(note),
                    "{display} after_long_help"
                );
            }
            assert_eq!(leaf_flags(sub), spec_flags(node), "{display} flags");
            let positionals = leaf_positionals(sub);
            assert_eq!(
                positionals.len(),
                node.spec.positionals.len(),
                "{display} positional count"
            );
            for ((id, index, required), (expected_index, spec)) in positionals
                .iter()
                .zip(node.spec.positionals.iter().enumerate())
            {
                assert_eq!(*id, spec.name, "{display} positional id");
                assert_eq!(*index, expected_index + 1, "{display} positional index");
                assert_eq!(*required, spec.required, "{display} positional required");
            }
            // Group membership: every spec group exists in clap with
            // exactly its flags as members, and no unexpected groups
            // survive beyond the implicit per-struct derive groups.
            let mut spec_groups: Vec<(&str, Vec<String>)> = Vec::new();
            for flag in node.spec.flags.iter().filter(|f| node.allows_flag(f.long)) {
                if let Some(group) = flag.group {
                    let pos = match spec_groups.iter().position(|(name, _)| *name == group) {
                        Some(pos) => pos,
                        None => {
                            spec_groups.push((group, Vec::new()));
                            spec_groups.len() - 1
                        }
                    };
                    spec_groups[pos].1.push(flag.long.to_string());
                }
            }
            let mut clap_groups: Vec<(String, Vec<String>)> = Vec::new();
            for group in sub.get_groups() {
                let id = group.get_id().to_string();
                if id.ends_with("Args") {
                    continue;
                }
                let mut members: Vec<String> = group.get_args().map(|a| a.to_string()).collect();
                members.sort();
                clap_groups.push((id, members));
            }
            assert_eq!(
                clap_groups.len(),
                spec_groups.len(),
                "{display} groups: {clap_groups:?} vs {spec_groups:?}"
            );
            for (name, mut members) in spec_groups {
                members.sort();
                let found = clap_groups
                    .iter()
                    .find(|(id, _)| id == name)
                    .unwrap_or_else(|| panic!("{display} missing clap group {name}"));
                assert_eq!(found.1, members, "{display} group {name} membership");
            }
        }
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

    #[test]
    fn rex_payloads_reject_force_off_setup() {
        // `status`/`unlink` payloads have no `force` field, so clap
        // rejects the flag at parse time; `setup` accepts it.
        let failure = parse(&argv(&["rex", "status", "--force"]))
            .err()
            .expect("status --force rejected");
        assert!(failure.diagnostic.message.contains("--force"));
        match parse(&argv(&["rex", "setup", "--force"])) {
            Ok(CliParse::Run {
                cmd:
                    Cmd::Rex {
                        cmd: generated::RexCmd::Setup(args),
                    },
                ..
            }) => assert!(args.force),
            _ => panic!("setup --force must parse"),
        }
    }
}
