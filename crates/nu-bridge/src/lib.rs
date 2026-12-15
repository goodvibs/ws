//! Define a command's arguments once; generate its Nushell plugin
//! signature, both front-door parsers, and the generic plugin command.
//!
//! The intended shape (see the `NuArgs` derive in `nu-bridge-derive`):
//!
//! - one typed args struct per command declares positionals and flags;
//! - generated parsers read any [`ArgSource`] — a CLI tokenizer's output
//!   or a Nushell `EvaluatedCall` reduced to [`CallValues`] — through the
//!   shared extraction helpers in [`source`], so both surfaces enforce
//!   identical arity, missing, and coercion policy;
//! - with the `plugin` feature, [`plugin::cmd`] registers each args
//!   struct as a `SimplePluginCommand` whose signature is built from the
//!   same generated metadata ([`SigMeta`]).
//!
//! Everything host-specific stays with the host: building the per-call
//! context, mapping errors, rendering outcomes, and providing dynamic
//! completions are explicit hooks ([`plugin::Hooks`]). The bridge's own
//! error type ([`Error`]) is a single usage variant; hosts convert it
//! into their domain error at their front doors.
//!
//! Presence principle: the plugin surface is a subset of the CLI
//! surface. A field-level `nu = false` in the derive marks a CLI-only
//! flag (hidden from the plugin signature); there is deliberately no
//! field-level `cli = false` — a plugin-only flag has no use case, and
//! hiding one from CLI usage while the shared parser still accepts it
//! would be a lie. Command-level `cli`/`nu` toggles control which
//! front doors register the command at all.

pub mod args;
pub mod error;
#[cfg(feature = "plugin")]
pub mod plugin;
pub mod sigmeta;
pub mod source;

pub use args::{HandleArgs, NuArgs, WsCommandMeta};
pub use error::Error;
#[cfg(feature = "plugin")]
pub use plugin::{build_signature, cmd, CompletionArg, GenericCmd, Hooks};
pub use sigmeta::{
    CmdFlag, CmdPositional, CmdSpec, OutputKind, SigFlag, SigMeta, SigPositional, SigShape,
};
pub use source::{
    check_arity, exclusive_group, opt_value, req_flag, req_positional, ArgSource, CallValue,
    CallValues, FromText, PosArity,
};
