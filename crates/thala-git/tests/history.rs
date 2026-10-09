use std::process::Command;

use thala_domain::candidate::CandidateIdentity;
use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
use thala_domain::ids::{
    BranchName, ClaimId, CommitId, OperationId, RepoId, Seq, ShipCandidateId, TreeId,
};
use thala_domain::ports::{GitHistoryPort, GitOperationPort, Relation};
use thala_domain::ship_candidate::{DiffRegion, MergeStrategy, ResolutionDiff, TargetTip};
use thala_git::cli::GitCli;
use thala_git::fixture::RepoFixture;

fn git(fixture: &RepoFixture, args: &[&str]) -> std::process::Output {
    let global_dir = tempfile::tempdir().unwrap();
    let global = global_dir.path().join("empty-global-config");
    std::fs::write(&global, []).unwrap();
    let mut command = Command::new(&fixture.cli.git_bin);
    command
        .current_dir(fixture.dir.path())
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("HOME", fixture.dir.path())
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(key);
    }
    command.output().unwrap()
}

fn ship_operation(
    source: &CommitId,
    target: &CommitId,
    strategy: MergeStrategy,
    ship_candidate: &ShipCandidateId,
) -> GitOperation {
    GitOperation {
        id: OperationId::from("ship-op"),
        claim: ClaimId::from("claim"),
        kind: GitOperationKind::FormShipCandidate,
        expected_source: Some(source.clone()),
        expected_target: Some(TargetTip {
            repo: RepoId::from("repo"),
            branch: BranchName::from("main"),
            commit: target.clone(),
        }),
        strategy: Some(strategy),
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("pending"))),
        ship_candidate: Some(ship_candidate.clone()),
        requested_seq: Seq(4),
        result: None,
    }
}

#[test]
fn git_history_reads_tip_tree_parents_and_relations() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let head = fixture.commit_file("head.txt", b"head\n", "head");
    let history = &fixture.cli;
    let repo = RepoId::from("repo");
    let branch = BranchName::from("main");

    assert_eq!(history.tip(&repo, &branch), head);
    assert!(history.contains(&repo, &branch, &base));
    let head_tree = history.tree_of(&head).unwrap();
    assert_eq!(history.tree_of(&head), Some(head_tree));
    assert_eq!(history.parents(&head), Some(vec![base.clone()]));
    let base_parent = history.parents(&base).unwrap();
    assert_eq!(base_parent.len(), 1);
    assert_eq!(history.parents(&base_parent[0]), Some(Vec::new()));
    assert_eq!(
        history.relation_to_tip(&repo, &branch, &head),
        Relation::IsTip
    );
    assert_eq!(
        history.relation_to_tip(&repo, &branch, &base),
        Relation::Ancestor
    );
    assert_eq!(
        history.relation_to_tip(&repo, &branch, &CommitId::from("missing")),
        Relation::NotInHistory
    );
}

#[test]
fn git_history_merge_preview_reports_clean_and_conflicting_merges() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src.txt", b"one\ntwo\nthree\n", "base");
    let output = git(&fixture, &["switch", "-c", "source", base.as_ref()]);
    assert!(output.status.success());
    let source = fixture.commit_file("src.txt", b"ONE\ntwo\nthree\n", "source");
    let output = git(&fixture, &["switch", "main"]);
    assert!(output.status.success());
    let target_commit = fixture.commit_file("src.txt", b"one\ntwo\nTHREE\n", "target");
    let target = TargetTip {
        repo: RepoId::from("repo"),
        branch: BranchName::from("main"),
        commit: target_commit,
    };
    let preview = fixture
        .cli
        .merge_preview(&target, &source, MergeStrategy::Squash);
    assert!(preview.conflicts.is_empty());
    assert!(fixture.cli.tree_of(&base).is_some());

    let output = git(&fixture, &["switch", "-c", "conflict", base.as_ref()]);
    assert!(output.status.success());
    let conflict_source =
        fixture.commit_file("src.txt", b"one\nSOURCE\nthree\n", "conflict source");
    let output = git(&fixture, &["switch", "main"]);
    assert!(output.status.success());
    let conflict_target_commit =
        fixture.commit_file("src.txt", b"one\nTARGET\nthree\n", "conflict target");
    let conflict_target = TargetTip {
        repo: RepoId::from("repo"),
        branch: BranchName::from("main"),
        commit: conflict_target_commit,
    };
    let preview =
        fixture
            .cli
            .merge_preview(&conflict_target, &conflict_source, MergeStrategy::Squash);
    assert!(!preview.conflicts.is_empty());
    assert!(preview.conflicts.iter().all(|hunk| hunk.file == "src.txt"));
    assert_eq!(
        (preview.conflicts[0].start, preview.conflicts[0].end),
        (2, 6)
    );
}

#[test]
fn git_history_finds_merge_result_by_tree_and_parent_topology() {
    let mut fixture = RepoFixture::init(false);
    let target = fixture.commit_file("base.txt", b"base\n", "base");
    let source = fixture.commit_file("change.txt", b"change\n", "source");
    let operation = ship_operation(
        &source,
        &target,
        MergeStrategy::Squash,
        &ShipCandidateId::from("ship-candidate"),
    );
    let result = fixture.cli.execute(&operation).unwrap();
    assert!(matches!(
        result,
        thala_domain::git_operation::GitOperationResult::Succeeded { .. }
    ));
    let ship_ref = "refs/thala/ship/claim/ship-candidate";
    let output = git(&fixture, &["rev-parse", ship_ref]);
    assert!(output.status.success());
    let merge_commit = CommitId::from(String::from_utf8(output.stdout).unwrap().trim().to_owned());
    let output = git(&fixture, &["branch", "ship-result", merge_commit.as_ref()]);
    assert!(output.status.success());
    let tree = fixture.cli.tree_of(&merge_commit).unwrap();

    assert_eq!(
        fixture.cli.find_by_expected_result(
            &RepoId::from("repo"),
            &BranchName::from("ship-result"),
            &target,
            Some(&source),
            MergeStrategy::Squash,
            &ExpectedResult::ResultTree(tree.clone()),
        ),
        Some(merge_commit.clone())
    );
    assert_eq!(
        fixture.cli.parents(&merge_commit),
        Some(vec![target.clone()])
    );
    assert_ne!(tree, TreeId::from("pending"));
}

#[test]
fn git_history_finds_commit_for_candidate_identity() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file("src.txt", b"candidate\n", "candidate");
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
        .unwrap();
    assert_eq!(fixture.cli.commit_of_candidate(&identity), Some(commit));
    assert!(fixture
        .cli
        .commit_of_candidate(&CandidateIdentity::Blob {
            content_hash: thala_domain::digest::Digest::of(&"blob"),
            artifact_type: "text".into(),
        })
        .is_none());
}

#[test]
fn git_history_changed_paths_and_reachable_follow_git_objects() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    fixture.commit_file("z/file.txt", b"z\n", "z");
    let commit = fixture.commit_file("a/file.txt", b"a\n", "a");
    assert_eq!(
        fixture.cli.changed_paths(&base, &commit),
        Some(
            ["a/file.txt", "z/file.txt"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        )
    );
    assert_eq!(fixture.cli.reachable(&commit), Some(true));
    let output = git(&fixture, &["update-ref", "-d", "refs/heads/main"]);
    assert!(output.status.success());
    fixture.gc_prune_now();
    assert_eq!(fixture.cli.reachable(&commit), Some(false));
}

#[test]
fn git_history_resolution_diff_reports_changed_line_ranges() {
    let fixture = RepoFixture::init(false);
    let auto = fixture.commit_file("src.txt", b"one\ntwo\nthree\n", "auto");
    let auto_tree = fixture.cli.tree_of(&auto).unwrap();
    let resolved = fixture.commit_file("src.txt", b"one\nTWO\nthree\n", "resolved");
    let resolved_tree = fixture.cli.tree_of(&resolved).unwrap();
    let diff = fixture.cli.resolution_diff(&auto_tree, &resolved_tree);
    assert_eq!(
        diff,
        ResolutionDiff {
            regions: vec![DiffRegion {
                file: "src.txt".into(),
                start: 2,
                end: 2,
            }],
        }
    );
}

#[test]
fn git_parents_shallow_returns_none() {
    let fixture = RepoFixture::init(false);
    fixture.commit_file("base.txt", b"base\n", "base");
    let boundary = fixture.commit_file("head.txt", b"head\n", "head");
    let shallow = fixture.clone_shallow();
    let history = GitCli::open(shallow.dir.path()).unwrap();

    assert!(history.is_shallow());
    assert_eq!(history.parents(&boundary), None);
}

#[test]
fn git_parents_shallow_detection_error_returns_none() {
    let fixture = RepoFixture::init(false);
    let head = fixture.commit_file("head.txt", b"head\n", "head");
    let unavailable_git = GitCli {
        repo_dir: fixture.dir.path().to_path_buf(),
        git_bin: fixture.dir.path().join("missing-git-binary"),
    };

    assert_eq!(unavailable_git.parents(&head), None);
}
