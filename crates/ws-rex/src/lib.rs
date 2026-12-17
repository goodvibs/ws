//! Rex integration library: the module installer ([`install`])
//! only.
//!
//! The `ws rex setup/status/unlink` lifecycle lives here so front
//! doors stay thin transport: setup renders the canonical Lua
//! adapter (embedded from `integrations/rex/ws.lua`) with the
//! absolute `ws` path bound in, links it beside the Rex entry
//! file, and status/unlink manage that link. The adapter itself
//! is stateless — every open creates a new session — so there is
//! no helper binary, registry, or protocol surface left in this
//! crate.

pub mod install;
