use crate::context::Context;
use crate::error::{WsError, WsResult};
use crate::paths;
use std::path::PathBuf;
use toml_edit::{DocumentMut, Item, Value};

/// How a configured group obtains its entries. Either way every
/// entry is addressed uniformly as `group:name` (with an optional
/// `/nested/path` suffix); there is no second namespace for
/// individually listed workspaces — a "pins" group is simply an
/// explicit group conventionally named `pins`.
#[derive(Debug, Clone, PartialEq)]
pub enum GroupKind {
    /// Scan a root directory: each direct child is an entry.
    /// The root is absolute (`~` expanded at load).
    Scan(PathBuf),
    /// Explicit member list: each listed path (absolute, `~`
    /// expanded at load) is an entry, named by its basename.
    Explicit(Vec<PathBuf>),
}

#[derive(Debug, Clone)]
pub struct Config {
    /// (name, kind) in file order.
    pub groups: Vec<(String, GroupKind)>,
    pub separator: String,
    pub include_file: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            groups: Vec::new(),
            separator: "--".to_string(),
            include_file: ".worktreeinclude".to_string(),
        }
    }
}

impl Config {
    pub fn group_kind(&self, name: &str) -> Option<&GroupKind> {
        self.groups.iter().find(|(n, _)| n == name).map(|(_, k)| k)
    }
    /// The scan root of a group: `Some` only for scan groups.
    /// Explicit groups have no root directory — `ws create`
    /// cannot place new workspaces in them.
    pub fn group_root(&self, name: &str) -> Option<PathBuf> {
        match self.group_kind(name) {
            Some(GroupKind::Scan(root)) => Some(root.clone()),
            _ => None,
        }
    }
    pub fn group_names(&self) -> Vec<String> {
        self.groups.iter().map(|(n, _)| n.clone()).collect()
    }
    pub fn is_explicit_group(&self, name: &str) -> bool {
        matches!(self.group_kind(name), Some(GroupKind::Explicit(_)))
    }
    /// Every explicitly listed entry as `(group, path)`, in file
    /// order. Explicit entries are known workspaces by spelling
    /// alone, even when the path does not currently exist.
    pub fn explicit_entries(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        for (name, kind) in &self.groups {
            if let GroupKind::Explicit(paths) = kind {
                for path in paths {
                    out.push((name.clone(), path.clone()));
                }
            }
        }
        out
    }
    /// The explicit group listing `path`, if any.
    pub fn explicit_group_of(&self, path: &std::path::Path) -> Option<String> {
        for (name, p) in self.explicit_entries() {
            if p == path {
                return Some(name);
            }
        }
        None
    }
    /// Every namespace a qualified target may start with: exactly
    /// the configured group names.
    pub fn namespaces(&self) -> Vec<String> {
        self.group_names()
    }
}

/// Result of inspecting the selected config file. `config` carries the valid
/// subset so `doctor` can still probe what it can.
pub struct ConfigInspection {
    pub config: Config,
    pub path: PathBuf,
    /// Some(true) file present, Some(false) absent, None unreadable.
    pub exists: Option<bool>,
    pub errors: Vec<String>,
}

pub(crate) fn valid_group_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.contains('\0')
        && name != "."
        && name != ".."
        && !name.starts_with('~')
        && !name.contains('/')
        && !name.contains('\\')
        // ':' separates group from entry in `group:name` targets;
        // a group name containing it could not round-trip.
        && !name.contains(crate::discovery::GROUP_SEPARATOR)
}

fn valid_include_file(value: &str) -> bool {
    if value.trim().is_empty()
        || value.contains('\0')
        || value.starts_with('/')
        || value.starts_with('~')
        || value.contains('\\')
    {
        return false;
    }
    let parts: Vec<String> = value.split('/').map(|p| p.to_lowercase()).collect();
    match parts.last() {
        Some(last) if last.is_empty() || last == "." => return false,
        _ => {}
    }
    if parts.iter().any(|p| p == ".git") {
        return false;
    }
    // Any component of two or more dots (`..`, `...`, ...) is traversal-ish.
    if parts
        .iter()
        .any(|p| p.len() >= 2 && p.chars().all(|c| c == '.'))
    {
        return false;
    }
    true
}

/// Config roots and pin paths must be absolute (after `~`
/// expansion): a relative value would resolve differently depending
/// on the caller's cwd, and `ws` must behave the same from anywhere.
fn absolute_path(ctx: &Context, raw: &str) -> Option<PathBuf> {
    let expanded = paths::expand_tilde(raw, ctx.home());
    if expanded.is_absolute() {
        Some(paths::normalize_lexical(&expanded))
    } else {
        None
    }
}

/// The entry name of an explicitly listed path: its basename.
/// Config load validates it with `paths::is_direct_name`, so a
/// listed path always yields a usable `group:name` spelling.
pub(crate) fn explicit_entry_name(path: &std::path::Path) -> Option<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_string())
}

/// Parse one `[groups]` value: a string is a scan root, an array
/// of strings is an explicit entry list (entry name = basename).
fn parse_group(ctx: &Context, name: &str, item: &Item, cfg: &mut Config, errors: &mut Vec<String>) {
    if !valid_group_name(name) {
        errors.push(format!("invalid group name: '{name}'"));
        return;
    }
    match item.as_value() {
        Some(Value::Array(arr)) => {
            let mut paths: Vec<PathBuf> = Vec::new();
            for el in arr.iter() {
                let Value::String(s) = el else {
                    errors.push(format!(
                        "groups.{name} must contain only nonempty directory path strings"
                    ));
                    continue;
                };
                let raw = s.value();
                if raw.trim().is_empty() || raw.contains('\0') {
                    errors.push(format!(
                        "groups.{name} must contain only nonempty directory path strings"
                    ));
                    continue;
                }
                let Some(abs) = absolute_path(ctx, raw) else {
                    errors.push(format!(
                        "groups.{name} entry '{raw}' must be an absolute or ~ directory path"
                    ));
                    continue;
                };
                let Some(entry_name) = explicit_entry_name(&abs) else {
                    errors.push(format!(
                        "groups.{name} entry '{raw}' has no usable entry name (basename must be a simple directory name)"
                    ));
                    continue;
                };
                if !paths::is_direct_name(&entry_name) {
                    errors.push(format!(
                        "groups.{name} entry '{raw}' has no usable entry name (basename must be a simple directory name)"
                    ));
                    continue;
                }
                if let Some(existing) = paths
                    .iter()
                    .find(|p| explicit_entry_name(p).as_deref() == Some(entry_name.as_str()))
                {
                    errors.push(format!(
                        "groups.{name} entries '{}' and '{raw}' share the entry name '{entry_name}'",
                        existing.display()
                    ));
                    continue;
                }
                paths.push(abs);
            }
            if arr.is_empty() {
                errors.push(format!(
                    "groups.{name} must be a nonempty directory path string or array of directory paths"
                ));
            } else if !paths.is_empty() {
                cfg.groups
                    .push((name.to_string(), GroupKind::Explicit(paths)));
            }
        }
        _ => match item.as_str() {
            Some(root) if !root.trim().is_empty() && !root.contains('\0') => {
                match absolute_path(ctx, root) {
                    Some(abs) => cfg.groups.push((name.to_string(), GroupKind::Scan(abs))),
                    None => errors.push(format!(
                        "groups.{name} must be an absolute or ~ directory path"
                    )),
                }
            }
            _ => errors.push(format!(
                "groups.{name} must be a nonempty directory path string or array of directory paths"
            )),
        },
    }
}

fn validate(ctx: &Context, doc: &DocumentMut) -> (Config, Vec<String>) {
    let mut cfg = Config::default();
    let mut errors: Vec<String> = Vec::new();

    match doc.get("groups") {
        None => {}
        Some(Item::Table(groups)) => {
            for (name, item) in groups.iter() {
                parse_group(ctx, name, item, &mut cfg, &mut errors);
            }
        }
        Some(_) => errors
            .push("groups must be a table of directory paths or explicit path arrays".to_string()),
    }

    if doc.get("pins").is_some() {
        errors.push(
            "top-level pins is no longer supported; list pinned workspaces as an explicit \
             group under [groups], e.g. pins = [\"~/notes\"]"
                .to_string(),
        );
    }

    match doc.get("worktree") {
        None => {}
        Some(Item::Table(wt)) => {
            if let Some(sep) = wt.get("separator") {
                match sep.as_str() {
                    Some(s)
                        if !s.trim().is_empty()
                            && !s.contains('\0')
                            && !s.contains('/')
                            && !s.contains('\\') =>
                    {
                        cfg.separator = s.to_string();
                    }
                    _ => errors.push(
                        "worktree.separator must be a nonempty string without path separators"
                            .to_string(),
                    ),
                }
            }
            if let Some(inc) = wt.get("include_file") {
                match inc.as_str() {
                    Some(s) if valid_include_file(s) => cfg.include_file = s.to_string(),
                    _ => errors.push(
                        "worktree.include_file must name a relative file inside the repository, outside .git"
                            .to_string(),
                    ),
                }
            }
        }
        Some(_) => errors.push("worktree must be a table".to_string()),
    }

    (cfg, errors)
}

/// Inspect (without failing) the selected config file.
pub fn inspect_config(ctx: &Context) -> ConfigInspection {
    let path = ctx.config_path().to_path_buf();
    let md = std::fs::symlink_metadata(&path);
    match md {
        Err(_) => ConfigInspection {
            config: Config::default(),
            path,
            exists: Some(false),
            errors: Vec::new(),
        },
        Ok(_) => {
            let is_file = std::fs::metadata(&path)
                .map(|m| m.is_file())
                .unwrap_or(false);
            if !is_file {
                return ConfigInspection {
                    config: Config::default(),
                    path,
                    exists: Some(true),
                    errors: vec!["expected a regular TOML file".to_string()],
                };
            }
            match std::fs::read_to_string(&path) {
                Ok(text) => match text.parse::<DocumentMut>() {
                    Ok(doc) => {
                        let (config, errors) = validate(ctx, &doc);
                        ConfigInspection {
                            config,
                            path,
                            exists: Some(true),
                            errors,
                        }
                    }
                    Err(e) => ConfigInspection {
                        config: Config::default(),
                        path,
                        exists: None,
                        errors: vec![format!("could not read TOML: {e}")],
                    },
                },
                Err(e) => ConfigInspection {
                    config: Config::default(),
                    path,
                    exists: None,
                    errors: vec![format!("could not read TOML: {e}")],
                },
            }
        }
    }
}

/// Load the config or fail with `invalid_config`.
pub fn load_config(ctx: &Context) -> WsResult<Config> {
    let insp = inspect_config(ctx);
    if !insp.errors.is_empty() {
        return Err(WsError::invalid_config(
            format!(
                "invalid ws config at {}: {}",
                insp.path.display(),
                insp.errors.join("; ")
            ),
            crate::error::InvalidConfigDetails {
                path: insp.path.to_string_lossy().into_owned(),
                errors: insp.errors,
            },
        ));
    }
    Ok(insp.config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        Context::from_env_pairs(
            PathBuf::from("/work"),
            [("HOME".to_string(), "/home/u".to_string())],
        )
    }

    fn validate_str(src: &str) -> (Config, Vec<String>) {
        let doc: DocumentMut = src.parse().expect("test toml parses");
        validate(&ctx(), &doc)
    }

    #[test]
    fn valid_group_name_table() {
        for good in ["work", "a b", "a.b", ".hidden", "123"] {
            assert!(valid_group_name(good), "{good:?} should be valid");
        }
        for bad in ["", "  ", ".", "..", "~x", "a/b", "a\\b", "a\0b", "a:b"] {
            assert!(!valid_group_name(bad), "{bad:?} should be invalid");
        }
    }

    #[test]
    fn valid_include_file_table() {
        for good in [
            ".env",
            "sub/.env.local",
            ".gitkeep",
            "a/./b",
            "dir/file.txt",
        ] {
            assert!(valid_include_file(good), "{good:?} should be valid");
        }
        for bad in [
            "",
            "  ",
            "/abs",
            "~/x",
            "a\\b",
            ".git/config",
            "sub/.git",
            "sub/.GIT/config",
            "..",
            "../x",
            "a/.../b",
            "trailing/",
            "a/.",
        ] {
            assert!(!valid_include_file(bad), "{bad:?} should be invalid");
        }
    }

    #[test]
    fn validate_accepts_well_formed_doc() {
        let (cfg, errors) = validate_str(
            "[groups]\n\
             work = \"~/git\"\n\
             plain = \"/srv/ws\"\n\
             pins = [\"~/pin1\", \"/abs/pin2\"]\n\
             [worktree]\n\
             separator = \"--wt--\"\n\
             include_file = \"sub/.env\"\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            cfg.groups,
            vec![
                (
                    "work".to_string(),
                    GroupKind::Scan(PathBuf::from("/home/u/git"))
                ),
                (
                    "plain".to_string(),
                    GroupKind::Scan(PathBuf::from("/srv/ws"))
                ),
                (
                    "pins".to_string(),
                    GroupKind::Explicit(vec![
                        PathBuf::from("/home/u/pin1"),
                        PathBuf::from("/abs/pin2"),
                    ]),
                ),
            ]
        );
        assert_eq!(cfg.separator, "--wt--");
        assert_eq!(cfg.include_file, "sub/.env");
    }

    #[test]
    fn validate_diagnostics_table() {
        let cases: &[(&str, &str)] = &[
            ("groups = 3\n", "groups must be a table"),
            ("[groups]\n\"..\" = \"/x\"\n", "invalid group name: '..'"),
            (
                "[groups]\nwork = \"\"\n",
                "groups.work must be a nonempty directory path string",
            ),
            (
                "pins = [\"/x\"]\n",
                "top-level pins is no longer supported",
            ),
            (
                "[pins]\nnotes = \"/x\"\n",
                "top-level pins is no longer supported",
            ),
            (
                "[groups]\npins = [\"relative/path\"]\n",
                "must be an absolute or ~ directory path",
            ),
            (
                "[groups]\nwork = \"relative/path\"\n",
                "groups.work must be an absolute or ~ directory path",
            ),
            (
                "[groups]\npins = [\"/a/notes\", \"/b/notes\"]\n",
                "share the entry name 'notes'",
            ),
            (
                "[groups]\npins = [\"/same\", \"/same\"]\n",
                "share the entry name 'same'",
            ),
            (
                "[groups]\npins = []\n",
                "must be a nonempty directory path string or array of directory paths",
            ),
            (
                "[worktree]\nseparator = \"a/b\"\n",
                "worktree.separator must be a nonempty string without path separators",
            ),
            (
                "[worktree]\ninclude_file = \".git/x\"\n",
                "worktree.include_file must name a relative file inside the repository, outside .git",
            ),
            ("worktree = 3\n", "worktree must be a table"),
        ];
        for (src, needle) in cases {
            let (_, errors) = validate_str(src);
            assert!(
                errors.iter().any(|e| e.contains(needle)),
                "{src:?} errors {errors:?} should contain {needle:?}"
            );
        }
    }

    #[test]
    fn validate_keeps_valid_subset_alongside_errors() {
        let (cfg, errors) =
            validate_str("[groups]\npins = [\"/good\"]\nbad = 3\nwork = \"/srv\"\nempty = \"\"\n");
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(
            cfg.explicit_entries(),
            vec![("pins".to_string(), PathBuf::from("/good"))]
        );
        assert_eq!(cfg.groups.len(), 2);
        assert_eq!(cfg.groups[0].0, "pins");
        assert_eq!(cfg.groups[1].0, "work");
    }
}
