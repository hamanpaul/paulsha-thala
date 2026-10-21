use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    BranchName, CandidateId, ClaimId, CommitId, JobId, OperationId, RepoId, Seq, ShipCandidateId,
    TreeId,
};
use thala_domain::job::JobRef;
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
use thala_git::fixture::RepoFixture;

#[path = "../src/git_env.rs"]
mod git_env;

fn git(fixture: &RepoFixture, args: &[&str]) -> std::process::Output {
    let (mut command, _global_config) =
        git_env::isolated_git_command(&fixture.cli.git_bin, fixture.dir.path(), args, &[])
            .expect("construct isolated test git command");
    command.output().unwrap()
}

fn target_tip(commit: CommitId, branch: &str) -> TargetTip {
    TargetTip {
        repo: RepoId::from("repo"),
        branch: BranchName::from(branch),
        commit,
    }
}

fn operation(kind: GitOperationKind, claim: &str) -> GitOperation {
    GitOperation {
        id: OperationId::from("operation"),
        claim: ClaimId::from(claim),
        kind,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(9),
        result: None,
    }
}

fn source_candidate_id(claim: ClaimId, identity: CandidateIdentity) -> CandidateId {
    Candidate::new(
        claim,
        identity,
        1,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(JobRef {
                job: JobId::from("builder"),
                attempt: 1,
            }),
        },
        None,
    )
    .id
}

fn source_candidate_operation(
    kind: GitOperationKind,
    claim: &ClaimId,
    source: &CommitId,
    base: &CommitId,
    candidate: Option<CandidateId>,
    expected_result: Option<ExpectedResult>,
) -> GitOperation {
    let mut op = operation(kind, claim.as_ref());
    op.expected_source = Some(source.clone());
    op.expected_target = Some(target_tip(base.clone(), "main"));
    op.candidate = candidate;
    op.expected_result = expected_result;
    op
}

fn resync_operation(source: &CommitId, target: &CommitId) -> GitOperation {
    let mut op = operation(GitOperationKind::Resync, "claim");
    op.expected_source = Some(source.clone());
    op.expected_target = Some(target_tip(target.clone(), "main"));
    op.strategy = Some(MergeStrategy::Squash);
    op
}

fn candidate_branch(
    fixture: &RepoFixture,
    base: &CommitId,
    candidate: &str,
    bytes: &[u8],
) -> CommitId {
    let output = git(fixture, &["switch", "-c", candidate, base.as_ref()]);
    assert!(output.status.success());
    fixture.commit_file("src.txt", bytes, candidate)
}

#[test]
fn git_resync_clean_conflict_and_drift() {
    // Clean replay preserves the source work-diff while advancing the base.
    let mut clean = RepoFixture::init(false);
    let base = clean.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        "base",
    );
    let source = candidate_branch(
        &clean,
        &base,
        "candidate",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
    );
    let output = git(&clean, &["switch", "main"]);
    assert!(output.status.success());
    let target = clean.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nSIX\nseven\neight\nnine\nten\n",
        "advance target",
    );
    let original_identity = clean
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &source, &base)
        .unwrap();
    let result = clean
        .cli
        .execute(&resync_operation(&source, &target))
        .unwrap();
    let GitOperationResult::Succeeded {
        resync: Some(receipt),
        ..
    } = result
    else {
        panic!("clean resync must return a receipt")
    };
    let CandidateIdentity::Git {
        work_diff: original_diff,
        ..
    } = original_identity
    else {
        panic!("Git source must have Git identity")
    };
    assert_eq!(receipt.work_diff, original_diff);
    assert_eq!(receipt.tree, clean.cli.tree_of(&receipt.commit).unwrap());
    assert!(receipt.touched_paths.contains("src.txt"));
    assert_eq!(
        clean.cli.parents(&receipt.commit),
        Some(vec![target.clone()])
    );

    // Conflicting edits are a definitive conflict result.
    let mut conflict = RepoFixture::init(false);
    let base = conflict.commit_file("src.txt", b"one\ntwo\nthree\n", "base");
    let source = candidate_branch(&conflict, &base, "candidate", b"one\nSOURCE\nthree\n");
    let output = git(&conflict, &["switch", "main"]);
    assert!(output.status.success());
    let target = conflict.commit_file("src.txt", b"one\nTARGET\nthree\n", "advance target");
    assert!(matches!(
        conflict
            .cli
            .execute(&resync_operation(&source, &target))
            .unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::Conflict,
            ..
        }
    ));

    // A target that already contains part of the source patch changes its work-diff.
    let mut drift = RepoFixture::init(false);
    let base = drift.commit_file("src.txt", b"one\ntwo\nthree\nfour\nfive\n", "base");
    let source = candidate_branch(&drift, &base, "candidate", b"ONE\ntwo\nthree\nfour\nFIVE\n");
    let output = git(&drift, &["switch", "main"]);
    assert!(output.status.success());
    let target = drift.commit_file(
        "src.txt",
        b"ONE\ntwo\nthree\nfour\nfive\n",
        "target contains partial source patch",
    );
    assert!(matches!(
        drift.cli.execute(&resync_operation(&source, &target)).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { code, .. },
            ..
        } if code == "resync-diff-drift"
    ));
}

#[test]
fn git_resync_drift_with_child_candidate_creates_no_ref() {
    let mut drift = RepoFixture::init(false);
    let base = drift.commit_file("src.txt", b"one\ntwo\nthree\nfour\nfive\n", "base");
    let source = candidate_branch(&drift, &base, "candidate", b"ONE\ntwo\nthree\nfour\nFIVE\n");
    let output = git(&drift, &["switch", "main"]);
    assert!(output.status.success());
    let target = drift.commit_file(
        "src.txt",
        b"ONE\ntwo\nthree\nfour\nfive\n",
        "target contains partial source patch",
    );
    let preview = drift
        .cli
        .resync_preview(&source, &target)
        .expect("preview drifted resync");
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("drifted"));
    operation.expected_result = Some(ExpectedResult::ResultTree(preview.0));
    assert!(matches!(
        drift.cli.execute(&operation).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { code, .. },
            ..
        } if code == "resync-diff-drift"
    ));
    assert!(drift
        .cli
        .for_each_ref("refs/thala/candidates/claim/drifted")
        .unwrap()
        .is_empty());
}

#[test]
fn git_form_ship_candidate_writes_commit_and_ref() {
    let mut fixture = RepoFixture::init(false);
    let target = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("change.txt", b"change\n", "source");
    let ship_candidate = ShipCandidateId::from("ship-candidate");

    for strategy in [
        MergeStrategy::MergeCommit,
        MergeStrategy::Squash,
        MergeStrategy::Rebase,
    ] {
        let preview =
            fixture
                .cli
                .merge_preview(&target_tip(target.clone(), "main"), &source, strategy);
        assert!(preview.conflicts.is_empty());
        let mut op = source_candidate_operation(
            GitOperationKind::FormShipCandidate,
            &ClaimId::from("claim"),
            &source,
            &target,
            None,
            None,
        );
        op.id = OperationId::from(format!("ship-{strategy:?}"));
        op.strategy = Some(strategy);
        op.ship_candidate = Some(ship_candidate.clone());
        let result = fixture.cli.execute(&op).unwrap();
        let GitOperationResult::Succeeded {
            ship_candidate: Some(actual_ship),
            ..
        } = result
        else {
            panic!("FormShipCandidate must succeed")
        };
        assert_eq!(actual_ship, ship_candidate);
        let ship_ref = "refs/thala/ship/claim/ship-candidate";
        let output = git(&fixture, &["rev-parse", ship_ref]);
        assert!(output.status.success());
        let ship_commit =
            CommitId::from(String::from_utf8(output.stdout).unwrap().trim().to_owned());
        assert_eq!(fixture.cli.tree_of(&ship_commit), Some(preview.result_tree));
        let parents = fixture.cli.parents(&ship_commit).unwrap();
        match strategy {
            MergeStrategy::MergeCommit => assert_eq!(parents, vec![target.clone(), source.clone()]),
            MergeStrategy::Squash | MergeStrategy::Rebase => {
                assert_eq!(parents, vec![target.clone()])
            }
        }
        fixture.gc_prune_now();
        assert!(fixture.tree_readable(&fixture.cli.tree_of(&ship_commit).unwrap()));
    }
}

#[test]
fn git_candidate_ref_create_recycle_and_branch_delete() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file("candidate.txt", b"candidate\n", "candidate");
    let claim = ClaimId::from("claim");
    let identity = fixture
        .cli
        .candidate_identity_of(&claim, &commit, &base)
        .unwrap();
    let candidate = source_candidate_id(claim.clone(), identity);
    let expected_tree = fixture.cli.tree_of(&commit).unwrap();
    let mut create = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &commit,
        &base,
        Some(candidate.clone()),
        Some(ExpectedResult::ResultTree(expected_tree)),
    );
    assert!(matches!(
        fixture.cli.execute(&create).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    let ref_name = format!("refs/thala/candidates/{claim}/{candidate}");
    let output = git(&fixture, &["rev-parse", &ref_name]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        commit.as_ref()
    );

    create.kind = GitOperationKind::RecycleCandidateRef;
    assert!(matches!(
        fixture.cli.execute(&create).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    assert!(!git(&fixture, &["rev-parse", &ref_name]).status.success());
    assert!(matches!(
        fixture.cli.execute(&create).unwrap(),
        GitOperationResult::Failed {
            failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                code,
                ..
            },
            ..
        } if code == "git-candidate-ref-not-found"
    ));

    let output = git(&fixture, &["branch", "to-delete", base.as_ref()]);
    assert!(output.status.success());
    let mut delete = operation(GitOperationKind::DeleteBranch, "claim");
    delete.expected_target = Some(target_tip(base, "to-delete"));
    assert!(matches!(
        fixture.cli.execute(&delete).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    assert!(
        !git(&fixture, &["show-ref", "--verify", "refs/heads/to-delete"])
            .status
            .success()
    );
}

#[test]
fn m2_adv_06_candidate_ref_rejects_invalid_tree_and_missing_identity() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("candidate.txt", b"candidate\n", "candidate");
    let claim = ClaimId::from("claim");
    let candidate = source_candidate_id(
        claim.clone(),
        fixture
            .cli
            .candidate_identity_of(&claim, &source, &base)
            .unwrap(),
    );
    let tree = fixture.cli.tree_of(&source).unwrap();

    let missing_candidate = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source,
        &base,
        None,
        Some(ExpectedResult::ResultTree(tree.clone())),
    );
    assert!(matches!(
        fixture.cli.execute(&missing_candidate).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-invalid-operation"
    ));

    let missing_result = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source,
        &base,
        Some(candidate.clone()),
        None,
    );
    assert!(matches!(
        fixture.cli.execute(&missing_result).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-invalid-operation"
    ));

    let mismatched_tree = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source,
        &base,
        Some(candidate),
        Some(ExpectedResult::ResultTree(thala_domain::ids::TreeId::from(
            "different-tree",
        ))),
    );
    assert!(matches!(
        fixture.cli.execute(&mismatched_tree).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-candidate-tree-mismatch"
    ));
}

#[test]
fn m2_adv_06_candidate_ref_cannot_overwrite_a_live_candidate_root() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source_a = candidate_branch(&fixture, &base, "candidate-a", b"candidate A\n");
    let claim = ClaimId::from("claim");
    let candidate = source_candidate_id(
        claim.clone(),
        fixture
            .cli
            .candidate_identity_of(&claim, &source_a, &base)
            .unwrap(),
    );
    let create_a = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source_a,
        &base,
        Some(candidate.clone()),
        Some(ExpectedResult::ResultTree(
            fixture.cli.tree_of(&source_a).unwrap(),
        )),
    );
    assert!(matches!(
        fixture.cli.execute(&create_a).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    assert!(
        matches!(
            fixture.cli.execute(&create_a).unwrap(),
            GitOperationResult::Succeeded { .. }
        ),
        "repeating the same candidate ref creation is idempotent"
    );

    let source_b = candidate_branch(&fixture, &base, "candidate-b", b"candidate B\n");
    let create_b = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source_b,
        &base,
        Some(candidate.clone()),
        Some(ExpectedResult::ResultTree(
            fixture.cli.tree_of(&source_b).unwrap(),
        )),
    );
    assert!(matches!(
        fixture.cli.execute(&create_b).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-candidate-ref-conflict"
    ));

    let ref_name = format!("refs/thala/candidates/{claim}/{candidate}");
    assert_eq!(
        git(&fixture, &["rev-parse", &ref_name]).stdout,
        format!("{}\n", source_a).as_bytes()
    );
    assert!(git(&fixture, &["switch", "main"]).status.success());
    assert!(
        git(&fixture, &["branch", "-D", "candidate-a", "candidate-b"])
            .status
            .success()
    );
    let gc = git(
        &fixture,
        &[
            "-c",
            "gc.reflogExpire=now",
            "-c",
            "gc.reflogExpireUnreachable=now",
            "gc",
            "--prune=now",
        ],
    );
    assert!(gc.status.success());
    assert!(fixture.cli.tree_of(&source_a).is_some());
}

#[test]
fn git_candidate_ref_recycle_after_target_advanced_removes_original_ref() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"candidate\n");
    let claim = ClaimId::from("claim");
    let identity = fixture
        .cli
        .candidate_identity_of(&claim, &source, &base)
        .unwrap();
    let candidate = source_candidate_id(claim.clone(), identity);
    let expected_tree = fixture.cli.tree_of(&source).unwrap();
    let create = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source,
        &base,
        Some(candidate.clone()),
        Some(ExpectedResult::ResultTree(expected_tree)),
    );
    assert!(matches!(
        fixture.cli.execute(&create).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));

    let ref_name = format!("refs/thala/candidates/{claim}/{candidate}");
    assert!(git(&fixture, &["show-ref", "--verify", &ref_name])
        .status
        .success());

    let output = git(&fixture, &["switch", "main"]);
    assert!(output.status.success());
    let advanced_target = fixture.commit_file("upstream.txt", b"upstream\n", "advance target");
    let create_after_advance = source_candidate_operation(
        GitOperationKind::CreateCandidateRef,
        &claim,
        &source,
        &advanced_target,
        Some(candidate.clone()),
        Some(ExpectedResult::ResultTree(
            fixture.cli.tree_of(&source).unwrap(),
        )),
    );
    assert!(matches!(
        fixture.cli.execute(&create_after_advance).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));

    let refs = git(
        &fixture,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "--points-at",
            source.as_ref(),
            &format!("refs/thala/candidates/{claim}/"),
        ],
    );
    assert!(refs.status.success());
    assert_eq!(String::from_utf8(refs.stdout).unwrap().lines().count(), 1);

    let recycle = source_candidate_operation(
        GitOperationKind::RecycleCandidateRef,
        &claim,
        &source,
        &advanced_target,
        Some(candidate),
        Some(ExpectedResult::ResultTree(
            fixture.cli.tree_of(&source).unwrap(),
        )),
    );
    assert!(matches!(
        fixture.cli.execute(&recycle).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    assert!(!git(&fixture, &["show-ref", "--verify", &ref_name])
        .status
        .success());
}

#[test]
fn git_delete_branch_refuses_to_delete_a_moved_branch() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let advanced = fixture.commit_file("advanced.txt", b"advanced\n", "advanced");
    let output = git(&fixture, &["branch", "moving", base.as_ref()]);
    assert!(output.status.success());
    let output = git(
        &fixture,
        &[
            "update-ref",
            "refs/heads/moving",
            advanced.as_ref(),
            base.as_ref(),
        ],
    );
    assert!(output.status.success());

    let mut delete = operation(GitOperationKind::DeleteBranch, "claim");
    delete.expected_target = Some(target_tip(base, "moving"));
    assert!(matches!(
        fixture.cli.execute(&delete).unwrap(),
        GitOperationResult::Failed {
            failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                code,
                ..
            },
            ..
        } if code == "git-update-ref-failed"
    ));
    let output = git(&fixture, &["rev-parse", "refs/heads/moving"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        advanced.as_ref()
    );
}

#[test]
fn git_unimplemented_operations_are_rejected_not_unknown() {
    let mut fixture = RepoFixture::init(false);
    fixture.commit_file("base.txt", b"base\n", "base");
    for kind in [
        GitOperationKind::Merge,
        GitOperationKind::CreatePullRequest,
        GitOperationKind::CloseIssue,
        GitOperationKind::Archive,
    ] {
        let result = fixture.cli.execute(&operation(kind, "claim")).unwrap();
        assert!(matches!(
            result,
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { code, .. },
                ..
            } if code == "m2-not-implemented"
        ));
    }
}

#[test]
fn m2_adv_08_resync_child_ref_written_in_same_operation() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let first_source_commit = candidate_branch(&fixture, &base, "candidate", b"source\n");
    let source = fixture.commit_file("second-source.txt", b"second source\n", "second source");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("child"));
    let preview = fixture
        .cli
        .resync_preview(&source, &target)
        .expect("preview resync");
    assert_eq!(preview.2, base);
    operation.expected_result = Some(ExpectedResult::ResultTree(preview.0.clone()));
    let reference = "refs/thala/candidates/claim/child";

    let result = fixture.cli.execute(&operation).expect("execute resync");
    let first_commit = match result {
        GitOperationResult::Succeeded {
            resync: Some(receipt),
            ..
        } => receipt.commit,
        other => panic!("expected successful resync receipt, got {other:?}"),
    };
    let receipt = match fixture
        .cli
        .execute(&operation)
        .expect("read repeated resync receipt")
    {
        GitOperationResult::Succeeded {
            resync: Some(receipt),
            ..
        } => receipt,
        other => panic!("expected successful resync receipt, got {other:?}"),
    };
    assert_eq!(receipt.tree, preview.0);
    assert_eq!(receipt.work_diff, preview.1);
    assert_eq!(
        receipt.touched_paths,
        ["second-source.txt".to_owned(), "src.txt".to_owned()]
            .into_iter()
            .collect()
    );
    assert!(fixture
        .cli
        .commit_is_ancestor(&first_source_commit, &source));
    let read_ref = git(&fixture, &["show-ref", "--hash", "--verify", reference]);
    assert!(read_ref.status.success());
    assert_eq!(
        String::from_utf8(read_ref.stdout).unwrap().trim(),
        first_commit.as_ref()
    );

    fixture.gc_prune_now();
    let readable = git(
        &fixture,
        &["cat-file", "-e", &format!("{reference}^{{commit}}")],
    );
    assert!(readable.status.success(), "resync result must survive gc");

    let repeated = fixture.cli.execute(&operation).expect("repeat resync");
    assert!(matches!(
        repeated,
        GitOperationResult::Succeeded {
            resync: Some(ref receipt),
            ..
        } if receipt.commit == first_commit
    ));
}

#[test]
fn git_resync_expected_tree_mismatch_fails_without_child_ref() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let mut op = resync_operation(&source, &target);
    op.child_candidate = Some(CandidateId::from("drifted"));
    op.expected_result = Some(ExpectedResult::ResultTree(TreeId::from("mismatched-tree")));
    let reference = "refs/thala/candidates/claim/drifted";

    assert!(matches!(
        fixture.cli.execute(&op).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "resync-result-tree-mismatch"
    ));
    assert!(fixture.cli.for_each_ref(reference).unwrap().is_empty());
}

#[test]
fn git_resync_rejects_merge_commit_expected_result() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("merge-result"));
    operation.expected_result = Some(ExpectedResult::MergeCommit(source));
    let reference = "refs/thala/candidates/claim/merge-result";

    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-invalid-operation"
    ));
    assert!(fixture.cli.for_each_ref(reference).unwrap().is_empty());
}

#[test]
fn git_resync_maps_missing_merge_base_to_unavailable() {
    let mut fixture = RepoFixture::init(false);
    let source = fixture.commit_file("src.txt", b"source\n", "source");
    let tree = fixture.cli.tree_of(&source).unwrap();
    let target_output = git(
        &fixture,
        &["commit-tree", tree.as_ref(), "-m", "unrelated root"],
    );
    assert!(target_output.status.success());
    let target = CommitId::from(String::from_utf8(target_output.stdout).unwrap().trim());
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("missing-base"));
    let reference = "refs/thala/candidates/claim/missing-base";

    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "resync-merge-base-unavailable"
    ));
    assert!(fixture.cli.for_each_ref(reference).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn git_resync_ref_creation_race_with_wrong_commit_fails_without_replacing_it() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let preview = fixture.cli.resync_preview(&source, &target).unwrap();
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("raced"));
    operation.expected_result = Some(ExpectedResult::ResultTree(preview.0));
    let reference = "refs/thala/candidates/claim/raced";
    let zero_oid = "0".repeat(source.as_ref().len());
    let wrapper_dir = tempfile::tempdir().expect("create git wrapper directory");
    let wrapper = wrapper_dir.path().join("git-preempt-child-ref");
    let marker_path = wrapper_dir.path().join("preempted");
    let marker = marker_path.to_string_lossy().replace('\'', "'\\''");
    let delegate = fixture.cli.git_bin.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nsaw_update_ref=0\nsaw_reference=0\nsaw_zero=0\nfor arg in \"$@\"; do\n  [ \"$arg\" = update-ref ] && saw_update_ref=1\n  [ \"$arg\" = '{reference}' ] && saw_reference=1\n  [ \"$arg\" = '{zero_oid}' ] && saw_zero=1\ndone\nif [ \"$saw_update_ref\" = 1 ] && [ \"$saw_reference\" = 1 ] && [ \"$saw_zero\" = 1 ] && [ ! -e '{marker}' ]; then\n  '{delegate}' update-ref '{reference}' '{source}'\n  : > '{marker}'\nfi\nexec '{delegate}' \"$@\"\n"
    );
    fs::write(&wrapper, script).unwrap();
    let mut permissions = fs::metadata(&wrapper).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).unwrap();
    let verify_cli = fixture.cli.clone();
    fixture.cli = thala_git::cli::GitCli {
        repo_dir: fixture.dir.path().to_path_buf(),
        git_bin: wrapper,
    };

    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-child-candidate-ref-conflict"
    ));
    assert!(
        marker_path.exists(),
        "wrapper did not pre-create the child ref"
    );
    assert_eq!(verify_cli.for_each_ref(reference).unwrap()[0].1, source);
}

#[test]
fn git_resync_without_child_candidate_keeps_m2_no_ref_behavior() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");

    assert!(matches!(
        fixture
            .cli
            .execute(&resync_operation(&source, &target))
            .unwrap(),
        GitOperationResult::Succeeded {
            resync: Some(_),
            ..
        }
    ));
    assert!(fixture
        .cli
        .for_each_ref("refs/thala/candidates/claim")
        .unwrap()
        .is_empty());
}

#[test]
fn git_resync_preview_reports_conflict() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("src.txt", b"target\n", "target");

    assert!(matches!(
        fixture.cli.resync_preview(&source, &target),
        Err(thala_git::cli::GitCliError::Conflict(_))
    ));
}

#[test]
fn git_resync_preview_rejects_ambiguous_merge_bases() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    successful_git(&fixture, &["checkout", "-b", "left", base.as_ref()]);
    let left = fixture.commit_file("left.txt", b"left\n", "left side");
    successful_git(&fixture, &["checkout", "-b", "right", base.as_ref()]);
    let right = fixture.commit_file("right.txt", b"right\n", "right side");
    let left_tree = fixture.cli.tree_of(&left).unwrap();
    let right_tree = fixture.cli.tree_of(&right).unwrap();

    let source_output = git(
        &fixture,
        &[
            "commit-tree",
            left_tree.as_ref(),
            "-p",
            left.as_ref(),
            "-p",
            right.as_ref(),
            "-m",
            "first criss-cross merge",
        ],
    );
    assert!(source_output.status.success());
    let source = CommitId::from(String::from_utf8(source_output.stdout).unwrap().trim());
    let target_output = git(
        &fixture,
        &[
            "commit-tree",
            right_tree.as_ref(),
            "-p",
            right.as_ref(),
            "-p",
            left.as_ref(),
            "-m",
            "second criss-cross merge",
        ],
    );
    assert!(target_output.status.success());
    let target = CommitId::from(String::from_utf8(target_output.stdout).unwrap().trim());

    let merge_bases = git(
        &fixture,
        &["merge-base", "--all", source.as_ref(), target.as_ref()],
    );
    assert!(merge_bases.status.success());
    assert_eq!(
        String::from_utf8(merge_bases.stdout)
            .unwrap()
            .lines()
            .count(),
        2,
        "fixture must have two best merge bases"
    );

    assert!(fixture.cli.resync_preview(&source, &target).is_err());
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("ambiguous"));
    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "resync-merge-base-unavailable"
    ));
    assert!(fixture
        .cli
        .for_each_ref("refs/thala/candidates/claim/ambiguous")
        .unwrap()
        .is_empty());
}

#[test]
fn git_resync_preview_reports_the_unique_merge_base_after_target_rewrite() {
    let fixture = RepoFixture::init(false);
    let root = fixture.commit_file("root.txt", b"root\n", "root");
    let candidate_base = fixture.commit_file("base.txt", b"base\n", "candidate base");
    let source = candidate_branch(&fixture, &candidate_base, "candidate", b"source\n");
    successful_git(
        &fixture,
        &["checkout", "-b", "rewritten-target", root.as_ref()],
    );
    let target = fixture.commit_file("target.txt", b"target\n", "rewritten target");

    let (tree, work_diff, merge_base) = fixture
        .cli
        .resync_preview(&source, &target)
        .expect("preview against rewritten target");
    assert_ne!(tree, fixture.cli.tree_of(&source).unwrap());
    assert_eq!(merge_base, root);
    assert_ne!(merge_base, candidate_base);
    let thala_domain::candidate::CandidateIdentity::Git {
        work_diff: expected_work_diff,
        ..
    } = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &source, &merge_base)
        .expect("candidate identity from actual merge base")
    else {
        panic!("Git source must have Git identity");
    };
    assert_eq!(work_diff, expected_work_diff);
}

#[test]
fn git_resync_ref_directory_file_conflict_fails_without_child_ref() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let preview = fixture.cli.resync_preview(&source, &target).unwrap();
    let mut op = resync_operation(&source, &target);
    op.child_candidate = Some(CandidateId::from("child"));
    op.expected_result = Some(ExpectedResult::ResultTree(preview.0));
    let blocker = "refs/thala/candidates/claim/child/blocker";
    successful_git(&fixture, &["update-ref", blocker, source.as_ref()]);

    assert!(matches!(
        fixture.cli.execute(&op).unwrap(),
        GitOperationResult::Failed { .. }
    ));
    let refs = fixture
        .cli
        .for_each_ref("refs/thala/candidates/claim/child")
        .unwrap();
    assert!(refs.iter().any(|(name, _)| name == blocker));
    assert!(!refs
        .iter()
        .any(|(name, _)| name == "refs/thala/candidates/claim/child"));
}

#[test]
fn git_resync_existing_child_ref_with_wrong_parent_or_tree_is_unchanged() {
    for wrong_parent in [true, false] {
        let mut fixture = RepoFixture::init(false);
        let base = fixture.commit_file("src.txt", b"base\n", "base");
        let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
        successful_git(&fixture, &["switch", "main"]);
        let target = fixture.commit_file("target.txt", b"target\n", "target");
        let (tree, _, _) = fixture
            .cli
            .resync_preview(&source, &target)
            .expect("preview expected resync result");
        let wrong_tree = fixture.cli.tree_of(&source).unwrap();
        assert_ne!(tree, wrong_tree);
        let (stored_tree, stored_parent) = if wrong_parent {
            (tree.as_ref(), source.as_ref())
        } else {
            (wrong_tree.as_ref(), target.as_ref())
        };
        let stored_output = git(
            &fixture,
            &[
                "commit-tree",
                stored_tree,
                "-p",
                stored_parent,
                "-m",
                "wrong child",
            ],
        );
        assert!(stored_output.status.success());
        let stored = CommitId::from(String::from_utf8(stored_output.stdout).unwrap().trim());
        let reference = "refs/thala/candidates/claim/child";
        successful_git(&fixture, &["update-ref", reference, stored.as_ref()]);
        let mut op = resync_operation(&source, &target);
        op.child_candidate = Some(CandidateId::from("child"));
        op.expected_result = Some(ExpectedResult::ResultTree(tree));

        assert!(matches!(
            fixture.cli.execute(&op).unwrap(),
            GitOperationResult::Failed { .. }
        ));
        assert_eq!(fixture.cli.for_each_ref(reference).unwrap()[0].1, stored);
    }
}

#[test]
fn git_resync_child_ref_with_same_patch_id_but_different_tree_is_unchanged() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"setting = 2\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let preview = fixture
        .cli
        .resync_preview(&source, &target)
        .expect("preview expected child commit");

    std::fs::write(fixture.dir.path().join("src.txt"), b"setting =  2\n").unwrap();
    successful_git(&fixture, &["add", "--", "src.txt"]);
    successful_git(&fixture, &["commit", "-m", "whitespace-only variation"]);
    let stored = fixture
        .cli
        .head_commit(fixture.dir.path())
        .unwrap()
        .unwrap();
    let stored_work_diff = match fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &stored, &target)
        .unwrap()
    {
        CandidateIdentity::Git { work_diff, .. } => work_diff,
        other => panic!("expected Git identity, got {other:?}"),
    };
    assert_eq!(preview.1, stored_work_diff, "patch-id ignores whitespace");
    assert_ne!(fixture.cli.tree_of(&stored), Some(preview.0.clone()));

    let reference = "refs/thala/candidates/claim/child";
    successful_git(&fixture, &["update-ref", reference, stored.as_ref()]);
    let mut operation = resync_operation(&source, &target);
    operation.child_candidate = Some(CandidateId::from("child"));
    operation.expected_result = Some(ExpectedResult::ResultTree(preview.0));

    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-child-candidate-ref-conflict"
    ));
    assert_eq!(fixture.cli.for_each_ref(reference).unwrap()[0].1, stored);
}

#[cfg(unix)]
#[test]
fn git_resync_existing_child_ref_with_wrong_work_diff_is_unchanged() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"base\n", "base");
    let source = candidate_branch(&fixture, &base, "candidate", b"source\n");
    successful_git(&fixture, &["switch", "main"]);
    let target = fixture.commit_file("target.txt", b"target\n", "target");
    let (tree, _, _) = fixture
        .cli
        .resync_preview(&source, &target)
        .expect("preview expected resync result");
    let mut op = resync_operation(&source, &target);
    op.child_candidate = Some(CandidateId::from("child"));
    op.expected_result = Some(ExpectedResult::ResultTree(tree.clone()));

    let existing_output = git(
        &fixture,
        &[
            "commit-tree",
            tree.as_ref(),
            "-p",
            target.as_ref(),
            "-m",
            "same tree, distinct diff probe commit",
        ],
    );
    assert!(existing_output.status.success());
    let existing = CommitId::from(String::from_utf8(existing_output.stdout).unwrap().trim());
    let reference = "refs/thala/candidates/claim/child";
    successful_git(&fixture, &["update-ref", reference, existing.as_ref()]);

    let wrapper_dir = tempfile::tempdir().expect("create git wrapper directory");
    let wrapper = wrapper_dir.path().join("git-hide-existing-diff");
    let verify_cli = fixture.cli.clone();
    let delegate = fixture.cli.git_bin.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nsaw_diff=0\nsaw_commit=0\nfor arg in \"$@\"; do\n  [ \"$arg\" = diff-tree ] && saw_diff=1\n  [ \"$arg\" = '{existing}' ] && saw_commit=1\ndone\nif [ \"$saw_diff\" = 1 ] && [ \"$saw_commit\" = 1 ]; then exit 0; fi\nexec '{delegate}' \"$@\"\n"
    );
    fs::write(&wrapper, script).unwrap();
    let mut permissions = fs::metadata(&wrapper).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).unwrap();
    fixture.cli = thala_git::cli::GitCli {
        repo_dir: fixture.dir.path().to_path_buf(),
        git_bin: wrapper,
    };

    assert!(matches!(
        fixture.cli.execute(&op).unwrap(),
        GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { ref code, .. },
            ..
        } if code == "m2-child-candidate-ref-conflict"
    ));
    assert_eq!(verify_cli.for_each_ref(reference).unwrap()[0].1, existing);
}

fn successful_git(fixture: &RepoFixture, args: &[&str]) {
    let output = git(fixture, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}
