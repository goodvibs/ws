use serde_json::{json, Value};

/// Domain error with a stable machine-readable code.
///
/// `details` is attached to the error without becoming part of the message:
/// the CLI renders it inside the JSON diagnostic object, the Nu plugin puts
/// it (compact JSON) into the `LabeledError` help text.
#[derive(Debug, Clone)]
pub struct WsError {
    pub code: String,
    pub message: String,
    pub details: Value,
}

impl WsError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        WsError {
            code: code.to_string(),
            message: message.into(),
            details: json!({}),
        }
    }

    pub fn with_details(code: &str, message: impl Into<String>, details: Value) -> Self {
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
    pub fn ambiguous(message: impl Into<String>, candidates: Vec<Value>) -> Self {
        Self::with_details("ambiguous", message, json!({ "candidates": candidates }))
    }
    pub fn already_exists(message: impl Into<String>) -> Self {
        Self::new("already_exists", message)
    }
    pub fn invalid_config(message: impl Into<String>, details: Value) -> Self {
        Self::with_details("invalid_config", message, details)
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

    /// Removal stopped part-way. `completed` effects were confirmed,
    /// `pending` effects were not executed, and `uncertain` names an action
    /// that was attempted but whose full effect could not be verified.
    pub fn partial(
        cause: WsError,
        completed: Vec<Value>,
        pending: Vec<Value>,
        uncertain: Option<Value>,
    ) -> Self {
        let message = cause.message.clone();
        WsError::with_details(
            "partial",
            message,
            json!({
                "cause": { "code": cause.code, "message": cause.message },
                "completed": completed,
                "pending": pending,
                "uncertain": uncertain,
            }),
        )
    }

    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "message": self.message,
            "details": self.details,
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
