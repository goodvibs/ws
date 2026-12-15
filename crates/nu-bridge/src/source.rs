//! Uniform argument sources and the shared extraction policy.
//!
//! A front door reduces one call to an [`ArgSource`] (the CLI tokenizes
//! argv; the plugin reduces an `EvaluatedCall` to [`CallValues`]), and
//! generated per-command parsers read arguments exclusively through
//! that trait — so arity, missing, coercion, and validation policy live
//! here, once, instead of in mirrored per-surface code.

use crate::error::Error;

/// One Nushell call value, reduced to what argument parsing needs. This
/// is the neutral stand-in for `nu_protocol::Value` (behind the `plugin`
/// feature): the plugin converts an `EvaluatedCall` once, generically,
/// and generated parsers consume this.
#[derive(Debug, Clone, PartialEq)]
pub enum CallValue {
    /// String-like value (including globs and coerced scalars).
    Text(String),
    /// Explicit boolean (how `mod.nu`-style wrappers pass switches).
    Bool(bool),
    /// Present with a non-scalar value (counts as "given" for switches).
    Present,
}

/// An `EvaluatedCall` reduced to positionals + named values, in order.
#[derive(Debug, Clone, Default)]
pub struct CallValues {
    pub positionals: Vec<Option<CallValue>>,
    pub named: Vec<(String, Option<CallValue>)>,
}

impl CallValues {
    pub fn positional_text(&self, idx: usize) -> Option<String> {
        self.positionals
            .get(idx)
            .and_then(|o| o.as_ref())
            .and_then(value_text)
    }
    pub fn named_text(&self, name: &str) -> Option<String> {
        self.named
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_ref())
            .and_then(value_text)
    }
    pub fn named_switch(&self, name: &str) -> bool {
        match self.named.iter().find(|(n, _)| n == name) {
            None => false,
            Some((_, Some(CallValue::Bool(b)))) => *b,
            Some((_, Some(_))) => true,
            Some((_, None)) => true,
        }
    }
}

fn value_text(v: &CallValue) -> Option<String> {
    match v {
        CallValue::Text(s) => Some(s.clone()),
        // Mirrors the plugin coercion of non-string scalars.
        CallValue::Bool(b) => Some(b.to_string()),
        CallValue::Present => None,
    }
}

/// One uniform view over a call's arguments, whichever front door
/// collected them.
pub trait ArgSource {
    /// Text of the `idx`-th positional, if supplied as text. A present
    /// but non-text value (`Present`) counts as supplied for arity but
    /// has no text.
    fn positional_text(&self, idx: usize) -> Option<String>;
    /// How many positional slots were supplied (text or not).
    fn positional_count(&self) -> usize;
    fn flag_text(&self, long: &str) -> Option<String>;
    fn flag_switch(&self, long: &str) -> bool;
}

impl ArgSource for CallValues {
    fn positional_text(&self, idx: usize) -> Option<String> {
        self.positionals
            .get(idx)
            .and_then(|o| o.as_ref())
            .and_then(value_text)
    }
    fn positional_count(&self) -> usize {
        self.positionals.iter().filter(|o| o.is_some()).count()
    }
    fn flag_text(&self, long: &str) -> Option<String> {
        self.named_text(long)
    }
    fn flag_switch(&self, long: &str) -> bool {
        self.named_switch(long)
    }
}

/// How many positionals a command accepts; checked identically on both
/// front doors before any field is extracted.
#[derive(Debug, Clone, Copy)]
pub enum PosArity {
    /// No positionals allowed.
    Exact0,
    /// Exactly one required positional.
    OneRequired { label: &'static str },
    /// At most one optional positional.
    OneOptional { what: &'static str },
    /// At most `n` positionals (required-ness is per-field).
    AtMost(usize),
}

pub fn check_arity(count: usize, arity: PosArity) -> Result<(), Error> {
    match arity {
        PosArity::Exact0 if count != 0 => Err(Error::usage(format!(
            "expected arguments, got {count} positional argument(s)"
        ))),
        PosArity::OneRequired { label } if count != 1 => Err(Error::usage(format!(
            "expected {label}, got {count} positional argument(s)"
        ))),
        PosArity::OneOptional { what } if count > 1 => {
            Err(Error::usage(format!("expected at most one {what}")))
        }
        PosArity::AtMost(n) if count > n => Err(Error::usage(format!(
            "expected at most {n} positional argument(s), got {count}"
        ))),
        _ => Ok(()),
    }
}

/// Extract a required positional: text present → convert; absent (or
/// present-but-non-text) → the one missing-required diagnostic.
pub fn req_positional<T: FromText>(
    text: Option<String>,
    count: usize,
    label: &str,
) -> Result<T, Error> {
    match text {
        Some(v) => T::from_text(&v).map_err(Error::Usage),
        None => Err(Error::usage(format!(
            "expected {label}, got {count} positional argument(s)"
        ))),
    }
}

/// Mutual-exclusion check for a `group`: generated parsers collect the
/// longs of present group members and pass them here. Two present
/// members read `cannot specify both --a and --b`; more read as a list.
pub fn exclusive_group(present: &[&str]) -> Result<(), Error> {
    match present {
        [] | [_] => Ok(()),
        [a, b] => Err(Error::usage(format!("cannot specify both --{a} and --{b}"))),
        many => Err(Error::usage(format!(
            "cannot specify more than one of {}",
            many.iter()
                .map(|l| format!("--{l}"))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Extract an optional value (positional or flag): absent or
/// present-but-non-text reads as "not given".
pub fn opt_value<T: FromText>(text: Option<String>) -> Result<Option<T>, Error> {
    match text {
        Some(v) => Ok(Some(T::from_text(&v).map_err(Error::Usage)?)),
        None => Ok(None),
    }
}

/// Extract a required flag value.
pub fn req_flag<T: FromText>(text: Option<String>, long: &str) -> Result<T, Error> {
    match text {
        Some(v) => T::from_text(&v).map_err(Error::Usage),
        None => Err(Error::usage(format!("missing required option: --{long}"))),
    }
}

/// Conversion from a raw flag/positional string into a typed field value.
/// Implemented by the bridge for `String` and by consumers for domain
/// types where validation must happen identically on both front doors.
/// Errors carry the full diagnostic message; front doors map them into
/// their own error type (the bridge wraps them as [`Error::Usage`]).
pub trait FromText: Sized {
    fn from_text(s: &str) -> Result<Self, String>;
}

impl FromText for String {
    fn from_text(s: &str) -> Result<Self, String> {
        Ok(s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Option<CallValue> {
        Some(CallValue::Text(s.to_string()))
    }

    #[test]
    fn switch_semantics_cover_bare_and_bool_forms() {
        let v = CallValues {
            positionals: vec![text("x"), Some(CallValue::Present)],
            named: vec![
                ("bare".into(), None),
                ("on".into(), Some(CallValue::Bool(true))),
                ("off".into(), Some(CallValue::Bool(false))),
                ("other".into(), Some(CallValue::Present)),
            ],
        };
        assert!(v.named_switch("bare"));
        assert!(v.named_switch("on"));
        assert!(!v.named_switch("off"));
        assert!(v.named_switch("other"));
        assert!(!v.named_switch("absent"));
    }

    #[test]
    fn present_counts_for_arity_but_has_no_text() {
        let v = CallValues {
            positionals: vec![text("x"), Some(CallValue::Present)],
            named: vec![],
        };
        assert_eq!(v.positional_count(), 2);
        assert_eq!(v.positional_text(0).as_deref(), Some("x"));
        assert_eq!(v.positional_text(1), None);
    }

    #[test]
    fn missing_messages_are_autogenerated() {
        let e = req_positional::<String>(None, 0, "TARGET").unwrap_err();
        assert_eq!(e.message(), "expected TARGET, got 0 positional argument(s)");
        let e = req_flag::<String>(None, "group").unwrap_err();
        assert_eq!(e.message(), "missing required option: --group");
    }

    #[test]
    fn exclusive_group_names_present_members() {
        assert!(exclusive_group(&[]).is_ok());
        assert!(exclusive_group(&["dest"]).is_ok());
        let e = exclusive_group(&["dest", "parent"]).unwrap_err();
        assert_eq!(e.message(), "cannot specify both --dest and --parent");
        let e = exclusive_group(&["a", "b", "c"]).unwrap_err();
        assert_eq!(e.message(), "cannot specify more than one of --a, --b, --c");
    }
}
