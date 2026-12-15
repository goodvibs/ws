#![allow(deprecated)]
//! Native Nushell plugin for `ws`. Each command converts Nu arguments and
//! the call's engine environment into the same typed requests the CLI uses,
//! returns domain values natively (never via JSON round-trips of success
//! data), and maps errors to labeled errors carrying the stable domain
//! code plus a compact JSON details object in the help text.

use nu_plugin::{
    serve_plugin, EngineInterface, EvaluatedCall, MsgPackSerializer, Plugin, SimplePluginCommand,
};
use nu_protocol::{
    DynamicSuggestion, LabeledError, Record, Signature, Span, SyntaxShape, Type, Value,
};
use std::collections::HashMap;
use std::path::PathBuf;
use ws_core::command_spec::{OutputKind, SigMeta, SigShape};
use ws_core::context::{Context, ENV_KEYS};
use ws_core::discovery;
use ws_core::error::WsError;
use ws_core::parse::{HandleArgs, WsArgs, WsCommandMeta};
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
                    Box::new(GenericCmd::<$ty>(std::marker::PhantomData))
                        as Box<dyn nu_plugin::PluginCommand<Plugin = Self>>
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

/// Reduce one `EvaluatedCall` to the core-neutral [`CallValues`] the
/// generated argument parsers consume. This is the only per-call
/// conversion the plugin performs; extraction is no longer hand-written
/// per command.
fn call_values(call: &EvaluatedCall) -> ws_core::parse::CallValues {
    use ws_core::parse::CallValue;
    let convert = |v: &Value| -> CallValue {
        match v {
            Value::Bool { val, .. } => CallValue::Bool(*val),
            Value::String { val, .. } | Value::Glob { val, .. } => CallValue::Text(val.clone()),
            other => match other.coerce_string() {
                Ok(s) => CallValue::Text(s),
                Err(_) => CallValue::Present,
            },
        }
    };
    ws_core::parse::CallValues {
        positionals: call.positional.iter().map(|v| Some(convert(v))).collect(),
        named: call
            .named
            .iter()
            .map(|(n, v)| (n.item.clone(), v.as_ref().map(convert)))
            .collect(),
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

/// Typed conversion for `Workspace`: `modified` becomes a native Nu
/// datetime from the core datetime type, never by field-name inspection.
fn workspace_value(w: &Workspace, span: Span) -> Value {
    let string_or_nothing = |o: &Option<String>| -> Value {
        match o {
            Some(s) => Value::string(s.clone(), span),
            None => Value::nothing(span),
        }
    };
    let modified = match w.modified {
        Some(dt) => match chrono::DateTime::from_timestamp(dt.unix_timestamp(), dt.nanosecond()) {
            Some(d) => Value::date(d.fixed_offset(), span),
            None => Value::nothing(span),
        },
        None => Value::nothing(span),
    };
    let children = match &w.children {
        Some(list) => Value::list(
            list.iter()
                .map(|c| to_value(c, span).unwrap_or_else(|_| Value::nothing(span)))
                .collect(),
            span,
        ),
        None => Value::nothing(span),
    };
    let mut rec = Record::new();
    rec.push("name", Value::string(w.name.clone(), span));
    rec.push("entry", Value::string(w.entry.clone(), span));
    rec.push("path", Value::string(w.path.clone(), span));
    rec.push("group", string_or_nothing(&w.group));
    rec.push("kind", Value::string(w.kind.as_str(), span));
    rec.push("modified", modified);
    rec.push("children", children);
    rec.push("manifest_error", string_or_nothing(&w.manifest_error));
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

/// Build a plugin `Signature` from the generated metadata for one command.
fn build_signature(meta: &SigMeta) -> Signature {
    let shape = |s: SigShape| match s {
        SigShape::Path => SyntaxShape::Filepath,
        SigShape::Str => SyntaxShape::String,
    };
    let mut sig = Signature::build(meta.name).input_output_type(
        Type::Nothing,
        match meta.output {
            OutputKind::Text => Type::String,
            OutputKind::Any => Type::Any,
        },
    );
    for p in meta.positionals {
        sig = if p.required {
            sig.required(p.name, shape(p.shape), p.description)
        } else {
            sig.optional(p.name, shape(p.shape), p.description)
        };
    }
    for f in meta.flags {
        sig = if f.takes_value {
            sig.named(f.long, shape(f.shape), f.description, f.short)
        } else {
            sig.switch(f.long, f.description, f.short)
        };
    }
    sig
}

/// The one plugin command implementation: every registered command is
/// this generic instantiation over its typed args struct.
struct GenericCmd<A>(std::marker::PhantomData<A>);

impl<A> SimplePluginCommand for GenericCmd<A>
where
    A: WsArgs + HandleArgs + WsCommandMeta + 'static + Sync,
{
    type Plugin = WsPlugin;

    fn name(&self) -> &str {
        A::SIGMETA.name
    }

    fn description(&self) -> &str {
        A::SIGMETA.description
    }

    fn signature(&self) -> Signature {
        build_signature(&A::SIGMETA)
    }

    fn run(
        &self,
        _plugin: &WsPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        _input: &Value,
    ) -> Result<Value, LabeledError> {
        let ctx = context(engine);
        let args = A::from_values(&call_values(call)).map_err(labeled)?;
        let outcome = args.handle(&ctx).map_err(labeled)?;
        outcome_value(&outcome, call.head)
    }

    fn get_dynamic_completion(
        &self,
        _plugin: &WsPlugin,
        engine: &EngineInterface,
        call: nu_plugin::DynamicCompletionCall,
        _arg_type: nu_protocol::engine::ArgType<'_>,
        _marker: nu_protocol::engine::ExperimentalMarker,
    ) -> Option<Vec<DynamicSuggestion>> {
        let ctx = context(engine);
        let span = call.call.head;
        match completion_kind(&A::SIGMETA) {
            Some("group") => Some(suggestions(discovery::group_completions(&ctx), span)),
            Some("target") => Some(suggestions(discovery::target_completions(&ctx), span)),
            _ => None,
        }
    }
}

/// Which completion source a command draws from, derived from its
/// generated completion annotations: a `groups` source anywhere makes it
/// group-completing; otherwise a `targets` source makes it
/// target-completing.
fn completion_kind(meta: &SigMeta) -> Option<&'static str> {
    let mut has_targets = false;
    for c in meta
        .positionals
        .iter()
        .filter_map(|p| p.completion)
        .chain(meta.flags.iter().filter_map(|f| f.completion))
    {
        match c {
            "groups" => return Some("group"),
            "targets" => has_targets = true,
            _ => {}
        }
    }
    if has_targets {
        Some("target")
    } else {
        None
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
