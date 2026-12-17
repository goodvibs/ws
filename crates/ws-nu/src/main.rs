//! Native Nushell plugin for `ws`. Each command converts Nu arguments and
//! the call's engine environment into the same typed requests the CLI uses,
//! returns domain values natively (never via JSON round-trips of success
//! data), and maps errors to labeled errors carrying the stable domain
//! code plus a compact JSON details object in the help text.

use nu_bridge::{CompletionArg, SigMeta};
use nu_plugin::{serve_plugin, EngineInterface, MsgPackSerializer, Plugin};
use nu_protocol::{DynamicSuggestion, LabeledError, Span, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use ws_commands::Outcome;
use ws_core::context::{Context, ENV_KEYS};
use ws_core::discovery;
use ws_core::error::WsError;
use ws_core::types::{ChildRmOutcome, RemovalOutcome};

mod value_ser;

struct WsPlugin;

impl Plugin for WsPlugin {
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
    fn commands(&self) -> Vec<Box<dyn nu_plugin::PluginCommand<Plugin = Self>>> {
        macro_rules! register {
            ($($ty:path => $handler:path, $ret:expr),+ $(,)?) => {
                vec![$(
                    nu_bridge::cmd::<$ty, _, _, _, _>(
                        &HOOKS,
                        ws_commands::command_spec::PLUGIN_PREFIX,
                    )
                ),*]
            };
        }
        ws_commands::command_inventory!(register)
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

fn suggestions(items: Vec<String>, span: Span) -> Vec<DynamicSuggestion> {
    items
        .into_iter()
        .map(|item| DynamicSuggestion {
            value: item,
            span: Some(span),
            ..DynamicSuggestion::default()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Commands

/// The `ws` glue for the bridge's generic plugin command, supplied as
/// explicit hooks: per-call context from the engine, domain errors as
/// labeled errors, erased outcomes as native values, and discovery-
/// driven completions keyed by the generated completion annotations.
static HOOKS: nu_bridge::Hooks<Context, WsError, Outcome> = nu_bridge::Hooks {
    build_ctx: context,
    bridge_error: ws_commands::diagnostic::bridge_error,
    map_error: labeled,
    render: outcome_value,
    complete: complete_args,
};

fn complete_args(
    meta: &SigMeta,
    ctx: &Context,
    span: Span,
    target: &CompletionArg,
) -> Option<Vec<DynamicSuggestion>> {
    // Per-argument dispatch: the completion key declared on the exact
    // argument being completed selects the suggestion source.
    let key = match target {
        CompletionArg::Positional(i) => meta.positionals.get(*i).and_then(|p| p.completion),
        CompletionArg::Flag(name) => meta
            .flags
            .iter()
            .find(|f| f.long == name.as_str())
            .and_then(|f| f.completion),
    };
    // The declared key parses into the core `CompletionKind`
    // vocabulary (the same parse codegen resolves through
    // `completion_tag`); unknown keys fail descriptor validation
    // at generation time (see command_spec tests), never silently
    // here. Kinds are completed by the shell wrappers via
    // `ws complete kinds`.
    match key.and_then(|k| k.parse::<ws_core::types::CompletionKind>().ok()) {
        Some(ws_core::types::CompletionKind::Groups) => {
            Some(suggestions(discovery::group_completions(ctx), span))
        }
        Some(ws_core::types::CompletionKind::Targets) => {
            Some(suggestions(discovery::target_completions(ctx), span))
        }
        _ => None,
    }
}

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
        // struct declaration order (pinned here independently —
        // the CLI field table moved to ws-cli), `modified` is a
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
