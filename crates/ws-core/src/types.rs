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

/// The serde newtype name marking a [`Timestamp`]: serializers that
/// cannot represent native dates (JSON) see through it to the RFC3339
/// string; the Nushell value serializer intercepts it and emits a
/// native date. This name is the whole contract — no other type may
/// serialize under it.
pub const TIMESTAMP_SER_NAME: &str = "ws_timestamp";

/// A point in time with an explicit serialization contract: JSON
/// renders the scalar RFC3339 string (the long-standing wire form),
/// while date-aware serializers (Nushell values) recognize
/// [`TIMESTAMP_SER_NAME`] and emit a native datetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(pub time::OffsetDateTime);

impl Timestamp {
    pub fn to_rfc3339(&self) -> String {
        crate::paths::format_rfc3339(self.0)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_newtype_struct(TIMESTAMP_SER_NAME, &self.to_rfc3339())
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
    pub modified: Option<Timestamp>,
    /// Registered children; `None` when the manifest is malformed
    /// (`manifest_error` then carries the diagnostic).
    pub children: Option<Vec<Child>>,
    pub manifest_error: Option<String>,
}

/// One displayable value of a [`Workspace`], erased for table-driven
/// rendering: the CLI record loop iterates [`WorkspaceField::ALL`]
/// instead of hand-maintaining the field list. (Nushell renders
/// workspaces through generic serde instead — see `Timestamp` — and
/// `Child`/`StatusRow`/`Check` need no table either.)
pub enum FieldValue {
    Text(String),
    DateTime(Option<Timestamp>),
    Children(Option<Vec<Child>>),
    Nothing,
}

/// One displayable field of a [`Workspace`]: the closed identity set
/// both front doors render from. The enum is the identity; [`as_str`]
/// is the single spelling source for record keys and display labels
/// (like [`Kind`], the string form is a serialization edge only).
/// There is deliberately no parallel getter registry: [`Workspace::field_value`]
/// matches exhaustively on the variant, so a field's identity and its
/// value accessor cannot drift apart.
///
/// [`as_str`]: WorkspaceField::as_str
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceField {
    Name,
    Entry,
    Path,
    Group,
    Kind,
    Modified,
    Children,
    ManifestError,
}

impl WorkspaceField {
    /// Every field, in display/serialization order — the canonical
    /// iteration list both front doors render from. A new variant
    /// does not force inclusion here; the pinning test in this module
    /// guards the order against the `Workspace` serde shape.
    pub const ALL: [WorkspaceField; 8] = [
        WorkspaceField::Name,
        WorkspaceField::Entry,
        WorkspaceField::Path,
        WorkspaceField::Group,
        WorkspaceField::Kind,
        WorkspaceField::Modified,
        WorkspaceField::Children,
        WorkspaceField::ManifestError,
    ];

    /// The stable wire/display spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            WorkspaceField::Name => "name",
            WorkspaceField::Entry => "entry",
            WorkspaceField::Path => "path",
            WorkspaceField::Group => "group",
            WorkspaceField::Kind => "kind",
            WorkspaceField::Modified => "modified",
            WorkspaceField::Children => "children",
            WorkspaceField::ManifestError => "manifest_error",
        }
    }
}

impl std::fmt::Display for WorkspaceField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Workspace {
    /// Display value of one field. Exhaustive by construction: every
    /// [`WorkspaceField`] variant maps to its value here, with `None`
    /// optionals (`group`, `manifest_error`) rendering as `Nothing`.
    pub fn field_value(&self, field: WorkspaceField) -> FieldValue {
        match field {
            WorkspaceField::Name => FieldValue::Text(self.name.clone()),
            WorkspaceField::Entry => FieldValue::Text(self.entry.clone()),
            WorkspaceField::Path => FieldValue::Text(self.path.clone()),
            WorkspaceField::Group => self
                .group
                .clone()
                .map_or(FieldValue::Nothing, FieldValue::Text),
            WorkspaceField::Kind => FieldValue::Text(self.kind.as_str().to_string()),
            WorkspaceField::Modified => FieldValue::DateTime(self.modified),
            WorkspaceField::Children => FieldValue::Children(self.children.clone()),
            WorkspaceField::ManifestError => self
                .manifest_error
                .clone()
                .map_or(FieldValue::Nothing, FieldValue::Text),
        }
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

/// Which part of a `status` report a row describes. Serializes to the
/// stable spellings end users query in Nushell pipelines (`self` for
/// the workspace row itself); like [`Kind`], the string form is a
/// serialization edge only — core logic compares the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusRole {
    #[serde(rename = "self")]
    Workspace,
    Child,
}

impl StatusRole {
    /// Every role, for wire-spelling pinning tests.
    pub const ALL: [StatusRole; 2] = [StatusRole::Workspace, StatusRole::Child];

    /// The stable wire spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            StatusRole::Workspace => "self",
            StatusRole::Child => "child",
        }
    }
}

impl std::fmt::Display for StatusRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of `status`: the workspace itself, then its direct children.
#[derive(Debug, Clone, Serialize)]
pub struct StatusRow {
    pub role: StatusRole,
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

/// The closed vocabulary of removal outcomes reported by [`Effect`].
/// Serializes to the stable snake-case spellings used in JSON, Nushell
/// records, and Lua matching; like [`Kind`], the string form is a
/// serialization edge only — core logic compares the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    RemoveDir,
    RemoveWorktree,
    UnlinkAlias,
    DetachChild,
}

impl EffectKind {
    /// Every effect kind, for wire-spelling pinning tests.
    pub const ALL: [EffectKind; 4] = [
        EffectKind::RemoveDir,
        EffectKind::RemoveWorktree,
        EffectKind::UnlinkAlias,
        EffectKind::DetachChild,
    ];

    /// The stable wire spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            EffectKind::RemoveDir => "remove_dir",
            EffectKind::RemoveWorktree => "remove_worktree",
            EffectKind::UnlinkAlias => "unlink_alias",
            EffectKind::DetachChild => "detach_child",
        }
    }

    /// Whether this effect consumed the entry's directory contents.
    /// Exhaustive on purpose: a new variant must be classified here
    /// deliberately, because preview `consumes_contents`, partial-failure
    /// `uncertain`, and removal summaries all depend on it.
    pub fn is_physical(&self) -> bool {
        match self {
            EffectKind::RemoveDir | EffectKind::RemoveWorktree => true,
            EffectKind::UnlinkAlias | EffectKind::DetachChild => false,
        }
    }
}

impl std::fmt::Display for EffectKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A confirmed (or previewed) filesystem/Git outcome of a removal.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Effect {
    pub kind: EffectKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_path: Option<String>,
}

impl Effect {
    pub fn new(kind: EffectKind, path: String) -> Self {
        Effect {
            kind,
            parent: None,
            path,
            raw_path: None,
        }
    }
    pub fn detach(entry: String, parent: String, raw_path: String) -> Self {
        Effect {
            kind: EffectKind::DetachChild,
            parent: Some(parent),
            path: entry,
            raw_path: Some(raw_path),
        }
    }
    pub fn is_physical(&self) -> bool {
        self.kind.is_physical()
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

/// Which completion candidate set the `complete` operation returns.
/// A domain selector (parsed strictly from its stable spellings);
/// the transport argument struct that carries it lives in
/// `ws-commands`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Targets,
    Groups,
    Kinds,
}

impl CompletionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            CompletionKind::Targets => "targets",
            CompletionKind::Groups => "groups",
            CompletionKind::Kinds => "kinds",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "targets" => Some(CompletionKind::Targets),
            "groups" => Some(CompletionKind::Groups),
            "kinds" => Some(CompletionKind::Kinds),
            _ => None,
        }
    }
}

impl std::fmt::Display for CompletionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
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

    /// The enum is the wire contract: spellings (JSON/Nu serialization
    /// and `Display`) and the physical classification are pinned exactly.
    #[test]
    fn effect_kind_wire_spellings_and_physical_classification() {
        let expected = [
            (EffectKind::RemoveDir, "remove_dir", true),
            (EffectKind::RemoveWorktree, "remove_worktree", true),
            (EffectKind::UnlinkAlias, "unlink_alias", false),
            (EffectKind::DetachChild, "detach_child", false),
        ];
        assert_eq!(EffectKind::ALL.len(), expected.len());
        for (kind, spelling, physical) in expected {
            assert_eq!(kind.as_str(), spelling);
            assert_eq!(kind.to_string(), spelling);
            assert_eq!(kind.is_physical(), physical);
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{spelling}\"")
            );
            let effect = Effect::new(kind, "/p".to_string());
            assert_eq!(effect.is_physical(), physical);
            let rendered = serde_json::to_value(&effect).unwrap();
            assert_eq!(rendered["kind"], spelling);
        }
        // Detach records carry parent/raw_path; plain effects omit them.
        let detach = Effect::detach("/entry".into(), "/parent".into(), "kid".into());
        let rendered = serde_json::to_value(&detach).unwrap();
        assert_eq!(rendered["kind"], "detach_child");
        assert_eq!(rendered["parent"], "/parent");
        assert_eq!(rendered["raw_path"], "kid");
        let plain = serde_json::to_value(Effect::new(EffectKind::RemoveDir, "/p".into())).unwrap();
        assert!(plain.get("parent").is_none());
        assert!(plain.get("raw_path").is_none());
    }

    /// Role spellings are a user-facing wire contract (Nushell pipelines
    /// query `role == 'self'`), pinned independently of the enum shape.
    #[test]
    fn status_role_wire_spellings_pinned() {
        let expected = [
            (StatusRole::Workspace, "self"),
            (StatusRole::Child, "child"),
        ];
        assert_eq!(StatusRole::ALL.len(), expected.len());
        for (role, spelling) in expected {
            assert_eq!(role.as_str(), spelling);
            assert_eq!(role.to_string(), spelling);
            assert_eq!(
                serde_json::to_string(&role).unwrap(),
                format!("\"{spelling}\"")
            );
        }
    }

    fn demo_workspace() -> Workspace {
        Workspace {
            name: "demo-name".into(),
            entry: "/entry/demo".into(),
            path: "/tmp/demo".into(),
            group: Some("work".into()),
            kind: Kind::Repo,
            modified: Some(Timestamp(time::OffsetDateTime::UNIX_EPOCH)),
            children: Some(vec![Child {
                name: "kid".into(),
                path: "/tmp/demo/kid".into(),
                raw_path: "kid".into(),
                owned: true,
                kind: Kind::Default,
                missing: false,
            }]),
            manifest_error: Some("bad manifest".into()),
        }
    }

    /// `ALL` order and spellings are the display/serialization contract
    /// both front doors iterate; `Display` must agree with `as_str()`.
    #[test]
    fn workspace_field_all_spellings_order_and_display_pinned() {
        assert_eq!(
            WorkspaceField::ALL,
            [
                WorkspaceField::Name,
                WorkspaceField::Entry,
                WorkspaceField::Path,
                WorkspaceField::Group,
                WorkspaceField::Kind,
                WorkspaceField::Modified,
                WorkspaceField::Children,
                WorkspaceField::ManifestError,
            ]
        );
        let spellings: Vec<&str> = WorkspaceField::ALL.iter().map(|f| f.as_str()).collect();
        assert_eq!(
            spellings,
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
        for field in WorkspaceField::ALL {
            assert_eq!(field.to_string(), field.as_str());
        }
    }

    /// Every variant maps to its own value of the fixture workspace
    /// (distinguishable per field, so a swapped match arm fails).
    #[test]
    fn workspace_field_values_cover_every_variant() {
        let w = demo_workspace();
        assert!(matches!(
            w.field_value(WorkspaceField::Name),
            FieldValue::Text(ref s) if s == "demo-name"
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::Entry),
            FieldValue::Text(ref s) if s == "/entry/demo"
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::Path),
            FieldValue::Text(ref s) if s == "/tmp/demo"
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::Group),
            FieldValue::Text(ref s) if s == "work"
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::Kind),
            FieldValue::Text(ref s) if s == "repo"
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::Modified),
            FieldValue::DateTime(Some(dt)) if dt.0 == time::OffsetDateTime::UNIX_EPOCH
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::Children),
            FieldValue::Children(Some(ref list)) if list.len() == 1 && list[0].name == "kid"
        ));
        assert!(matches!(
            w.field_value(WorkspaceField::ManifestError),
            FieldValue::Text(ref s) if s == "bad manifest"
        ));
        // Absent optionals render as Nothing, per variant.
        let bare = Workspace {
            group: None,
            manifest_error: None,
            ..demo_workspace()
        };
        assert!(matches!(
            bare.field_value(WorkspaceField::Group),
            FieldValue::Nothing
        ));
        assert!(matches!(
            bare.field_value(WorkspaceField::ManifestError),
            FieldValue::Nothing
        ));
    }

    /// The serde JSON key order (struct declaration order) must stay
    /// in lockstep with `WorkspaceField::ALL` (Nu/CLI iteration order).
    /// Compares positions in the serialized string, not a decoded map.
    #[test]
    fn workspace_json_key_order_matches_field_all() {
        let rendered = serde_json::to_string(&demo_workspace()).unwrap();
        // The Timestamp marker is transparent to JSON: scalar RFC3339.
        assert!(
            rendered.contains("\"modified\":\"1970-01-01T00:00:00Z\""),
            "{rendered}"
        );
        let mut cursor = 0;
        for field in WorkspaceField::ALL {
            let needle = format!("\"{}\":", field.as_str());
            let at = rendered[cursor..]
                .find(&needle)
                .unwrap_or_else(|| panic!("key {needle} missing or out of order in {rendered}"));
            cursor += at + needle.len();
        }
    }
}
