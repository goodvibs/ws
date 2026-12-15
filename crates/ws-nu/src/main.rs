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
use ws_core::context::{Context, ENV_KEYS};
use ws_core::discovery;
use ws_core::error::WsError;
use ws_core::ops;
use ws_core::removal::{child_remove, remove_workspace, worktree_remove};
use ws_core::types::{ChildRmOutcome, RemovalOutcome, Workspace};
use ws_core::worktree::{worktree_add, WorktreeAddRequest};

struct WsPlugin;

impl Plugin for WsPlugin {
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
    fn commands(&self) -> Vec<Box<dyn nu_plugin::PluginCommand<Plugin = Self>>> {
        vec![
            Box::new(ListCmd),
            Box::new(InfoCmd),
            Box::new(PathCmd),
            Box::new(CreateCmd),
            Box::new(ChildAddCmd),
            Box::new(ChildRmCmd),
            Box::new(WorktreeAddCmd),
            Box::new(WorktreeRmCmd),
            Box::new(RmCmd),
            Box::new(StatusCmd),
            Box::new(DoctorCmd),
            Box::new(CompleteCmd),
        ]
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

fn positional_string(call: &EvaluatedCall, idx: usize) -> Option<String> {
    call.positional.get(idx).and_then(value_to_string)
}

fn named_string(call: &EvaluatedCall, name: &str) -> Option<String> {
    call.named
        .iter()
        .find(|(n, _)| n.item == name)
        .and_then(|(_, v)| v.as_ref())
        .and_then(value_to_string)
}

fn named_switch(call: &EvaluatedCall, name: &str) -> bool {
    match call.named.iter().find(|(n, _)| n.item == name) {
        None => false,
        Some((_, Some(Value::Bool { val, .. }))) => *val,
        Some((_, Some(_))) => true,
        Some((_, None)) => true,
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

fn map_outcome_removal(
    outcome: &RemovalOutcome,
    call: &EvaluatedCall,
) -> Result<Value, LabeledError> {
    match outcome {
        RemovalOutcome::Preview(p) => to_value(p, call.head),
        RemovalOutcome::Done(r) => to_value(r, call.head),
    }
}

fn target_completions(ctx: &Context) -> Vec<String> {
    let Ok(cfg) = ws_core::config::load_config(ctx) else {
        return Vec::new();
    };
    let Ok(all) = discovery::entries(ctx, &cfg, None) else {
        return Vec::new();
    };
    let dirs: Vec<_> = all
        .into_iter()
        .filter(|e| {
            std::fs::canonicalize(&e.entry)
                .map(|c| c.is_dir())
                .unwrap_or(false)
        })
        .collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for e in &dirs {
        *counts.entry(e.name.clone()).or_default() += 1;
    }
    let mut out: Vec<String> = Vec::new();
    for e in &dirs {
        if let Some(g) = &e.group {
            out.push(format!("{g}/{}", e.name));
        }
        if counts.get(&e.name).cloned().unwrap_or(0) == 1 {
            out.push(e.name.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn group_completions(ctx: &Context) -> Vec<String> {
    let Ok(cfg) = ws_core::config::load_config(ctx) else {
        return Vec::new();
    };
    let mut names = cfg.group_names();
    names.sort();
    names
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

/// Build a plugin `Signature` from the core command inventory entry.
fn build_signature(spec: &ws_core::command_spec::CommandSpec) -> Signature {
    let mut sig = Signature::build(spec.nu_name).input_output_type(
        Type::Nothing,
        match spec.output {
            ws_core::command_spec::OutputKind::Text => Type::String,
            ws_core::command_spec::OutputKind::Any => Type::Any,
        },
    );
    for p in spec.positionals {
        sig = if p.required {
            sig.required(p.name, SyntaxShape::String, p.description)
        } else {
            sig.optional(p.name, SyntaxShape::String, p.description)
        };
    }
    for f in spec.flags {
        if !f.nu {
            continue;
        }
        sig = if f.takes_value {
            sig.named(f.long, SyntaxShape::String, f.description, f.short)
        } else {
            sig.switch(f.long, f.description, f.short)
        };
    }
    sig
}

macro_rules! ws_command {
    ($name:ident, $cmd_name:expr, $body:expr) => {
        struct $name;
        impl SimplePluginCommand for $name {
            type Plugin = WsPlugin;
            fn name(&self) -> &str {
                $cmd_name
            }
            fn description(&self) -> &str {
                ws_core::command_spec::find_nu($cmd_name)
                    .expect("command in inventory")
                    .description
            }
            fn signature(&self) -> Signature {
                build_signature(
                    ws_core::command_spec::find_nu($cmd_name).expect("command in inventory"),
                )
            }
            fn run(
                &self,
                _plugin: &WsPlugin,
                engine: &EngineInterface,
                call: &EvaluatedCall,
                _input: &Value,
            ) -> Result<Value, LabeledError> {
                #[allow(clippy::redundant_closure_call)]
                $body(engine, call)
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
                match completion_kind(self.name()) {
                    Some("group") => Some(suggestions(group_completions(&ctx), span)),
                    Some("target") => Some(suggestions(target_completions(&ctx), span)),
                    _ => None,
                }
            }
        }
    };
}

fn completion_kind(cmd: &str) -> Option<&'static str> {
    // Commands whose first positional or --group accepts targets/groups.
    match cmd {
        "ws-core-list" | "ws-core-create" => Some("group"),
        "ws-core-info"
        | "ws-core-path"
        | "ws-core-child-add"
        | "ws-core-worktree-add"
        | "ws-core-worktree-rm"
        | "ws-core-rm"
        | "ws-core-status"
        | "ws-core-child-rm" => Some("target"),
        _ => None,
    }
}

ws_command!(
    ListCmd,
    "ws-core-list",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let rows = ops::list_workspaces(
            &ctx,
            named_string(call, "group").as_deref(),
            named_string(call, "kind").as_deref(),
        )
        .map_err(labeled)?;
        Ok(workspaces_value(&rows, call.head))
    }
);

ws_command!(
    InfoCmd,
    "ws-core-info",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let rec = ops::info(&ctx, positional_string(call, 0).as_deref()).map_err(labeled)?;
        Ok(workspace_value(&rec, call.head))
    }
);

ws_command!(
    PathCmd,
    "ws-core-path",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let p = ops::resolve_path(&ctx, positional_string(call, 0).as_deref()).map_err(labeled)?;
        let s = p.to_string_lossy().into_owned();
        Ok(Value::string(s, call.head))
    }
);

ws_command!(
    CreateCmd,
    "ws-core-create",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let name = positional_string(call, 0)
            .ok_or_else(|| LabeledError::new("missing required argument: name_or_path"))?;
        let rec = ops::create_workspace(
            &ctx,
            &name,
            named_string(call, "group").as_deref(),
            named_switch(call, "git"),
        )
        .map_err(labeled)?;
        Ok(workspace_value(&rec, call.head))
    }
);

ws_command!(
    ChildAddCmd,
    "ws-core-child-add",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let target = positional_string(call, 0)
            .ok_or_else(|| LabeledError::new("missing required argument: target"))?;
        let child = ops::child_add(
            &ctx,
            &target,
            named_string(call, "parent").as_deref(),
            named_switch(call, "owned"),
        )
        .map_err(labeled)?;
        to_value(&child, call.head)
    }
);

ws_command!(
    ChildRmCmd,
    "ws-core-child-rm",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let target = positional_string(call, 0)
            .ok_or_else(|| LabeledError::new("missing required argument: target"))?;
        let outcome = child_remove(
            &ctx,
            named_string(call, "parent").as_deref(),
            &target,
            named_switch(call, "delete"),
            named_switch(call, "force"),
            named_switch(call, "dry-run"),
        )
        .map_err(labeled)?;
        match &outcome {
            ChildRmOutcome::Preview(p) => to_value(p, call.head),
            ChildRmOutcome::Done(r) => to_value(r, call.head),
        }
    }
);

ws_command!(
    WorktreeAddCmd,
    "ws-core-worktree-add",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let branch = positional_string(call, 0)
            .ok_or_else(|| LabeledError::new("missing required argument: branch"))?;
        let rec = worktree_add(
            &ctx,
            WorktreeAddRequest {
                branch,
                repo: named_string(call, "repo"),
                base: named_string(call, "base"),
                dest: named_string(call, "dest"),
                parent: named_string(call, "parent"),
            },
        )
        .map_err(labeled)?;
        Ok(workspace_value(&rec, call.head))
    }
);

ws_command!(
    WorktreeRmCmd,
    "ws-core-worktree-rm",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let outcome = worktree_remove(
            &ctx,
            positional_string(call, 0).as_deref(),
            named_switch(call, "force"),
            named_switch(call, "dry-run"),
        )
        .map_err(labeled)?;
        map_outcome_removal(&outcome, call)
    }
);

ws_command!(
    RmCmd,
    "ws-core-rm",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let outcome = remove_workspace(
            &ctx,
            positional_string(call, 0).as_deref(),
            named_switch(call, "recursive"),
            named_switch(call, "force"),
            named_switch(call, "dry-run"),
        )
        .map_err(labeled)?;
        map_outcome_removal(&outcome, call)
    }
);

ws_command!(
    StatusCmd,
    "ws-core-status",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let rows =
            ops::workspace_status(&ctx, positional_string(call, 0).as_deref()).map_err(labeled)?;
        to_value(&rows, call.head)
    }
);

ws_command!(
    DoctorCmd,
    "ws-core-doctor",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let checks = ops::doctor(&ctx);
        to_value(&checks, call.head)
    }
);

ws_command!(
    CompleteCmd,
    "ws-core-complete",
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let kind = positional_string(call, 0).unwrap_or_default();
        let items: Vec<String> = match kind.as_str() {
            "groups" => group_completions(&ctx),
            "kinds" => ws_core::ops::KINDS
                .iter()
                .map(|k| (*k).to_string())
                .collect(),
            _ => target_completions(&ctx),
        };
        to_value(&items, call.head)
    }
);

fn main() {
    serve_plugin(&WsPlugin, MsgPackSerializer);
}
