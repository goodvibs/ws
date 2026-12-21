//! Compile-time inspector for `nu-bridge`: walks a built
//! [`clap::Command`] tree and projects it into a plain-data
//! [`TreeSpec`] — per-leaf signature metadata plus an argument plan
//! for argv reconstruction — then emits Rust const tables
//! (`::nu_bridge::ClapLeaf` slices) for a plugin's `OUT_DIR`.
//!
//! The inspector is pure and deterministic: no filesystem or
//! environment access. Hosts call [`inspect`] from `build.rs`
//! (compile-time generation, build failures on unrepresentable
//! clap constructs) and from code generators that need the same
//! projection. Nushell-only concerns that clap cannot express
//! (dynamic completion sources, output kind, CLI-only flags) are
//! supplied through [`Overlays`], validated against the tree.

use clap::builder::ValueHint;
use clap::{Arg, ArgAction, ArgGroup, Command};
use std::any::TypeId;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;

/// A build-time failure: the clap surface cannot be represented
/// faithfully (or an overlay does not match it). Surfaced as a
/// build-script error by hosts.
#[derive(Debug)]
pub struct BuildError(pub String);

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for BuildError {}

fn err<T>(msg: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError(msg.into()))
}

/// Per-leaf structured-output kind (mirrors `nu_bridge::OutputKind`;
/// emitted by name into generated code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    Any,
    Text,
}

/// Nushell-only adjustments, keyed by space-joined CLI command path
/// (`"child add"`) and clap argument id. Every entry is validated
/// against the inspected tree; unknown paths/ids are build errors.
#[derive(Debug, Clone, Default)]
pub struct Overlays {
    /// Global flag ids (e.g. `"json"`) excluded from every leaf's
    /// Nushell surface and argument plan.
    pub exclude_global_flags: Vec<String>,
    /// `(command path, arg id)` pairs excluded from the Nushell
    /// surface and plan (still parsed by clap on the CLI).
    pub exclude_flags: Vec<(String, String)>,
    /// Command paths omitted entirely.
    pub exclude_commands: Vec<String>,
    /// `(command path, arg id, completion tag)` dynamic-completion
    /// sources the host resolves shell-side.
    pub completions: Vec<(String, String, String)>,
    /// `(command path, output kind)` overrides.
    pub output_kinds: Vec<(String, OutputKind)>,
}

/// Argument syntax shape, mirroring `nu_bridge::SigShape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrShape {
    Str,
    Path,
    Int,
    Float,
    Bool,
}
impl IrShape {
    fn emitted(self) -> &'static str {
        match self {
            IrShape::Str => "Str",
            IrShape::Path => "Path",
            IrShape::Int => "Int",
            IrShape::Float => "Float",
            IrShape::Bool => "Bool",
        }
    }
}

/// Occurrence kind, mirroring `nu_bridge::PlanAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrAction {
    Set,
    SetTrue,
    SetFalse,
    Count,
    Append,
}
impl IrAction {
    fn emitted(self) -> &'static str {
        match self {
            IrAction::Set => "Set",
            IrAction::SetTrue => "SetTrue",
            IrAction::SetFalse => "SetFalse",
            IrAction::Count => "Count",
            IrAction::Append => "Append",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PosSpec {
    pub id: String,
    /// Required in the Nushell signature (after clap-aware downgrade).
    pub sig_required: bool,
    pub description: String,
    pub shape: IrShape,
    pub is_rest: bool,
    pub is_list: bool,
    pub possible_values: Vec<String>,
    pub completion: Option<String>,
    /// `env` variable name, if the argument declares one.
    pub env: Option<String>,
    /// `hide = true` on the clap argument (also sets nu_excluded).
    pub hidden: bool,
    pub nu_excluded: bool,
}

#[derive(Debug, Clone)]
pub struct FlagSpec {
    pub id: String,
    pub cli_long: Option<String>,
    pub cli_short: Option<char>,
    pub nu_name: String,
    pub action: IrAction,
    pub min_values: u32,
    /// `None` = unbounded.
    pub max_values: Option<u32>,
    pub sig_required: bool,
    pub description: String,
    pub shape: IrShape,
    pub is_list: bool,
    pub possible_values: Vec<String>,
    pub completion: Option<String>,
    pub has_default: bool,
    pub env: Option<String>,
    pub allow_hyphen: bool,
    pub is_global: bool,
    /// `hide = true` on the clap argument (also sets nu_excluded).
    pub hidden: bool,
    pub nu_excluded: bool,
}

#[derive(Debug, Clone)]
pub struct LeafSpec {
    /// Canonical slug (`child-add`).
    pub slug: String,
    /// Space-joined CLI path (`child add`).
    pub cli_name: String,
    pub path: Vec<String>,
    pub description: String,
    pub note: Option<String>,
    pub output: OutputKind,
    pub hidden: bool,
    pub positionals: Vec<PosSpec>,
    pub flags: Vec<FlagSpec>,
}

#[derive(Debug, Clone)]
pub struct TreeSpec {
    pub root_name: String,
    pub leaves: Vec<LeafSpec>,
}

fn shape_of(arg: &Arg) -> IrShape {
    match arg.get_value_hint() {
        ValueHint::AnyPath
        | ValueHint::FilePath
        | ValueHint::DirPath
        | ValueHint::ExecutablePath => return IrShape::Path,
        _ => {}
    }
    let tid = arg.get_value_parser().type_id();
    let is = |t: TypeId| tid == t;
    if is(TypeId::of::<PathBuf>()) || is(TypeId::of::<std::ffi::OsString>()) {
        IrShape::Path
    } else if is(TypeId::of::<bool>()) {
        IrShape::Bool
    } else if is(TypeId::of::<f32>()) || is(TypeId::of::<f64>()) {
        IrShape::Float
    } else if is(TypeId::of::<i8>())
        || is(TypeId::of::<i16>())
        || is(TypeId::of::<i32>())
        || is(TypeId::of::<i64>())
        || is(TypeId::of::<isize>())
        || is(TypeId::of::<u8>())
        || is(TypeId::of::<u16>())
        || is(TypeId::of::<u32>())
        || is(TypeId::of::<u64>())
        || is(TypeId::of::<usize>())
    {
        IrShape::Int
    } else {
        IrShape::Str
    }
}

fn text_of(styled: Option<&clap::builder::StyledStr>) -> String {
    styled.map(|s| s.to_string()).unwrap_or_default()
}

/// Inspect a built clap tree into a [`TreeSpec`]. The command is
/// built (`build()`, which propagates globals and parents) and
/// debug-asserted first — invalid clap definitions panic here, at
/// build time, by design.
pub fn inspect(cmd: &mut Command, overlays: &Overlays) -> Result<TreeSpec, BuildError> {
    cmd.build();
    cmd.clone().debug_assert();
    let root_name = cmd.get_name().to_string();
    let mut walk = Walk {
        overlays,
        leaves: Vec::new(),
        seen_paths: HashSet::new(),
        seen_args: HashSet::new(),
        seen_globals: HashSet::new(),
        seen_excluded_commands: HashSet::new(),
    };
    walk.walk(cmd, &[])?;
    walk.validate_overlays()?;
    Ok(TreeSpec {
        root_name,
        leaves: walk.leaves,
    })
}

struct Walk<'a> {
    overlays: &'a Overlays,
    leaves: Vec<LeafSpec>,
    seen_paths: HashSet<String>,
    seen_args: HashSet<(String, String)>,
    seen_globals: HashSet<String>,
    seen_excluded_commands: HashSet<String>,
}

impl Walk<'_> {
    fn walk(&mut self, cmd: &Command, path: &[String]) -> Result<(), BuildError> {
        let subs: Vec<&Command> = cmd
            .get_subcommands()
            .filter(|s| s.get_name() != "help")
            .collect();
        if subs.is_empty() {
            if !path.is_empty() {
                let cli_path = path.join(" ");
                self.seen_paths.insert(cli_path.clone());
                if self
                    .overlays
                    .exclude_commands
                    .iter()
                    .any(|p| p == &cli_path)
                {
                    self.seen_excluded_commands.insert(cli_path);
                    return Ok(());
                }
                let leaf = self.leaf(cmd, path)?;
                self.leaves.push(leaf);
            }
            return Ok(());
        }
        // Interior node: only global args may ride along; own
        // non-global args would be lost by flattening to leaves.
        for arg in cmd.get_arguments() {
            if is_builtin(arg) || arg.is_global_set() {
                continue;
            }
            return err(format!(
                "command '{}' has both subcommands and own argument '{}'; \
                 flatten it into leaves or mark it global",
                path.join(" "),
                arg.get_id().as_str()
            ));
        }
        for sub in subs {
            let mut child = path.to_vec();
            child.push(sub.get_name().to_string());
            if sub.get_visible_aliases().next().is_some() {
                return err(format!(
                    "command '{}' declares visible aliases; \
                     Nushell cannot represent subcommand aliases (the parser \
                     rejects unknown names before reconstruction can see them)",
                    child.join(" ")
                ));
            }
            self.walk(sub, &child)?;
        }
        Ok(())
    }

    fn leaf(&mut self, cmd: &Command, path: &[String]) -> Result<LeafSpec, BuildError> {
        let cli_path = path.join(" ");
        // Group relaxations: membership in a non-multiple or
        // required group, from the command's own group table.
        let mut group_of: HashMap<String, Vec<String>> = HashMap::new();
        let mut group_multiple: HashMap<String, bool> = HashMap::new();
        let mut group_required: HashMap<String, bool> = HashMap::new();
        for g in cmd.get_groups() {
            let gid = g.get_id().as_str().to_string();
            let mut gclone: ArgGroup = g.clone();
            group_multiple.insert(gid.clone(), gclone.is_multiple());
            group_required.insert(gid.clone(), g.is_required_set());
            for member in g.get_args() {
                group_of
                    .entry(member.as_str().to_string())
                    .or_default()
                    .push(gid.clone());
            }
        }
        let in_required_group =
            |id: &str| -> bool { group_required_of(&group_of, &group_required, id) };
        let in_nonmultiple_group = |id: &str| -> bool {
            group_of.get(id).is_some_and(|gs| {
                gs.iter()
                    .any(|g| !group_multiple.get(g).copied().unwrap_or(true))
            })
        };
        let any_exclusive = cmd.get_arguments().any(|a| a.is_exclusive_set());

        let mut positionals: Vec<PosSpec> = Vec::new();
        let mut flags: Vec<FlagSpec> = Vec::new();
        let mut nu_names: HashSet<String> = HashSet::new();

        for arg in cmd.get_arguments() {
            if is_builtin(arg) {
                continue;
            }
            let id = arg.get_id().as_str().to_string();
            self.seen_args.insert((cli_path.clone(), id.clone()));
            let is_global = arg.is_global_set();
            if is_global {
                self.seen_globals.insert(id.clone());
            }
            let hidden = arg.is_hide_set();
            let overlay_excluded = is_global
                && self.overlays.exclude_global_flags.iter().any(|g| g == &id)
                || self
                    .overlays
                    .exclude_flags
                    .iter()
                    .any(|(p, i)| p == &cli_path && i == &id);
            // Hidden clap arguments are never offered on the Nu
            // surface: same treatment as an overlay exclusion,
            // tagged separately for codegen filtering.
            let nu_excluded = overlay_excluded || hidden;
            let completion = self
                .overlays
                .completions
                .iter()
                .find(|(p, i, _)| p == &cli_path && i == &id)
                .map(|(_, _, tag)| tag.clone());
            let description = {
                let long = text_of(arg.get_long_help());
                if long.is_empty() {
                    text_of(arg.get_help())
                } else {
                    long
                }
            };
            let possible_values: Vec<String> = arg
                .get_possible_values()
                .iter()
                .map(|pv| pv.get_name().to_string())
                .collect();
            // NOTE: `default_value_if` conditions are not exposed
            // by clap's public API (`get_default_values` is empty
            // for them), so a required argument with only a
            // conditional default stays required in the Nu
            // signature even where clap would supply it. Known
            // limitation: avoid `required + default_value_if`.
            let has_default = !arg.get_default_values().is_empty();
            let env = arg.get_env().map(|v| v.to_string_lossy().into_owned());
            let conflicts_relaxed = !cmd.get_arg_conflicts_with(arg).is_empty();
            let effective_required = arg.is_required_set() || in_required_group(&id);
            let downgraded = has_default
                || env.is_some()
                || conflicts_relaxed
                || in_nonmultiple_group(&id)
                || in_required_group(&id)
                || any_exclusive;
            let sig_required = effective_required && !downgraded;
            if nu_excluded && effective_required && !downgraded {
                return err(format!(
                    "argument '{id}' of '{cli_path}' is hidden or overlay-excluded but \
                     clap requires it unconditionally; Nushell calls could never satisfy it"
                ));
            }
            if arg.get_value_terminator().is_some() {
                return err(format!(
                    "argument '{id}' of '{cli_path}' uses value_terminator, \
                     which Nushell signatures cannot represent"
                ));
            }
            let has_aliases = arg.get_visible_aliases().is_some_and(|v| !v.is_empty())
                || arg
                    .get_visible_short_aliases()
                    .is_some_and(|v| !v.is_empty());
            if has_aliases {
                return err(format!(
                    "argument '{id}' of '{cli_path}' declares visible aliases; \
                     Nushell signatures cannot represent flag aliases"
                ));
            }
            if arg.get_value_delimiter().is_some() {
                return err(format!(
                    "argument '{id}' of '{cli_path}' uses value_delimiter, \
                     which is not representable in v1 (reconstructed argv \
                     cannot round-trip delimiter splitting)"
                ));
            }
            let (min_v, max_v) = num_range(arg);
            if arg.is_positional() {
                if arg.is_last_set() {
                    return err(format!(
                        "positional '{id}' of '{cli_path}' uses last = true, \
                         which is not representable in v1"
                    ));
                }
                let multi = max_v > 1 || matches!(arg.get_action(), ArgAction::Append);
                if multi && env.is_some() {
                    return err(format!(
                        "positional '{id}' of '{cli_path}' combines env with a \
                         multi-value positional, which is not representable in v1"
                    ));
                }
                positionals.push(PosSpec {
                    id,
                    sig_required,
                    description,
                    shape: shape_of(arg),
                    is_rest: multi,
                    is_list: multi,
                    possible_values,
                    completion,
                    env,
                    hidden,
                    nu_excluded,
                });
            } else {
                let action = action_of(arg);
                match action {
                    IrAction::Append => {
                        if min_v > 1 || max_v > 1 {
                            return err(format!(
                                "flag '{id}' of '{cli_path}' is Append with num_args {min_v}..={max_v}; \
                                 Append takes exactly one value per occurrence in v1"
                            ));
                        }
                        if min_v == 0 {
                            return err(format!(
                                "flag '{id}' of '{cli_path}' is an optional-value flag \
                                 (--flag[=value]), which Nushell signatures cannot represent"
                            ));
                        }
                    }
                    IrAction::Set => {
                        if max_v > 1 {
                            return err(format!(
                                "flag '{id}' of '{cli_path}' accepts {max_v} values per occurrence; \
                                 multi-value Set is not representable in v1"
                            ));
                        }
                        if min_v == 0 {
                            return err(format!(
                                "flag '{id}' of '{cli_path}' is an optional-value flag \
                                 (--flag[=value]), which Nushell signatures cannot represent"
                            ));
                        }
                    }
                    _ => {}
                }
                let cli_long = arg.get_long().map(str::to_string);
                let nu_name = cli_long.clone().unwrap_or_else(|| id.replace('_', "-"));
                if !nu_names.insert(nu_name.clone()) {
                    return err(format!(
                        "duplicate Nushell flag name '{nu_name}' on '{cli_path}'"
                    ));
                }
                let is_list = action == IrAction::Append;
                let shape = if action == IrAction::Count {
                    IrShape::Int
                } else {
                    shape_of(arg)
                };
                flags.push(FlagSpec {
                    id,
                    cli_long,
                    cli_short: arg.get_short(),
                    nu_name,
                    action,
                    min_values: min_v as u32,
                    max_values: if max_v == usize::MAX {
                        None
                    } else {
                        Some(max_v as u32)
                    },
                    sig_required,
                    description,
                    shape,
                    is_list,
                    possible_values,
                    completion,
                    has_default,
                    env,
                    allow_hyphen: arg.is_allow_hyphen_values_set(),
                    is_global,
                    hidden,
                    nu_excluded,
                });
            }
        }
        // A required group whose every member is excluded/hidden
        // could never be satisfied from Nushell: fail the build.
        {
            let mut members_of: HashMap<String, Vec<String>> = HashMap::new();
            for (member, gs) in &group_of {
                for g in gs {
                    members_of
                        .entry(g.clone())
                        .or_default()
                        .push(member.clone());
                }
            }
            for (gid, members) in &members_of {
                if !group_required.get(gid).copied().unwrap_or(false) {
                    continue;
                }
                let excluded = |id: &str| -> Option<bool> {
                    positionals
                        .iter()
                        .find(|x| x.id == *id)
                        .map(|x| x.nu_excluded)
                        .or_else(|| flags.iter().find(|x| x.id == *id).map(|x| x.nu_excluded))
                };
                if members.iter().all(|m| excluded(m) == Some(true)) {
                    return err(format!(
                        "required group '{gid}' of '{cli_path}' has all members \
                         hidden or overlay-excluded; Nushell calls could never satisfy it"
                    ));
                }
            }
        }
        // Positional ordering + rest placement validation.
        positionals.sort_by_key(|p| {
            cmd.get_arguments()
                .find(|a| a.get_id().as_str() == p.id)
                .and_then(|a| a.get_index())
                .unwrap_or(usize::MAX)
        });
        let rest_count = positionals.iter().filter(|p| p.is_rest).count();
        if rest_count > 1 || (rest_count == 1 && !positionals.last().is_some_and(|p| p.is_rest)) {
            return err(format!(
                "command '{cli_path}' has a multi-value positional that is not trailing"
            ));
        }

        let output = self
            .overlays
            .output_kinds
            .iter()
            .find(|(p, _)| p == &cli_path)
            .map(|(_, k)| *k)
            .unwrap_or(OutputKind::Any);
        let description = {
            let long = text_of(cmd.get_long_about());
            if long.is_empty() {
                text_of(cmd.get_about())
            } else {
                long
            }
        };
        Ok(LeafSpec {
            slug: path.join("-"),
            cli_name: cli_path,
            path: path.to_vec(),
            description,
            note: cmd.get_after_long_help().map(|s| s.to_string()),
            output,
            hidden: cmd.is_hide_set(),
            positionals,
            flags,
        })
    }

    fn validate_overlays(&self) -> Result<(), BuildError> {
        for p in &self.overlays.exclude_commands {
            if !self.seen_paths.contains(p) && !self.seen_excluded_commands.contains(p) {
                return err(format!("overlay excludes unknown command '{p}'"));
            }
        }
        for p in &self.overlays.output_kinds {
            if !self.seen_paths.contains(&p.0) {
                return err(format!(
                    "overlay sets output kind for unknown command '{}'",
                    p.0
                ));
            }
        }
        for id in &self.overlays.exclude_global_flags {
            if !self.seen_globals.contains(id) {
                return err(format!("overlay excludes unknown global flag '{id}'"));
            }
        }
        for (p, i) in &self.overlays.exclude_flags {
            if !self.seen_args.contains(&(p.clone(), i.clone())) {
                return err(format!("overlay excludes unknown argument '{i}' of '{p}'"));
            }
        }
        for (p, i, _) in &self.overlays.completions {
            if !self.seen_args.contains(&(p.clone(), i.clone())) {
                return err(format!(
                    "overlay sets completion for unknown argument '{i}' of '{p}'"
                ));
            }
        }
        Ok(())
    }
}

fn group_required_of(
    group_of: &HashMap<String, Vec<String>>,
    group_required: &HashMap<String, bool>,
    id: &str,
) -> bool {
    group_of.get(id).is_some_and(|gs| {
        gs.iter()
            .any(|g| group_required.get(g).copied().unwrap_or(false))
    })
}

fn is_builtin(arg: &Arg) -> bool {
    matches!(
        arg.get_action(),
        ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
    )
}

fn action_of(arg: &Arg) -> IrAction {
    match arg.get_action() {
        ArgAction::SetTrue => IrAction::SetTrue,
        ArgAction::SetFalse => IrAction::SetFalse,
        ArgAction::Count => IrAction::Count,
        ArgAction::Append => IrAction::Append,
        _ => IrAction::Set,
    }
}

/// `(min, max)` values per occurrence; `usize::MAX` = unbounded.
/// Defaults derive from the action when `num_args` is unset.
fn num_range(arg: &Arg) -> (usize, usize) {
    if let Some(r) = arg.get_num_args() {
        return (r.min_values(), r.max_values());
    }
    match arg.get_action() {
        ArgAction::SetTrue
        | ArgAction::SetFalse
        | ArgAction::Count
        | ArgAction::Help
        | ArgAction::HelpShort
        | ArgAction::HelpLong
        | ArgAction::Version => (0, 0),
        _ => (1, 1),
    }
}

/// Emit the generated Rust source: a `COMMANDS` const of
/// `::nu_bridge::ClapLeaf` tables. Excluded arguments are skipped;
/// hidden leaves are included (their registration is live).
pub fn emit_rust(tree: &TreeSpec) -> String {
    let mut out = String::from(
        "// Generated by nu-bridge-build. Do not edit by hand;\n\
         // regenerate by rebuilding the plugin (build.rs) or running ws-gen.\n",
    );
    out.push_str("pub const COMMANDS: &[::nu_bridge::ClapLeaf] = &[\n");
    for leaf in &tree.leaves {
        emit_leaf(&mut out, leaf);
    }
    out.push_str("];\n");
    out
}

fn lit_strs(values: &[String]) -> String {
    let inner: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
    format!("&[{}]", inner.join(", "))
}

fn opt_str(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("Some({s:?})"),
        None => "None".to_string(),
    }
}

fn emit_leaf(out: &mut String, leaf: &LeafSpec) {
    let output = match leaf.output {
        OutputKind::Any => "Any",
        OutputKind::Text => "Text",
    };
    let _ = writeln!(out, "    ::nu_bridge::ClapLeaf {{");
    let _ = writeln!(out, "        sig: ::nu_bridge::SigMeta {{");
    let _ = writeln!(out, "            name: {:?},", leaf.slug);
    let _ = writeln!(out, "            cli_name: {:?},", leaf.cli_name);
    let _ = writeln!(out, "            description: {:?},", leaf.description);
    let _ = writeln!(
        out,
        "            output: ::nu_bridge::OutputKind::{output},"
    );
    out.push_str("            positionals: &[");
    for p in leaf.positionals.iter().filter(|p| !p.nu_excluded) {
        let _ = writeln!(
            out,
            "::nu_bridge::SigPositional {{ name: {:?}, required: {}, description: {:?}, shape: ::nu_bridge::SigShape::{}, completion: {}, is_rest: {}, is_list: {}, possible_values: {} }},",
            p.id,
            p.sig_required,
            p.description,
            p.shape.emitted(),
            opt_str(&p.completion),
            p.is_rest,
            p.is_list,
            lit_strs(&p.possible_values),
        );
    }
    out.push_str("],\n            flags: &[");
    for f in leaf.flags.iter().filter(|f| !f.nu_excluded) {
        let takes = !matches!(f.action, IrAction::SetTrue | IrAction::SetFalse);
        let short = match f.cli_short {
            Some(c) => {
                // Signature short comes from the nu_name synthesis
                // only for short-only flags; clap short otherwise.
                format!("Some({c:?})")
            }
            None => "None".to_string(),
        };
        let _ = writeln!(
            out,
            "::nu_bridge::SigFlag {{ long: {:?}, short: {}, takes_value: {}, required: {}, description: {:?}, shape: ::nu_bridge::SigShape::{}, completion: {}, is_list: {}, possible_values: {} }},",
            f.nu_name,
            short,
            takes,
            f.sig_required,
            f.description,
            f.shape.emitted(),
            opt_str(&f.completion),
            f.is_list,
            lit_strs(&f.possible_values),
        );
    }
    out.push_str("],\n        },\n");
    out.push_str("        plan: ::nu_bridge::ArgPlan { args: &[");
    for p in leaf.positionals.iter().filter(|p| !p.nu_excluded) {
        let _ = writeln!(
            out,
            "::nu_bridge::PlanArg::Positional {{ id: {:?}, rest: {}, env: {} }},",
            p.id,
            p.is_rest,
            opt_str(&p.env)
        );
    }
    for f in leaf.flags.iter().filter(|f| !f.nu_excluded) {
        let _ = writeln!(
            out,
            "::nu_bridge::PlanArg::Flag {{ id: {:?}, nu_name: {:?}, cli_long: {}, cli_short: {}, action: ::nu_bridge::PlanAction::{}, min_values: {}, max_values: {}, env: {}, allow_hyphen: {} }},",
            f.id,
            f.nu_name,
            opt_str(&f.cli_long),
            match f.cli_short {
                Some(c) => format!("Some({c:?})"),
                None => "None".to_string(),
            },
            f.action.emitted(),
            f.min_values,
            match f.max_values {
                Some(m) => format!("Some({m})"),
                None => "None".to_string(),
            },
            opt_str(&f.env),
            f.allow_hyphen,
        );
    }
    out.push_str("] },\n");
    let path_lit: Vec<String> = leaf.path.iter().map(|s| format!("{s:?}")).collect();
    let _ = writeln!(out, "        path: &[{}],", path_lit.join(", "));
    out.push_str("    },\n");
}

#[cfg(test)]
mod tests;
