//! Building plugin `Signature`s from generated metadata, plus the
//! host-supplied [`Hooks`] the clap-native plugin command needs.

use crate::sigmeta::{OutputKind, SigMeta, SigShape};
use nu_plugin::EngineInterface;
use nu_protocol::{LabeledError, Signature, Span, SyntaxShape, Type, Value};

/// Build a plugin `Signature` from generated metadata for one command.
/// `plugin_name` is the full registered command name (the host forms
/// it as prefix + canonical slug).
pub fn build_signature(meta: &SigMeta, plugin_name: &str) -> Signature {
    fn shape(s: SigShape) -> SyntaxShape {
        match s {
            SigShape::Path => SyntaxShape::Filepath,
            SigShape::Str => SyntaxShape::String,
            SigShape::Int => SyntaxShape::Int,
            SigShape::Float => SyntaxShape::Float,
            SigShape::Bool => SyntaxShape::Boolean,
        }
    }
    fn shaped(s: SigShape, is_list: bool) -> SyntaxShape {
        if is_list {
            SyntaxShape::List(Box::new(shape(s)))
        } else {
            shape(s)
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
        sig = if p.is_rest {
            // `rest` takes the element shape; Nushell wraps it.
            sig.rest(p.name, shape(p.shape), p.description)
        } else if p.required {
            sig.required(p.name, shaped(p.shape, p.is_list), p.description)
        } else {
            sig.optional(p.name, shaped(p.shape, p.is_list), p.description)
        };
    }
    for f in meta.flags {
        sig = if f.takes_value {
            if f.required {
                sig.required_named(f.long, shaped(f.shape, f.is_list), f.description, f.short)
            } else {
                sig.named(f.long, shaped(f.shape, f.is_list), f.description, f.short)
            }
        } else {
            sig.switch(f.long, f.description, f.short)
        };
    }
    sig
}

/// Host-supplied glue for the generic plugin command. All fields are
/// plain function pointers so one `Hooks` value can be `static` and
/// shared by every registered command.
pub struct Hooks<Ctx, E, Out> {
    /// Build the per-call context from the engine (environment, cwd).
    pub build_ctx: fn(&EngineInterface) -> Ctx,
    /// Map a handler (or converted argument) error to a labeled error.
    pub map_error: fn(E) -> LabeledError,
    /// Map an argv-reconstruction or clap parse failure (a usage
    /// failure) to a labeled error, so callers see the host's
    /// standard usage code on parse errors exactly as on handler
    /// usage errors.
    pub usage_error: fn(String) -> LabeledError,
    /// Render a handler outcome as a native Nushell value.
    pub render: fn(&Out, Span) -> Result<Value, LabeledError>,
}
