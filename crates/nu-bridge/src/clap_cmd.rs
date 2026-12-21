//! Clap-native plugin commands: one generic implementation serves
//! every leaf of a clap `Parser` tree. Nushell parses the call
//! against the generated [`crate::SigMeta`]; this module turns the
//! evaluated call back into a clap argv using the generated
//! [`crate::ArgPlan`], lets clap parse it (the real parser, with all
//! of clap's semantics), and dispatches on the typed root struct.
//!
//! Registration is zero-cost: the shared `clap::Command` is built
//! lazily on the first call, once, behind an [`OnceLock`].

use crate::argplan::{PlanAction, PlanArg};
use crate::plugin::{build_signature, Hooks};
use crate::{ArgPlan, ClapLeaf};
use nu_plugin::{EngineInterface, EvaluatedCall, Plugin, PluginCommand, SimplePluginCommand};
use nu_protocol::{LabeledError, Signature, Value};
use std::ffi::OsString;
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};

/// One-line message from a rendered clap error: the first line with
/// any `error: ` prefix stripped. Mirrors the CLI front door's
/// normalization so both parsers report the same sentence.
pub fn failure_message(rendered: &str) -> String {
    fn strip_ansi(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                // Skip CSI sequence: ESC [ params final-byte.
                if chars.next() == Some('[') {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                continue;
            }
            out.push(c);
        }
        out
    }
    let plain = strip_ansi(rendered);
    let first = plain.lines().next().unwrap_or_default();
    first
        .strip_prefix("error: ")
        .unwrap_or(first)
        .trim()
        .to_string()
}

fn value_text(v: &Value) -> Result<String, String> {
    match v {
        Value::String { val, .. } | Value::Glob { val, .. } => Ok(val.clone()),
        Value::Bool { val, .. } => Ok(val.to_string()),
        Value::Int { val, .. } => Ok(val.to_string()),
        Value::Float { val, .. } => Ok(val.to_string()),
        other => other
            .coerce_string()
            .map_err(|_| "argument value cannot be represented as text".to_string()),
    }
}

/// Whether a call value turns a switch on. Present values are on,
/// except an explicit `false`/`"false"`/`"0"`/`""` and `nothing`
/// (the `mod.nu` wrapper always forwards `--flag=$var`, so off must
/// round-trip to absence).
fn switch_on(v: &Value) -> bool {
    match v {
        Value::Bool { val, .. } => *val,
        Value::String { val, .. } => !matches!(
            val.to_ascii_lowercase().as_str(),
            "" | "false" | "0" | "no" | "off" | "f" | "n"
        ),
        Value::Nothing { .. } => false,
        _ => true,
    }
}

fn count_of(v: &Value, id: &str) -> Result<u32, String> {
    let n: i64 = match v {
        Value::Nothing { .. } => 0,
        Value::Int { val, .. } => *val,
        Value::Bool { val, .. } => i64::from(*val),
        Value::String { val, .. } => val
            .parse()
            .map_err(|_| format!("argument '{id}' expects a count"))?,
        _ => return Err(format!("argument '{id}' expects a count")),
    };
    if !(0..=u32::from(u8::MAX) as i64).contains(&n) {
        return Err(format!(
            "argument '{id}' count {n} is out of range (0..={})",
            u8::MAX
        ));
    }
    Ok(n as u32)
}

fn switch_token(cli_long: Option<&str>, cli_short: Option<char>, nu_name: &str) -> String {
    if let Some(long) = cli_long {
        format!("--{long}")
    } else if let Some(c) = cli_short {
        format!("-{c}")
    } else {
        format!("--{nu_name}")
    }
}

fn value_token(
    cli_long: Option<&str>,
    cli_short: Option<char>,
    nu_name: &str,
    value: &str,
) -> String {
    if let Some(long) = cli_long {
        format!("--{long}={value}")
    } else if let Some(c) = cli_short {
        format!("-{c}={value}")
    } else {
        format!("--{nu_name}={value}")
    }
}

fn emit_flag(
    id: &str,
    nu_name: &str,
    cli_long: Option<&str>,
    cli_short: Option<char>,
    action: PlanAction,
    // `None` is a bare switch (`ws-core-rm x --dry-run`): present
    // with no value. `Some(Nothing)` is wrapper forwarding of an
    // omitted optional and counts as absent.
    v: Option<&Value>,
    out: &mut Vec<String>,
) -> Result<(), String> {
    match action {
        // Both switch actions are presence toggles whose names
        // already encode polarity (`--git` sets true, `--no-git`
        // sets false in clap): emit the token exactly when the
        // Nushell switch is on — a bare switch, or a truthy value.
        PlanAction::SetTrue | PlanAction::SetFalse => {
            let on = match v {
                None => true,
                Some(val) => switch_on(val),
            };
            if on {
                out.push(switch_token(cli_long, cli_short, nu_name));
            }
        }
        PlanAction::Count => {
            let n = match v {
                None => 1,
                Some(val) => count_of(val, id)?,
            };
            for _ in 0..n {
                out.push(switch_token(cli_long, cli_short, nu_name));
            }
        }
        PlanAction::Set => match v {
            None => return Err(format!("argument '{id}' expects a value")),
            Some(val) => emit_value(id, nu_name, cli_long, cli_short, val, out)?,
        },
        PlanAction::Append => match v {
            None => return Err(format!("argument '{id}' expects a value")),
            Some(Value::Nothing { .. }) => {}
            Some(Value::List { vals, .. }) => {
                for item in vals {
                    emit_value(id, nu_name, cli_long, cli_short, item, out)?;
                }
            }
            Some(other) => emit_value(id, nu_name, cli_long, cli_short, other, out)?,
        },
    }
    Ok(())
}

fn emit_value(
    id: &str,
    nu_name: &str,
    cli_long: Option<&str>,
    cli_short: Option<char>,
    v: &Value,
    out: &mut Vec<String>,
) -> Result<(), String> {
    match v {
        Value::Nothing { .. } => Ok(()),
        Value::List { .. } => Err(format!("argument '{id}' expects a single value")),
        other => {
            out.push(value_token(
                cli_long,
                cli_short,
                nu_name,
                &value_text(other)?,
            ));
            Ok(())
        }
    }
}

fn is_nothing(v: &Value) -> bool {
    matches!(v, Value::Nothing { .. })
}

/// Reconstruct a clap argv from an evaluated Nushell call:
/// `[root, path…, flags…, "--", positionals…]`.
///
/// The `--` separator makes positional values immune to
/// hyphen-leading content regardless of `allow_hyphen` spellings;
/// flag values always ride the `--long=value` form so they never
/// need one. Trailing `nothing` positionals (the wrapper forwards
/// every declared positional unconditionally) are stripped; a
/// `nothing` followed by a real value is an error, since clap
/// cannot shift arguments.
pub fn argv_from_call(
    plan: &ArgPlan,
    root_name: &str,
    path: &[&str],
    positional: &[Value],
    named: &[(String, Option<Value>)],
    env_lookup: &dyn Fn(&str) -> Option<Value>,
) -> Result<Vec<OsString>, String> {
    let mut flags: Vec<String> = Vec::new();
    let mut present: Vec<&str> = Vec::new();
    for (name, value) in named {
        // Wrapper forwarding (`--flag=$var`) carries every flag,
        // with `nothing` for omitted optionals: only a bare switch
        // (`None`) or a real value counts as present for env
        // fallback purposes.
        match value {
            None => present.push(name.as_str()),
            Some(v) if !is_nothing(v) => present.push(name.as_str()),
            Some(_) => {}
        }
        for arg in plan.args {
            if let PlanArg::Flag {
                id,
                nu_name,
                cli_long,
                cli_short,
                action,
                ..
            } = arg
            {
                if nu_name == &name.as_str() {
                    emit_flag(
                        id,
                        nu_name,
                        *cli_long,
                        *cli_short,
                        *action,
                        value.as_ref(),
                        &mut flags,
                    )?;
                }
            }
        }
    }
    // Environment fallback: the clap command would read the host
    // process environment, which under a plugin protocol is stale
    // (`with-env` lives in the engine). Inject from the engine for
    // flags the caller did not mention.
    for arg in plan.args {
        if let PlanArg::Flag {
            id,
            nu_name,
            cli_long,
            cli_short,
            action,
            env: Some(var),
            ..
        } = arg
        {
            if !present.contains(nu_name) {
                if let Some(v) = env_lookup(var) {
                    emit_flag(
                        id,
                        nu_name,
                        *cli_long,
                        *cli_short,
                        *action,
                        Some(&v),
                        &mut flags,
                    )?;
                }
            }
        }
    }

    let pos_ids: Vec<(&str, bool, Option<&'static str>)> = plan
        .args
        .iter()
        .filter_map(|a| match a {
            PlanArg::Positional { id, rest, env } => Some((*id, *rest, *env)),
            _ => None,
        })
        .collect();
    let non_rest = pos_ids.iter().filter(|(_, rest, _)| !rest).count();
    let has_rest = pos_ids.iter().any(|(_, rest, _)| *rest);
    if !has_rest && positional.len() > non_rest {
        return Err("too many positional arguments".to_string());
    }
    let mut values: Vec<String> = Vec::new();
    let push_rest_value = |v: &Value, out: &mut Vec<String>| -> Result<(), String> {
        match v {
            Value::List { vals, .. } => {
                for item in vals {
                    if !is_nothing(item) {
                        out.push(value_text(item)?);
                    }
                }
                Ok(())
            }
            other => {
                out.push(value_text(other)?);
                Ok(())
            }
        }
    };
    // Effective single-positional values: supplied, else the
    // engine env fallback (same stale-process-env concern as
    // flags). A list value here would silently shift later slots,
    // so it is an error; lists belong to the rest positional.
    let mut slots: Vec<Option<Value>> = Vec::with_capacity(non_rest);
    for (idx, (_, _, pos_env)) in pos_ids[..non_rest].iter().enumerate() {
        let supplied = positional.get(idx).filter(|v| !is_nothing(v)).cloned();
        let effective = supplied.or_else(|| pos_env.and_then(env_lookup));
        slots.push(effective);
    }
    for (idx, slot) in slots.iter().enumerate() {
        match slot {
            Some(Value::List { .. }) => {
                return Err(format!(
                    "argument '{}' expects a single value",
                    pos_ids[idx].0
                ));
            }
            Some(v) => values.push(value_text(v)?),
            None => {
                if slots[idx + 1..].iter().any(Option::is_some) {
                    return Err(format!(
                        "argument '{}' is empty but a later argument has a value; \
                         Nushell cannot shift arguments",
                        pos_ids[idx].0
                    ));
                }
            }
        }
    }
    if has_rest {
        for (offset, v) in positional[non_rest..].iter().enumerate() {
            if is_nothing(v) {
                if positional
                    .iter()
                    .skip(non_rest + offset + 1)
                    .any(|v| !is_nothing(v))
                {
                    return Err(
                        "a rest argument is empty but a later argument has a value; \
                         Nushell cannot shift arguments"
                            .to_string(),
                    );
                }
            } else {
                push_rest_value(v, &mut values)?;
            }
        }
    }

    let mut argv: Vec<OsString> = Vec::new();
    argv.push(OsString::from(root_name));
    for seg in path {
        argv.push(OsString::from(*seg));
    }
    for f in flags {
        argv.push(OsString::from(f));
    }
    argv.push(OsString::from("--"));
    for v in values {
        argv.push(OsString::from(v));
    }
    Ok(argv)
}

/// The one plugin command implementation for clap-native leaves:
/// every registered command is this instantiation over the root
/// `Parser` type. The plugin name is `prefix` + canonical slug.
pub struct ClapCmd<Cli, Ctx: 'static, E: 'static, Out: 'static, P> {
    hooks: &'static Hooks<Ctx, E, Out>,
    dispatch: fn(&Ctx, Cli) -> Result<Out, E>,
    name: String,
    leaf: &'static ClapLeaf,
    shared: Arc<OnceLock<clap::Command>>,
    _marker: PhantomData<(Cli, P)>,
}

/// Register every leaf of a clap tree as a plugin command under
/// `prefix`. The shared `clap::Command` is built lazily on first
/// call; registration only forms names.
pub fn clap_parser_commands<Cli, Ctx, E, Out, P>(
    commands: &'static [ClapLeaf],
    hooks: &'static Hooks<Ctx, E, Out>,
    prefix: &str,
    dispatch: fn(&Ctx, Cli) -> Result<Out, E>,
) -> Vec<Box<dyn PluginCommand<Plugin = P>>>
where
    Cli: clap::CommandFactory + clap::FromArgMatches + Send + Sync + 'static,
    Ctx: 'static,
    E: 'static,
    Out: 'static,
    P: Plugin + Send + Sync + 'static,
{
    let shared = Arc::new(OnceLock::new());
    commands
        .iter()
        .map(|leaf| {
            Box::new(ClapCmd::<Cli, Ctx, E, Out, P> {
                hooks,
                dispatch,
                name: format!("{prefix}{}", leaf.sig.name),
                leaf,
                shared: Arc::clone(&shared),
                _marker: PhantomData,
            }) as Box<dyn PluginCommand<Plugin = P>>
        })
        .collect()
}

impl<Cli, Ctx, E, Out, P> SimplePluginCommand for ClapCmd<Cli, Ctx, E, Out, P>
where
    Cli: clap::CommandFactory + clap::FromArgMatches + Send + Sync + 'static,
    Ctx: 'static,
    E: 'static,
    Out: 'static,
    P: Plugin + Send + Sync + 'static,
{
    type Plugin = P;

    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        self.leaf.sig.description
    }

    fn signature(&self) -> Signature {
        build_signature(&self.leaf.sig, &self.name)
    }

    fn run(
        &self,
        _plugin: &P,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        _input: &Value,
    ) -> Result<Value, LabeledError> {
        let ctx = (self.hooks.build_ctx)(engine);
        let cmd = self
            .shared
            .get_or_init(|| {
                let mut c = Cli::command();
                c.build();
                c
            })
            .clone();
        // Preserve `Option`: `None` is a bare switch and must
        // reach reconstruction as present; `Some(Nothing)` is an
        // omitted optional forwarded by the wrappers.
        let named: Vec<(String, Option<Value>)> = call
            .named
            .iter()
            .map(|(n, v)| (n.item.clone(), v.clone()))
            .collect();
        let env_lookup = |k: &str| engine.get_env_var(k).ok().flatten();
        let argv = argv_from_call(
            &self.leaf.plan,
            cmd.get_name(),
            self.leaf.path,
            &call.positional,
            &named,
            &env_lookup,
        )
        .map_err(self.hooks.usage_error)?;
        match cmd.try_get_matches_from(argv) {
            Ok(matches) => {
                let cli = Cli::from_arg_matches(&matches).map_err(|e| {
                    (self.hooks.usage_error)(failure_message(&e.render().to_string()))
                })?;
                let out = (self.dispatch)(&ctx, cli).map_err(self.hooks.map_error)?;
                (self.hooks.render)(&out, call.head)
            }
            // Only explicit help is a value; missing-subcommand
            // renders help text too but is a usage failure.
            Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => Ok(Value::string(
                e.render().to_string().trim_end().to_string(),
                call.head,
            )),
            Err(e) => Err((self.hooks.usage_error)(failure_message(
                &e.render().to_string(),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nu_protocol::Span;

    fn s(v: &str) -> Value {
        Value::string(v, Span::test_data())
    }
    fn b(v: bool) -> Value {
        Value::bool(v, Span::test_data())
    }
    fn i(v: i64) -> Value {
        Value::int(v, Span::test_data())
    }
    fn nothing() -> Value {
        Value::nothing(Span::test_data())
    }
    fn argv(plan: &ArgPlan, pos: &[Value], named: &[(&str, Value)]) -> Vec<String> {
        let named: Vec<(String, Option<Value>)> = named
            .iter()
            .map(|(n, v)| (n.to_string(), Some(v.clone())))
            .collect();
        argv_from_call(plan, "tool", &["list"], pos, &named, &|_| None)
            .expect("argv reconstruction")
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn argv_opt(plan: &ArgPlan, named: &[(&str, Option<Value>)]) -> Vec<String> {
        let named: Vec<(String, Option<Value>)> = named
            .iter()
            .map(|(n, v)| (n.to_string(), v.clone()))
            .collect();
        argv_from_call(plan, "tool", &["list"], &[], &named, &|_| None)
            .expect("argv reconstruction")
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    const PLAN: ArgPlan = ArgPlan {
        args: &[
            PlanArg::Positional {
                id: "group",
                rest: false,
                env: None,
            },
            PlanArg::Flag {
                id: "kind",
                nu_name: "kind",
                cli_long: Some("kind"),
                cli_short: Some('k'),
                action: PlanAction::Set,
                min_values: 1,
                max_values: Some(1),
                env: Some("WS_KIND"),
                allow_hyphen: false,
            },
            PlanArg::Flag {
                id: "git",
                nu_name: "git",
                cli_long: Some("git"),
                cli_short: None,
                action: PlanAction::SetTrue,
                min_values: 0,
                max_values: Some(0),
                env: None,
                allow_hyphen: false,
            },
            PlanArg::Flag {
                id: "tag",
                nu_name: "tag",
                cli_long: Some("tag"),
                cli_short: None,
                action: PlanAction::Append,
                min_values: 1,
                max_values: None,
                env: None,
                allow_hyphen: false,
            },
            PlanArg::Flag {
                id: "verbose",
                nu_name: "verbose",
                cli_long: Some("verbose"),
                cli_short: Some('v'),
                action: PlanAction::Count,
                min_values: 0,
                max_values: None,
                env: None,
                allow_hyphen: false,
            },
        ],
    };

    #[test]
    fn bool_false_switch_omitted_true_emitted() {
        let off = argv(&PLAN, &[], &[("git", b(false))]);
        assert!(!off.iter().any(|a| a == "--git"), "{off:?}");
        let on = argv(&PLAN, &[], &[("git", b(true))]);
        assert!(on.iter().any(|a| a == "--git"), "{on:?}");
    }

    #[test]
    fn nothing_option_omitted_value_emitted() {
        let none = argv(&PLAN, &[], &[("kind", nothing())]);
        assert!(!none.iter().any(|a| a.starts_with("--kind")), "{none:?}");
        let some = argv(&PLAN, &[], &[("kind", s("repo"))]);
        assert!(some.iter().any(|a| a == "--kind=repo"), "{some:?}");
    }

    #[test]
    fn trailing_nothing_positionals_stripped() {
        let a = argv(&PLAN, &[nothing()], &[]);
        assert_eq!(a.last().map(String::as_str), Some("--"), "{a:?}");
        let b = argv(&PLAN, &[s("work")], &[]);
        assert_eq!(b.last().map(String::as_str), Some("work"), "{b:?}");
    }

    #[test]
    fn nothing_then_value_positional_is_error() {
        let plan = ArgPlan {
            args: &[
                PlanArg::Positional {
                    id: "first",
                    rest: false,
                    env: None,
                },
                PlanArg::Positional {
                    id: "second",
                    rest: false,
                    env: None,
                },
            ],
        };
        let named: Vec<(String, Option<Value>)> = vec![];
        let err = argv_from_call(
            &plan,
            "tool",
            &["list"],
            &[nothing(), s("x")],
            &named,
            &|_| None,
        )
        .unwrap_err();
        assert!(err.contains("cannot shift"), "{err}");
    }

    #[test]
    fn append_list_expands_and_singles_stay() {
        let list = argv(
            &PLAN,
            &[],
            &[("tag", Value::list(vec![s("a"), s("b")], Span::test_data()))],
        );
        assert!(list.iter().any(|a| a == "--tag=a"), "{list:?}");
        assert!(list.iter().any(|a| a == "--tag=b"), "{list:?}");
        let single = argv(&PLAN, &[], &[("tag", s("a"))]);
        assert!(single.iter().any(|a| a == "--tag=a"), "{single:?}");
    }

    #[test]
    fn count_repeats_and_bounds() {
        let a = argv(&PLAN, &[], &[("verbose", i(3))]);
        assert_eq!(a.iter().filter(|x| *x == "--verbose").count(), 3);
        let named = vec![("verbose".to_string(), Some(i(-1)))];
        assert!(argv_from_call(&PLAN, "tool", &["list"], &[], &named, &|_| None).is_err());
        let named = vec![("verbose".to_string(), Some(i(256)))];
        assert!(argv_from_call(&PLAN, "tool", &["list"], &[], &named, &|_| None).is_err());
    }

    #[test]
    fn short_only_flag_uses_short_spelling() {
        let plan = ArgPlan {
            args: &[PlanArg::Flag {
                id: "out",
                nu_name: "out",
                cli_long: None,
                cli_short: Some('o'),
                action: PlanAction::Set,
                min_values: 1,
                max_values: Some(1),
                env: None,
                allow_hyphen: false,
            }],
        };
        let a = argv(&plan, &[], &[("out", s("x"))]);
        assert!(a.iter().any(|x| x == "-o=x"), "{a:?}");
    }

    #[test]
    fn env_injected_only_when_absent() {
        let named: Vec<(String, Option<Value>)> = vec![];
        let a = argv_from_call(&PLAN, "tool", &["list"], &[], &named, &|k| {
            (k == "WS_KIND").then(|| s("engine-val"))
        })
        .expect("argv");
        let a: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(a.iter().any(|x| x == "--kind=engine-val"), "{a:?}");
        let named = vec![("kind".to_string(), Some(s("call-val")))];
        let a = argv_from_call(&PLAN, "tool", &["list"], &[], &named, &|_| {
            Some(s("engine-val"))
        })
        .expect("argv");
        let a: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(a.iter().any(|x| x == "--kind=call-val"), "{a:?}");
        assert!(!a.iter().any(|x| x == "--kind=engine-val"), "{a:?}");
    }

    #[test]
    fn rest_collects_remaining_positionals() {
        let plan = ArgPlan {
            args: &[
                PlanArg::Positional {
                    id: "first",
                    rest: false,
                    env: None,
                },
                PlanArg::Positional {
                    id: "rest",
                    rest: true,
                    env: None,
                },
            ],
        };
        let a = argv(&plan, &[s("a"), s("b"), s("c")], &[]);
        assert_eq!(&a[a.len() - 3..], ["a", "b", "c"], "{a:?}");
    }

    #[test]
    fn bare_switch_none_is_present() {
        // Direct plugin call `ws-core-x --git`: the switch arrives
        // with no value. It must emit, or e.g. a direct
        // `ws-core-rm t --dry-run` would silently delete.
        let a = argv_opt(&PLAN, &[("git", None)]);
        assert!(a.iter().any(|x| x == "--git"), "{a:?}");
    }

    #[test]
    fn setfalse_emits_on_presence() {
        // `--no-cache` (ArgAction::SetFalse): presence in argv is
        // what sets the field false, so emission follows switch
        // presence exactly like SetTrue.
        let plan = ArgPlan {
            args: &[PlanArg::Flag {
                id: "cache",
                nu_name: "no-cache",
                cli_long: Some("no-cache"),
                cli_short: None,
                action: PlanAction::SetFalse,
                min_values: 0,
                max_values: Some(0),
                env: None,
                allow_hyphen: false,
            }],
        };
        let on = argv_opt(&plan, &[("no-cache", Some(b(true)))]);
        assert!(on.iter().any(|x| x == "--no-cache"), "{on:?}");
        let bare = argv_opt(&plan, &[("no-cache", None)]);
        assert!(bare.iter().any(|x| x == "--no-cache"), "{bare:?}");
        let off = argv_opt(&plan, &[("no-cache", Some(b(false)))]);
        assert!(!off.iter().any(|x| x == "--no-cache"), "{off:?}");
    }

    #[test]
    fn count_nothing_is_zero() {
        // Wrapper forwarding `--verbose=$verbose` passes nothing
        // when omitted; that is zero occurrences, not an error.
        let a = argv(&PLAN, &[], &[("verbose", nothing())]);
        assert_eq!(a.iter().filter(|x| *x == "--verbose").count(), 0, "{a:?}");
    }

    #[test]
    fn env_injected_when_forwarded_as_nothing() {
        // The wrapper always forwards `--kind=$kind`; an omitted
        // optional arrives as `nothing` and must not suppress the
        // engine env fallback.
        let named = vec![("kind".to_string(), Some(nothing()))];
        let a = argv_from_call(&PLAN, "tool", &["list"], &[], &named, &|k| {
            (k == "WS_KIND").then(|| s("engine-val"))
        })
        .expect("argv");
        let a: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(a.iter().any(|x| x == "--kind=engine-val"), "{a:?}");
    }

    #[test]
    fn positional_env_fills_absent_slot() {
        let plan = ArgPlan {
            args: &[PlanArg::Positional {
                id: "group",
                rest: false,
                env: Some("WS_GROUP"),
            }],
        };
        let named: Vec<(String, Option<Value>)> = vec![];
        let a = argv_from_call(&plan, "tool", &["list"], &[], &named, &|k| {
            (k == "WS_GROUP").then(|| s("env-group"))
        })
        .expect("argv");
        let a: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert_eq!(a.last().map(String::as_str), Some("env-group"), "{a:?}");
        // An explicit value wins over the env fallback.
        let a = argv_from_call(
            &plan,
            "tool",
            &["list"],
            &[s("call-group")],
            &named,
            &|_| Some(s("env-group")),
        )
        .expect("argv");
        let a: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert_eq!(a.last().map(String::as_str), Some("call-group"), "{a:?}");
    }

    #[test]
    fn non_rest_list_positional_is_error() {
        let named: Vec<(String, Option<Value>)> = vec![];
        let err = argv_from_call(
            &PLAN,
            "tool",
            &["list"],
            &[Value::list(vec![s("a"), s("b")], Span::test_data())],
            &named,
            &|_| None,
        )
        .unwrap_err();
        assert!(err.contains("expects a single value"), "{err}");
    }

    #[test]
    fn failure_message_strips_error_prefix() {
        assert_eq!(failure_message("error: boom\nusage: x"), "boom");
        assert_eq!(failure_message("\u{1b}[1merror:\u{1b}[0m styled"), "styled");
        assert_eq!(failure_message("plain first\nsecond"), "plain first");
    }
}
