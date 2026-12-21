//! Transport command layer for `ws`, above the domain core.
//!
//! This crate owns everything that differs per front door surface but
//! must agree across them: typed transport argument structs (one
//! declaration per command — parsed by clap for the standalone
//! binary, and by clap again inside the Nushell plugin after argv
//! reconstruction from the generated bridge tables), the
//! hand-written clap tree, and heterogeneous dispatch. Domain
//! operations and
//! their concrete result types live in `ws-core`; dispatch in
//! [`cli_parse::execute`] converts transport arguments into core
//! [`ws_core::requests`] and lifts concrete results into the
//! dispatch [`Outcome`].

pub mod args;
pub mod cli;
pub mod cli_parse;
pub mod diagnostic;

use ws_core::types::{Check, Child, ChildRmOutcome, RemovalOutcome, StatusRow, Workspace};

/// The erased result of any command, at the heterogeneous
/// dispatch boundary only: dispatch lifts each concrete core
/// result into this closed enum so CLI dispatch and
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
