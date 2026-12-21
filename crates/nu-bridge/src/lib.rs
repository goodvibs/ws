//! Compile-time clap \u2192 Nushell bridge.
//!
//! A host declares its CLI once as a clap `Parser` tree. At build
//! time, `nu-bridge-build` inspects the built `clap::Command` and
//! emits const tables ([`SigMeta`] signature metadata plus
//! [`ArgPlan`] argument plans, bundled as [`ClapLeaf`]s). At call
//! time, with the `clap` feature, [`clap_parser_commands`] registers
//! one generic plugin command per leaf: Nushell parses the call
//! against the generated signature, the bridge reconstructs a clap
//! argv from the evaluated call ([`argv_from_call`]), clap parses
//! it (the real parser, with all of clap's semantics), and the host
//! dispatches on the typed root struct.
//!
//! Everything host-specific stays with the host: building the
//! per-call context, mapping errors, and rendering outcomes are
//! explicit hooks ([`Hooks`]).
//!
//! Presence principle: the plugin surface is a subset of the CLI
//! surface. Host overlays exclude CLI-only flags/commands from the
//! generated tables; there is no plugin-only argument — hiding one
//! from CLI usage while the CLI parser accepts it would be a lie.

pub mod argplan;
#[cfg(all(feature = "plugin", feature = "clap"))]
pub mod clap_cmd;
#[cfg(feature = "plugin")]
pub mod plugin;
pub mod sigmeta;

pub use argplan::{ArgPlan, ClapLeaf, PlanAction, PlanArg};
#[cfg(all(feature = "plugin", feature = "clap"))]
pub use clap_cmd::{argv_from_call, clap_parser_commands, failure_message};
#[cfg(feature = "plugin")]
pub use plugin::{build_signature, Hooks};
pub use sigmeta::{OutputKind, SigFlag, SigMeta, SigPositional, SigShape};
