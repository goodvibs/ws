//! Domain spelling validation exposed through the bridge's
//! `FromText` trait.
//!
//! The CLI tokenizer, `Parsed`, and `ParseExt` entry point live in
//! `ws-commands` (transport). What remains in core are the strict
//! parsers for core-owned types (`Kind`, `CompletionKind`): the
//! orphan rule requires the `FromText` impls for core types to live
//! in the crate defining the types, even though the generated
//! parsers that consume them live above core.

use crate::types::{CompletionKind, Kind};
use nu_bridge::FromText;

impl FromText for Kind {
    fn from_text(s: &str) -> Result<Self, String> {
        Kind::parse_strict(s)
            .ok_or_else(|| format!("invalid kind '{s}' (expected: default, repo, worktree)"))
    }
}

impl FromText for CompletionKind {
    fn from_text(s: &str) -> Result<Self, String> {
        CompletionKind::parse(s).ok_or_else(|| {
            format!("invalid completion kind '{s}' (expected: targets, groups, kinds)")
        })
    }
}
