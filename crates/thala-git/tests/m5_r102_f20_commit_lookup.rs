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
    // M1 方法維持舊語意：失敗與查無都是 None。
    assert_eq!(fixture.cli.commit_of_candidate(&identity), None);
}
