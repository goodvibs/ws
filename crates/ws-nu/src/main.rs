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
use ws_core::context::Context;
use ws_core::discovery;
use ws_core::error::WsError;
use ws_core::ops;
use ws_core::removal::{child_remove, remove_workspace, worktree_remove};
use ws_core::types::{ChildRmOutcome, RemovalOutcome};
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
    let mut env: HashMap<String, String> = HashMap::new();
    for key in [
        "HOME",
        "WS_CONFIG",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "PATH",
    ] {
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
        .or_else(|| {
            env.get("PWD")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        })
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    Context::from_env_map(cwd, env)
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

fn labeled(e: WsError) -> LabeledError {
    let help = if e.details == serde_json::json!({}) {
        None
    } else {
        Some(serde_json::to_string(&e.details).unwrap_or_default())
    };
    LabeledError {
        msg: e.message.clone(),
        code: Some(e.code.clone()),
        help,
        ..Default::default()
    }
}

fn json_to_value(v: &serde_json::Value, span: Span, key: Option<&str>) -> Value {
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
        serde_json::Value::String(s) => {
            if key == Some("modified") {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
                    return Value::date(dt, span);
                }
            }
            Value::string(s.clone(), span)
        }
        serde_json::Value::Array(items) => Value::list(
            items.iter().map(|i| json_to_value(i, span, None)).collect(),
            span,
        ),
        serde_json::Value::Object(map) => {
            let mut rec = Record::new();
            for (k, val) in map {
                rec.push(k.clone(), json_to_value(val, span, Some(k)));
            }
            Value::record(rec, span)
        }
    }
}

fn to_value<T: serde::Serialize>(v: &T, span: Span) -> Result<Value, LabeledError> {
    let json = serde_json::to_value(v)
        .map_err(|e| LabeledError::new(format!("could not serialize result: {e}")))?;
    Ok(json_to_value(&json, span, None))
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

macro_rules! ws_command {
    ($name:ident, $cmd_name:expr, $desc:expr, $sig:ident, $body:expr) => {
        struct $name;
        impl SimplePluginCommand for $name {
            type Plugin = WsPlugin;
            fn name(&self) -> &str {
                $cmd_name
            }
            fn description(&self) -> &str {
                $desc
            }
            fn signature(&self) -> Signature {
                $sig(self.name())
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

fn sig_list(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .named(
            "group",
            SyntaxShape::String,
            "Filter by configured group name",
            Some('g'),
        )
        .named(
            "kind",
            SyntaxShape::String,
            "Filter by kind (default, repo, worktree)",
            Some('k'),
        )
}
ws_command!(
    ListCmd,
    "ws-core-list",
    "List discovered workspaces",
    sig_list,
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let rows = ops::list_workspaces(
            &ctx,
            named_string(call, "group").as_deref(),
            named_string(call, "kind").as_deref(),
        )
        .map_err(labeled)?;
        to_value(&rows, call.head)
    }
);

fn sig_info(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .optional(
            "target",
            SyntaxShape::String,
            "Workspace target (defaults to PWD)",
        )
}
ws_command!(
    InfoCmd,
    "ws-core-info",
    "Inspect a workspace and its children",
    sig_info,
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let rec = ops::info(&ctx, positional_string(call, 0).as_deref()).map_err(labeled)?;
        to_value(&rec, call.head)
    }
);

fn sig_path(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::String)
        .optional(
            "target",
            SyntaxShape::String,
            "Workspace target (defaults to PWD)",
        )
}
ws_command!(
    PathCmd,
    "ws-core-path",
    "Resolve a workspace target to its canonical path",
    sig_path,
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let p = ops::resolve_path(&ctx, positional_string(call, 0).as_deref()).map_err(labeled)?;
        let s = p.to_string_lossy().into_owned();
        Ok(Value::string(s, call.head))
    }
);

fn sig_create(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .required(
            "name_or_path",
            SyntaxShape::String,
            "Directory name (with --group) or path",
        )
        .named(
            "group",
            SyntaxShape::String,
            "Create inside a configured group",
            Some('g'),
        )
        .switch("git", "Initialize a git repository", None)
}
ws_command!(
    CreateCmd,
    "ws-core-create",
    "Create a new workspace directory",
    sig_create,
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
        to_value(&rec, call.head)
    }
);

fn sig_child_add(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .required("target", SyntaxShape::String, "Child workspace target")
        .named(
            "parent",
            SyntaxShape::String,
            "Parent workspace (defaults to PWD)",
            Some('p'),
        )
        .switch("owned", "Mark child as owned by parent workspace", None)
}
ws_command!(
    ChildAddCmd,
    "ws-core-child-add",
    "Attach an existing directory as a child",
    sig_child_add,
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

fn sig_child_rm(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .required(
            "target",
            SyntaxShape::String,
            "Child path, relative path, or name",
        )
        .named(
            "parent",
            SyntaxShape::String,
            "Parent workspace (defaults to PWD)",
            Some('p'),
        )
        .switch(
            "delete",
            "Also remove the child directory on disk (owned only)",
            None,
        )
        .switch(
            "force",
            "Force removal of a dirty worktree or git repository",
            Some('f'),
        )
        .switch(
            "dry-run",
            "Preview the removal without mutating anything",
            None,
        )
}
ws_command!(
    ChildRmCmd,
    "ws-core-child-rm",
    "Detach (and optionally delete) a child workspace",
    sig_child_rm,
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

fn sig_worktree_add(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .required(
            "branch",
            SyntaxShape::String,
            "Branch name to check out or create",
        )
        .named(
            "repo",
            SyntaxShape::String,
            "Source repository (defaults to PWD)",
            Some('r'),
        )
        .named(
            "base",
            SyntaxShape::String,
            "Base ref for new branches",
            Some('b'),
        )
        .named(
            "dest",
            SyntaxShape::String,
            "Explicit destination directory",
            Some('d'),
        )
        .named(
            "parent",
            SyntaxShape::String,
            "Parent workspace to place worktree inside and register owned",
            Some('p'),
        )
}
ws_command!(
    WorktreeAddCmd,
    "ws-core-worktree-add",
    "Create a linked git worktree",
    sig_worktree_add,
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
        to_value(&rec, call.head)
    }
);

fn sig_worktree_rm(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .optional(
            "target",
            SyntaxShape::String,
            "Worktree target (defaults to PWD)",
        )
        .switch("force", "Remove even with uncommitted changes", Some('f'))
        .switch(
            "dry-run",
            "Preview the removal without mutating anything",
            None,
        )
}
ws_command!(
    WorktreeRmCmd,
    "ws-core-worktree-rm",
    "Remove a linked git worktree (branch kept)",
    sig_worktree_rm,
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

fn sig_rm(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .optional(
            "target",
            SyntaxShape::String,
            "Workspace target (defaults to PWD)",
        )
        .switch(
            "recursive",
            "Remove owned children before the workspace",
            Some('r'),
        )
        .switch(
            "force",
            "Force removal of dirty worktrees or git repositories",
            Some('f'),
        )
        .switch(
            "dry-run",
            "Preview the removal without mutating anything",
            None,
        )
}
ws_command!(
    RmCmd,
    "ws-core-rm",
    "Remove a workspace with child and repository guardrails",
    sig_rm,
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

fn sig_status(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .optional(
            "target",
            SyntaxShape::String,
            "Workspace target (defaults to PWD)",
        )
}
ws_command!(
    StatusCmd,
    "ws-core-status",
    "Show structured git status for a workspace and children",
    sig_status,
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let rows =
            ops::workspace_status(&ctx, positional_string(call, 0).as_deref()).map_err(labeled)?;
        to_value(&rows, call.head)
    }
);

fn sig_doctor(name: &str) -> Signature {
    Signature::build(name).input_output_type(Type::Nothing, Type::Any)
}
ws_command!(
    DoctorCmd,
    "ws-core-doctor",
    "Run health checks on configuration and workspaces",
    sig_doctor,
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let checks = ops::doctor(&ctx);
        to_value(&checks, call.head)
    }
);

fn sig_complete(name: &str) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Nothing, Type::Any)
        .required(
            "kind",
            SyntaxShape::String,
            "Completion kind: targets, groups, or kinds",
        )
}
ws_command!(
    CompleteCmd,
    "ws-core-complete",
    "Completion data for ws wrappers",
    sig_complete,
    |engine: &EngineInterface, call: &EvaluatedCall| {
        let ctx = context(engine);
        let kind = positional_string(call, 0).unwrap_or_default();
        let items: Vec<String> = match kind.as_str() {
            "groups" => group_completions(&ctx),
            "kinds" => vec!["default".into(), "repo".into(), "worktree".into()],
            _ => target_completions(&ctx),
        };
        to_value(&items, call.head)
    }
);

fn main() {
    serve_plugin(&WsPlugin, MsgPackSerializer);
}
