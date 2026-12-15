#![allow(deprecated)]
//! Native Nushell plugin for `ws`. Each command converts Nu arguments and
//! the call's engine environment into the same typed requests the CLI uses,
//! returns domain values natively (never via JSON round-trips of success
//! data), and maps errors to labeled errors carrying the stable domain
//! code plus a compact JSON details object in the help text.

use nu_bridge::{CompletionArg, SigMeta};
use nu_plugin::{serve_plugin, EngineInterface, MsgPackSerializer, Plugin};
use nu_protocol::{DynamicSuggestion, LabeledError, Record, Span, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use ws_core::context::{Context, ENV_KEYS};
use ws_core::discovery;
use ws_core::error::WsError;
use ws_core::types::{ChildRmOutcome, Outcome, RemovalOutcome, Workspace};

struct WsPlugin;

impl Plugin for WsPlugin {
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
    fn commands(&self) -> Vec<Box<dyn nu_plugin::PluginCommand<Plugin = Self>>> {
        macro_rules! register {
            ($($ty:path),+ $(,)?) => {
                vec![$(
                    nu_bridge::cmd::<$ty, _, _, _, _>(
                        &HOOKS,
                        ws_core::command_spec::PLUGIN_PREFIX,
                    )
                ),*]
            };
        }
        ws_core::command_types!(register)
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
/// the help text (the same rendering the CLI diagnostic and Lua use).
fn labeled(e: WsError) -> LabeledError {
    let help = if matches!(e.details, ws_core::error::Details::Empty) {
        None
    } else {
        Some(serde_json::to_string(&e.details_value()).unwrap_or_default())
    };
    LabeledError {
        msg: e.message.clone(),
        code: Some(e.code.clone()),
        help,
        ..Default::default()
    }
}

fn json_to_value(v: &serde_json::Value, span: Span) -> Value {
    match v {
        serde_json::Value::Null => Value::nothing(span),
        serde_json::Value::Bool(b) => Value::bool(*b, span),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::int(i, span)
            } else if let Some(u) = n.as_u64() {
                Value::int(i64::try_from(u).unwrap_or(i64::MAX), span)
            } else if let Some(f) = n.as_f64() {
                Value::float(f, span)
            } else {
                Value::nothing(span)
            }
        }
        serde_json::Value::String(s) => Value::string(s.clone(), span),
        serde_json::Value::Array(items) => {
            Value::list(items.iter().map(|i| json_to_value(i, span)).collect(), span)
        }
        serde_json::Value::Object(map) => {
            let mut rec = Record::new();
            for (k, val) in map {
                rec.push(k.clone(), json_to_value(val, span));
            }
            Value::record(rec, span)
        }
    }
}

/// Typed conversion for `Workspace` by iterating the core display
/// table: `modified` becomes a native Nu datetime from the core
/// datetime type (the one hand-written conversion seam); children keep
/// the generic serde conversion (`Child` has no table).
fn workspace_value(w: &Workspace, span: Span) -> Value {
    let mut rec = Record::new();
    for f in ws_core::types::WORKSPACE_FIELDS {
        let value = match (f.get)(w) {
            ws_core::types::FieldValue::Text(s) => Value::string(s, span),
            ws_core::types::FieldValue::Nothing => Value::nothing(span),
            ws_core::types::FieldValue::DateTime(Some(dt)) => {
                match chrono::DateTime::from_timestamp(dt.unix_timestamp(), dt.nanosecond()) {
                    Some(d) => Value::date(d.fixed_offset(), span),
                    None => Value::nothing(span),
                }
            }
            ws_core::types::FieldValue::DateTime(None) => Value::nothing(span),
            ws_core::types::FieldValue::Children(Some(list)) => Value::list(
                list.iter()
                    .map(|c| to_value(c, span).unwrap_or_else(|_| Value::nothing(span)))
                    .collect(),
                span,
            ),
            ws_core::types::FieldValue::Children(None) => Value::nothing(span),
        };
        rec.push(f.name, value);
    }
    Value::record(rec, span)
}

fn workspaces_value(rows: &[Workspace], span: Span) -> Value {
    Value::list(
        rows.iter().map(|w| workspace_value(w, span)).collect(),
        span,
    )
}

fn to_value<T: serde::Serialize>(v: &T, span: Span) -> Result<Value, LabeledError> {
    let json = serde_json::to_value(v)
        .map_err(|e| LabeledError::new(format!("could not serialize result: {e}")))?;
    Ok(json_to_value(&json, span))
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
    match key {
        Some("groups") => Some(suggestions(discovery::group_completions(ctx), span)),
        Some("targets") => Some(suggestions(discovery::target_completions(ctx), span)),
        _ => None,
    }
}

/// Render one erased handler outcome as native Nushell values.
fn outcome_value(outcome: &Outcome, span: Span) -> Result<Value, LabeledError> {
    match outcome {
        Outcome::Workspaces(rows) => Ok(workspaces_value(rows, span)),
        Outcome::Workspace(rec) => Ok(workspace_value(rec, span)),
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
