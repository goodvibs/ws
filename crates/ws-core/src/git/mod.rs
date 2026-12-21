//! Running the installed Git with argv (never a shell) and parsing
//! its machine-readable output.
//!
//! Submodules by concern: `exec` (runner seam + fake), `parse`
//! (machine-readable output parsers), `worktree` (worktree/branch
//! operations and tracking snapshots), `inspect` (checkout
//! classification and read-only queries). Everything is re-exported
//! flat so `crate::git::*` paths are unchanged.

mod exec;
mod inspect;
mod parse;
mod worktree;

pub use exec::*;
pub use inspect::*;
pub use parse::*;
pub use worktree::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::types::Kind;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ws-git-test-{}-{n}-{label}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tracked_file_is_submodule_only_for_gitlink_mode() {
        let entry = |mode: &str| TrackedFile {
            mode: mode.to_string(),
            path: PathBuf::from("p"),
        };
        assert!(entry("160000").is_submodule());
        for mode in ["100644", "100755", "120000", "040000", ""] {
            assert!(!entry(mode).is_submodule(), "mode {mode}");
        }
    }

    #[test]
    fn detect_kind_classifies_dotgit() {
        let plain = temp_dir("plain");
        assert_eq!(detect_kind(&plain), Kind::Default);

        let repo = temp_dir("repo");
        std::fs::create_dir(repo.join(".git")).unwrap();
        assert_eq!(detect_kind(&repo), Kind::Repo);

        let wt = temp_dir("wt");
        std::fs::write(wt.join(".git"), "gitdir: /nowhere\n").unwrap();
        assert_eq!(detect_kind(&wt), Kind::Worktree);

        assert_eq!(detect_kind(&wt.join("absent")), Kind::Missing);
        for d in [&plain, &repo, &wt] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
    #[test]
    fn parse_worktree_list_reads_fields() {
        let text = "worktree /a/b\0HEAD abc\0branch refs/heads/main\0\0worktree /c\0HEAD def\0locked some reason\0prunable gone\0\0";
        let list = parse_worktree_list(text, Path::new("/a")).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, PathBuf::from("/a/b"));
        assert_eq!(list[0].head.as_deref(), Some("abc"));
        assert_eq!(list[0].branch_ref.as_deref(), Some("refs/heads/main"));
        assert!(!list[0].detached && !list[0].locked && !list[0].prunable);
        assert_eq!(list[1].head.as_deref(), Some("def"));
        assert_eq!(list[1].branch_ref, None);
        assert!(list[1].locked && list[1].prunable);

        // Typed comparison: identical facts match; a changed HEAD,
        // branch, or lock fact does not.
        assert!(same_registrations(&list, &list));
        let mut changed = list.clone();
        changed[0].head = Some("other".to_string());
        assert!(!same_registrations(&list, &changed));
        let mut relocked = list.clone();
        relocked[0].locked = true;
        assert!(!same_registrations(&list, &relocked));
        assert!(!same_registrations(&list, &list[..1]));
    }

    #[test]
    fn parse_index_and_status_rows() {
        let dir = Path::new("/wt");
        // tracked_files/porcelain_status parse through the runner;
        // drive them with queued output and assert typed facts.
        let ctx_for = |outputs: Vec<GitOutput>| {
            Context::from_env_pairs(dir.to_path_buf(), [("HOME".to_string(), "/wt".to_string())])
                .with_git_runner(FakeGitRunner::arc(outputs))
        };
        let ctx = ctx_for(vec![GitOutput::new(0, "100644 abc 0\tfile.rs\0", "")]);
        let tracked = tracked_files(&ctx, dir).unwrap();
        assert_eq!(
            tracked,
            vec![TrackedFile {
                mode: "100644".to_string(),
                path: dir.join("file.rs"),
            }]
        );

        let ctx = ctx_for(vec![GitOutput::new(0, "?? .ws.toml\0 M src/main.rs\0", "")]);
        let entries = porcelain_status(&ctx, dir).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_untracked());
        assert_eq!(entries[0].row(), "?? .ws.toml");
        assert!(!entries[1].is_untracked());
        assert_eq!(entries[1].code, " M");
        assert_eq!(entries[1].path, "src/main.rs");
    }

    #[test]
    fn remove_wrappers_run_from_their_directory_role() {
        let dir = temp_dir("rmroles");
        let common = dir.join("common");
        let main = dir.join("main");
        let target = dir.join("wt");
        let (fake, runner) = FakeGitRunner::recording_arc(vec![
            GitOutput::new(0, "", ""),
            GitOutput::new(0, "", ""),
        ]);
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        )
        .with_git_runner(runner);
        remove_registered_worktree(&ctx, &common, &target, false).unwrap();
        remove_created_worktree(&ctx, &main, &target, true).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].dir.as_deref(), Some(common.as_path()));
        assert_eq!(
            calls[0].args,
            vec![
                OsString::from("worktree"),
                OsString::from("remove"),
                OsString::from("--"),
                target.as_os_str().to_os_string(),
            ]
        );
        assert_eq!(calls[1].dir.as_deref(), Some(main.as_path()));
        assert_eq!(calls[1].args[2], OsString::from("--force"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_status_porcelain_reads_branch_and_counts() {
        let text = "# branch.head main\n# branch.ab +2 -1\n1 .M N... 1 2 3 file.rs\n? new.txt\n";
        assert_eq!(
            parse_status_porcelain(text),
            (Some("main".to_string()), 2, 1, 2)
        );
    }

    #[test]
    fn fake_runner_drives_typed_methods() {
        let dir = temp_dir("fake");
        let fake_ctx = |outputs: Vec<GitOutput>| {
            Context::from_env_pairs(
                dir.clone(),
                [("HOME".to_string(), dir.to_string_lossy().into_owned())],
            )
            .with_git_runner(FakeGitRunner::arc(outputs))
        };

        let ctx = fake_ctx(vec![GitOutput::new(0, "", "")]);
        assert!(has_ref(&ctx, &dir, "refs/heads/main").unwrap());

        let ctx = fake_ctx(vec![GitOutput::new(1, "", "")]);
        assert!(!has_ref(&ctx, &dir, "refs/heads/nope").unwrap());

        let ctx = fake_ctx(vec![GitOutput::new(128, "", "fatal: bad ref")]);
        assert!(has_ref(&ctx, &dir, "refs/heads/bad").is_err());

        let ctx = fake_ctx(vec![GitOutput::new(
            0,
            "# branch.head feat\n# branch.ab +1 -0\n1 .M N... 1 2 3 f.rs\n",
            "",
        )]);
        let info = status_info(&ctx, &dir, Kind::Repo);
        assert_eq!(info.branch.as_deref(), Some("feat"));
        assert_eq!(info.dirty, Some(true));
        assert_eq!(info.error, None);

        let ctx = fake_ctx(vec![GitOutput::new(128, "", "fatal: not a repo")]);
        let info = status_info(&ctx, &dir, Kind::Repo);
        assert!(info.error.unwrap().contains("git status failed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_runner_records_dir_argv_and_locks_flag() {
        let dir = temp_dir("record");
        let (fake, runner) = FakeGitRunner::recording_arc(vec![
            GitOutput::new(0, "", ""),
            GitOutput::new(0, "", ""),
        ]);
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        )
        .with_git_runner(runner);
        assert!(has_ref(&ctx, &dir, "refs/heads/main").unwrap());
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].dir.as_deref(), Some(dir.as_path()));
        assert_eq!(
            calls[0].args,
            vec![
                OsString::from("show-ref"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                OsString::from("--"),
                OsString::from("refs/heads/main"),
            ]
        );
        assert!(!calls[0].no_optional_locks);

        // Inspection-style reads run with optional locks disabled;
        // the recording must show that choice too.
        let info = status_info(&ctx, &dir, Kind::Repo);
        assert_eq!(info.error, None);
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[1].no_optional_locks);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[should_panic(expected = "unexpected git call")]
    fn fake_runner_panics_on_unexpected_call() {
        let fake = FakeGitRunner::expect_no_calls();
        let _ = fake.run(None, &[OsString::from("status")], false);
    }

    #[test]
    #[should_panic(expected = "argv mismatch")]
    fn fake_runner_panics_on_argv_mismatch() {
        let fake =
            FakeGitRunner::with_expectations(vec![
                ExpectedGitCall::new(GitOutput::new(0, "", "")).args(&["status"])
            ]);
        let _ = fake.run(None, &[OsString::from("fetch")], false);
    }

    #[test]
    fn fake_runner_expectations_match_and_finish() {
        let dir = temp_dir("expect");
        let (fake, runner) = FakeGitRunner::recording_arc_expectations(vec![ExpectedGitCall::new(
            GitOutput::new(0, "", ""),
        )
        .dir(&dir)
        .args(&["show-ref", "--verify", "--quiet", "--", "refs/heads/main"])
        .locks(false)]);
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        )
        .with_git_runner(runner);
        assert!(has_ref(&ctx, &dir, "refs/heads/main").unwrap());
        fake.assert_finished();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[should_panic(expected = "unconsumed expectation")]
    fn fake_runner_assert_finished_flags_leftovers() {
        let fake = FakeGitRunner::new(vec![GitOutput::new(0, "", "")]);
        fake.assert_finished();
    }

    #[test]
    fn tracking_snapshot_distinguishes_absent_key_from_launch_failure() {
        let dir = temp_dir("tracking-err");
        fn ctx_with(dir: &Path, outputs: Vec<GitOutput>) -> Context {
            let (_fake, runner) = FakeGitRunner::recording_arc(outputs);
            Context::from_env_pairs(
                dir.to_path_buf(),
                [("HOME".to_string(), dir.to_string_lossy().into_owned())],
            )
            .with_git_runner(runner)
        }
        // Exit 1 (key unset) per key: an empty, successful snapshot.
        let ctx = ctx_with(
            &dir,
            vec![
                GitOutput::new(1, "", ""),
                GitOutput::new(1, "", ""),
                GitOutput::new(1, "", ""),
            ],
        );
        let tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        assert!(tracking.before.iter().all(|(_, v)| v.is_empty()));

        // Git could not even launch: capture fails instead of
        // reading the failure as "nothing configured".
        let launched = GitOutput {
            code: None,
            stdout: Vec::new(),
            stderr: b"could not run git: nope".to_vec(),
            launch_failed: true,
        };
        let ctx = ctx_with(&dir, vec![launched]);
        let err = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap_err();
        assert_eq!(err.code.as_str(), "git_failed", "{}", err.message);
        assert!(
            err.message.contains("branch.feat.remote"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tracking_snapshot_restore_discipline() {
        let dir = temp_dir("tracking");
        // One snapshot = three `config --get-all` calls in
        // remote/merge/rebase order. Empty value lists answer with
        // failure (key absent), as real git does.
        fn snap(specs: [&[&str]; 3]) -> Vec<GitOutput> {
            specs
                .iter()
                .map(|values| {
                    if values.is_empty() {
                        GitOutput::new(1, "", "")
                    } else {
                        GitOutput::new(0, &format!("{}\n", values.join("\n")), "")
                    }
                })
                .collect()
        }
        fn args_of(call: &RecordedGitCall) -> Vec<String> {
            call.args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        }
        fn ctx_with(dir: &Path, outputs: Vec<GitOutput>) -> (Arc<FakeGitRunner>, Context) {
            let (fake, runner) = FakeGitRunner::recording_arc(outputs);
            let ctx = Context::from_env_pairs(
                dir.to_path_buf(),
                [("HOME".to_string(), dir.to_string_lossy().into_owned())],
            )
            .with_git_runner(runner);
            (fake, ctx)
        }
        let writes = |calls: &[RecordedGitCall]| {
            calls
                .iter()
                .filter(|c| {
                    let a = args_of(c);
                    a.iter().any(|x| x == "--unset-all" || x == "--add")
                })
                .count()
        };

        // (a) record_after never called: restore runs zero commands.
        let (fake, ctx) = ctx_with(&dir, snap([&[], &[], &[]]));
        let tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        assert_eq!(fake.calls().len(), 3);

        // (b) before == after for every key: no unset/add calls.
        let same = [&["origin"][..], &["refs/heads/main"][..], &[][..]];
        let mut outputs = snap(same);
        outputs.extend(snap(same));
        outputs.extend(snap(same));
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        tracking.record_after(&ctx, &dir).unwrap();
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        assert_eq!(fake.calls().len(), 9);
        assert_eq!(writes(&fake.calls()), 0);

        // (c) before empty, after gains a remote, current == after:
        // unset-all only, no adds.
        let mut outputs = snap([&[], &[], &[]]);
        outputs.extend(snap([&["origin"], &[], &[]]));
        outputs.extend(snap([&["origin"], &[], &[]]));
        outputs.push(GitOutput::new(0, "", "")); // the single unset-all
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        tracking.record_after(&ctx, &dir).unwrap();
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 10);
        assert_eq!(
            args_of(&calls[9]),
            vec!["config", "--local", "--unset-all", "branch.feat.remote"]
        );
        assert_eq!(writes(&calls), 1);

        // (d) multi-value before, one key changed, current == after:
        // unset then re-add in original order; unchanged key untouched.
        let before = [
            &["origin", "upstream"][..],
            &["refs/heads/main"][..],
            &[][..],
        ];
        let after = [&["fork"][..], &["refs/heads/main"][..], &[][..]];
        let mut outputs = snap(before);
        outputs.extend(snap(after));
        outputs.extend(snap(after));
        outputs.extend([
            GitOutput::new(0, "", ""), // unset-all
            GitOutput::new(0, "", ""), // re-add origin
            GitOutput::new(0, "", ""), // re-add upstream
        ]);
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        tracking.record_after(&ctx, &dir).unwrap();
        tracking.restore_if_unchanged(&ctx, &dir).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 12);
        assert_eq!(
            args_of(&calls[9]),
            vec!["config", "--local", "--unset-all", "branch.feat.remote"]
        );
        assert_eq!(
            args_of(&calls[10]),
            vec!["config", "--local", "--add", "branch.feat.remote", "origin"]
        );
        assert_eq!(
            args_of(&calls[11]),
            vec![
                "config",
                "--local",
                "--add",
                "branch.feat.remote",
                "upstream"
            ]
        );

        // (e) current drifted from after: io error naming the key,
        // and that key is not unset.
        let mut outputs = snap([&["origin"], &[], &[]]);
        outputs.extend(snap([&["fork"], &[], &[]]));
        outputs.extend(snap([&["evil"], &[], &[]]));
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        tracking.record_after(&ctx, &dir).unwrap();
        let err = tracking.restore_if_unchanged(&ctx, &dir).unwrap_err();
        assert_eq!(err.code.as_str(), "io");
        assert!(
            err.message
                .contains("tracking configuration changed; kept (branch.feat.remote)"),
            "{}",
            err.message
        );
        assert_eq!(fake.calls().len(), 9);
        assert_eq!(writes(&fake.calls()), 0);

        // (f) two keys changed, the second drifted: validation of
        // ALL pending restores precedes any write, so the first
        // key is not restored either.
        let mut outputs = snap([&["origin"], &["refs/heads/main"][..], &[]]);
        outputs.extend(snap([&["fork"], &["refs/heads/dev"][..], &[]]));
        outputs.extend(snap([&["fork"], &["evil"][..], &[]]));
        let (fake, ctx) = ctx_with(&dir, outputs);
        let mut tracking = TrackingSnapshot::capture(&ctx, &dir, "feat").unwrap();
        tracking.record_after(&ctx, &dir).unwrap();
        let err = tracking.restore_if_unchanged(&ctx, &dir).unwrap_err();
        assert_eq!(err.code.as_str(), "io");
        assert!(
            err.message
                .contains("tracking configuration changed; kept (branch.feat.merge)"),
            "{}",
            err.message
        );
        assert_eq!(fake.calls().len(), 9);
        assert_eq!(writes(&fake.calls()), 0, "no key written before validation");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_baseline_filters_done_from_baseline_only() {
        fn reg(path: &str) -> WorktreeRegistration {
            WorktreeRegistration {
                path: PathBuf::from(path),
                head: Some("oid".to_string()),
                branch_ref: Some("refs/heads/main".to_string()),
                detached: false,
                locked: false,
                prunable: false,
            }
        }
        let baseline = CheckoutInspection {
            common: PathBuf::from("/repo/.git"),
            admin: PathBuf::from("/repo/.git/worktrees/a"),
            members: vec![reg("/a"), reg("/b")],
        };
        // Fresh list without the done path /b: matches.
        let fresh = CheckoutInspection {
            members: vec![reg("/a")],
            ..baseline.clone()
        };
        assert!(fresh.matches_baseline(&baseline, &[PathBuf::from("/b")]));
        // A done path still present in the fresh list is a mismatch:
        // the filter applies to the baseline side only.
        assert!(!baseline.matches_baseline(&baseline, &[PathBuf::from("/b")]));
        // Different common dir never matches.
        let moved = CheckoutInspection {
            common: PathBuf::from("/elsewhere/.git"),
            ..fresh.clone()
        };
        assert!(!moved.matches_baseline(&baseline, &[PathBuf::from("/b")]));
    }
}
