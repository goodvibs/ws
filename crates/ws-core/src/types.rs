use serde::{Serialize, Serializer};

/// What a directory is, as the core sees it. Serializes to the stable
/// lowercase spellings used in JSON, Nushell records, and Lua matching;
/// the string form is a serialization edge only — core logic compares
/// the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Default,
    Repo,
    Worktree,
    Missing,
    Symlink,
}

impl Kind {
    /// The listable kinds, in advertisement order. The single source
    /// for the kind spellings `ws complete kinds` and `--kind` accept.
    pub const ALL: [Kind; 3] = [Kind::Default, Kind::Repo, Kind::Worktree];

    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Default => "default",
            Kind::Repo => "repo",
            Kind::Worktree => "worktree",
            Kind::Missing => "missing",
            Kind::Symlink => "symlink",
        }
    }

    pub fn parse(s: &str) -> Kind {
        match s {
            "repo" => Kind::Repo,
            "worktree" => Kind::Worktree,
            "missing" => Kind::Missing,
            "symlink" => Kind::Symlink,
            _ => Kind::Default,
        }
    }

    /// Strict parse for user-supplied kind filters: only the listable
    /// kinds ([`Kind::ALL`]) are accepted.
    pub fn parse_strict(s: &str) -> Option<Kind> {
        Kind::ALL.iter().copied().find(|k| k.as_str() == s)
    }

    /// A real Git checkout (main repo or linked worktree).
    pub fn is_checkout(&self) -> bool {
        matches!(self, Kind::Repo | Kind::Worktree)
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A discovered or explicitly selected workspace directory.
///
/// `entry` is the absolute selected spelling (a group alias keeps its name);
/// `path` is the canonical directory it resolves to.
#[derive(Debug, Clone, Serialize)]
pub struct Workspace {
    pub name: String,
    pub entry: String,
    pub path: String,
    pub group: Option<String>,
    pub kind: Kind,
    #[serde(serialize_with = "serialize_modified")]
    pub modified: Option<time::OffsetDateTime>,
    /// Registered children; `None` when the manifest is malformed
    /// (`manifest_error` then carries the diagnostic).
    pub children: Option<Vec<Child>>,
    pub manifest_error: Option<String>,
}

/// Serializes `modified` as an RFC3339 string (or null), keeping the JSON
/// wire form identical to the former string field.
fn serialize_modified<S>(modified: &Option<time::OffsetDateTime>, ser: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match modified {
        Some(dt) => ser.serialize_some(&crate::paths::format_rfc3339(*dt)),
        None => ser.serialize_none(),
    }
}

/// One displayable value of a [`Workspace`], erased for table-driven
/// rendering: the CLI record loop and the Nushell record builder both
/// iterate [`WORKSPACE_FIELDS`] instead of hand-maintaining the field
/// list. (`Child`/`StatusRow`/`Check` need no table — their consumers
/// already derive from the serde shapes.)
pub enum FieldValue {
    Text(String),
    DateTime(Option<time::OffsetDateTime>),
    Children(Option<Vec<Child>>),
    Nothing,
}

/// One `Workspace` display field: stable name plus typed getter.
pub struct DisplayField {
    pub name: &'static str,
    pub get: fn(&Workspace) -> FieldValue,
}

/// The `Workspace` field list, in display/serialization order — the one
/// list both front doors render from.
pub static WORKSPACE_FIELDS: &[DisplayField] = &[
    DisplayField {
        name: "name",
        get: |w| FieldValue::Text(w.name.clone()),
    },
    DisplayField {
        name: "entry",
        get: |w| FieldValue::Text(w.entry.clone()),
    },
    DisplayField {
        name: "path",
        get: |w| FieldValue::Text(w.path.clone()),
    },
    DisplayField {
        name: "group",
        get: |w| {
            w.group
                .clone()
                .map_or(FieldValue::Nothing, FieldValue::Text)
        },
    },
    DisplayField {
        name: "kind",
        get: |w| FieldValue::Text(w.kind.as_str().to_string()),
    },
    DisplayField {
        name: "modified",
        get: |w| FieldValue::DateTime(w.modified),
    },
    DisplayField {
        name: "children",
        get: |w| FieldValue::Children(w.children.clone()),
    },
    DisplayField {
        name: "manifest_error",
        get: |w| {
            w.manifest_error
                .clone()
                .map_or(FieldValue::Nothing, FieldValue::Text)
        },
    },
];

impl Workspace {
    /// Display value of one named field (`Nothing` for unknown names).
    pub fn field_value(&self, name: &str) -> FieldValue {
        WORKSPACE_FIELDS
            .iter()
            .find(|f| f.name == name)
            .map(|f| (f.get)(self))
            .unwrap_or(FieldValue::Nothing)
    }
}

/// A child registration from a parent workspace's `.ws.toml`, resolved.
#[derive(Debug, Clone, Serialize)]
pub struct Child {
    pub name: String,
    pub path: String,
    pub raw_path: String,
    pub owned: bool,
    pub kind: Kind,
    pub missing: bool,
}

/// One row of `status`: the workspace itself, then its direct children.
#[derive(Debug, Clone, Serialize)]
pub struct StatusRow {
    pub role: String,
    pub name: String,
    pub path: String,
    pub kind: Kind,
    pub owned: bool,
    pub missing: bool,
    pub branch: Option<String>,
    pub dirty: Option<bool>,
    pub changes: Option<i64>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub check: String,
    pub target: String,
    pub ok: bool,
    pub message: String,
}

/// A confirmed (or previewed) filesystem/Git outcome of a removal.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Effect {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_path: Option<String>,
}

impl Effect {
    pub fn new(kind: &str, path: String) -> Self {
        Effect {
            kind: kind.to_string(),
            parent: None,
            path,
            raw_path: None,
        }
    }
    pub fn detach(entry: String, parent: String, raw_path: String) -> Self {
        Effect {
            kind: "detach_child".to_string(),
            parent: Some(parent),
            path: entry,
            raw_path: Some(raw_path),
        }
    }
    pub fn is_physical(&self) -> bool {
        self.kind == "remove_dir" || self.kind == "remove_worktree"
    }
}

/// The result of `--dry-run`: the ordered intended effects of this call only.
/// It is not a persisted token and authorizes nothing by itself.
#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub target: String,
    pub actions: Vec<Effect>,
    pub consumes_contents: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemovalResult {
    pub path: String,
    pub kind: Kind,
    pub removed: bool,
    pub removed_children: Vec<String>,
    pub detached_children: Vec<String>,
    pub effects: Vec<Effect>,
}

/// Result of `child rm`: the selected child as it was before detach,
/// plus whether its directory was deleted by this call and the effects.
#[derive(Debug, Clone, Serialize)]
pub struct ChildRmResult {
    #[serde(flatten)]
    pub child: Child,
    pub deleted: bool,
    pub effects: Vec<Effect>,
}

/// Outcome of a removal operation in either preview or executed form.
#[derive(Debug)]
pub enum RemovalOutcome {
    Preview(Preview),
    Done(RemovalResult),
}

#[derive(Debug)]
pub enum ChildRmOutcome {
    Preview(Preview),
    Done(ChildRmResult),
}

/// The erased result of any command handler, rendered generically by each
/// front door (CLI text/JSON, Nushell values). Handlers return this so
/// dispatch needs no per-command return-type plumbing.
#[derive(Debug)]
pub enum Outcome {
    Workspaces(Vec<Workspace>),
    Workspace(Workspace),
    Child(Child),
    /// A single plain string (`path` command; rendered bare on the CLI).
    Text(String),
    Statuses(Vec<StatusRow>),
    Checks(Vec<Check>),
    Removal(RemovalOutcome),
    ChildRm(ChildRmOutcome),
    /// Completion candidates (`complete` command, Nushell only).
    Completions(Vec<String>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_spellings_roundtrip() {
        for (kind, spelling) in [
            (Kind::Default, "default"),
            (Kind::Repo, "repo"),
            (Kind::Worktree, "worktree"),
            (Kind::Missing, "missing"),
            (Kind::Symlink, "symlink"),
        ] {
            assert_eq!(kind.as_str(), spelling);
            assert_eq!(Kind::parse(spelling), kind);
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::json!(spelling)
            );
        }
        assert_eq!(Kind::parse("bogus"), Kind::Default);
        assert!(Kind::Repo.is_checkout());
        assert!(!Kind::Default.is_checkout());
    }

    #[test]
    fn workspace_display_table_is_the_single_field_list() {
        let names: Vec<&str> = WORKSPACE_FIELDS.iter().map(|f| f.name).collect();
        assert_eq!(
            names,
            [
                "name",
                "entry",
                "path",
                "group",
                "kind",
                "modified",
                "children",
                "manifest_error"
            ]
        );
        let w = Workspace {
            name: "demo".into(),
            entry: "demo".into(),
            path: "/tmp/demo".into(),
            group: None,
            kind: Kind::Repo,
            modified: None,
            children: None,
            manifest_error: Some("bad manifest".into()),
        };
        assert!(matches!(w.field_value("group"), FieldValue::Nothing));
        assert!(matches!(w.field_value("name"), FieldValue::Text(ref s) if s == "demo"));
        assert!(matches!(w.field_value("kind"), FieldValue::Text(ref s) if s == "repo"));
        assert!(matches!(
            w.field_value("modified"),
            FieldValue::DateTime(None)
        ));
        assert!(matches!(
            w.field_value("manifest_error"),
            FieldValue::Text(ref s) if s == "bad manifest"
        ));
        assert!(matches!(w.field_value("bogus"), FieldValue::Nothing));
    }
}
