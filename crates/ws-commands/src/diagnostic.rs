//! Shared diagnostic projection: core semantic errors in, the one
//! outward `{code, message, details}` object out.
//!
//! This is the only place a [`WsError`] becomes a wire diagnostic.
//! The CLI serializes it (and owns exit status: usage → 2, else 1);
//! Nushell translates it directly into a `LabeledError`; Lua keeps
//! consuming the CLI's JSON form as an intentional protocol,
//! partial-removal `completed`/`pending`/`uncertain` included.
//! Wire shapes are frozen by the tests below — `details` key sets
//! per variant are part of the adapter contract.

use serde::Serialize;
use serde_json::{json, Value};
use ws_core::error::{Details, ErrorCode, WsError};

/// The projected diagnostic: stable code, human message, typed
/// details rendered as a JSON object (empty details render `{}`).
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: ErrorCode,
    pub message: String,
    pub details: Value,
}

impl Diagnostic {
    pub fn from_error(err: &WsError) -> Self {
        Diagnostic {
            code: err.code,
            message: err.message.clone(),
            details: details_value(err),
        }
    }

    /// The full diagnostic as a JSON value.
    pub fn to_value(&self) -> Value {
        json!({
            "code": self.code.as_str(),
            "message": self.message,
            "details": self.details,
        })
    }
}

/// The `details` object for one error. Empty details render `{}`
/// (the historical shape adapters and Lua already handle).
pub fn details_value(err: &WsError) -> Value {
    match &err.details {
        Details::Empty => json!({}),
        Details::InvalidConfig(d) => serde_json::to_value(d).unwrap_or(Value::Null),
        Details::UnknownGroup(d) => serde_json::to_value(d).unwrap_or(Value::Null),
        Details::HasChildren(d) => serde_json::to_value(d).unwrap_or(Value::Null),
        Details::Candidates(c) => json!({ "candidates": c }),
        Details::Partial(d) => serde_json::to_value(&**d).unwrap_or(Value::Null),
        Details::RetainedResources(d) => serde_json::to_value(d).unwrap_or(Value::Null),
    }
}

/// Bridge argument-collection failures are usage failures: same
/// code, same message mapping the former core conversion produced,
/// so CLI diagnostics and exit codes are unchanged. The mapping
/// lives at this transport boundary, not in `ws-core`.
pub fn bridge_error(err: nu_bridge::Error) -> WsError {
    WsError::usage(err.message().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_core::error::InvalidConfigDetails;
    use ws_core::types::{Effect, EffectKind};

    fn detail_keys(v: &Value) -> Vec<String> {
        let obj = v.as_object().expect("details object");
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn empty_details_render_empty_object() {
        let err = WsError::not_found("x");
        assert_eq!(details_value(&err), json!({}));
        let diag = Diagnostic::from_error(&err).to_value();
        assert_eq!(diag["code"], "not_found");
        assert_eq!(diag["details"], json!({}));
    }

    #[test]
    fn invalid_config_wire_shape_pinned() {
        let err = WsError::invalid_config(
            "bad config",
            InvalidConfigDetails {
                path: "/cfg/ws.toml".to_string(),
                errors: vec!["e1".to_string(), "e2".to_string()],
            },
        );
        let details = details_value(&err);
        assert_eq!(detail_keys(&details), ["errors", "path"]);
        assert_eq!(details["path"], "/cfg/ws.toml");
        assert_eq!(details["errors"], json!(["e1", "e2"]));
    }

    #[test]
    fn unknown_group_wire_shape_pinned() {
        let err = WsError::unknown_group("nope", vec!["work".to_string(), "play".to_string()]);
        let diag = Diagnostic::from_error(&err).to_value();
        assert_eq!(diag["code"], "not_found");
        assert_eq!(diag["details"], json!({ "available": ["work", "play"] }));
    }

    #[test]
    fn has_children_wire_shape_pinned() {
        let err = WsError::has_children("has children", "/w/x", 3);
        let details = details_value(&err);
        assert_eq!(detail_keys(&details), ["children", "path"]);
        assert_eq!(details["path"], "/w/x");
        assert_eq!(details["children"], 3);
    }

    #[test]
    fn retained_resources_wire_shape_pinned() {
        use ws_core::error::{Details, RetainedResourcesDetails};
        let mut err = WsError::io("cleanup incomplete");
        err.details = Details::RetainedResources(Box::new(RetainedResourcesDetails {
            paths: vec!["/w/proj--feat".to_string()],
            branch: Some("feat/x".to_string()),
            action: "inspect and remove manually".to_string(),
        }));
        let diag = Diagnostic::from_error(&err).to_value();
        assert_eq!(diag["code"], "io");
        assert_eq!(diag["details"]["paths"], json!(["/w/proj--feat"]));
        assert_eq!(diag["details"]["branch"], "feat/x");
        assert_eq!(diag["details"]["action"], "inspect and remove manually");
    }

    #[test]
    fn candidates_and_partial_wire_shapes_pinned() {
        let err = WsError::ambiguous(
            "ambiguous",
            vec![ws_core::error::Candidate::entry("/w/shared")],
        );
        assert_eq!(details_value(&err)["candidates"][0]["entry"], "/w/shared");

        let done = Effect::new(EffectKind::RemoveDir, "/a".to_string());
        let err = WsError::partial_with_message(
            WsError::io("disk went away"),
            "removal stopped",
            vec![done.clone()],
            vec![],
            Some(Effect::new(EffectKind::RemoveDir, "/b".to_string())),
        );
        let diag = Diagnostic::from_error(&err).to_value();
        assert_eq!(diag["code"], "partial");
        assert_eq!(diag["details"]["cause"]["code"], "io");
        assert_eq!(diag["details"]["completed"][0]["path"], "/a");
        assert_eq!(diag["details"]["uncertain"]["path"], "/b");
    }
}
