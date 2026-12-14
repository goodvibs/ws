//! Domain error with a stable machine-readable code.
//!
//! `details` is attached to the error without becoming part of the message:
//! adapters render it as JSON (CLI diagnostic object, Nu `LabeledError`
//! help text, Lua partial-removal recovery). Structured payloads are typed
//! here; only `invalid_config` diagnostics remain free-form JSON.

use crate::types::Effect;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct WsError {
    pub code: String,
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
    pub code: String,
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
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        WsError {
            code: code.to_string(),
            message: message.into(),
            details: Details::Empty,
        }
    }

    pub fn with_details(code: &str, message: impl Into<String>, details: Details) -> Self {
        WsError {
            code: code.to_string(),
            message: message.into(),
            details,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new("usage", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }
    pub fn ambiguous(message: impl Into<String>, candidates: Vec<Candidate>) -> Self {
        Self::with_details("ambiguous", message, Details::Candidates(candidates))
    }
    pub fn already_exists(message: impl Into<String>) -> Self {
        Self::new("already_exists", message)
    }
    pub fn invalid_config(message: impl Into<String>, details: Value) -> Self {
        Self::with_details("invalid_config", message, Details::Json(details))
    }
    pub fn invalid_manifest(message: impl Into<String>) -> Self {
        Self::new("invalid_manifest", message)
    }
    pub fn invalid_path(message: impl Into<String>) -> Self {
        Self::new("invalid_path", message)
    }
    pub fn unrepresentable_path(message: impl Into<String>) -> Self {
        Self::new("unrepresentable_path", message)
    }
    pub fn protected(message: impl Into<String>) -> Self {
        Self::new("protected", message)
    }
    pub fn ownership(message: impl Into<String>) -> Self {
        Self::new("ownership", message)
    }
    pub fn git_refused(message: impl Into<String>) -> Self {
        Self::new("git_refused", message)
    }
    pub fn stale(message: impl Into<String>) -> Self {
        Self::new("stale", message)
    }
    pub fn busy(message: impl Into<String>) -> Self {
        Self::new("busy", message)
    }
    pub fn io(message: impl Into<String>) -> Self {
        Self::new("io", message)
    }
    pub fn git_failed(message: impl Into<String>) -> Self {
        Self::new("git_failed", message)
    }

    pub fn partial(
        cause: WsError,
        completed: Vec<Effect>,
        pending: Vec<Effect>,
        uncertain: Option<Effect>,
    ) -> Self {
        let message = cause.message.clone();
        Self::with_details(
            "partial",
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
            "code": self.code,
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

impl From<std::io::Error> for WsError {
    fn from(e: std::io::Error) -> Self {
        WsError::io(format!("{e}"))
    }
}
