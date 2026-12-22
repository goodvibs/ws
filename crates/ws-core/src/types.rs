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

impl std::str::FromStr for Kind {
    type Err = String;

    /// Strict parse for user-supplied spellings (transport-owned
    /// wrappers delegate here): only the listable kinds accept.
    fn from_str(s: &str) -> Result<Self, String> {
        Kind::parse_strict(s)
            .ok_or_else(|| format!("invalid kind '{s}' (expected: default, repo, worktree)"))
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

/// A contained child registration from a parent workspace's
/// `.ws.toml`, resolved. Children are always physically inside
/// their parent (containment is validated, never asserted by a
/// stored flag), so there is no ownership field to disagree with
/// the filesystem.
#[derive(Debug, Clone, Serialize)]
pub struct Child {
    pub name: String,
    pub path: String,
    pub raw_path: String,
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
    pub missing: bool,
    pub branch: Option<String>,
    pub dirty: Option<bool>,
    pub changes: Option<i64>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub error: Option<String>,
    /// Namespace of the workspace the row describes (its group
    /// name): lets shell pipelines re-derive the row's
    /// qualified target (`group:name`) without a path spelling.
    pub group: Option<String>,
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

    /// Whether executing this effect removes the entry itself (as
    /// opposed to only detaching a registration). Removal summaries
    /// classify children by this: an unlinked alias child was
    /// removed, even though its target was never touched.
    /// Exhaustive on purpose: a new variant must be classified here
    /// deliberately.
    pub fn removes_entry(&self) -> bool {
        match self {
            EffectKind::RemoveDir | EffectKind::RemoveWorktree | EffectKind::UnlinkAlias => true,
            EffectKind::DetachChild => false,
        }
    }

    /// Whether executing this effect consumes the entry's directory
    /// contents. Preview `consumes_contents` depends on this;
    /// unlinking an alias never consumes its target's contents.
    pub fn consumes_contents(&self) -> bool {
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

/// Outcome of a removal operation in either preview or executed form.
#[derive(Debug)]
pub enum RemovalOutcome {
    Preview(Preview),
    Done(RemovalResult),
}

/// The result of `mv --dry-run`: the planned rename plus the Git
/// repair invocations and manifest edits execution would perform.
/// Like [`Preview`], it authorizes nothing by itself.
#[derive(Debug, Clone, Serialize)]
pub struct MovePreview {
    pub source: String,
    pub dest: String,
    pub repairs: Vec<String>,
    pub manifest_edits: Vec<String>,
}

/// Result of a completed `mv`: the moved workspace record
/// (flattened) plus the source canonical path it moved from.
#[derive(Debug, Clone, Serialize)]
pub struct MoveResult {
    #[serde(flatten)]
    pub workspace: Workspace,
    pub source: String,
}

/// Outcome of a move operation in either preview or executed form.
#[derive(Debug)]
pub enum MoveOutcome {
    Preview(MovePreview),
    Done(MoveResult),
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
    pub const fn as_str(self) -> &'static str {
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

impl std::str::FromStr for CompletionKind {
    type Err = String;

    /// Strict parse for user-supplied spellings (transport-owned
    /// wrappers delegate here): only the documented selectors
    /// accept, never a silent fall-through.
    fn from_str(s: &str) -> Result<Self, String> {
        CompletionKind::parse(s).ok_or_else(|| {
            format!("invalid completion kind '{s}' (expected: targets, groups, kinds)")
        })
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

    /// `FromStr` is the strict user-spelling parse transport
    /// wrappers delegate to: only the listable kinds accept, and
    /// the rejection message names the expected spellings.
    #[test]
    fn kind_from_str_is_strict() {
        for (kind, spelling) in [
            (Kind::Default, "default"),
            (Kind::Repo, "repo"),
            (Kind::Worktree, "worktree"),
        ] {
            assert_eq!(spelling.parse::<Kind>().unwrap(), kind);
        }
        for rejected in ["missing", "symlink", "bogus", ""] {
            assert_eq!(
                rejected.parse::<Kind>().unwrap_err(),
                format!("invalid kind '{rejected}' (expected: default, repo, worktree)")
            );
        }
        for (kind, spelling) in [
            (CompletionKind::Targets, "targets"),
            (CompletionKind::Groups, "groups"),
            (CompletionKind::Kinds, "kinds"),
        ] {
            assert_eq!(spelling.parse::<CompletionKind>().unwrap(), kind);
            assert_eq!(kind.as_str(), spelling);
        }
        assert_eq!(
            "bogus".parse::<CompletionKind>().unwrap_err(),
            "invalid completion kind 'bogus' (expected: targets, groups, kinds)"
        );
    }

    /// The enum is the wire contract: spellings (JSON/Nu serialization
    /// and `Display`) and both classifications are pinned exactly.
    #[test]
    fn effect_kind_wire_spellings_and_classifications() {
        let expected = [
            // (kind, spelling, removes_entry, consumes_contents)
            (EffectKind::RemoveDir, "remove_dir", true, true),
            (EffectKind::RemoveWorktree, "remove_worktree", true, true),
            (EffectKind::UnlinkAlias, "unlink_alias", true, false),
            (EffectKind::DetachChild, "detach_child", false, false),
        ];
        assert_eq!(EffectKind::ALL.len(), expected.len());
        for (kind, spelling, removes_entry, consumes) in expected {
            assert_eq!(kind.as_str(), spelling);
            assert_eq!(kind.to_string(), spelling);
            assert_eq!(kind.removes_entry(), removes_entry);
            assert_eq!(kind.consumes_contents(), consumes);
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{spelling}\"")
            );
            let effect = Effect::new(kind, "/p".to_string());
            assert_eq!(effect.kind.removes_entry(), removes_entry);
            assert_eq!(effect.kind.consumes_contents(), consumes);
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
                kind: Kind::Default,
                missing: false,
            }]),
            manifest_error: Some("bad manifest".into()),
        }
    }

    /// The serde JSON key order (struct declaration order) is the
    /// contract the Nushell record rendering iterates (pinned there
    /// independently). The CLI detail renderer destructures the
    /// struct without `..`, so new fields fail compilation there
    /// rather than via this list.
    /// Compares positions in the serialized string, not a decoded map.
    #[test]
    fn workspace_json_key_order_pinned() {
        let rendered = serde_json::to_string(&demo_workspace()).unwrap();
        // The Timestamp marker is transparent to JSON: scalar RFC3339.
        assert!(
            rendered.contains("\"modified\":\"1970-01-01T00:00:00Z\""),
            "{rendered}"
        );
        let mut cursor = 0;
        for key in [
            "name",
            "entry",
            "path",
            "group",
            "kind",
            "modified",
            "children",
            "manifest_error",
        ] {
            let needle = format!("\"{key}\":");
            let at = rendered[cursor..]
                .find(&needle)
                .unwrap_or_else(|| panic!("key {needle} missing or out of order in {rendered}"));
            cursor += at + needle.len();
        }
    }
}
