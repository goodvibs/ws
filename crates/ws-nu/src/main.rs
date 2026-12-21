//! Native Nushell plugin for `ws`. Each command converts Nu arguments and
//! the call's engine environment into the same typed requests the CLI uses,
//! returns domain values natively (never via JSON round-trips of success
//! data), and maps errors to labeled errors carrying the stable domain
//! code plus a compact JSON details object in the help text.

use nu_plugin::{serve_plugin, EngineInterface, MsgPackSerializer, Plugin};
use nu_protocol::{LabeledError, Span, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use ws_commands::Outcome;
use ws_core::context::{Context, ENV_KEYS};
use ws_core::error::WsError;
use ws_core::types::{ChildRmOutcome, RemovalOutcome};

mod value_ser;

struct WsPlugin;

// Generated at build time by `build.rs` (`nu-bridge-build`
// inspecting the clap tree): one const leaf per clap subcommand,
// carrying its Nushell signature metadata and argument plan.
include!(concat!(env!("OUT_DIR"), "/nu_commands.rs"));

fn dispatch(ctx: &Context, cli: ws_commands::cli::Cli) -> Result<Outcome, WsError> {
    ws_commands::cli_parse::execute(ctx, &cli.cmd)
}

impl Plugin for WsPlugin {
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
    fn commands(&self) -> Vec<Box<dyn nu_plugin::PluginCommand<Plugin = Self>>> {
        nu_bridge::clap_parser_commands::<ws_commands::cli::Cli, _, _, _, _>(
            COMMANDS,
            &HOOKS,
            ws_commands::cli::PLUGIN_PREFIX,
            dispatch,
        )
    }
}

// ---------------------------------------------------------------------------
// Helpers

fn context(engine: &EngineInterface) -> Context {
    // Collect exactly the keys core selection reads; engine env wins over
    // process env (per-call `with-env` must be visible).
    let mut env: HashMap<String, String> = HashMap::new();
    for &key in ENV_KEYS {
        let from_engine = engine
            .get_env_var(key)
            .ok()
            .flatten()
            .and_then(|v| value_to_string(&v));
        let value = from_engine.or_else(|| std::env::var(key).ok());
        if let Some(v) = value {
            env.insert(key.to_string(), v);
        }
    }
    // The call's current directory comes from the engine (per call), never
    // from this process's cwd or startup environment.
    let cwd = engine
        .get_current_dir()
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    Context::from_env_pairs(cwd, env)
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String { val, .. } => Some(val.clone()),
        Value::Glob { val, .. } => Some(val.clone()),
        _ => v.coerce_string().ok(),
    }
}

/// Render a domain error as a Nu labeled error: the stable `code` stays
/// machine-readable, and the structured details ride along as JSON in
/// the help text (the same shared diagnostic projection the CLI
/// serializes and Lua consumes).
/// Parse/argv failures are usage failures: same labeled shape as
/// a handler's `WsError::usage`, so Nu callers see one code space.
fn usage_labeled(msg: String) -> LabeledError {
    labeled(WsError::usage(msg))
}

fn labeled(e: WsError) -> LabeledError {
    let diag = ws_commands::diagnostic::Diagnostic::from_error(&e);
    let help = if diag.details == serde_json::json!({}) {
        None
    } else {
        Some(serde_json::to_string(&diag.details).unwrap_or_default())
    };
    LabeledError {
        msg: diag.message,
        code: Some(diag.code.as_str().to_string()),
        help,
        ..Default::default()
    }
}

fn to_value<T: serde::Serialize>(v: &T, span: Span) -> Result<Value, LabeledError> {
    value_ser::to_value(v, span)
        .map_err(|e| LabeledError::new(format!("could not serialize result: {e}")))
}

// ---------------------------------------------------------------------------
// Commands

/// The `ws` glue for the bridge's generic plugin command, supplied as
/// explicit hooks: per-call context from the engine, domain errors as
/// labeled errors, erased outcomes as native values.
static HOOKS: nu_bridge::Hooks<Context, WsError, Outcome> = nu_bridge::Hooks {
    build_ctx: context,
    map_error: labeled,
    usage_error: usage_labeled,
    render: outcome_value,
};

/// Render one erased handler outcome as native Nushell values.
fn outcome_value(outcome: &Outcome, span: Span) -> Result<Value, LabeledError> {
    match outcome {
        // Workspaces go through generic serde: field order is the
        // struct declaration order, and `Timestamp` emits a native
        // date via the value serializer's marker interception.
        Outcome::Workspaces(rows) => to_value(rows, span),
        Outcome::Workspace(rec) => to_value(rec, span),
        Outcome::Child(child) => to_value(child, span),
        Outcome::Text(text) => Ok(Value::string(text.clone(), span)),
        Outcome::Statuses(rows) => to_value(rows, span),
        Outcome::Checks(checks) => to_value(checks, span),
        Outcome::Removal(outcome) => match outcome {
            RemovalOutcome::Preview(pr) => to_value(pr, span),
            RemovalOutcome::Done(r) => to_value(r, span),
        },
        Outcome::ChildRm(outcome) => match outcome {
            ChildRmOutcome::Preview(pr) => to_value(pr, span),
            ChildRmOutcome::Done(r) => to_value(r, span),
        },
        Outcome::Completions(items) => to_value(items, span),
    }
}

fn main() {
    serve_plugin(&WsPlugin, MsgPackSerializer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_core::types::{Child, Kind, Workspace};

    #[test]
    fn workspace_value_has_all_keys_native_date_and_children() {
        // Generic-serde rendering: field order is the `Workspace`
        // struct declaration order (pinned here independently of
        // the CLI's destructuring renderer), `modified` is a
        // native date (not a string) via the Timestamp marker,
        // absent optionals are nothing, and children render as a
        // list of records.
        let dt = time::OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let w = Workspace {
            name: "ws1".to_string(),
            entry: "/entry/ws1".to_string(),
            path: "/ws1".to_string(),
            group: None,
            kind: Kind::Repo,
            modified: Some(ws_core::types::Timestamp(dt)),
            children: Some(vec![Child {
                name: "c1".to_string(),
                path: "/ws1/c1".to_string(),
                raw_path: "c1".to_string(),
                owned: true,
                kind: Kind::Default,
                missing: false,
            }]),
            manifest_error: None,
        };
        let span = Span::new(0, 0);
        let v = to_value(&w, span).unwrap();
        let rec = match &v {
            Value::Record { val, .. } => val,
            other => panic!("expected record, got {other:?}"),
        };
        let keys: Vec<&str> = rec.iter().map(|(k, _)| k.as_str()).collect();
        let want: Vec<&str> = vec![
            "name",
            "entry",
            "path",
            "group",
            "kind",
            "modified",
            "children",
            "manifest_error",
        ];
        assert_eq!(keys, want);
        assert!(
            matches!(rec.get("modified"), Some(Value::Date { .. })),
            "modified must be a native date"
        );
        assert_eq!(rec.get("group"), Some(&Value::nothing(span)));
        assert_eq!(rec.get("manifest_error"), Some(&Value::nothing(span)));
        match rec.get("children") {
            Some(Value::List { vals, .. }) => assert_eq!(vals.len(), 1),
            other => panic!("expected children list, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod parity_tests {
    //! The dual-parser agreement corpus, re-pointed at the
    //! compile-time bridge: each case builds a Nushell-shaped call
    //! (positionals + named values as `EvaluatedCall` carries
    //! them), reconstructs a clap argv from the generated plan,
    //! parses it with the real clap tree, and compares the typed
    //! root struct against parsing the equivalent CLI argv
    //! directly. Rejection cases pin that bad calls fail through
    //! clap with the CLI's own diagnostics.

    use super::COMMANDS;
    use clap::{CommandFactory, Parser};
    use nu_protocol::{Span, Value};
    use ws_commands::cli::{Cli, Cmd};

    fn sp() -> Span {
        Span::new(0, 0)
    }
    fn s(v: &str) -> Value {
        Value::string(v, sp())
    }
    fn b(v: bool) -> Value {
        Value::bool(v, sp())
    }
    fn nothing() -> Value {
        Value::nothing(sp())
    }

    fn leaf(slug: &str) -> &'static nu_bridge::ClapLeaf {
        COMMANDS
            .iter()
            .find(|l| l.sig.name == slug)
            .unwrap_or_else(|| panic!("no generated leaf {slug}"))
    }

    fn reconstruct(
        slug: &str,
        positional: &[Value],
        named: &[(&str, Value)],
    ) -> Result<Vec<String>, String> {
        let leaf = leaf(slug);
        let named: Vec<(String, Option<Value>)> = named
            .iter()
            .map(|(n, v)| (n.to_string(), Some(v.clone())))
            .collect();
        nu_bridge::argv_from_call(&leaf.plan, "ws", leaf.path, positional, &named, &|_| None).map(
            |argv| {
                argv.iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect()
            },
        )
    }

    fn parse_argv(argv: &[String]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(argv.iter().cloned())
    }

    fn agree(slug: &str, positional: &[Value], named: &[(&str, Value)], cli_tail: &[&str]) {
        let argv = reconstruct(slug, positional, named)
            .unwrap_or_else(|e| panic!("{slug}: reconstruction failed: {e}"));
        let via_nu = parse_argv(&argv)
            .unwrap_or_else(|e| panic!("{slug}: reconstructed argv must parse: {e}"));
        let direct_argv: Vec<String> = std::iter::once("ws".to_string())
            .chain(cli_tail.iter().map(|s| s.to_string()))
            .collect();
        let direct =
            parse_argv(&direct_argv).unwrap_or_else(|e| panic!("{slug}: CLI argv must parse: {e}"));
        assert_eq!(via_nu, direct, "{slug}: parsers disagree");
    }

    #[test]
    fn both_parsers_agree() {
        agree(
            "list",
            &[s("work")],
            &[("kind", s("repo"))],
            &["list", "work", "--kind", "repo"],
        );
        agree("info", &[s("work:w1")], &[], &["info", "work:w1"]);
        agree("path", &[], &[], &["path"]);
        agree(
            "create",
            &[s("new-ws")],
            &[("group", s("work")), ("git", b(true))],
            &["create", "new-ws", "--group", "work", "--git"],
        );
        agree(
            "child-add",
            &[s("kid")],
            &[("parent", s("p1")), ("owned", b(true))],
            &["child", "add", "kid", "--parent", "p1", "--owned"],
        );
        agree(
            "child-rm",
            &[s("kid")],
            &[("force", b(true)), ("dry-run", b(true))],
            &["child", "rm", "kid", "--force", "--dry-run"],
        );
        agree(
            "worktree-add",
            &[s("feat")],
            &[
                ("repo", s("r1")),
                ("base", s("main")),
                ("dest", s("/tmp/wt")),
            ],
            &[
                "worktree", "add", "feat", "--repo", "r1", "--base", "main", "--dest", "/tmp/wt",
            ],
        );
        agree(
            "worktree-rm",
            &[s("wt1")],
            &[("force", b(true))],
            &["worktree", "rm", "wt1", "-f"],
        );
        agree(
            "rm",
            &[s("ws1")],
            &[("recursive", b(true)), ("dry-run", b(true))],
            &["rm", "ws1", "--recursive", "--dry-run"],
        );
        agree("status", &[], &[], &["status"]);
        agree("doctor", &[], &[], &["doctor"]);
        agree("complete", &[s("targets")], &[], &["complete", "targets"]);
    }

    /// The `mod.nu` wrappers forward every declared argument
    /// unconditionally (`--flag=$var`, `$pos`); `false` switches,
    /// `nothing` options, and trailing `nothing` positionals must
    /// round-trip to absence, proving the same typed struct.
    #[test]
    fn wrapper_forwarding_of_absent_values_agrees() {
        agree("list", &[nothing()], &[("kind", nothing())], &["list"]);
        agree(
            "create",
            &[s("new-ws")],
            &[("group", nothing()), ("git", b(false))],
            &["create", "new-ws"],
        );
        agree(
            "rm",
            &[s("ws1")],
            &[("force", b(false)), ("dry-run", b(true))],
            &["rm", "ws1", "--dry-run"],
        );
    }

    fn expect_parse_err(slug: &str, positional: &[Value], named: &[(&str, Value)]) -> String {
        let argv = reconstruct(slug, positional, named).expect("reconstruction");
        match parse_argv(&argv) {
            Ok(cli) => panic!("{slug}: must be rejected, parsed as {cli:?}"),
            Err(e) => e.render().to_string(),
        }
    }

    #[test]
    fn bad_calls_are_rejected_by_clap() {
        // Typed conversion failures surface from clap's own value
        // parsers, identically worded to the CLI.
        let msg = expect_parse_err("list", &[], &[("kind", s("bogus"))]);
        assert!(msg.contains("invalid kind 'bogus'"), "{msg}");
        let msg = expect_parse_err("complete", &[s("bogus")], &[]);
        assert!(msg.contains("bogus"), "{msg}");
        // Missing required positional (`create` name).
        let msg = expect_parse_err("create", &[], &[]);
        assert!(msg.contains("NAME_OR_PATH"), "{msg}");
        // Mutual-exclusion group: `dest` + `parent` together.
        let msg = expect_parse_err(
            "worktree-add",
            &[s("feat")],
            &[("dest", s("/d")), ("parent", s("p"))],
        );
        assert!(msg.contains("--dest") && msg.contains("--parent"), "{msg}");
        // Extra positionals cannot even be reconstructed.
        let err = reconstruct("info", &[s("a"), s("b")], &[]).unwrap_err();
        assert!(err.contains("too many"), "{err}");
    }

    #[test]
    fn rm_without_target_still_parses_for_the_handler() {
        // `rm`'s target is parser-optional by design: the handler
        // owns the diagnostic.
        let argv = reconstruct("rm", &[nothing()], &[]).expect("reconstruction");
        let cli = parse_argv(&argv).expect("bare rm parses");
        match cli.cmd {
            Cmd::Rm(a) => assert_eq!(a.target, None),
            other => panic!("expected rm, got {other:?}"),
        }
    }

    #[test]
    fn overlay_excluded_flags_never_reach_argv() {
        // `path --pick`/`--lenient` are CLI-only (overlay): even a
        // hypothetical call carrying them cannot smuggle them into
        // the reconstructed argv.
        let argv = reconstruct(
            "path",
            &[s("x")],
            &[("pick", b(true)), ("lenient", b(true))],
        )
        .expect("reconstruction");
        assert!(
            !argv
                .iter()
                .any(|a| a.contains("pick") || a.contains("lenient")),
            "{argv:?}"
        );
        // The global `--json` is likewise absent from every plan.
        for leaf in COMMANDS {
            assert!(
                !leaf.plan.args.iter().any(|a| matches!(
                    a,
                    nu_bridge::PlanArg::Flag { nu_name, .. } if *nu_name == "json"
                )),
                "{} plan must exclude global --json",
                leaf.sig.name
            );
        }
    }

    /// The generated tables and the clap tree describe the same
    /// leaves: walk the built `Cli` command independently and
    /// compare paths (the inspector emits one leaf per clap leaf;
    /// this pins the wiring in `build.rs`).
    #[test]
    fn generated_tables_cover_clap_leaves() {
        fn walk(cmd: &clap::Command, path: &mut Vec<String>, leaves: &mut Vec<String>) {
            for sub in cmd.get_subcommands() {
                if sub.get_name() == "help" {
                    continue;
                }
                path.push(sub.get_name().to_string());
                let interior = sub.get_subcommands().any(|s| s.get_name() != "help");
                if interior {
                    walk(sub, path, leaves);
                } else {
                    leaves.push(path.join(" "));
                }
                path.pop();
            }
        }
        let mut cmd = Cli::command();
        cmd.build();
        let mut walked: Vec<String> = Vec::new();
        walk(&cmd, &mut Vec::new(), &mut walked);
        let mut generated: Vec<String> = COMMANDS.iter().map(|l| l.path.join(" ")).collect();
        walked.sort();
        generated.sort();
        assert_eq!(walked, generated);
    }
}
