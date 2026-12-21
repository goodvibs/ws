//! Domain error with a stable machine-readable code.
//!
//! `details` is attached to the error without becoming part of the
//! message: typed evidence stays here in core, and the outward
//! diagnostic projection (the JSON object adapters render — CLI
//! diagnostic, Nu `LabeledError` help text, Lua partial-removal
//! recovery) lives in `ws-commands::diagnostic`. Every payload is a
//! closed typed struct; there is no free-form JSON escape hatch, so
//! a new diagnostic shape is a new typed variant, reviewed as such.

use crate::types::Effect;
use serde::{Serialize, Serializer};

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

/// Serializes as the wire spelling (never the variant name): the
/// diagnostic projection, `Display`, and partial-cause serde all
/// share [`ErrorCode::as_str`] as the single source of truth.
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

/// Typed error payloads. The wire projection lives in
/// `ws-commands::diagnostic`; the `Serialize` shapes here define the
/// `details` object adapters render.
#[derive(Debug, Clone, Default)]
pub enum Details {
    #[default]
    Empty,
    /// Config validation failed; see [`InvalidConfigDetails`].
    InvalidConfig(InvalidConfigDetails),
    /// Unknown configured group; see [`UnknownGroupDetails`].
    UnknownGroup(UnknownGroupDetails),
    /// Removal refused because registered children remain; see
    /// [`HasChildrenDetails`].
    HasChildren(HasChildrenDetails),
    /// `ambiguous` resolution candidates.
    Candidates(Vec<Candidate>),
    /// Removal stopped part-way; see [`PartialDetails`].
    Partial(Box<PartialDetails>),
    /// A failed operation's cleanup deliberately retained resources
    /// it could not prove ownership of; see
    /// [`RetainedResourcesDetails`].
    RetainedResources(Box<RetainedResourcesDetails>),
}

/// Cleanup-incomplete evidence: the paths/branch compensation kept,
/// and the inspection/recovery action that resolves them. Wire
/// shape: `{"paths": [...], "branch"?..., "action": ...}`.
#[derive(Debug, Clone, Serialize)]
pub struct RetainedResourcesDetails {
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub action: String,
}

/// `invalid_config` evidence: the offending file and every validation
/// error found in it. Wire shape: `{"path": ..., "errors": [...]}`.
#[derive(Debug, Clone, Serialize)]
pub struct InvalidConfigDetails {
    pub path: String,
    pub errors: Vec<String>,
}

/// `unknown group` evidence: the configured names that could have
/// been meant. Wire shape: `{"available": [...]}`.
#[derive(Debug, Clone, Serialize)]
pub struct UnknownGroupDetails {
    pub available: Vec<String>,
}

/// Root-has-children refusal evidence. Wire shape:
/// `{"path": ..., "children": <count>}`.
#[derive(Debug, Clone, Serialize)]
pub struct HasChildrenDetails {
    pub path: String,
    pub children: usize,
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
    pub fn invalid_config(message: impl Into<String>, details: InvalidConfigDetails) -> Self {
        Self::with_details(
            ErrorCode::InvalidConfig,
            message,
            Details::InvalidConfig(details),
        )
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
        let available_note = if available.is_empty() {
            "no groups configured".to_string()
        } else {
            format!("available: {}", available.join(", "))
        };
        Self::with_details(
            ErrorCode::NotFound,
            format!("unknown group '{name}' ({available_note})"),
            Details::UnknownGroup(UnknownGroupDetails { available }),
        )
    }

    /// Removal refused because registered children remain, with the
    /// workspace path and child count attached as typed evidence.
    pub fn has_children(
        message: impl Into<String>,
        path: impl Into<String>,
        children: usize,
    ) -> Self {
        Self::with_details(
            ErrorCode::Ownership,
            message,
            Details::HasChildren(HasChildrenDetails {
                path: path.into(),
                children,
            }),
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

    /// Typed invalid-config evidence, when present.
    pub fn invalid_config_details(&self) -> Option<&InvalidConfigDetails> {
        match &self.details {
            Details::InvalidConfig(d) => Some(d),
            _ => None,
        }
    }

    /// Typed unknown-group evidence, when present.
    pub fn unknown_group_details(&self) -> Option<&UnknownGroupDetails> {
        match &self.details {
            Details::UnknownGroup(d) => Some(d),
            _ => None,
        }
    }

    /// Typed has-children evidence, when present.
    pub fn has_children_details(&self) -> Option<&HasChildrenDetails> {
        match &self.details {
            Details::HasChildren(d) => Some(d),
            _ => None,
        }
    }
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WsError {}

pub type WsResult<T> = Result<T, WsError>;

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
        assert!(matches!(WsError::not_found("x").details, Details::Empty));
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
        // Typed evidence here; the wire projection is pinned in
        // `ws-commands::diagnostic` tests.
        let err = WsError::unknown_group("nope", vec!["work".to_string(), "play".to_string()]);
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.message, "unknown group 'nope' (available: work, play)");
        assert_eq!(
            err.unknown_group_details().unwrap().available,
            ["work", "play"]
        );
        assert!(err.invalid_config_details().is_none());
    }

    #[test]
    fn invalid_config_shape() {
        let err = WsError::invalid_config(
            "bad config",
            InvalidConfigDetails {
                path: "/cfg/ws.toml".to_string(),
                errors: vec!["unknown key".to_string()],
            },
        );
        assert_eq!(err.code, ErrorCode::InvalidConfig);
        let d = err.invalid_config_details().unwrap();
        assert_eq!(d.path, "/cfg/ws.toml");
        assert_eq!(d.errors, ["unknown key"]);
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
        // Wire projection pinned in `ws-commands::diagnostic` tests.
        let rendered = serde_json::to_value(details).unwrap();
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
        assert_eq!(err.candidates().unwrap()[0].entry, "/w/shared");
    }
}
