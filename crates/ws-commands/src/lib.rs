//! Transport command layer for `ws`, above the domain core.
//!
//! This crate owns everything that differs per front door surface but
//! must agree across them: typed transport argument structs (one
//! declaration per command — parsed by clap for the standalone
//! binary, by Nushell's host parser plus the plugin-side
//! `from_source` extraction for the plugin), the structural command
//! inventory, heterogeneous dispatch, and the generated shell
//! surfaces. Domain operations and
//! their concrete result types live in `ws-core`; handlers here
//! convert transport arguments into core [`ws_core::requests`] and
//! lift concrete results into the dispatch [`Outcome`].

pub mod args;
#[cfg(feature = "cli")]
pub mod cli_parse;
pub mod codegen;
pub mod command_spec;
pub mod diagnostic;
pub mod handlers;

use ws_core::types::{Check, Child, ChildRmOutcome, RemovalOutcome, StatusRow, Workspace};

/// The erased result of any command handler, at the heterogeneous
/// dispatch boundary only: every registered command's handler lifts
/// its concrete core result into this closed enum so CLI dispatch and
/// Nushell hosting need no per-command return-type plumbing. Typed
/// consumers (the picker, tests, future adapters) call core
/// operations directly and never see this type.
#[derive(Debug)]
pub enum Outcome {
    Workspaces(Vec<Workspace>),
    Workspace(Workspace),
    Child(Child),
    /// A single plain string (`path` command; rendered bare on the CLI).
    Text(String),
    Statuses(Vec<StatusRow>),
    Checks(Vec<Check>),
    Removal(RemovalOutcome),
    ChildRm(ChildRmOutcome),
    /// Completion candidates (`complete` command, Nushell only).
    Completions(Vec<String>),
}

/// Rex installation types, re-exported so CLI front doors render
/// rex outcomes without depending on `ws-rex` directly. Present
/// only with the `rex-install` feature (the standalone CLI enables
/// it; Nushell and code generation do not).
#[cfg(feature = "rex-install")]
pub use ws_rex::install::InstallOutcome;
