//! Shared domain core for `ws`. Adapters build a [`Context`] per call
//! and invoke one typed operation per command with a typed
//! [`requests`] value, receiving a concrete result type. Transport
//! concerns (CLI/Nu argument parsing, command registration, dispatch,
//! generated shell surfaces) live in `ws-commands`, above this crate.

pub mod config;
pub mod context;
pub mod discovery;
pub mod error;
pub mod git;
pub mod includes;
pub mod locking;
pub mod manifest;
pub mod move_workspace;
pub mod ops;
pub mod paths;
pub mod removal;
pub mod requests;
pub mod types;
pub mod worktree;

pub use context::Context;
pub use error::{ErrorCode, WsError, WsResult};
