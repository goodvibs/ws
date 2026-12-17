//! The CLI's single human-text formatter: pure renderers returning
//! `String`. Layout conventions (indents, alignment) live here and
//! nowhere else; `--json` output bypasses this module entirely.

use nu_bridge::CmdFlag;
use ws_commands::command_spec::{tree_children, tree_node, CommandNode, CommandSpec, COMMAND_TREE};
use ws_commands::Outcome;
use ws_core::error::WsError;
use ws_core::types::{Child, ChildRmOutcome, Preview, RemovalOutcome, Timestamp, Workspace};

/// One displayable value of a [`Workspace`], erased for table-driven
/// rendering: the CLI record loop iterates [`WorkspaceField::ALL`]
/// instead of hand-maintaining the field list. (Presentation lives
/// in the CLI: core keeps only the serde shape and
/// `TIMESTAMP_SER_NAME`; Nushell renders through generic serde.)
pub enum FieldValue {
    Text(String),
    DateTime(Option<Timestamp>),
    Children(Option<Vec<Child>>),
    Nothing,
}

/// One displayable field of a [`Workspace`]: the closed identity set
/// the CLI table renders from. The enum is the identity; [`as_str`]
/// is the single spelling source for record keys and display labels
/// (like `Kind`, the string form is a serialization edge only).
/// There is deliberately no parallel getter registry: [`workspace_field_value`]
/// matches exhaustively on the variant, so a field's identity and
/// its value accessor cannot drift apart.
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
    /// iteration list the CLI renders from. A new variant does not
    /// force inclusion here; the pinning tests guard the order
    /// against the `Workspace` serde shape.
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

/// Display value of one field of `rec`. Exhaustive by
/// construction: every [`WorkspaceField`] variant maps to its
/// value here, with `None` optionals (`group`, `manifest_error`)
/// rendering as `Nothing`. A free function because inherent impls
/// cannot live outside the defining crate.
pub fn workspace_field_value(rec: &Workspace, field: WorkspaceField) -> FieldValue {
    match field {
        WorkspaceField::Name => FieldValue::Text(rec.name.clone()),
        WorkspaceField::Entry => FieldValue::Text(rec.entry.clone()),
        WorkspaceField::Path => FieldValue::Text(rec.path.clone()),
        WorkspaceField::Group => rec
            .group
            .clone()
            .map_or(FieldValue::Nothing, FieldValue::Text),
        WorkspaceField::Kind => FieldValue::Text(rec.kind.as_str().to_string()),
        WorkspaceField::Modified => FieldValue::DateTime(rec.modified),
        WorkspaceField::Children => FieldValue::Children(rec.children.clone()),
        WorkspaceField::ManifestError => rec
            .manifest_error
            .clone()
            .map_or(FieldValue::Nothing, FieldValue::Text),
    }
}

/// Aligned column table: widths sized to the widest cell (header
/// included), two-space gutters, last column unpadded.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let render_row = |cells: &[String]| {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if i + 1 == cells.len() {
                    c.clone()
                } else {
                    format!("{:<width$}", c, width = widths[i])
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    let header_row: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
    let mut lines = vec![render_row(&header_row)];
    lines.extend(rows.iter().map(|r| render_row(r)));
    lines.join("\n")
}

/// `label: value` lines with labels padded to the widest label.
pub fn fields(pairs: &[(&str, String)]) -> String {
    let width = pairs
        .iter()
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or(0);
    pairs
        .iter()
        .map(|(label, value)| format!("{label:<width$}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Plain lines, joined.
pub fn items(lines: &[String]) -> String {
    lines.join("\n")
}

/// A titled block: `title:` followed by the body indented two spaces.
pub fn section(title: &str, body: &str) -> String {
    let indented = body
        .lines()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{title}:\n{indented}")
}

/// Numbered steps, each with indented command lines.
pub fn steps(steps: &[(&str, &[&str])]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for (i, (head, cmds)) in steps.iter().enumerate() {
        lines.push(format!("  {}. {}", i + 1, head));
        for cmd in *cmds {
            lines.push(format!("       {cmd}"));
        }
    }
    lines.join("\n")
}

/// One diagnostic: `error: <message>` plus an optional hint line.
pub fn error(e: &WsError, hint: Option<&str>) -> String {
    let mut out = format!("error: {}", e.message);
    if let Some(hint) = hint {
        out.push_str(&format!("\nhint: {hint}"));
    }
    out
}

fn preview(p: &Preview) -> String {
    let mut chunks = vec![format!("dry-run: {}", p.target)];
    if !p.actions.is_empty() {
        let lines: Vec<String> = p
            .actions
            .iter()
            .map(|a| format!("{} {}", a.kind, a.path))
            .collect();
        chunks.push(items(&lines));
    }
    if p.consumes_contents {
        chunks.push("(consumes directory contents)".to_string());
    }
    chunks.join("\n")
}

/// Human text for one erased handler outcome.
pub fn outcome(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Workspaces(rows) => {
            // Column choice is CLI presentation; cell values come
            // from the single field table below.
            let cell =
                |r: &ws_core::types::Workspace, field: WorkspaceField| match workspace_field_value(
                    r, field,
                ) {
                    FieldValue::Text(s) => s,
                    _ => "-".to_string(),
                };
            let cells: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    vec![
                        cell(r, WorkspaceField::Name),
                        cell(r, WorkspaceField::Group),
                        cell(r, WorkspaceField::Kind),
                        cell(r, WorkspaceField::Path),
                    ]
                })
                .collect();
            table(&["NAME", "GROUP", "KIND", "PATH"], &cells)
        }
        Outcome::Workspace(rec) => {
            let manifest_error = workspace_field_value(rec, WorkspaceField::ManifestError);
            let mut chunks: Vec<String> = Vec::new();
            let mut flat: Vec<(&'static str, String)> = Vec::new();
            for f in WorkspaceField::ALL {
                match workspace_field_value(rec, f) {
                    FieldValue::Text(s) => {
                        if f != WorkspaceField::ManifestError {
                            flat.push((f.as_str(), s));
                        }
                    }
                    FieldValue::Nothing => {
                        if f == WorkspaceField::Group {
                            flat.push((f.as_str(), "-".to_string()));
                        }
                    }
                    FieldValue::DateTime(Some(m)) => {
                        flat.push((f.as_str(), m.to_rfc3339()));
                    }
                    FieldValue::DateTime(None) => {}
                    FieldValue::Children(Some(children)) => {
                        if children.is_empty() {
                            flat.push((f.as_str(), "(none)".to_string()));
                        } else {
                            if !flat.is_empty() {
                                chunks.push(fields(&flat));
                                flat.clear();
                            }
                            let lines: Vec<String> = children
                                .iter()
                                .map(|c| {
                                    format!(
                                        "- {} ({}{}) {}",
                                        c.name,
                                        c.kind,
                                        if c.owned { ", owned" } else { "" },
                                        c.path
                                    )
                                })
                                .collect();
                            chunks.push(section(f.as_str(), &items(&lines)));
                        }
                    }
                    // Malformed manifest: the diagnostic rides in
                    // place of the children block.
                    FieldValue::Children(None) => {
                        if let FieldValue::Text(e) = &manifest_error {
                            flat.push((WorkspaceField::ManifestError.as_str(), e.clone()));
                        }
                    }
                }
            }
            if !flat.is_empty() {
                chunks.push(fields(&flat));
            }
            chunks.join("\n")
        }
        Outcome::Child(child) => child.path.clone(),
        Outcome::Text(text) => text.clone(),
        Outcome::Statuses(rows) => {
            let cells: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    let dirty = match r.dirty {
                        Some(true) => "dirty",
                        Some(false) => "clean",
                        None => "unknown",
                    };
                    vec![
                        r.role.to_string(),
                        r.name.clone(),
                        r.kind.as_str().to_string(),
                        dirty.to_string(),
                        if r.missing {
                            format!("{} (missing)", r.path)
                        } else {
                            r.path.clone()
                        },
                    ]
                })
                .collect();
            let mut chunks = vec![table(&["ROLE", "NAME", "KIND", "STATE", "PATH"], &cells)];
            let errors: Vec<String> = rows
                .iter()
                .filter_map(|r| r.error.as_ref().map(|e| format!("  error: {e}")))
                .collect();
            if !errors.is_empty() {
                chunks.push(items(&errors));
            }
            chunks.join("\n")
        }
        Outcome::Checks(checks) => {
            let cells: Vec<Vec<String>> = checks
                .iter()
                .map(|c| {
                    vec![
                        c.check.clone(),
                        c.target.clone(),
                        if c.ok { "ok" } else { "FAIL" }.to_string(),
                        c.message.clone(),
                    ]
                })
                .collect();
            table(&["CHECK", "TARGET", "STATUS", "MESSAGE"], &cells)
        }
        Outcome::Removal(outcome) => match outcome {
            RemovalOutcome::Preview(p) => preview(p),
            RemovalOutcome::Done(r) => {
                if r.effects.is_empty() {
                    format!("removed {}", r.path)
                } else {
                    let lines: Vec<String> = r
                        .effects
                        .iter()
                        .map(|e| format!("{} {}", e.kind, e.path))
                        .collect();
                    items(&lines)
                }
            }
        },
        Outcome::ChildRm(outcome) => match outcome {
            ChildRmOutcome::Preview(p) => preview(p),
            ChildRmOutcome::Done(r) => fields(&[
                ("path", r.child.path.clone()),
                ("deleted", r.deleted.to_string()),
            ]),
        },
        Outcome::Completions(_) => String::new(),
    }
}

/// Human text for one `ws rex` lifecycle outcome.
pub fn rex(outcome: &crate::rex_install::RexOutcome) -> String {
    use crate::rex_install::RexOutcome;
    match outcome {
        RexOutcome::Setup {
            already_linked,
            link,
            module,
            entry_file,
        } => {
            let head = if *already_linked {
                format!("Already linked: {} -> {}", link.display(), module.display())
            } else {
                format!("Linked: {} -> {}", link.display(), module.display())
            };
            let add_line = format!("Add this line to {}:", entry_file.display());
            format!(
                "{head}\n\nNext steps (ws rex setup does not modify {}):\n{}",
                entry_file.display(),
                steps(&[
                    (add_line.as_str(), &["require(\"ws_rex\").setup()"][..]),
                    (
                        "Verify and reload Rex:",
                        &["rex config check", "rex config reload"][..],
                    ),
                ])
            )
        }
        RexOutcome::Status {
            link,
            module,
            entry_file,
            ws_bin,
            store_bin,
            artifact,
            helper_protocol,
            helper_coordinator,
            ..
        } => {
            let mut rows = vec![
                ("Module source", module.display().to_string()),
                ("Rex entry file", entry_file.display().to_string()),
                (
                    "Module link",
                    format!("{} -> {}", link.display(), module.display()),
                ),
                (
                    "WS_BIN",
                    ws_bin.as_deref().unwrap_or("not configured").to_string(),
                ),
                (
                    "STORE_BIN",
                    store_bin.as_deref().unwrap_or("not configured").to_string(),
                ),
            ];
            if let Some(p) = helper_protocol {
                rows.push(("Helper protocol", p.to_string()));
            }
            if let Some(c) = helper_coordinator {
                rows.push((
                    "Helper coordinator",
                    if *c { "supported" } else { "not supported" }.to_string(),
                ));
            }
            use crate::rex_install::ArtifactClass;
            match artifact.classification {
                ArtifactClass::Legacy => rows.push((
                    "Artifact",
                    "legacy installation; run `ws rex setup` to migrate".to_string(),
                )),
                ArtifactClass::Modified => rows.push((
                    "Artifact",
                    "locally modified; run `ws rex setup --force` to overwrite".to_string(),
                )),
                ArtifactClass::Unknown => rows.push((
                    "Artifact",
                    "unrecognized module file; run `ws rex setup --force` to replace".to_string(),
                )),
                ArtifactClass::Stale => rows.push((
                    "Artifact",
                    "stale template; run `ws rex setup` to update".to_string(),
                )),
                ArtifactClass::Current => {}
            }
            fields(&rows)
        }
        RexOutcome::Unlink {
            removed,
            link,
            entry_file,
        } => {
            if *removed {
                format!(
                    "Removed symlink: {}\nNote: remove any require(\"ws_rex\") calls from {} manually.",
                    link.display(),
                    entry_file.display()
                )
            } else {
                format!("No symlink at {}", link.display())
            }
        }
    }
}

/// Indent for note continuation lines under a usage line.
const NOTE_INDENT: &str = "    ";

fn usage_flags(spec: &CommandSpec, allowed: Option<&[&str]>) -> String {
    fn one(f: &CmdFlag) -> String {
        let short = f.short.map(|c| format!("/-{c}")).unwrap_or_default();
        if f.takes_value {
            format!("[--{}{} {}]", f.long, short, f.value_name)
        } else {
            format!("[--{}{}]", f.long, short)
        }
    }
    let flags: Vec<&CmdFlag> = spec
        .flags
        .iter()
        .filter(|f| allowed.is_none_or(|a| a.contains(&f.long)))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    let mut seen_groups: Vec<&str> = Vec::new();
    for f in &flags {
        match f.group {
            Some(g) => {
                if seen_groups.contains(&g) {
                    continue;
                }
                seen_groups.push(g);
                let alts: Vec<String> = flags
                    .iter()
                    .filter(|x| x.group == Some(g))
                    .map(|x| one(x))
                    .collect();
                let inner: Vec<&str> = alts.iter().map(|a| &a[1..a.len() - 1]).collect();
                parts.push(format!("[{}]", inner.join(" | ")));
            }
            None => parts.push(one(f)),
        }
    }
    if spec.json {
        parts.push("[--json]".to_string());
    }
    parts.join(" ")
}

fn usage_line_named(spec: &CommandSpec, display: &str, allowed: Option<&[&str]>) -> String {
    let mut line = format!("  ws {display}");
    if !spec.arg_usage.is_empty() {
        line.push(' ');
        line.push_str(spec.arg_usage);
    }
    let flags = usage_flags(spec, allowed);
    if !flags.is_empty() {
        line.push(' ');
        line.push_str(&flags);
    }
    line
}

/// One usage line for a tree leaf, with the spec's note (if any) on
/// indented continuation lines.
fn usage_line(node: &CommandNode) -> String {
    let mut line = usage_line_named(node.spec, &node.display_name(), node.flags);
    if let Some(note) = node.spec.note {
        for text in note.lines() {
            line.push('\n');
            line.push_str(NOTE_INDENT);
            line.push_str(text);
        }
    }
    line
}

/// The full usage text, generated from the command inventory.
pub fn usage() -> String {
    let mut out = String::from("ws — workspace manager\n\nUSAGE:\n");
    let lines: Vec<String> = COMMAND_TREE
        .iter()
        .filter(|n| !n.hidden)
        .map(usage_line)
        .collect();
    out.push_str(&lines.join("\n"));
    out.push_str("\n  ws help");
    out
}

/// Help for a resolved tree path: a leaf renders its spec (with the
/// node's flag filter applied), a group prefix lists its children.
pub fn help_for_path(path: &[&str]) -> Option<String> {
    if let Some(node) = tree_node(path) {
        let spec = node.spec;
        let display = node.display_name();
        let mut out = if spec.description.is_empty() {
            format!("ws {display}\n")
        } else {
            format!("ws {display} — {}\n", spec.description)
        };
        out.push_str("\nUSAGE\n");
        out.push_str(&usage_line(node));
        out.push('\n');
        if !spec.positionals.is_empty() {
            out.push_str("\nARGUMENTS\n");
            for p in spec.positionals {
                let shown = if p.required {
                    p.name.to_uppercase()
                } else {
                    format!("[{}]", p.name.to_uppercase())
                };
                out.push_str(&format!("  {shown}  {}\n", p.description));
            }
        }
        let mut option_lines: Vec<String> = spec
            .flags
            .iter()
            .filter(|f| node.allows_flag(f.long))
            .map(|f| {
                let short = f.short.map(|c| format!("/-{c}")).unwrap_or_default();
                let value = if f.takes_value {
                    format!(" {}", f.value_name)
                } else {
                    String::new()
                };
                format!("  --{}{}{}  {}", f.long, short, value, f.description)
            })
            .collect();
        if spec.json {
            option_lines.push("  --json  Emit one JSON value on stdout".to_string());
        }
        if !option_lines.is_empty() {
            out.push_str("\nOPTIONS\n");
            out.push_str(&option_lines.join("\n"));
            out.push('\n');
        }
        return Some(out.trim_end().to_string());
    }
    let children = tree_children(path);
    if children.is_empty() {
        return None;
    }
    let joined = path.join(" ");
    let shared_desc = if children
        .iter()
        .all(|c| c.spec.slug == children[0].spec.slug)
    {
        children[0].spec.description
    } else {
        ""
    };
    let mut out = if shared_desc.is_empty() {
        format!("ws {joined}\n")
    } else {
        format!("ws {joined} — {shared_desc}\n")
    };
    out.push_str("\nUSAGE\n");
    for child in &children {
        out.push_str(&usage_line(child));
        out.push('\n');
    }
    Some(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_commands::command_spec::COMMANDS;

    #[test]
    fn usage_matches_golden() {
        let expected = "\
ws — workspace manager

USAGE:
  ws list [--group/-g GROUP] [--kind/-k KIND] [--json]
  ws info [TARGET] [--json]
  ws path [TARGET] [--pick/-p] [--lenient]
  ws create NAME_OR_PATH [--group/-g GROUP] [--git] [--json]
  ws child add TARGET [--parent/-p PARENT] [--owned] [--json]
  ws child rm CHILD [--parent/-p PARENT] [--delete] [--force/-f] [--dry-run] [--json]
  ws worktree add BRANCH [--repo/-r REPO] [--base/-b REF] [--dest/-d PATH | --parent/-p PARENT] [--json]
  ws worktree rm [TARGET] [--force/-f] [--dry-run] [--json]
  ws rm TARGET [--recursive/-r] [--force/-f] [--dry-run] [--json]
    Removing a workspace consumes its ordinary contents, including
    unregistered directories inside it; registered children are checked.
  ws status [TARGET] [--json]
  ws doctor [--json]
  ws rex setup [--config PATH] [--force] [--json]
  ws rex status [--config PATH] [--json]
  ws rex unlink [--config PATH] [--json]
  ws help";
        assert_eq!(usage(), expected);
    }

    #[test]
    fn help_renders_from_the_inventory() {
        assert_eq!(
            help_for_path(&["list"]).unwrap(),
            "ws list — List discovered workspaces\n\
             \n\
             USAGE\n\
             \x20 ws list [--group/-g GROUP] [--kind/-k KIND] [--json]\n\
             \n\
             OPTIONS\n\
             \x20 --group/-g GROUP  Filter by configured group name\n\
             \x20 --kind/-k KIND  Filter by kind (default, repo, worktree)\n\
             \x20 --json  Emit one JSON value on stdout"
        );
        let wt = help_for_path(&["worktree"]).unwrap();
        assert!(wt.contains("ws worktree add") && wt.contains("ws worktree rm"));
        let child = help_for_path(&["child"]).unwrap();
        assert!(child.contains("ws child add") && child.contains("ws child rm"));
        for c in COMMANDS.iter().filter(|c| c.cli) {
            let segments: Vec<&str> = c.cli_name.split(' ').collect();
            assert!(
                help_for_path(&segments).is_some(),
                "help for {}",
                c.cli_name
            );
        }
        assert!(help_for_path(&["frobnicate"]).is_none());
        // rm spells out the target and the consumption note. The
        // ARGUMENTS list brackets it (parser-optional; the handler
        // rejects a missing target), the USAGE line does not.
        let rm = help_for_path(&["rm"]).unwrap();
        assert!(rm.contains("ws rm TARGET "));
        assert!(rm.contains("[TARGET]  Workspace target (required; name it explicitly)"));
        assert!(rm.contains("consumes its ordinary contents"));
    }

    #[test]
    fn rex_help_renders_per_leaf() {
        let group = help_for_path(&["rex"]).unwrap();
        assert!(
            group.contains("ws rex setup [--config PATH] [--force] [--json]"),
            "{group}"
        );
        assert!(
            group.contains("ws rex status [--config PATH] [--json]"),
            "{group}"
        );
        let setup = help_for_path(&["rex", "setup"]).unwrap();
        assert!(setup.starts_with("ws rex setup —"), "{setup}");
        assert!(setup.contains("--force"), "{setup}");
        let status = help_for_path(&["rex", "status"]).unwrap();
        assert!(!status.contains("--force  "), "{status}");
    }

    #[test]
    fn table_sizes_to_content() {
        assert_eq!(
            table(
                &["A", "BB"],
                &[
                    vec!["x".to_string(), "yy".to_string()],
                    vec!["zzz".to_string(), "w".to_string()]
                ]
            ),
            "A    BB\nx    yy\nzzz  w"
        );
    }

    #[test]
    fn fields_pad_labels_to_widest() {
        assert_eq!(
            fields(&[("a", "1".to_string()), ("long", "2".to_string())]),
            "a   : 1\nlong: 2"
        );
    }

    #[test]
    fn checks_render_as_table() {
        let outcome = Outcome::Checks(vec![ws_core::types::Check {
            check: "config".to_string(),
            target: "t".to_string(),
            ok: true,
            message: "m".to_string(),
        }]);
        assert_eq!(
            super::outcome(&outcome),
            "CHECK   TARGET  STATUS  MESSAGE\nconfig  t       ok      m"
        );
    }

    #[test]
    fn status_missing_keeps_path() {
        let row = ws_core::types::StatusRow {
            role: ws_core::types::StatusRole::Workspace,
            name: "w".to_string(),
            path: "/gone".to_string(),
            kind: ws_core::types::Kind::Repo,
            owned: false,
            missing: true,
            branch: None,
            dirty: None,
            changes: None,
            ahead: None,
            behind: None,
            error: None,
        };
        let text = super::outcome(&Outcome::Statuses(vec![row]));
        assert!(text.contains("/gone (missing)"), "{text}");
        assert!(text.contains("unknown"), "{text}");
    }

    #[test]
    fn preview_renders_dry_run_block() {
        let p = Preview {
            target: "work/x".to_string(),
            actions: vec![ws_core::types::Effect::new(
                ws_core::types::EffectKind::RemoveDir,
                "/p".to_string(),
            )],
            consumes_contents: true,
        };
        assert_eq!(
            super::outcome(&Outcome::Removal(RemovalOutcome::Preview(p))),
            "dry-run: work/x\nremove_dir /p\n(consumes directory contents)"
        );
    }

    #[test]
    fn error_renders_with_hint() {
        let e = WsError::usage("unknown command: lst");
        assert_eq!(
            super::error(&e, Some("did you mean 'list'?")),
            "error: unknown command: lst\nhint: did you mean 'list'?"
        );
        assert_eq!(super::error(&e, None), "error: unknown command: lst");
    }

    fn demo_workspace() -> Workspace {
        Workspace {
            name: "demo-name".into(),
            entry: "/entry/demo".into(),
            path: "/tmp/demo".into(),
            group: Some("work".into()),
            kind: ws_core::types::Kind::Repo,
            modified: Some(Timestamp(time::OffsetDateTime::UNIX_EPOCH)),
            children: Some(vec![Child {
                name: "kid".into(),
                path: "/tmp/demo/kid".into(),
                raw_path: "kid".into(),
                owned: true,
                kind: ws_core::types::Kind::Default,
                missing: false,
            }]),
            manifest_error: Some("bad manifest".into()),
        }
    }

    /// `ALL` order and spellings are the display contract this
    /// module iterates; `Display` must agree with `as_str()`. The
    /// spellings are pinned against the core `Workspace` serde
    /// shape (core's own key-order test pins the same list).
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
            workspace_field_value(&w, WorkspaceField::Name),
            FieldValue::Text(ref s) if s == "demo-name"
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::Entry),
            FieldValue::Text(ref s) if s == "/entry/demo"
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::Path),
            FieldValue::Text(ref s) if s == "/tmp/demo"
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::Group),
            FieldValue::Text(ref s) if s == "work"
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::Kind),
            FieldValue::Text(ref s) if s == "repo"
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::Modified),
            FieldValue::DateTime(Some(dt)) if dt.0 == time::OffsetDateTime::UNIX_EPOCH
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::Children),
            FieldValue::Children(Some(ref list)) if list.len() == 1 && list[0].name == "kid"
        ));
        assert!(matches!(
            workspace_field_value(&w, WorkspaceField::ManifestError),
            FieldValue::Text(ref s) if s == "bad manifest"
        ));
        // Absent optionals render as Nothing, per variant.
        let bare = Workspace {
            group: None,
            manifest_error: None,
            ..demo_workspace()
        };
        assert!(matches!(
            workspace_field_value(&bare, WorkspaceField::Group),
            FieldValue::Nothing
        ));
        assert!(matches!(
            workspace_field_value(&bare, WorkspaceField::ManifestError),
            FieldValue::Nothing
        ));
    }
}
