use thala_domain::candidate::CandidateIdentity;
use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
use thala_domain::ids::{
    BranchName, ClaimId, CommitId, OperationId, RepoId, Seq, ShipCandidateId, TreeId,
};
use thala_domain::ports::{GitHistoryPort, GitOperationPort, Relation};
use thala_domain::ship_candidate::{
    resolution_within_hunks, ConflictHunk, DiffRegion, MergeStrategy, ResolutionDiff,
    ResolutionSurface, TargetTip,
};
use thala_git::cli::GitCli;
use thala_git::fixture::RepoFixture;

#[path = "../src/git_env.rs"]
mod git_env;

fn git(fixture: &RepoFixture, args: &[&str]) -> std::process::Output {
    let (mut command, _global_config) =
        git_env::isolated_git_command(&fixture.cli.git_bin, fixture.dir.path(), args, &[])
            .expect("construct isolated test git command");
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
        candidate: None,
        child_candidate: None,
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

/// M5 v8（N-16）：builder 在自己的 attempt 物件目錄提交時，分支 ref 在共用 refs 但物件不在共用庫。
/// `rev-list --all` 會因這個 ref 整體失敗；找 candidate 的 commit 必須略過它，仍找到 candidate。
#[test]
fn m5_v8_candidate_commit_found_when_another_ref_points_to_a_missing_object() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file("src.txt", b"candidate\n", "candidate");
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
        .unwrap();
    let dangling = fixture
        .dir
        .path()
        .join(".git/refs/heads/thala/other-claim/build/1");
    std::fs::create_dir_all(dangling.parent().unwrap()).unwrap();
    std::fs::write(&dangling, "0123456789abcdef0123456789abcdef01234567\n").unwrap();
    let all = git(&fixture, &["rev-list", "--all"]);
    assert!(
        !all.status.success(),
        "前提：rev-list --all 會因缺物件的 ref 失敗"
    );

    assert_eq!(
        fixture.cli.commit_of_candidate(&identity),
        Some(commit.clone())
    );
    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&identity),
        Ok(Some(commit))
    );
}

/// M5 v8（V8-LAUNCH 回歸）：job worktree 以 `worktree add --detach` 建立，builder 的提交只能從該 worktree 的
/// HEAD 走到。`rev-list --all` 會掃所有 worktree 的 HEAD；略過缺物件 ref 的掃描也必須涵蓋它們。
#[test]
fn m5_v8_candidate_commit_found_when_only_a_detached_worktree_head_reaches_it() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let worktrees = tempfile::tempdir().unwrap();
    let worktree = worktrees.path().join("job");
    fixture.cli.worktree_add(&worktree, &base, None).unwrap();
    std::fs::write(worktree.join("src.txt"), b"candidate\n").unwrap();
    let path = worktree.to_str().unwrap();
    assert!(git(&fixture, &["-C", path, "add", "src.txt"])
        .status
        .success());
    assert!(
        git(&fixture, &["-C", path, "commit", "-q", "-m", "candidate"])
            .status
            .success()
    );
    let head = git(&fixture, &["-C", path, "rev-parse", "HEAD"]);
    let commit = CommitId::from(String::from_utf8(head.stdout).unwrap().trim());
    let containing = git(&fixture, &["for-each-ref", "--contains", commit.as_ref()]);
    assert!(
        containing.status.success() && containing.stdout.is_empty(),
        "前提：沒有任何 ref 走得到這個提交，只有 worktree 的 HEAD"
    );
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
        .unwrap();

    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&identity),
        Ok(Some(commit.clone()))
    );
    // 與 N-16 同時發生（另一個 ref 指向缺少的物件）仍找得到。
    let dangling = fixture
        .dir
        .path()
        .join(".git/refs/heads/thala/other-claim/build/1");
    std::fs::create_dir_all(dangling.parent().unwrap()).unwrap();
    std::fs::write(&dangling, "0123456789abcdef0123456789abcdef01234567\n").unwrap();
    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&identity),
        Ok(Some(commit))
    );
}

/// M5 v8：job worktree 的 HEAD 指向共用庫沒有的物件（提交寫在 attempt 物件目錄）時，掃描略過它，不整體失敗。
#[test]
fn m5_v8_candidate_scan_skips_a_worktree_head_pointing_to_a_missing_object() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file("src.txt", b"candidate\n", "candidate");
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("claim"), &commit, &base)
        .unwrap();
    let worktrees = tempfile::tempdir().unwrap();
    let worktree = worktrees.path().join("job");
    fixture.cli.worktree_add(&worktree, &base, None).unwrap();
    let git_dir = git(
        &fixture,
        &[
            "-C",
            worktree.to_str().unwrap(),
            "rev-parse",
            "--absolute-git-dir",
        ],
    );
    let git_dir = std::path::PathBuf::from(String::from_utf8(git_dir.stdout).unwrap().trim());
    std::fs::write(
        git_dir.join("HEAD"),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    assert!(
        !git(&fixture, &["rev-list", "--all"]).status.success(),
        "前提：rev-list --all 會因缺物件的 worktree HEAD 失敗"
    );

    assert_eq!(
        fixture.cli.commit_of_candidate_checked(&identity),
        Ok(Some(commit))
    );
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
    let diff = fixture
        .cli
        .resolution_diff_checked(&auto_tree, &resolved_tree)
        .expect("resolution diff command succeeds");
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
    assert_eq!(
        resolution_within_hunks(
            &diff,
            &[ConflictHunk {
                file: "src.txt".into(),
                start: 2,
                end: 2,
            }]
        ),
        ResolutionSurface::WithinHunks
    );
}

fn resolution_base_tree(fixture: &RepoFixture) -> TreeId {
    fixture.commit_file(
        ".gitattributes",
        b"unrelated.txt diff=constant\n",
        "configure deterministic textconv attribute",
    );
    fixture.commit_file(
        "conflict.txt",
        b"before\noriginal\nafter\n",
        "base conflict",
    );
    fixture.commit_file("unrelated.bin", &[0, 1, 255], "base binary");
    fixture.commit_file("unrelated.txt", b"before textconv\n", "base textconv file");
    fixture.commit_file("tool.sh", b"#!/bin/sh\nexit 0\n", "base script");
    let head = fixture.commit_file("rename.txt", b"unchanged\n", "base rename target");
    fixture.cli.tree_of(&head).expect("base tree exists")
}

fn resolution_commit(fixture: &RepoFixture) -> CommitId {
    fixture.commit_file(
        "conflict.txt",
        b"before\nresolved\nafter\n",
        "resolve only the conflict hunk",
    )
}

fn assert_resolution_not_reused(fixture: &RepoFixture, auto_tree: &TreeId, commit: &CommitId) {
    let resolved_tree = fixture.cli.tree_of(commit).expect("resolved tree exists");
    let hunks = [ConflictHunk {
        file: "conflict.txt".into(),
        start: 2,
        end: 2,
    }];
    let result = fixture
        .cli
        .resolution_diff_checked(auto_tree, &resolved_tree);
    let within_hunks = result
        .as_ref()
        .is_ok_and(|diff| resolution_within_hunks(diff, &hunks) == ResolutionSurface::WithinHunks);
    assert!(
        !within_hunks,
        "resolution with an extra file change must not be reused: {result:?}"
    );
}

#[test]
fn m2_adv_04_resolution_rejects_binary_change_outside_conflict_hunk() {
    let fixture = RepoFixture::init(false);
    let auto_tree = resolution_base_tree(&fixture);
    resolution_commit(&fixture);
    let commit = fixture.commit_file("unrelated.bin", &[0, 2, 254], "change binary file");

    assert_resolution_not_reused(&fixture, &auto_tree, &commit);
}

#[test]
fn m2_adv_04_resolution_rejects_chmod_outside_conflict_hunk() {
    let fixture = RepoFixture::init(false);
    let auto_tree = resolution_base_tree(&fixture);
    resolution_commit(&fixture);
    let mode = git(&fixture, &["update-index", "--chmod=+x", "--", "tool.sh"]);
    assert!(mode.status.success(), "stage executable bit: {mode:?}");
    let commit = git(&fixture, &["commit", "-m", "chmod non-conflict file"]);
    assert!(commit.status.success(), "commit executable bit: {commit:?}");
    let commit = fixture
        .cli
        .tip(&RepoId::from("repo"), &BranchName::from("main"));

    assert_resolution_not_reused(&fixture, &auto_tree, &commit);
}

#[test]
fn m2_adv_04_resolution_rejects_empty_file_outside_conflict_hunk() {
    let fixture = RepoFixture::init(false);
    let auto_tree = resolution_base_tree(&fixture);
    resolution_commit(&fixture);
    let commit = fixture.commit_file("new-empty.txt", b"", "add an empty file");

    assert_resolution_not_reused(&fixture, &auto_tree, &commit);
}

#[test]
fn m2_adv_04_resolution_rejects_rename_outside_conflict_hunk() {
    let fixture = RepoFixture::init(false);
    let auto_tree = resolution_base_tree(&fixture);
    resolution_commit(&fixture);
    let rename = git(&fixture, &["mv", "rename.txt", "renamed.txt"]);
    assert!(rename.status.success(), "rename file: {rename:?}");
    let commit = git(&fixture, &["commit", "-m", "rename non-conflict file"]);
    assert!(commit.status.success(), "commit rename: {commit:?}");
    let commit = fixture
        .cli
        .tip(&RepoId::from("repo"), &BranchName::from("main"));

    assert_resolution_not_reused(&fixture, &auto_tree, &commit);
}

#[test]
fn m2_adv_28_resolution_rejects_textconv_hidden_change_outside_conflict_hunk() {
    let fixture = RepoFixture::init(false);
    let config = git(
        &fixture,
        &["config", "diff.constant.textconv", "printf same-output"],
    );
    assert!(
        config.status.success(),
        "configure local textconv: {config:?}"
    );
    let auto_tree = resolution_base_tree(&fixture);
    resolution_commit(&fixture);
    let commit = fixture.commit_file(
        "unrelated.txt",
        b"different textconv input\n",
        "change textconv file outside conflict",
    );

    assert_resolution_not_reused(&fixture, &auto_tree, &commit);
}

#[test]
fn m2_adv_28_resolution_diff_keeps_non_ascii_paths_unquoted() {
    let fixture = RepoFixture::init(false);
    let path = "閘門.txt";
    let base = fixture.commit_file(path, b"before\nold\nafter\n", "base non-ascii path");
    let auto_tree = fixture.cli.tree_of(&base).expect("base tree exists");
    let resolved = fixture.commit_file(path, b"before\nnew\nafter\n", "resolve non-ascii path");
    let resolved_tree = fixture
        .cli
        .tree_of(&resolved)
        .expect("resolved tree exists");

    let diff = fixture
        .cli
        .resolution_diff_checked(&auto_tree, &resolved_tree)
        .expect("resolution diff parses non-ASCII file paths");
    assert_eq!(diff.regions.len(), 1);
    assert_eq!(diff.regions[0].file, path);
    assert_eq!(
        resolution_within_hunks(
            &diff,
            &[ConflictHunk {
                file: path.into(),
                start: 2,
                end: 2,
            }]
        ),
        ResolutionSurface::WithinHunks
    );
}

#[test]
fn m2_adv_04_resolution_diff_git_failure_returns_error() {
    let fixture = RepoFixture::init(false);
    let resolved = fixture.commit_file("resolved.txt", b"resolved\n", "resolved");
    let resolved_tree = fixture
        .cli
        .tree_of(&resolved)
        .expect("resolved tree exists");

    let result = fixture
        .cli
        .resolution_diff_checked(&TreeId::from("missing-tree"), &resolved_tree);

    assert!(result.is_err(), "git failure must not become an empty diff");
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
