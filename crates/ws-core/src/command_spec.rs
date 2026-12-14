//! The single inventory of the public command surface.
//!
//! The CLI derives its flag specs and usage text from this data, and the
//! Nushell plugin derives its signatures from it, so a command or flag is
//! declared once. `nu/ws/mod.nu` wrappers and the Rex Lua adapter's argv
//! remain manual across their language seams.

/// One flag of a command.
pub struct FlagSpec {
    pub long: &'static str,
    pub short: Option<char>,
    pub takes_value: bool,
    /// Value placeholder for usage rendering (empty for switches).
    pub value_name: &'static str,
    pub description: &'static str,
    /// Included in the Nushell plugin signature (CLI-only flags are false).
    pub nu: bool,
}

/// One positional argument.
pub struct PositionalSpec {
    pub name: &'static str,
    pub required: bool,
    pub description: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    /// Structured values (records/lists).
    Any,
    /// A single plain string (only `path`).
    Text,
}

/// One command in the inventory.
pub struct CommandSpec {
    /// CLI command name, e.g. `list` or `child add`.
    pub name: &'static str,
    /// Plugin command name, e.g. `ws-core-list` (empty for CLI-only).
    pub nu_name: &'static str,
    pub description: &'static str,
    /// Positional placeholder for usage text, e.g. `[TARGET]` (empty if none).
    pub arg_usage: &'static str,
    /// Extra usage lines after this command's line, verbatim (with indent).
    pub note: Option<&'static str>,
    /// Verbatim flags segment for usage when generated rendering is wrong
    /// (worktree add's `--dest | --parent` alternation).
    pub usage_flags_override: Option<&'static str>,
    pub output: OutputKind,
    /// Has a CLI invocation (the Nu-only `complete` does not).
    pub cli: bool,
    /// Accepts `--json` on the CLI (everything except `path`).
    pub json: bool,
    pub positionals: &'static [PositionalSpec],
    pub flags: &'static [FlagSpec],
}

impl CommandSpec {
    /// Flag spec in the shape the CLI parser consumes, with `--json`
    /// appended when the command accepts it.
    pub fn parse_spec(&self) -> Vec<(&'static str, Option<char>, bool)> {
        let mut spec: Vec<(&'static str, Option<char>, bool)> = self
            .flags
            .iter()
            .map(|f| (f.long, f.short, f.takes_value))
            .collect();
        if self.json {
            spec.push(("json", None, false));
        }
        spec
    }

    fn usage_flags(&self) -> String {
        if let Some(over) = self.usage_flags_override {
            return over.to_string();
        }
        let mut parts: Vec<String> = self
            .flags
            .iter()
            .map(|f| {
                let short = f.short.map(|c| format!("/-{c}")).unwrap_or_default();
                if f.takes_value {
                    format!("[--{}{} {}]", f.long, short, f.value_name)
                } else {
                    format!("[--{}{}]", f.long, short)
                }
            })
            .collect();
        if self.json {
            parts.push("[--json]".to_string());
        }
        parts.join(" ")
    }

    fn usage_line(&self) -> String {
        let mut line = format!("  ws {}", self.name);
        if !self.arg_usage.is_empty() {
            line.push(' ');
            line.push_str(self.arg_usage);
        }
        let flags = self.usage_flags();
        if !flags.is_empty() {
            line.push(' ');
            line.push_str(&flags);
        }
        if let Some(note) = self.note {
            line.push('\n');
            line.push_str(note);
        }
        line
    }
}

const fn flag(
    long: &'static str,
    short: Option<char>,
    takes_value: bool,
    value_name: &'static str,
    description: &'static str,
    nu: bool,
) -> FlagSpec {
    FlagSpec {
        long,
        short,
        takes_value,
        value_name,
        description,
        nu,
    }
}

const fn pos(name: &'static str, required: bool, description: &'static str) -> PositionalSpec {
    PositionalSpec {
        name,
        required,
        description,
    }
}

const TARGET_DESC: &str = "Workspace target (defaults to PWD)";

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "list",
        nu_name: "ws-core-list",
        description: "List discovered workspaces",
        arg_usage: "",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[],
        flags: &[
            flag("group", Some('g'), true, "GROUP", "Filter by configured group name", true),
            flag("kind", Some('k'), true, "KIND", "Filter by kind (default, repo, worktree)", true),
        ],
    },
    CommandSpec {
        name: "info",
        nu_name: "ws-core-info",
        description: "Inspect a workspace and its children",
        arg_usage: "[TARGET]",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("target", false, TARGET_DESC)],
        flags: &[],
    },
    CommandSpec {
        name: "path",
        nu_name: "ws-core-path",
        description: "Resolve a workspace target to its canonical path",
        arg_usage: "[TARGET]",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Text,
        cli: true,
        json: false,
        positionals: &[pos("target", false, TARGET_DESC)],
        flags: &[flag(
            "pick",
            Some('p'),
            false,
            "",
            "Interactively pick a workspace",
            false,
        )],
    },
    CommandSpec {
        name: "create",
        nu_name: "ws-core-create",
        description: "Create a new workspace directory",
        arg_usage: "NAME_OR_PATH",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos(
            "name_or_path",
            true,
            "Directory name (with --group) or path",
        )],
        flags: &[
            flag("group", Some('g'), true, "GROUP", "Create inside a configured group", true),
            flag("git", None, false, "", "Initialize a git repository", true),
        ],
    },
    CommandSpec {
        name: "child add",
        nu_name: "ws-core-child-add",
        description: "Attach an existing directory as a child",
        arg_usage: "TARGET",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("target", true, "Child workspace target")],
        flags: &[
            flag("parent", Some('p'), true, "PARENT", "Parent workspace (defaults to PWD)", true),
            flag("owned", None, false, "", "Mark child as owned by parent workspace", true),
        ],
    },
    CommandSpec {
        name: "child rm",
        nu_name: "ws-core-child-rm",
        description: "Detach (and optionally delete) a child workspace",
        arg_usage: "CHILD",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("target", true, "Child path, relative path, or name")],
        flags: &[
            flag("parent", Some('p'), true, "PARENT", "Parent workspace (defaults to PWD)", true),
            flag("delete", None, false, "", "Also remove the child directory on disk (owned only)", true),
            flag("force", Some('f'), false, "", "Force removal of a dirty worktree or git repository", true),
            flag("dry-run", None, false, "", "Preview the removal without mutating anything", true),
        ],
    },
    CommandSpec {
        name: "worktree add",
        nu_name: "ws-core-worktree-add",
        description: "Create a linked git worktree",
        arg_usage: "BRANCH",
        note: None,
        usage_flags_override: Some(
            "[--repo/-r REPO] [--base/-b REF] [--dest/-d PATH | --parent/-p PARENT] [--json]",
        ),
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("branch", true, "Branch name to check out or create")],
        flags: &[
            flag("repo", Some('r'), true, "REPO", "Source repository (defaults to PWD)", true),
            flag("base", Some('b'), true, "REF", "Base ref for new branches", true),
            flag("dest", Some('d'), true, "PATH", "Explicit destination directory", true),
            flag("parent", Some('p'), true, "PARENT", "Parent workspace to place worktree inside and register owned", true),
        ],
    },
    CommandSpec {
        name: "worktree rm",
        nu_name: "ws-core-worktree-rm",
        description: "Remove a linked git worktree (branch kept)",
        arg_usage: "[TARGET]",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("target", false, "Worktree target (defaults to PWD)")],
        flags: &[
            flag("force", Some('f'), false, "", "Remove even with uncommitted changes", true),
            flag("dry-run", None, false, "", "Preview the removal without mutating anything", true),
        ],
    },
    CommandSpec {
        name: "rm",
        nu_name: "ws-core-rm",
        description: "Remove a workspace with child and repository guardrails",
        arg_usage: "TARGET",
        note: Some(
            "      Removing a workspace consumes its ordinary contents, including\n      unregistered directories inside it; registered children are checked.",
        ),
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("target", false, TARGET_DESC)],
        flags: &[
            flag("recursive", Some('r'), false, "", "Remove owned children before the workspace", true),
            flag("force", Some('f'), false, "", "Force removal of dirty worktrees or git repositories", true),
            flag("dry-run", None, false, "", "Preview the removal without mutating anything", true),
        ],
    },
    CommandSpec {
        name: "status",
        nu_name: "ws-core-status",
        description: "Show structured git status for a workspace and children",
        arg_usage: "[TARGET]",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[pos("target", false, TARGET_DESC)],
        flags: &[],
    },
    CommandSpec {
        name: "doctor",
        nu_name: "ws-core-doctor",
        description: "Run health checks on configuration and workspaces",
        arg_usage: "",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[],
        flags: &[],
    },
    CommandSpec {
        name: "rex",
        nu_name: "",
        description: "",
        arg_usage: "setup|status|unlink",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: true,
        json: true,
        positionals: &[],
        flags: &[
            flag("config", None, true, "PATH", "", false),
            flag("force", None, false, "", "", false),
        ],
    },
    CommandSpec {
        name: "complete",
        nu_name: "ws-core-complete",
        description: "Completion data for ws wrappers",
        arg_usage: "KIND",
        note: None,
        usage_flags_override: None,
        output: OutputKind::Any,
        cli: false,
        json: false,
        positionals: &[pos(
            "kind",
            true,
            "Completion kind: targets, groups, or kinds",
        )],
        flags: &[],
    },
];

/// Look up a command by CLI name.
pub fn find(name: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// Look up a command by plugin (`ws-core-*`) name.
pub fn find_nu(nu_name: &str) -> Option<&'static CommandSpec> {
    COMMANDS
        .iter()
        .find(|c| c.nu_name == nu_name && !c.nu_name.is_empty())
}

/// The full CLI usage text, generated from the inventory.
pub fn usage_text() -> String {
    let mut out = String::from("ws — workspace manager\n\nUSAGE:\n");
    let lines: Vec<String> = COMMANDS
        .iter()
        .filter(|c| c.cli)
        .map(|c| c.usage_line())
        .collect();
    out.push_str(&lines.join("\n"));
    out.push_str("\n  ws help");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_text_matches_golden() {
        let expected = "\
ws — workspace manager

USAGE:
  ws list [--group/-g GROUP] [--kind/-k KIND] [--json]
  ws info [TARGET] [--json]
  ws path [TARGET] [--pick/-p]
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
  ws rex setup|status|unlink [--config PATH] [--force] [--json]
  ws help";
        assert_eq!(usage_text(), expected);
    }

    #[test]
    fn every_command_has_a_unique_name() {
        for (i, c) in COMMANDS.iter().enumerate() {
            assert!(
                COMMANDS[..i].iter().all(|o| o.name != c.name),
                "duplicate command name {}",
                c.name
            );
            if c.cli {
                assert!(find(c.name).is_some());
            }
            if !c.nu_name.is_empty() {
                assert!(find_nu(c.nu_name).is_some());
            }
        }
    }
}
