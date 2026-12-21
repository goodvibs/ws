//! Compile-time argument plans: the per-leaf record a plugin needs
//! to turn a Nushell call back into a clap argv (and the path), so
//! clap itself remains the only argument parser at call time.
//!
//! Plans are generated at build time by `nu-bridge-build` from the
//! built `clap::Command` tree and embedded as const tables
//! ([`ClapLeaf`]); this module is pure data — no `clap` types — so
//! metadata compiles without the `clap` feature.

/// How a flag's occurrences map onto argv tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAction {
    /// One value per occurrence (`--flag=value`).
    Set,
    /// Boolean switch, present-or-not (`--flag`).
    SetTrue,
    /// Negated boolean switch, present-or-not (`--flag`).
    SetFalse,
    /// Occurrence count (`-vvv` / repeated `--flag`).
    Count,
    /// Repeated occurrences, one value each (`--flag=a --flag=b`).
    Append,
}

/// One argument's argv-reconstruction record.
#[derive(Debug, Clone, Copy)]
pub enum PlanArg {
    /// A positional, in declaration order. `rest` consumes all
    /// remaining positional values. `env` names an engine
    /// environment variable filling an absent single value.
    Positional {
        id: &'static str,
        rest: bool,
        env: Option<&'static str>,
    },
    /// A named flag. `nu_name` is the name Nushell calls it by;
    /// `cli_long`/`cli_short` are the spellings clap accepts (a
    /// short-only flag has `cli_long: None`).
    Flag {
        id: &'static str,
        nu_name: &'static str,
        cli_long: Option<&'static str>,
        cli_short: Option<char>,
        action: PlanAction,
        min_values: u32,
        max_values: Option<u32>,
        /// `env` variable name, if the argument declares one.
        env: Option<&'static str>,
        allow_hyphen: bool,
    },
}

/// The argument plan for one leaf command.
#[derive(Debug, Clone, Copy)]
pub struct ArgPlan {
    pub args: &'static [PlanArg],
}

/// One registered leaf: signature metadata for `Signature` building,
/// the argument plan for argv reconstruction, and the clap
/// subcommand path below the root.
#[derive(Debug, Clone, Copy)]
pub struct ClapLeaf {
    pub sig: crate::sigmeta::SigMeta,
    pub plan: ArgPlan,
    pub path: &'static [&'static str],
}
