use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    BranchName, CandidateId, ClaimId, CommitId, JobId, OperationId, RepoId, Seq, ShipCandidateId,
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

fn delete_main_branch(fixture: &RepoFixture) {
    let head = git(fixture, &["symbolic-ref", "HEAD", "refs/heads/gc-unborn"]);
    assert!(head.status.success());
    let branch = git(fixture, &["branch", "-D", "main"]);
    assert!(
        branch.status.success(),
        "{}",
        String::from_utf8_lossy(&branch.stderr)
    );
    let index = git(fixture, &["read-tree", "--empty"]);
    assert!(
        index.status.success(),
        "{}",
        String::from_utf8_lossy(&index.stderr)
    );
}

fn make_operation(
    kind: GitOperationKind,
    claim: &ClaimId,
    source: &CommitId,
    base: &CommitId,
) -> GitOperation {
    GitOperation {
        id: OperationId::from("gc-operation"),
        claim: claim.clone(),
        kind,
        expected_source: Some(source.clone()),
        expected_target: Some(TargetTip {
            repo: RepoId::from("repo"),
            branch: BranchName::from("main"),
            commit: base.clone(),
        }),
        strategy: Some(MergeStrategy::Squash),
        expected_result: None,
        ship_candidate: Some(ShipCandidateId::from("ship-candidate")),
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(5),
        result: None,
    }
}

fn candidate_id(claim: ClaimId, identity: CandidateIdentity) -> CandidateId {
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

fn keep_candidate_ref(
    fixture: &mut RepoFixture,
    claim: ClaimId,
    source: &CommitId,
    base: &CommitId,
) {
    let operation = make_operation(GitOperationKind::CreateCandidateRef, &claim, source, base);
    let identity = fixture
        .cli
        .candidate_identity_of(&claim, source, base)
        .unwrap();
    let mut operation = operation;
    operation.candidate = Some(candidate_id(claim, identity));
    operation.expected_result = Some(ExpectedResult::ResultTree(
        fixture.cli.tree_of(source).unwrap(),
    ));
    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
}

#[test]
fn gc_readback_reject_candidate_tree_survives() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("candidate.txt", b"candidate\n", "candidate");
    let tree = fixture.cli.tree_of(&source).unwrap();
    keep_candidate_ref(&mut fixture, ClaimId::from("claim"), &source, &base);
    delete_main_branch(&fixture);

    fixture.gc_prune_now();
    assert!(fixture.tree_readable(&tree));
    assert_eq!(fixture.cli.reachable(&source), Some(true));
}

#[test]
fn m2_adv_09_gc_readback_multi_commit_candidate_ref_uses_candidate_identity() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base B");
    fixture.commit_file("first.txt", b"first\n", "candidate commit A");
    let source = fixture.commit_file("second.txt", b"second\n", "candidate commit C");
    let tree = fixture.cli.tree_of(&source).unwrap();
    let claim = ClaimId::from("multi-commit-claim");
    let candidate = CandidateId::from("accepted-multi-commit-candidate");
    let mut operation =
        make_operation(GitOperationKind::CreateCandidateRef, &claim, &source, &base);
    operation.candidate = Some(candidate.clone());
    operation.expected_result = Some(ExpectedResult::ResultTree(tree.clone()));

    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    let ref_name = format!("refs/thala/candidates/{claim}/{candidate}");
    let ref_target = git(&fixture, &["rev-parse", &ref_name]);
    assert!(ref_target.status.success());
    assert_eq!(
        String::from_utf8(ref_target.stdout).unwrap().trim(),
        source.as_ref()
    );

    delete_main_branch(&fixture);
    fixture.gc_prune_now();
    assert!(fixture.tree_readable(&tree));
}

#[test]
fn gc_readback_squash_merge_source_survives() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("candidate.txt", b"candidate\n", "candidate");
    let tree = fixture.cli.tree_of(&source).unwrap();
    let form = make_operation(
        GitOperationKind::FormShipCandidate,
        &ClaimId::from("claim"),
        &source,
        &base,
    );
    assert!(matches!(
        fixture.cli.execute(&form).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    let ship_ref = "refs/thala/ship/claim/ship-candidate";
    assert!(git(&fixture, &["show-ref", "--verify", ship_ref])
        .status
        .success());
    let candidate_refs = git(
        &fixture,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/thala/candidates/",
        ],
    );
    assert!(candidate_refs.status.success());
    assert!(candidate_refs.stdout.is_empty());
    let ship_tree = git(&fixture, &["rev-parse", &format!("{ship_ref}^{{tree}}")]);
    assert!(ship_tree.status.success());
    assert_eq!(
        String::from_utf8(ship_tree.stdout).unwrap().trim(),
        tree.as_ref()
    );
    delete_main_branch(&fixture);

    fixture.gc_prune_now();
    assert!(fixture.tree_readable(&tree));
    // Squash keeps the result tree via the ship ref; source commit itself is not a parent.
    assert_eq!(fixture.cli.reachable(&source), Some(false));
}

#[test]
fn gc_readback_child_claim_closed_parent_open_survives() {
    let mut fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("child.txt", b"child output\n", "child output");
    let tree = fixture.cli.tree_of(&source).unwrap();
    let child_claim = ClaimId::from("child-claim");
    let identity = fixture
        .cli
        .candidate_identity_of(&child_claim, &source, &base)
        .unwrap();
    let expected_id = candidate_id(child_claim.clone(), identity);
    keep_candidate_ref(&mut fixture, child_claim.clone(), &source, &base);
    let ref_name = format!("refs/thala/candidates/{child_claim}/{expected_id}");
    assert!(git(&fixture, &["show-ref", "--verify", &ref_name])
        .status
        .success());
    delete_main_branch(&fixture);

    fixture.gc_prune_now();
    assert!(fixture.tree_readable(&tree));
    assert_eq!(fixture.cli.reachable(&source), Some(true));
}

#[test]
fn gc_readback_without_candidate_ref_tree_lost() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("candidate.txt", b"candidate\n", "candidate");
    let tree = fixture.cli.tree_of(&source).unwrap();
    delete_main_branch(&fixture);

    fixture.gc_prune_now();
    assert!(!fixture.tree_readable(&tree));
    assert_eq!(fixture.cli.reachable(&source), Some(false));
    assert_ne!(base, source);
}
