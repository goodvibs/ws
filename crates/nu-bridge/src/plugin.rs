//! The generic Nushell plugin command: one `SimplePluginCommand`
//! implementation serves every registered command, parameterized by its
//! typed args struct. Everything host-specific — building the call
//! context, mapping errors, rendering outcomes, providing completions —
//! is supplied explicitly through [`Hooks`].

use crate::args::{HandleArgs, NuArgs};
use crate::error::Error;
use crate::sigmeta::{OutputKind, SigMeta, SigShape};
use crate::source::{CallValue, CallValues};
use nu_plugin::{EngineInterface, EvaluatedCall, Plugin, PluginCommand, SimplePluginCommand};
use nu_protocol::{DynamicSuggestion, LabeledError, Signature, Span, SyntaxShape, Type, Value};
use std::marker::PhantomData;

/// Build a plugin `Signature` from generated metadata for one command.
/// `plugin_name` is the full registered command name (the host forms
/// it as prefix + canonical slug).
pub fn build_signature(meta: &SigMeta, plugin_name: &str) -> Signature {
    fn shape(s: SigShape) -> SyntaxShape {
        match s {
            SigShape::Path => SyntaxShape::Filepath,
            SigShape::Str => SyntaxShape::String,
        }
    }
    let mut sig = Signature::build(plugin_name.to_string()).input_output_type(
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

/// Which argument of a command a completion request is for, reduced
/// from Nushell's `ArgType` so hosts (and tests) need not depend on
/// `nu_protocol` types to reason about completion targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionArg {
    /// Index into `SigMeta::positionals`.
    Positional(usize),
    /// Flag long name (no leading dashes).
    Flag(String),
}

fn completion_target(arg: &nu_protocol::engine::ArgType<'_>) -> CompletionArg {
    match arg {
        nu_protocol::engine::ArgType::Positional(i) => CompletionArg::Positional(*i),
        nu_protocol::engine::ArgType::Flag(name) => CompletionArg::Flag(name.to_string()),
    }
}

/// Host-supplied glue for the generic plugin command. All fields are
/// plain function pointers so one `Hooks` value can be `static` and
/// shared by every registered command.
pub struct Hooks<Ctx, E, Out> {
    /// Build the per-call context from the engine (environment, cwd).
    pub build_ctx: fn(&EngineInterface) -> Ctx,
    /// Map an argument-collection failure into the domain error type.
    /// Supplied by the host so the bridge needs no `From<Error>`
    /// bound on `E` (hosts own that policy at their boundary).
    pub bridge_error: fn(Error) -> E,
    /// Map a handler (or converted argument) error to a labeled error.
    pub map_error: fn(E) -> LabeledError,
    /// Render a handler outcome as a native Nushell value.
    pub render: fn(&Out, Span) -> Result<Value, LabeledError>,
    /// Dynamic completions for the specific argument being completed
    /// (`target`), if any. The host maps that argument's `SigMeta`
    /// completion key to a suggestion source.
    pub complete: fn(&SigMeta, &Ctx, Span, &CompletionArg) -> Option<Vec<DynamicSuggestion>>,
}

/// The one plugin command implementation: every registered command is
/// this generic instantiation over its typed args struct. The plugin
/// command name is formed at registration as `prefix` + canonical slug.
pub struct GenericCmd<A, Ctx: 'static, E: 'static, Out: 'static, P> {
    hooks: &'static Hooks<Ctx, E, Out>,
    name: String,
    _marker: PhantomData<(A, P)>,
}

/// Register one args struct as a plugin command under `prefix`
/// (e.g. `"ws-core-"` → `ws-core-list`). The plugin name is always
/// `prefix + canonical slug`; there is no per-command override.
pub fn cmd<A, Ctx, E, Out, P>(
    hooks: &'static Hooks<Ctx, E, Out>,
    prefix: &str,
) -> Box<dyn PluginCommand<Plugin = P>>
where
    A: NuArgs + HandleArgs<Ctx, Outcome = Out, Error = E> + 'static + Sync,
    Ctx: 'static,
    E: 'static,
    Out: 'static,
    P: Plugin + Send + Sync + 'static,
{
    let name = format!("{prefix}{}", A::SIGMETA.name);
    Box::new(GenericCmd::<A, Ctx, E, Out, P> {
        hooks,
        name,
        _marker: PhantomData,
    })
}

impl<A, Ctx, E, Out, P> SimplePluginCommand for GenericCmd<A, Ctx, E, Out, P>
where
    A: NuArgs + HandleArgs<Ctx, Outcome = Out, Error = E> + 'static + Sync,
    Ctx: 'static,
    E: 'static,
    Out: 'static,
    P: Plugin + Send + Sync + 'static,
{
    type Plugin = P;

    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        A::SIGMETA.description
    }

    fn signature(&self) -> Signature {
        build_signature(&A::SIGMETA, &self.name)
    }

    fn run(
        &self,
        _plugin: &P,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        _input: &Value,
    ) -> Result<Value, LabeledError> {
        let ctx = (self.hooks.build_ctx)(engine);
        let values = CallValues::from(call);
        let args = A::from_values(&values)
            .map_err(|e| (self.hooks.map_error)((self.hooks.bridge_error)(e)))?;
        let outcome = args.handle(&ctx).map_err(self.hooks.map_error)?;
        (self.hooks.render)(&outcome, call.head)
    }

    #[allow(
        deprecated,
        reason = "nu 0.117 dynamic-completion hook forwards the deprecated ExperimentalMarker; no replacement API yet"
    )]
    fn get_dynamic_completion(
        &self,
        _plugin: &P,
        engine: &EngineInterface,
        call: nu_plugin::DynamicCompletionCall,
        arg_type: nu_protocol::engine::ArgType<'_>,
        _marker: nu_protocol::engine::ExperimentalMarker,
    ) -> Option<Vec<DynamicSuggestion>> {
        let ctx = (self.hooks.build_ctx)(engine);
        let target = completion_target(&arg_type);
        (self.hooks.complete)(&A::SIGMETA, &ctx, call.call.head, &target)
    }
}

impl From<&EvaluatedCall> for CallValues {
    fn from(call: &EvaluatedCall) -> Self {
        fn convert(v: &Value) -> CallValue {
            match v {
                Value::Bool { val, .. } => CallValue::Bool(*val),
                Value::String { val, .. } | Value::Glob { val, .. } => CallValue::Text(val.clone()),
                other => match other.coerce_string() {
                    Ok(s) => CallValue::Text(s),
                    Err(_) => CallValue::Present,
                },
            }
        }
        CallValues {
            positionals: call.positional.iter().map(|v| Some(convert(v))).collect(),
            named: call
                .named
                .iter()
                .map(|(n, v)| (n.item.clone(), v.as_ref().map(convert)))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nu_protocol::engine::ArgType;
    use std::borrow::Cow;

    #[test]
    fn completion_target_maps_arg_type() {
        assert_eq!(
            completion_target(&ArgType::Positional(2)),
            CompletionArg::Positional(2)
        );
        assert_eq!(
            completion_target(&ArgType::Flag(Cow::Borrowed("group"))),
            CompletionArg::Flag("group".to_string())
        );
    }
}
