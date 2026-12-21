use crate::context::Context;
use crate::error::{WsError, WsResult};
use crate::paths;
use std::path::PathBuf;
use toml_edit::{DocumentMut, Item};

/// The reserved target namespace for named pins (`pins:name`): a
/// configured group may not use this name, so a qualified target's
/// namespace is never ambiguous between a group and the pins.
pub const PINS_NAMESPACE: &str = "pins";

#[derive(Debug, Clone)]
pub struct Config {
    /// (name, root) in file order. Roots are absolute (`~` expanded).
    pub groups: Vec<(String, PathBuf)>,
    /// (name, path) in file order: named pins, addressed as
    /// `pins:name`. Names are stable aliases — renaming the target
    /// path in config does not rename the workspace.
    pub pins: Vec<(String, PathBuf)>,
    pub separator: String,
    pub include_file: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            groups: Vec::new(),
            pins: Vec::new(),
            separator: "--".to_string(),
            include_file: ".worktreeinclude".to_string(),
        }
    }
}

impl Config {
    pub fn group_root(&self, name: &str) -> Option<PathBuf> {
        self.groups
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.clone())
    }
    pub fn group_names(&self) -> Vec<String> {
        self.groups.iter().map(|(n, _)| n.clone()).collect()
    }
    pub fn pin_path(&self, name: &str) -> Option<PathBuf> {
        self.pins
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| p.clone())
    }
    pub fn pin_names(&self) -> Vec<String> {
        self.pins.iter().map(|(n, _)| n.clone()).collect()
    }
    /// Every namespace a qualified target may start with: the
    /// configured groups, plus `pins` when any pin is registered.
    pub fn namespaces(&self) -> Vec<String> {
        let mut names = self.group_names();
        if !self.pins.is_empty() {
            names.push(PINS_NAMESPACE.to_string());
        }
        names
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

fn valid_group_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.contains('\0')
        && name != "."
        && name != ".."
        && name != PINS_NAMESPACE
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

fn validate(ctx: &Context, doc: &DocumentMut) -> (Config, Vec<String>) {
    let mut cfg = Config::default();
    let mut errors: Vec<String> = Vec::new();

    match doc.get("groups") {
        None => {}
        Some(Item::Table(groups)) => {
            for (name, item) in groups.iter() {
                let root = match item.as_str() {
                    Some(s) if !s.trim().is_empty() && !s.contains('\0') => Some(s.to_string()),
                    _ => None,
                };
                if !valid_group_name(name) {
                    errors.push(format!("invalid group name: '{name}'"));
                } else if let Some(root) = root {
                    match absolute_path(ctx, &root) {
                        Some(abs) => cfg.groups.push((name.to_string(), abs)),
                        None => errors.push(format!(
                            "groups.{name} must be an absolute or ~ directory path"
                        )),
                    }
                } else {
                    errors.push(format!(
                        "groups.{name} must be a nonempty directory path string"
                    ));
                }
            }
        }
        Some(_) => errors.push("groups must be a table of directory paths".to_string()),
    }

    match doc.get("pins") {
        None => {}
        Some(Item::Table(pins)) => {
            for (name, item) in pins.iter() {
                if !valid_group_name(name) {
                    errors.push(format!("invalid pin name: '{name}'"));
                    continue;
                }
                match item.as_str() {
                    Some(s) if !s.trim().is_empty() && !s.contains('\0') => {
                        match absolute_path(ctx, s) {
                            Some(abs) => {
                                if let Some((existing, _)) =
                                    cfg.pins.iter().find(|(_, p)| *p == abs)
                                {
                                    errors.push(format!(
                                        "pins.{name} duplicates the path of pins.{existing}"
                                    ));
                                } else {
                                    cfg.pins.push((name.to_string(), abs));
                                }
                            }
                            None => errors.push(format!(
                                "pins.{name} must be an absolute or ~ directory path"
                            )),
                        }
                    }
                    _ => errors.push(format!(
                        "pins.{name} must be a nonempty directory path string"
                    )),
                }
            }
        }
        Some(_) => errors.push(
            "pins must be a table of named directory paths (pins.<name> = \"<path>\")".to_string(),
        ),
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
        // "pins" is the reserved pin namespace, never a group/pin name.
        for bad in [
            "", "  ", ".", "..", "~x", "a/b", "a\\b", "a\0b", "a:b", "pins",
        ] {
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
            "[pins]\n\
             pin1 = \"~/pin1\"\n\
             pin2 = \"/abs/pin2\"\n\
             [groups]\n\
             work = \"~/git\"\n\
             plain = \"/srv/ws\"\n\
             [worktree]\n\
             separator = \"--wt--\"\n\
             include_file = \"sub/.env\"\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            cfg.groups,
            vec![
                ("work".to_string(), PathBuf::from("/home/u/git")),
                ("plain".to_string(), PathBuf::from("/srv/ws")),
            ]
        );
        assert_eq!(
            cfg.pins,
            vec![
                ("pin1".to_string(), PathBuf::from("/home/u/pin1")),
                ("pin2".to_string(), PathBuf::from("/abs/pin2")),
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
                "pins must be a table of named directory paths",
            ),
            (
                "[pins]\nnotes = 3\n",
                "pins.notes must be a nonempty directory path string",
            ),
            (
                "[pins]\nnotes = \"relative/path\"\n",
                "pins.notes must be an absolute or ~ directory path",
            ),
            (
                "[groups]\nwork = \"relative/path\"\n",
                "groups.work must be an absolute or ~ directory path",
            ),
            ("[groups]\npins = \"/srv\"\n", "invalid group name: 'pins'"),
            (
                "[pins]\na = \"/same\"\nb = \"/same\"\n",
                "pins.b duplicates the path of pins.a",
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
        let (cfg, errors) = validate_str(
            "[pins]\ngood = \"/good\"\nbad = 3\n[groups]\nwork = \"/srv\"\nbad = \"\"\n",
        );
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(cfg.pins, vec![("good".to_string(), PathBuf::from("/good"))]);
        assert_eq!(cfg.groups.len(), 1);
        assert_eq!(cfg.groups[0].0, "work");
    }
}
