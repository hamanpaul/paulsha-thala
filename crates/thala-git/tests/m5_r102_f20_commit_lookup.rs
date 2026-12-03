//! R102-F20：`GitCli::commit_of_candidate_checked` 區分「查完沒有符合」（`Ok(None)`）與「git 子程序失敗」
//! （`Err`）；M1 的 `commit_of_candidate` 語意不變（失敗與查無都回 `None`）。

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use thala_domain::candidate::CandidateIdentity;
use thala_domain::ids::{ClaimId, WorkDiffId};
use thala_domain::ports::GitHistoryPort;
use thala_git::fixture::RepoFixture;

fn candidate(fixture: &RepoFixture) -> (CandidateIdentity, thala_domain::ids::CommitId) {
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let source = fixture.commit_file("f20.txt", b"candidate\n", "candidate");
    fixture.branch("candidate", &source);
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("f20"), &source, &base)
        .unwrap();
    (identity, source)
}

#[test]
fn m5_r102_f20_checked_lookup_finds_the_candidate_commit() {
    let fixture = RepoFixture::init(false);
    let (identity, source) = candidate(&fixture);
    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&identity),
        Ok(Some(source.clone()))
    );
    assert_eq!(fixture.cli.commit_of_candidate(&identity), Some(source));
}

#[test]
fn m5_r102_f20_checked_lookup_without_match_is_ok_none() {
    let fixture = RepoFixture::init(false);
    let (identity, _) = candidate(&fixture);
    let CandidateIdentity::Git { tree, base, .. } = identity else {
        unreachable!()
    };
    let other = CandidateIdentity::Git {
        tree,
        base,
        work_diff: WorkDiffId::from("0".repeat(40)),
    };
    assert_eq!(fixture.cli.commit_of_candidate_checked(&other), Ok(None));
    assert_eq!(fixture.cli.commit_of_candidate(&other), None);
}

/// git wrapper that fails `rev-parse <commit>^{tree}` for every commit except `spared`
/// (a per-commit query failure; `rev-list --all` itself keeps working).
fn fail_tree_lookups_except(fixture: &mut RepoFixture, spared: &[&thala_domain::ids::CommitId]) {
    let output = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(output.stdout).unwrap();
    let wrapper = fixture.dir.path().join("per-commit-failing-git");
    let spared_patterns = spared
        .iter()
        .map(|commit| format!("*'{}^{{tree}}'*", commit.as_ref()))
        .collect::<Vec<_>>()
        .join("|");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  {spared_patterns}) ;;\n  *rev-parse*'^{{tree}}'*) echo 'fatal: simulated per-commit failure' >&2; exit 128 ;;\nesac\nexec '{}' \"$@\"\n",
            git.trim()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    fixture.cli.git_bin = wrapper;
}

#[test]
fn m5_r102_f20_per_commit_failure_does_not_hide_a_later_valid_candidate() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let source = fixture.commit_file("f20.txt", b"candidate\n", "candidate");
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("f20"), &source, &base)
        .unwrap();
    // The newer commits sit on top of the candidate commit on the checked-out branch (no other
    // ref names it), so `rev-list --all` lists them first; their tree queries fail, the
    // candidate's own succeeds.
    fixture.commit_file("later-1.txt", b"1\n", "later 1");
    fixture.commit_file("later-2.txt", b"2\n", "later 2");
    let listing = fixture
        .cli
        .run_with_timeout(["rev-list", "--all"], std::time::Duration::from_secs(10))
        .unwrap();
    let listing = String::from_utf8(listing.stdout).unwrap();
    let position = listing
        .lines()
        .position(|line| line.trim() == source.as_ref())
        .unwrap();
    assert!(
        position > 0,
        "the candidate is not scanned first: {listing}"
    );
    fail_tree_lookups_except(&mut fixture, &[&source]);
    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&identity),
        Ok(Some(source.clone())),
        "a fully verified match later in the history is still found"
    );
    // M1 method: same result as before R102-F20 (failing commits are skipped).
    assert_eq!(fixture.cli.commit_of_candidate(&identity), Some(source));
}

#[test]
fn m5_r102_f20_per_commit_failure_does_not_block_either_claim_in_a_queue() {
    let mut fixture = RepoFixture::init(false);
    let (first, first_commit) = candidate(&fixture);
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let second_commit = fixture.commit_file("second.txt", b"second\n", "second claim");
    let second = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("f20-second"), &second_commit, &base)
        .unwrap();
    let later = fixture.commit_file("later.txt", b"later\n", "later");
    fixture.branch("later", &later);
    fail_tree_lookups_except(&mut fixture, &[&first_commit, &second_commit]);
    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&first),
        Ok(Some(first_commit))
    );
    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&second),
        Ok(Some(second_commit))
    );
}

#[test]
fn m5_r102_f20_per_commit_failure_without_a_match_is_an_error_with_count_and_status() {
    let mut fixture = RepoFixture::init(false);
    let (identity, source) = candidate(&fixture);
    let CandidateIdentity::Git { tree, base, .. } = identity else {
        unreachable!()
    };
    let unmatched = CandidateIdentity::Git {
        tree,
        base,
        work_diff: WorkDiffId::from("0".repeat(40)),
    };
    let later = fixture.commit_file("later.txt", b"later\n", "later");
    fixture.branch("later", &later);
    fail_tree_lookups_except(&mut fixture, &[&source]);
    let error = fixture
        .cli
        .commit_of_candidate_checked(&unmatched)
        .expect_err("no verified match and a failed query is not 'not found'");
    assert!(error.contains("exit status 128"), "{error}");
    assert!(error.contains("simulated per-commit failure"), "{error}");
    assert!(error.contains("failed for"), "{error}");
    assert_eq!(fixture.cli.commit_of_candidate(&unmatched), None);
}

#[test]
fn m5_r102_f20_checked_lookup_reports_a_failed_git_subprocess() {
    let mut fixture = RepoFixture::init(false);
    let (identity, _) = candidate(&fixture);
    let wrapper = fixture.dir.path().join("failing-git");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\necho 'fatal: simulated spawn-level failure' >&2\nexit 128\n",
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    fixture.cli.git_bin = wrapper;
    let error = fixture
        .cli
        .commit_of_candidate_checked(&identity)
        .expect_err("a failing git is a query error, not 'not found'");
    assert!(error.contains("rev-list --all"), "{error}");
    assert!(error.contains("simulated spawn-level failure"), "{error}");
    assert!(error.contains("exit status 128"), "{error}");
    // M1 方法維持舊語意：失敗與查無都是 None。
    assert_eq!(fixture.cli.commit_of_candidate(&identity), None);
}

/// M5 v8（V8-LAUNCH）：candidate 掃描改為 for-each-ref＋`rev-list --ignore-missing --stdin`。只讓 rev-list
/// 那一步失敗時，錯誤仍要帶實際命令、stderr 與退出碼（R102-F20 的錯誤語意），不能變成「找不到」。
#[test]
fn m5_v8_checked_lookup_reports_a_failed_rev_list_after_ref_listing() {
    let mut fixture = RepoFixture::init(false);
    let (identity, _) = candidate(&fixture);
    let real = fixture.cli.git_bin.clone();
    let wrapper = fixture.dir.path().join("rev-list-failing-git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = --ignore-missing ]; then echo 'fatal: simulated rev-list failure' >&2; exit 128; fi; done\nexec '{}' \"$@\"\n",
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    fixture.cli.git_bin = wrapper;
    let error = fixture
        .cli
        .commit_of_candidate_checked(&identity)
        .expect_err("a failing rev-list is a query error, not 'not found'");
    assert!(error.contains("rev-list --all"), "{error}");
    assert!(error.contains("--ignore-missing"), "{error}");
    assert!(error.contains("simulated rev-list failure"), "{error}");
    assert!(error.contains("exit status 128"), "{error}");
    assert_eq!(fixture.cli.commit_of_candidate(&identity), None);
}
