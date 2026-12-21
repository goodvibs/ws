//! Signature metadata: pure-data description of a command's Nushell
//! surface, generated at build time from the host's clap tree by
//! `nu-bridge-build`.
//!
//! These types name no `nu_protocol` types (shapes are the bridge's own
//! enum), so the metadata compiles without the `plugin` feature; the
//! conversion to a real `Signature` lives behind that feature.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    /// Structured values (records/lists).
    Any,
    /// A single plain string.
    Text,
}

/// Nushell-side syntax shape for an argument (the choices `Signature`
/// building needs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigShape {
    Str,
    Path,
    Int,
    Float,
    Bool,
}

/// One positional in signature metadata.
#[derive(Debug, Clone, Copy)]
pub struct SigPositional {
    pub name: &'static str,
    pub required: bool,
    pub description: &'static str,
    pub shape: SigShape,
    /// Completion source key, opaque to the bridge: the host plugin maps
    /// keys to suggestion providers in its `complete` hook.
    pub completion: Option<&'static str>,
    /// Trailing variadic positional (Nushell `rest` parameter).
    pub is_rest: bool,
    /// Accepts repeated values (rendered as a list shape; `is_rest`
    /// positionals are implicitly lists).
    pub is_list: bool,
    /// Enumerated value names when the argument restricts values.
    pub possible_values: &'static [&'static str],
}

/// One flag in signature metadata. Flags the host excludes from its
/// plugin surface are already absent here.
#[derive(Debug, Clone, Copy)]
pub struct SigFlag {
    pub long: &'static str,
    pub short: Option<char>,
    pub takes_value: bool,
    /// Required in the Nushell signature (clap-aware downgrade
    /// already applied by the inspector: defaults/env/conflicts
    /// make an argument optional here).
    pub required: bool,
    pub description: &'static str,
    pub shape: SigShape,
    pub completion: Option<&'static str>,
    /// Accepts repeated occurrences (rendered as a list shape).
    pub is_list: bool,
    /// Enumerated value names when the argument restricts values.
    pub possible_values: &'static [&'static str],
}

/// Everything a plugin needs to build a `Signature` for one command.
/// `name` is the canonical command slug; the full
/// plugin command name is formed at registration time from the host's
/// prefix + slug — there is no per-command override.
#[derive(Debug, Clone, Copy)]
pub struct SigMeta {
    pub name: &'static str,
    pub cli_name: &'static str,
    pub description: &'static str,
    pub output: OutputKind,
    pub positionals: &'static [SigPositional],
    pub flags: &'static [SigFlag],
}
