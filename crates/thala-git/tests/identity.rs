use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use thala_domain::candidate::CandidateIdentity;
use thala_domain::git_operation::{GitOperation, GitOperationKind};
use thala_domain::ids::{BranchName, ClaimId, CommitId, OperationId, RepoId, Seq};
use thala_domain::ports::GitOperationPort;
use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
use thala_git::fixture::RepoFixture;

#[path = "../src/git_env.rs"]
mod git_env;

fn isolated_git_command(
    fixture: &RepoFixture,
    args: &[&str],
) -> (Command, tempfile::NamedTempFile) {
    git_env::isolated_git_command(&fixture.cli.git_bin, fixture.dir.path(), args, &[])
        .expect("construct isolated test git command")
}

fn git(fixture: &RepoFixture, args: &[&str]) -> std::process::Output {
    let (mut command, _global_dir) = isolated_git_command(fixture, args);
    command.output().unwrap()
}

fn git_input(fixture: &RepoFixture, args: &[&str], input: &[u8]) -> std::process::Output {
    let (mut command, _global_dir) = isolated_git_command(fixture, args);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn resync_operation(source: CommitId, target: CommitId) -> GitOperation {
    GitOperation {
        id: OperationId::from("op-resync"),
        claim: ClaimId::from("claim"),
        kind: GitOperationKind::Resync,
        expected_source: Some(source),
        expected_target: Some(TargetTip {
            repo: RepoId::from("repo"),
            branch: BranchName::from("main"),
            commit: target,
        }),
        strategy: Some(MergeStrategy::Squash),
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(3),
        result: None,
    }
}

fn diff_with_context(
    fixture: &RepoFixture,
    base: &CommitId,
    commit: &CommitId,
    context: u32,
) -> Vec<u8> {
    let context = format!("-U{context}");
    let diff = git(
        fixture,
        &[
            "diff-tree",
            "-p",
            &context,
            "--no-color",
            "--no-renames",
            "--full-index",
            base.as_ref(),
            commit.as_ref(),
        ],
    );
    assert!(diff.status.success());
    diff.stdout
}

fn patch_id(fixture: &RepoFixture, diff: &[u8]) -> String {
    let output = git_input(fixture, &["patch-id", "--stable"], diff);
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

#[test]
fn git_identity_tree_pinned_hex_two_platforms() {
    for autocrlf in [false, true] {
        let fixture = RepoFixture::init(autocrlf);
        let base = fixture.commit_file("base.txt", b"base\n", "base");
        fixture.commit_file("notes.txt", b"first\r\nsecond\r\n", "text");
        let commit = fixture.commit_file("image.bin", &[0, 13, 10, 255], "binary");

        let identity = fixture
            .cli
            .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
            .unwrap();
        let CandidateIdentity::Git {
            tree, work_diff, ..
        } = identity
        else {
            panic!("Git commit must produce Git identity")
        };
        // These literals are shared by Linux and Windows CI for both autocrlf settings.
        assert_eq!(commit.as_ref(), "060cd5fb7e99af935f41bf5f093ad81617fcb1f3");
        assert_eq!(tree.as_ref(), "262f9451de1a061d433a334d9f5569f24550289f");
        assert_eq!(
            work_diff.as_ref(),
            "f2e9d4fc03cb2d71f891ffde4349786ccf3a9a3f"
        );
    }
}

#[test]
fn git_identity_autocrlf_true_false_same_digest() {
    let mut identities = Vec::new();
    for autocrlf in [false, true] {
        let fixture = RepoFixture::init(autocrlf);
        let base = fixture.commit_file("base.txt", b"base\n", "base");
        let bytes = if autocrlf {
            &b"one\r\ntwo\r\n"[..]
        } else {
            &b"one\ntwo\n"[..]
        };
        let commit = fixture.commit_file("text.txt", bytes, "candidate");
        identities.push(
            fixture
                .cli
                .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
                .unwrap(),
        );
    }
    assert_eq!(identities[0], identities[1]);
}

#[test]
fn git_work_diff_crlf_checkout_same_digest() {
    let mut work_diffs = Vec::new();
    for (autocrlf, bytes) in [(false, &b"one\ntwo\n"[..]), (true, &b"one\r\ntwo\r\n"[..])] {
        let fixture = RepoFixture::init(autocrlf);
        let base = fixture.commit_file("base.txt", b"base\n", "base");
        let commit = fixture.commit_file("text.txt", bytes, "candidate");
        let identity = fixture
            .cli
            .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
            .unwrap();
        let CandidateIdentity::Git { work_diff, .. } = identity else {
            panic!("Git commit must produce Git identity")
        };
        work_diffs.push(work_diff);
    }
    assert_eq!(work_diffs[0], work_diffs[1]);
}

#[test]
fn git_work_diff_ignores_non_default_repo_diff_configuration() {
    fn fixture_with_candidate() -> (RepoFixture, CommitId, CommitId) {
        let fixture = RepoFixture::init(false);
        let base = fixture.commit_file(
            "scripts/caf\u{e9}.rs",
            b"alpha\nrepeat\nrepeat\nmarker-a\nrepeat\nrepeat\nmarker-b\nrepeat\nrepeat\nomega\n",
            "base with non-ascii path",
        );
        let commit = fixture.commit_file(
            "scripts/caf\u{e9}.rs",
            b"ALPHA\nrepeat\nrepeat\nmarker-a\nrepeat\nREPEAT\nMARKER-B\nrepeat\nrepeat\nOMEGA\n",
            "candidate with adjacent changes",
        );
        (fixture, base, commit)
    }

    let (default_fixture, default_base, default_commit) = fixture_with_candidate();
    let (configured_fixture, configured_base, configured_commit) = fixture_with_candidate();
    assert_eq!(default_base, configured_base);
    assert_eq!(default_commit, configured_commit);

    for (key, value) in [
        ("core.quotePath", "false"),
        ("diff.algorithm", "histogram"),
        ("diff.indentHeuristic", "false"),
        ("diff.interHunkContext", "5"),
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.relative", "true"),
    ] {
        let configured = git(&configured_fixture, &["config", "--local", key, value]);
        assert!(configured.status.success(), "set {key}: {configured:?}");
    }

    let raw_default = git(
        &default_fixture,
        &[
            "diff-tree",
            "-p",
            "-U0",
            "--no-color",
            "--no-renames",
            "--full-index",
            default_base.as_ref(),
            default_commit.as_ref(),
        ],
    );
    let raw_configured = git(
        &configured_fixture,
        &[
            "diff-tree",
            "-p",
            "-U0",
            "--no-color",
            "--no-renames",
            "--full-index",
            configured_base.as_ref(),
            configured_commit.as_ref(),
        ],
    );
    assert!(raw_default.status.success());
    assert!(raw_configured.status.success());
    assert_ne!(
        raw_default.stdout, raw_configured.stdout,
        "the local settings must affect an unfixed diff"
    );

    let default_identity = default_fixture
        .cli
        .candidate_identity_of(
            &thala_domain::ids::ClaimId::from("claim"),
            &default_commit,
            &default_base,
        )
        .expect("default identity succeeds");
    let configured_identity = configured_fixture
        .cli
        .candidate_identity_of(
            &thala_domain::ids::ClaimId::from("claim"),
            &configured_commit,
            &configured_base,
        )
        .expect("identity ignores local diff configuration");
    let CandidateIdentity::Git {
        work_diff: default_work_diff,
        ..
    } = default_identity
    else {
        panic!("default candidate identity must be Git")
    };
    let CandidateIdentity::Git {
        work_diff: configured_work_diff,
        ..
    } = configured_identity
    else {
        panic!("configured candidate identity must be Git")
    };
    assert_eq!(default_work_diff, configured_work_diff);
}

#[test]
fn git_work_diff_context_change_upstream_keeps_patch_id() {
    let mut fixture = RepoFixture::init(false);
    let original = b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
    let base = fixture.commit_file("src.txt", original, "base");
    let output = git(&fixture, &["switch", "-c", "candidate", base.as_ref()]);
    assert!(output.status.success());
    let candidate = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        "candidate",
    );
    let output = git(&fixture, &["switch", "main"]);
    assert!(output.status.success());
    let target = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\neight\nnine\nten\n",
        "upstream context change",
    );

    let before = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &candidate, &base)
        .unwrap();
    let CandidateIdentity::Git {
        work_diff: before_diff,
        ..
    } = before
    else {
        panic!("Git commit must produce Git identity")
    };

    let result = fixture
        .cli
        .execute(&resync_operation(candidate.clone(), target.clone()))
        .unwrap();
    let thala_domain::git_operation::GitOperationResult::Succeeded {
        resync: Some(receipt),
        ..
    } = result
    else {
        panic!("non-overlapping changes must resync cleanly")
    };
    let after = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &receipt.commit, &target)
        .unwrap();
    let CandidateIdentity::Git {
        work_diff: after_diff,
        ..
    } = after
    else {
        panic!("Git commit must produce Git identity")
    };
    assert_eq!(before_diff, after_diff);
    let before_u0 = diff_with_context(&fixture, &base, &candidate, 0);
    let after_u0 = diff_with_context(&fixture, &target, &receipt.commit, 0);
    let before_u3 = diff_with_context(&fixture, &base, &candidate, 3);
    let after_u3 = diff_with_context(&fixture, &target, &receipt.commit, 3);
    assert_eq!(
        patch_id(&fixture, &before_u0),
        patch_id(&fixture, &after_u0)
    );
    assert_ne!(
        patch_id(&fixture, &before_u3),
        patch_id(&fixture, &after_u3),
        "the upstream edit must change context around the candidate patch"
    );
}

#[test]
fn git_identity_empty_diff_has_stable_id() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("file.txt", b"same\n", "base");
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &base, &base)
        .unwrap();
    let CandidateIdentity::Git { work_diff, .. } = identity else {
        panic!("Git commit must produce Git identity")
    };
    assert_eq!(
        work_diff.as_ref(),
        "e6845188b1d2aebdf19d13c1613d7a49b5806a7fe336ec775fa182b36719bbc1"
    );
}

#[test]
fn git_touched_paths_sorted_forward_slash() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    fixture.commit_file("z/file.txt", b"z\n", "z");
    let commit = fixture.commit_file("a/file.txt", b"a\n", "a");
    assert_eq!(
        fixture.cli.touched_paths(&commit, &base).unwrap(),
        ["a/file.txt", "z/file.txt"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
}

#[test]
fn git_touched_paths_non_ascii_unquoted() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file("scripts/閘門.sh", b"#!/bin/sh\n", "non-ascii path");
    let paths = fixture.cli.touched_paths(&commit, &base).unwrap();
    assert!(paths.contains("scripts/閘門.sh"));
    assert!(!paths.iter().any(|path| path.contains("\\")));

    let quoted = git(
        &fixture,
        &[
            "-c",
            "core.quotePath=true",
            "diff-tree",
            "-r",
            "--name-only",
            base.as_ref(),
            commit.as_ref(),
        ],
    );
    assert!(quoted.status.success());
    let quoted = String::from_utf8(quoted.stdout).unwrap();
    assert!(quoted.contains(r#""scripts/\351\226\230\351\226\200.sh""#));
}

#[test]
fn git_touched_paths_normalizes_decomposed_unicode_to_nfc() {
    // §8.1／§13.8 wp3-dev-01：WP3 暫以「含 combining mark 即回錯」代替 NFC 正規化；
    // 補上 unicode-normalization 後，分解形路徑一律正規化為 NFC，不再 fail-closed。
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file("scripts/cafe\u{301}.sh", b"#!/bin/sh\n", "decomposed path");
    let touched = fixture
        .cli
        .touched_paths(&commit, &base)
        .expect("decomposed paths are normalized instead of rejected");
    assert_eq!(
        touched,
        std::collections::BTreeSet::from(["scripts/caf\u{e9}.sh".to_owned()])
    );
}

#[test]
fn blob_manifest_crlf_checkout_same_content_hash() {
    let mut text_hashes = Vec::new();
    let mut binary_hashes = Vec::new();
    let raw_bytes = vec![b'a'; 1000];
    let external = tempfile::tempdir().unwrap();
    let external_file = external.path().join("outside.txt");
    std::fs::write(&external_file, &raw_bytes).unwrap();
    let mut external_hashes = Vec::new();
    let mut internal_hashes = Vec::new();

    for (autocrlf, text, binary) in [
        (true, &b"text\r\n"[..], &b"binary\r\n"[..]),
        (false, &b"text\n"[..], &b"binary\n"[..]),
    ] {
        let fixture = RepoFixture::init(autocrlf);
        let internal_raw_file = fixture.dir.path().join("outside.txt");
        std::fs::write(&internal_raw_file, &raw_bytes).unwrap();
        let text_path = fixture.dir.path().join("document.md");
        let binary_path = fixture.dir.path().join("asset.bin");
        std::fs::write(&text_path, text).unwrap();
        std::fs::write(&binary_path, binary).unwrap();
        let text_manifest = fixture
            .cli
            .blob_manifest_hash("markdown".into(), &[("document.md".into(), text_path)])
            .unwrap();
        let binary_manifest = fixture
            .cli
            .blob_manifest_hash("binary".into(), &[("asset.bin".into(), binary_path)])
            .unwrap();
        let external_manifest = fixture
            .cli
            .blob_manifest_hash(
                "external".into(),
                &[("outside.txt".into(), PathBuf::from(&external_file))],
            )
            .unwrap();
        let internal_manifest = fixture
            .cli
            .blob_manifest_hash(
                "external".into(),
                &[("outside.txt".into(), internal_raw_file)],
            )
            .unwrap();
        text_hashes.push(text_manifest.content_hash());
        binary_hashes.push(binary_manifest.content_hash());
        external_hashes.push(external_manifest.content_hash());
        internal_hashes.push(internal_manifest.content_hash());
    }
    assert_eq!(text_hashes[0], text_hashes[1]);
    assert_ne!(binary_hashes[0], binary_hashes[1]);
    assert_eq!(external_hashes[0], external_hashes[1]);
    assert_eq!(
        external_hashes[0].to_string(),
        "05d85ad5160a760519fa1741455fc111b87517bc70efb93ca5059b32591410bf"
    );
    assert_ne!(external_hashes[0], internal_hashes[0]);
}
