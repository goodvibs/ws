//! The CLI's single human-text formatter: pure renderers returning
//! `String`. Layout conventions (indents, alignment) live here and
//! nowhere else; `--json` output bypasses this module entirely.

use ws_commands::Outcome;
use ws_core::error::WsError;
use ws_core::types::{MoveOutcome, MovePreview, Preview, RemovalOutcome, Workspace};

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

fn move_preview(p: &MovePreview) -> String {
    let mut chunks = vec![format!("dry-run: {} -> {}", p.source, p.dest)];
    if !p.repairs.is_empty() {
        chunks.push(section("git repairs", &items(&p.repairs)));
    }
    if !p.manifest_edits.is_empty() {
        chunks.push(section("manifest edits", &items(&p.manifest_edits)));
    }
    chunks.join("\n")
}

/// One diagnostic: `error: <message>`.
pub fn error(e: &WsError) -> String {
    format!("error: {}", e.message)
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
            // Column choice is CLI presentation.
            let cells: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    vec![
                        r.name.clone(),
                        r.group.clone().unwrap_or_else(|| "-".to_string()),
                        r.kind.as_str().to_string(),
                        r.path.clone(),
                    ]
                })
                .collect();
            table(&["NAME", "GROUP", "KIND", "PATH"], &cells)
        }
        Outcome::Workspace(rec) => {
            // Destructured without `..`: a new `Workspace` field
            // fails compilation here until it is rendered.
            let Workspace {
                name,
                entry,
                path,
                group,
                kind,
                modified,
                children,
                manifest_error,
            } = rec;
            let mut flat: Vec<(&'static str, String)> = vec![
                ("name", name.clone()),
                ("entry", entry.clone()),
                ("path", path.clone()),
                ("group", group.clone().unwrap_or_else(|| "-".to_string())),
                ("kind", kind.as_str().to_string()),
            ];
            if let Some(m) = modified {
                flat.push(("modified", m.to_rfc3339()));
            }
            // Malformed manifest (`children: None`): the diagnostic
            // rides in place of the children block. When children
            // are present, `manifest_error` stays hidden.
            let children_section = match children {
                Some(list) if list.is_empty() => {
                    flat.push(("children", "(none)".to_string()));
                    None
                }
                Some(list) => {
                    let lines: Vec<String> = list
                        .iter()
                        .map(|c| format!("- {} ({}) {}", c.name, c.kind, c.path))
                        .collect();
                    Some(section("children", &items(&lines)))
                }
                None => {
                    if let Some(e) = manifest_error {
                        flat.push(("manifest_error", e.clone()));
                    }
                    None
                }
            };
            let mut chunks = vec![fields(&flat)];
            if let Some(section_text) = children_section {
                chunks.push(section_text);
            }
            chunks.join("\n")
        }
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
        Outcome::Move(outcome) => match outcome {
            MoveOutcome::Preview(p) => move_preview(p),
            MoveOutcome::Done(r) => fields(&[
                ("moved", format!("{} -> {}", r.source, r.workspace.path)),
                ("name", r.workspace.name.clone()),
                (
                    "group",
                    r.workspace.group.clone().unwrap_or_else(|| "-".to_string()),
                ),
                ("kind", r.workspace.kind.as_str().to_string()),
            ]),
        },
        Outcome::Completions(items) => items.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_core::types::{Child, Timestamp};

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
            missing: true,
            branch: None,
            dirty: None,
            changes: None,
            ahead: None,
            behind: None,
            error: None,
            group: Some("g".to_string()),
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
    fn error_renders_message() {
        let e = WsError::usage("unknown command: lst");
        assert_eq!(super::error(&e), "error: unknown command: lst");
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
                kind: ws_core::types::Kind::Default,
                missing: false,
            }]),
            manifest_error: Some("bad manifest".into()),
        }
    }

    /// Byte-exact pins for the `Workspace` detail rendering.
    /// `demo_workspace` deliberately carries both children and a
    /// manifest error: the error stays hidden while children render.
    #[test]
    fn workspace_detail_goldens() {
        let demo = demo_workspace();
        assert_eq!(
            super::outcome(&Outcome::Workspace(demo.clone())),
            "name    : demo-name\nentry   : /entry/demo\npath    : /tmp/demo\ngroup   : work\nkind    : repo\nmodified: 1970-01-01T00:00:00Z\nchildren:\n  - kid (default) /tmp/demo/kid"
        );
        let malformed = Workspace {
            children: None,
            manifest_error: Some("bad manifest".into()),
            group: None,
            modified: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspace(malformed)),
            "name          : demo-name\nentry         : /entry/demo\npath          : /tmp/demo\ngroup         : -\nkind          : repo\nmanifest_error: bad manifest"
        );
        let both_none = Workspace {
            children: None,
            manifest_error: None,
            group: None,
            modified: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspace(both_none)),
            "name : demo-name\nentry: /entry/demo\npath : /tmp/demo\ngroup: -\nkind : repo"
        );
        let empty_children = Workspace {
            children: Some(vec![]),
            manifest_error: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspace(empty_children)),
            "name    : demo-name\nentry   : /entry/demo\npath    : /tmp/demo\ngroup   : work\nkind    : repo\nmodified: 1970-01-01T00:00:00Z\nchildren: (none)"
        );
    }

    #[test]
    fn workspaces_table_golden() {
        let demo = demo_workspace();
        let bare = Workspace {
            name: "bare".into(),
            path: "/tmp/bare".into(),
            group: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspaces(vec![demo, bare])),
            "NAME       GROUP  KIND  PATH\ndemo-name  work   repo  /tmp/demo\nbare       -      repo  /tmp/bare"
        );
    }
}
