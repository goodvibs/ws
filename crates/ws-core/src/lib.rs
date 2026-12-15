//! Shared domain core for `ws`. Adapters (CLI, Nu plugin, Rex helper) build
//! a [`Context`] per call and invoke one typed operation per command.

pub mod args;
pub mod codegen;
pub mod command_spec;
pub mod config;
pub mod context;
pub mod discovery;
pub mod error;
pub mod git;
pub mod includes;
pub mod locking;
pub mod manifest;
pub mod ops;
pub mod parse;
pub mod paths;
pub mod removal;
pub mod rex_install;
pub mod types;
pub mod worktree;

pub use context::Context;
pub use error::{WsError, WsResult};
