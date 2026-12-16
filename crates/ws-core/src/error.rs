//! Domain error with a stable machine-readable code.
//!
//! `details` is attached to the error without becoming part of the message:
//! adapters render it as JSON (CLI diagnostic object, Nu `LabeledError`
//! help text, Lua partial-removal recovery). Structured payloads are typed
//! here; only `invalid_config` diagnostics remain free-form JSON.

use crate::types::Effect;
use serde::{Serialize, Serializer};
use serde_json::{json, Value};

/// Stable machine-readable error code: the wire contract adapters
/// render into JSON `code` fields. Variants are exhaustive so a new
/// code must be declared here (with its wire spelling) rather than
/// coined as a string at a call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    Usage,
    NotFound,
    Ambiguous,
    AlreadyExists,
    InvalidConfig,
    InvalidManifest,
    InvalidPath,
    UnrepresentablePath,
    Protected,
    Ownership,
    GitRefused,
    Stale,
    Busy,
    Io,
    GitFailed,
    Partial,
}

impl ErrorCode {
    /// Every code, for wire-spelling pinning tests.
    pub const ALL: [ErrorCode; 16] = [
        ErrorCode::Usage,
        ErrorCode::NotFound,
        ErrorCode::Ambiguous,
        ErrorCode::AlreadyExists,
        ErrorCode::InvalidConfig,
        ErrorCode::InvalidManifest,
        ErrorCode::InvalidPath,
        ErrorCode::UnrepresentablePath,
        ErrorCode::Protected,
        ErrorCode::Ownership,
        ErrorCode::GitRefused,
        ErrorCode::Stale,
        ErrorCode::Busy,
        ErrorCode::Io,
        ErrorCode::GitFailed,
        ErrorCode::Partial,
    ];

    /// The stable wire spelling.
    pub const fn as_str(&self) -> &'static str {
        match self {
            ErrorCode::Usage => "usage",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Ambiguous => "ambiguous",
            ErrorCode::AlreadyExists => "already_exists",
            ErrorCode::InvalidConfig => "invalid_config",
            ErrorCode::InvalidManifest => "invalid_manifest",
            ErrorCode::InvalidPath => "invalid_path",
            ErrorCode::UnrepresentablePath => "unrepresentable_path",
            ErrorCode::Protected => "protected",
            ErrorCode::Ownership => "ownership",
            ErrorCode::GitRefused => "git_refused",
            ErrorCode::Stale => "stale",
            ErrorCode::Busy => "busy",
            ErrorCode::Io => "io",
            ErrorCode::GitFailed => "git_failed",
            ErrorCode::Partial => "partial",
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Serializes as the wire spelling (never the variant name): `to_json`,
/// `Display`, and partial-cause serde all share [`ErrorCode::as_str`]
/// as the single source of truth.
impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct WsError {
    pub code: ErrorCode,
    pub message: String,
    pub details: Details,
}

/// Typed error payloads. Serialized via [`WsError::details_value`].
#[derive(Debug, Clone, Default)]
pub enum Details {
    #[default]
    Empty,
    /// Free-form JSON (config validation diagnostics).
    Json(Value),
    /// `ambiguous` resolution candidates.
    Candidates(Vec<Candidate>),
    /// Removal stopped part-way; see [`PartialDetails`].
    Partial(Box<PartialDetails>),
}

/// One ambiguous-resolution candidate. `entry` is always present; the other
/// fields appear only where the resolution context provides them.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub entry: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl Candidate {
    pub fn entry(entry: impl Into<String>) -> Self {
        Candidate {
            entry: entry.into(),
            group: None,
            name: None,
            path: None,
        }
    }
    pub fn workspace(entry: String, group: Option<String>, name: String) -> Self {
        Candidate {
            entry,
            group,
            name: Some(name),
            path: None,
        }
    }
    pub fn child_path(path: String) -> Self {
        Candidate {
            entry: path.clone(),
            group: None,
            name: None,
            path: Some(path),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CauseDetails {
    pub code: ErrorCode,
    pub message: String,
}

/// Removal stopped part-way. `completed` effects were confirmed, `pending`
/// effects were not executed, and `uncertain` names an action that was
/// attempted but whose full effect could not be verified.
#[derive(Debug, Clone, Serialize)]
pub struct PartialDetails {
    pub cause: CauseDetails,
    pub completed: Vec<Effect>,
    pub pending: Vec<Effect>,
    pub uncertain: Option<Effect>,
}

impl WsError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        WsError {
            code,
            message: message.into(),
            details: Details::Empty,
        }
    }

    pub(crate) fn with_details(
        code: ErrorCode,
        message: impl Into<String>,
        details: Details,
    ) -> Self {
        WsError {
            code,
            message: message.into(),
            details,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Usage, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }
    pub fn ambiguous(message: impl Into<String>, candidates: Vec<Candidate>) -> Self {
        Self::with_details(
            ErrorCode::Ambiguous,
            message,
            Details::Candidates(candidates),
        )
    }
    pub fn already_exists(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::AlreadyExists, message)
    }
    pub fn invalid_config(message: impl Into<String>, details: Value) -> Self {
        Self::with_details(ErrorCode::InvalidConfig, message, Details::Json(details))
    }
    pub fn invalid_manifest(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidManifest, message)
    }
    pub fn invalid_path(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidPath, message)
    }
    pub fn unrepresentable_path(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::UnrepresentablePath, message)
    }
    pub fn protected(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Protected, message)
    }
    pub fn ownership(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Ownership, message)
    }
    pub fn git_refused(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::GitRefused, message)
    }
    pub fn stale(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Stale, message)
    }
    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Busy, message)
    }
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Io, message)
    }
    pub fn git_failed(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::GitFailed, message)
    }

    /// Unknown configured group, with the available names attached as
    /// `details.available` for adapters to render.
    pub fn unknown_group(name: &str, available: Vec<String>) -> Self {
        Self::with_details(
            ErrorCode::NotFound,
            format!(
                "unknown group '{name}' (available: {})",
                available.join(", ")
            ),
            Details::Json(json!({ "available": available })),
        )
    }

    /// Whether this is an invocation/usage failure (exit code 2 in the
    /// CLI, a labeled error in Nushell).
    pub fn is_usage(&self) -> bool {
        self.code == ErrorCode::Usage
    }

    pub fn partial(
        cause: WsError,
        completed: Vec<Effect>,
        pending: Vec<Effect>,
        uncertain: Option<Effect>,
    ) -> Self {
        let message = cause.message.clone();
        Self::partial_with_message(cause, message, completed, pending, uncertain)
    }

    /// Like [`WsError::partial`] with an explicit message, so callers
    /// compose the full diagnostic at construction instead of patching
    /// the error afterward.
    pub fn partial_with_message(
        cause: WsError,
        message: impl Into<String>,
        completed: Vec<Effect>,
        pending: Vec<Effect>,
        uncertain: Option<Effect>,
    ) -> Self {
        Self::with_details(
            ErrorCode::Partial,
            message,
            Details::Partial(Box::new(PartialDetails {
                cause: CauseDetails {
                    code: cause.code,
                    message: cause.message,
                },
                completed,
                pending,
                uncertain,
            })),
        )
    }

    pub fn partial_details(&self) -> Option<&PartialDetails> {
        match &self.details {
            Details::Partial(d) => Some(d),
            _ => None,
        }
    }

    pub fn candidates(&self) -> Option<&[Candidate]> {
        match &self.details {
            Details::Candidates(c) => Some(c),
            _ => None,
        }
    }

    /// The JSON form adapters render. Empty details render as `{}`.
    pub fn details_value(&self) -> Value {
        match &self.details {
            Details::Empty => json!({}),
            Details::Json(v) => v.clone(),
            Details::Candidates(c) => json!({ "candidates": c }),
            Details::Partial(d) => serde_json::to_value(&**d).unwrap_or(Value::Null),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code.as_str(),
            "message": self.message,
            "details": self.details_value(),
        })
    }
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WsError {}

pub type WsResult<T> = Result<T, WsError>;

/// Bridge argument-collection failures are usage failures: same code,
/// same message, so CLI diagnostics and exit codes are unchanged.
impl From<nu_bridge::Error> for WsError {
    fn from(e: nu_bridge::Error) -> Self {
        WsError::usage(e.message().to_string())
    }
}

impl From<std::io::Error> for WsError {
    fn from(e: std::io::Error) -> Self {
        WsError::io(format!("{e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EffectKind;

    #[test]
    fn constructor_codes_and_usage() {
        assert_eq!(WsError::usage("x").code, ErrorCode::Usage);
        assert!(WsError::usage("x").is_usage());
        assert!(!WsError::not_found("x").is_usage());
        assert_eq!(WsError::protected("x").code, ErrorCode::Protected);
        assert_eq!(WsError::git_failed("x").code, ErrorCode::GitFailed);
        assert_eq!(WsError::not_found("x").details_value(), json!({}));
    }

    /// The enum is the wire contract: spellings (and serde output,
    /// which partial-cause JSON relies on) are pinned exactly.
    #[test]
    fn error_code_wire_spellings_pinned() {
        let expected = [
            "usage",
            "not_found",
            "ambiguous",
            "already_exists",
            "invalid_config",
            "invalid_manifest",
            "invalid_path",
            "unrepresentable_path",
            "protected",
            "ownership",
            "git_refused",
            "stale",
            "busy",
            "io",
            "git_failed",
            "partial",
        ];
        assert_eq!(ErrorCode::ALL.len(), expected.len());
        for (code, spelling) in ErrorCode::ALL.iter().zip(expected.iter()) {
            assert_eq!(code.as_str(), *spelling);
            assert_eq!(code.to_string(), *spelling);
            assert_eq!(
                serde_json::to_string(code).unwrap(),
                format!("\"{spelling}\"")
            );
        }
    }

    #[test]
    fn unknown_group_shape() {
        let err = WsError::unknown_group("nope", vec!["work".to_string(), "play".to_string()]);
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.message, "unknown group 'nope' (available: work, play)");
        assert_eq!(
            err.details_value(),
            json!({ "available": ["work", "play"] })
        );
        let rendered = err.to_json();
        assert_eq!(rendered["code"], "not_found");
        assert_eq!(rendered["details"]["available"][0], "work");
    }

    #[test]
    fn partial_with_message_preserves_cause_and_effects() {
        let cause = WsError::io("disk went away");
        let done = Effect::new(EffectKind::RemoveDir, "/a".to_string());
        let pending = Effect::new(EffectKind::RemoveDir, "/b".to_string());
        let err = WsError::partial_with_message(
            cause,
            "removal stopped: disk went away; completed: /a; pending: /b",
            vec![done.clone()],
            vec![pending.clone()],
            None,
        );
        assert_eq!(err.code, ErrorCode::Partial);
        assert!(err.message.starts_with("removal stopped: disk went away"));
        let details = err.partial_details().unwrap();
        assert_eq!(details.cause.code, ErrorCode::Io);
        assert_eq!(details.cause.message, "disk went away");
        assert_eq!(details.completed, vec![done]);
        assert_eq!(details.pending, vec![pending]);
        assert!(details.uncertain.is_none());
        let rendered = err.details_value();
        assert_eq!(rendered["cause"]["code"], "io");
        assert_eq!(rendered["completed"][0]["kind"], "remove_dir");
    }

    #[test]
    fn candidates_shape() {
        let err = WsError::ambiguous(
            "ambiguous",
            vec![Candidate::workspace(
                "/w/shared".to_string(),
                Some("work".to_string()),
                "shared".to_string(),
            )],
        );
        assert_eq!(err.candidates().unwrap().len(), 1);
        assert_eq!(err.details_value()["candidates"][0]["entry"], "/w/shared");
    }
}
