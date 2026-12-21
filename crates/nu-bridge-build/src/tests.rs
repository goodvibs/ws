use super::*;
use clap::{Arg, ArgAction, Command};

fn root(sub: Command) -> Command {
    Command::new("tool").subcommand(sub)
}

fn inspect_ok(mut cmd: Command) -> TreeSpec {
    inspect(&mut cmd, &Overlays::default()).expect("inspect should succeed")
}

/// Emitted source is a `quote!` token stream rendered to text:
/// whitespace between tokens is not significant, so assertions
/// on punctuation-heavy fragments compare with it stripped.
fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
fn simple_leaf_shapes_and_plan() {
    let cmd = root(
        Command::new("list")
            .arg(Arg::new("group").required(false))
            .arg(
                Arg::new("kind")
                    .long("kind")
                    .short('k')
                    .action(ArgAction::Set),
            )
            .arg(Arg::new("git").long("git").action(ArgAction::SetTrue)),
    );
    let tree = inspect_ok(cmd);
    assert_eq!(tree.leaves.len(), 1);
    let leaf = &tree.leaves[0];
    assert_eq!(leaf.slug, "list");
    assert_eq!(leaf.path, ["list"]);
    assert_eq!(leaf.positionals.len(), 1);
    assert!(!leaf.positionals[0].sig_required);
    let kind = leaf.flags.iter().find(|f| f.id == "kind").unwrap();
    assert_eq!(kind.action, PlanAction::Set);
    assert_eq!(kind.cli_short, Some('k'));
    let git = leaf.flags.iter().find(|f| f.id == "git").unwrap();
    assert_eq!(git.action, PlanAction::SetTrue);
}

#[test]
fn append_and_count_transforms() {
    let cmd = root(
        Command::new("run")
            .arg(Arg::new("tag").long("tag").action(ArgAction::Append))
            .arg(
                Arg::new("verbose")
                    .long("verbose")
                    .short('v')
                    .action(ArgAction::Count),
            ),
    );
    let tree = inspect_ok(cmd);
    let leaf = &tree.leaves[0];
    let tag = leaf.flags.iter().find(|f| f.id == "tag").unwrap();
    assert_eq!(tag.action, PlanAction::Append);
    assert!(tag.is_list);
    let verbose = leaf.flags.iter().find(|f| f.id == "verbose").unwrap();
    assert_eq!(verbose.action, PlanAction::Count);
    assert_eq!(verbose.shape, SigShape::Int);
    assert!(!verbose.is_list);
}

#[test]
fn aliases_are_build_errors() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("tag")
                .long("tag")
                .visible_alias("t")
                .action(ArgAction::Set),
        ),
    );
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("aliases"), "{err}");
}

#[test]
fn optional_value_flag_is_build_error() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("color")
                .long("color")
                .num_args(0..=1)
                .require_equals(true)
                .default_missing_value("always")
                .action(ArgAction::Set),
        ),
    );
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("optional-value"), "{err}");
}

#[test]
fn multi_value_set_is_build_error() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("pair")
                .long("pair")
                .num_args(1..=3)
                .action(ArgAction::Set),
        ),
    );
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(
        err.0.contains("multi-value") || err.0.contains("accepts"),
        "{err}"
    );
}

#[test]
fn trailing_variadic_positional_becomes_rest() {
    let cmd = root(
        Command::new("run")
            .arg(Arg::new("first").required(false))
            .arg(Arg::new("rest").num_args(1..)),
    );
    let tree = inspect_ok(cmd);
    let leaf = &tree.leaves[0];
    assert!(leaf.positionals[1].is_rest);
    assert!(leaf.positionals[1].is_list);
}

#[test]
fn excluded_global_flag_disappears_from_leaf() {
    let mut cmd = root(Command::new("list")).arg(
        Arg::new("json")
            .long("json")
            .global(true)
            .action(ArgAction::SetTrue),
    );
    let overlays = Overlays {
        exclude_global_flags: vec!["json".to_string()],
        ..Default::default()
    };
    let tree = inspect(&mut cmd, &overlays).expect("inspect should succeed");
    assert!(tree.leaves[0].flags.iter().all(|f| f.nu_excluded));
    let emitted = emit_rust(&tree);
    assert!(!emitted.contains("\"json\""), "{emitted}");
}

#[test]
fn unknown_overlay_entries_are_errors() {
    let mut cmd = root(Command::new("list"));
    let overlays = Overlays {
        exclude_global_flags: vec!["nope".to_string()],
        ..Default::default()
    };
    assert!(inspect(&mut cmd, &overlays).is_err());

    let mut cmd = root(Command::new("list"));
    let overlays = Overlays {
        exclude_flags: vec![("list".to_string(), "nope".to_string())],
        ..Default::default()
    };
    assert!(inspect(&mut cmd, &overlays).is_err());
}

#[test]
fn excluded_unconditionally_required_arg_is_error() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("token")
                .long("token")
                .required(true)
                .action(ArgAction::Set),
        ),
    );
    let overlays = Overlays {
        exclude_flags: vec![("run".to_string(), "token".to_string())],
        ..Default::default()
    };
    let err = inspect(&mut cmd, &overlays).unwrap_err();
    assert!(err.0.contains("requires it unconditionally"), "{err}");
}

#[test]
fn required_with_default_or_env_downgrades_signature() {
    let cmd = root(
        Command::new("run")
            .arg(
                Arg::new("mode")
                    .long("mode")
                    .required(true)
                    .default_value("fast")
                    .action(ArgAction::Set),
            )
            .arg(
                Arg::new("token")
                    .long("token")
                    .required(true)
                    .env("MY_TOKEN")
                    .action(ArgAction::Set),
            ),
    );
    let tree = inspect_ok(cmd);
    let leaf = &tree.leaves[0];
    let mode = leaf.flags.iter().find(|f| f.id == "mode").unwrap();
    assert!(!mode.sig_required);
    let token = leaf.flags.iter().find(|f| f.id == "token").unwrap();
    assert!(!token.sig_required);
    assert_eq!(token.env.as_deref(), Some("MY_TOKEN"));
}

#[test]
fn emit_rust_escapes_and_declares_const() {
    let cmd = root(
        Command::new("run").about("Say \"hi\"\nthen go").arg(
            Arg::new("name")
                .long("name")
                .help("the \"name\"")
                .action(ArgAction::Set),
        ),
    );
    let tree = inspect_ok(cmd);
    let emitted = emit_rust(&tree);
    assert!(emitted.contains("pub const COMMANDS"), "{emitted}");
    assert!(emitted.contains("Say \\\"hi\\\"\\nthen go"), "{emitted}");
    assert!(
        compact(&emitted).contains("::nu_bridge::ClapLeaf"),
        "{emitted}"
    );
    assert!(
        compact(&emitted).contains("::nu_bridge::PlanArg::Flag"),
        "{emitted}"
    );
}

#[test]
fn nested_subcommand_paths_flatten() {
    let cmd = root(
        Command::new("child")
            .subcommand(Command::new("add").arg(Arg::new("target").required(true))),
    );
    let tree = inspect_ok(cmd);
    assert_eq!(tree.leaves.len(), 1);
    let leaf = &tree.leaves[0];
    assert_eq!(leaf.slug, "child-add");
    assert_eq!(leaf.cli_name, "child add");
    assert_eq!(leaf.path, ["child", "add"]);
}

#[test]
fn derive_vec_positional_becomes_rest() {
    use clap::{Args, Parser};
    #[derive(Debug, Parser)]
    struct Probe {
        files: Vec<String>,
        #[arg(long)]
        opt: Option<String>,
        #[arg(long)]
        tags: Vec<String>,
    }
    let sub = <Probe as Args>::augment_args(Command::new("run"));
    let mut cmd = root(sub);
    let tree = inspect(&mut cmd, &Overlays::default()).expect("derive shapes inspect");
    let leaf = &tree.leaves[0];
    let files = &leaf.positionals[0];
    assert!(files.is_rest && files.is_list, "{files:?}");
    let opt = leaf.flags.iter().find(|f| f.id == "opt").unwrap();
    assert_eq!(opt.action, PlanAction::Set);
    let tags = leaf.flags.iter().find(|f| f.id == "tags").unwrap();
    assert_eq!(tags.action, PlanAction::Append);
    assert!(tags.is_list);
}

#[test]
fn optional_value_without_require_equals_is_error() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("color")
                .long("color")
                .num_args(0..=1)
                .action(ArgAction::Set),
        ),
    );
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("optional-value"), "{err}");
}

#[test]
fn append_multi_value_per_occurrence_is_error() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("pair")
                .long("pair")
                .action(ArgAction::Append)
                .num_args(1..=2),
        ),
    );
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("exactly one value per occurrence"), "{err}");
}

#[test]
fn value_delimiter_is_error() {
    let mut cmd = root(
        Command::new("run").arg(
            Arg::new("tag")
                .long("tag")
                .action(ArgAction::Append)
                .value_delimiter(','),
        ),
    );
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("value_delimiter"), "{err}");
}

#[test]
fn visible_command_alias_is_error() {
    let mut cmd = root(Command::new("run").visible_alias("r"));
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("aliases"), "{err}");
}

#[test]
fn hidden_flag_is_excluded_from_tables() {
    let cmd = root(
        Command::new("run")
            .arg(
                Arg::new("secret")
                    .long("secret")
                    .hide(true)
                    .action(ArgAction::Set),
            )
            .arg(Arg::new("name").long("name").action(ArgAction::Set)),
    );
    let tree = inspect_ok(cmd);
    let secret = tree.leaves[0]
        .flags
        .iter()
        .find(|f| f.id == "secret")
        .unwrap();
    assert!(secret.hidden && secret.nu_excluded);
    let emitted = emit_rust(&tree);
    assert!(!emitted.contains("secret"), "{emitted}");
}

#[test]
fn required_group_with_all_members_excluded_is_error() {
    let mut cmd = root(
        Command::new("run")
            .group(
                clap::ArgGroup::new("gate")
                    .args(["aa", "bb"])
                    .required(true),
            )
            .arg(Arg::new("aa").long("aa").action(ArgAction::Set))
            .arg(Arg::new("bb").long("bb").action(ArgAction::Set)),
    );
    let overlays = Overlays {
        exclude_flags: vec![
            ("run".to_string(), "aa".to_string()),
            ("run".to_string(), "bb".to_string()),
        ],
        ..Default::default()
    };
    let err = inspect(&mut cmd, &overlays).unwrap_err();
    assert!(err.0.contains("required group"), "{err}");
}

#[test]
fn env_on_multi_positional_is_error_and_env_recorded() {
    let mut cmd = root(Command::new("run").arg(Arg::new("rest").num_args(1..).env("RESTVAR")));
    let err = inspect(&mut cmd, &Overlays::default()).unwrap_err();
    assert!(err.0.contains("env"), "{err}");

    let cmd = root(Command::new("run").arg(Arg::new("one").env("ONEVAR")));
    let tree = inspect_ok(cmd);
    assert_eq!(tree.leaves[0].positionals[0].env.as_deref(), Some("ONEVAR"));
    let emitted = emit_rust(&tree);
    assert!(
        compact(&emitted).contains("env:Some(\"ONEVAR\")"),
        "{emitted}"
    );
}

#[test]
fn plain_required_flag_emits_required_true() {
    let cmd = root(
        Command::new("run").arg(
            Arg::new("token")
                .long("token")
                .required(true)
                .action(ArgAction::Set),
        ),
    );
    let tree = inspect_ok(cmd);
    let emitted = emit_rust(&tree);
    assert!(compact(&emitted).contains("required:true"), "{emitted}");
}
