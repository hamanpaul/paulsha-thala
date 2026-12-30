//! Git 未能完成查詢時，不能用查無分支或不在歷史內的結果代替。
use thala_domain::ids::{BranchName, CommitId};
use thala_git::fixture::RepoFixture;

#[test]
fn branch_queries_distinguish_negative_answers_from_git_failures() {
    let fixture = RepoFixture::init(false);
    let main = BranchName::from("main");
    let missing = BranchName::from("missing");
    let base = fixture.cli.branch_tip(&main).unwrap();
    assert_eq!(
        fixture.cli.branch_tip(&missing).unwrap(),
        CommitId::from("")
    );
    fixture.branch("old", &base);
    let next = fixture.commit_file("next", b"next\n", "next");
    assert!(fixture.cli.branch_contains(&main, &base).unwrap());
    assert!(!fixture
        .cli
        .branch_contains(&BranchName::from("old"), &next)
        .unwrap());
    // 裸的完整物件名即使尚無物件也會通過 rev-parse，必須驗證 commit 本身。
    let absent = CommitId::from("5".repeat(40));
    assert!(!fixture.cli.branch_contains(&main, &absent).unwrap());
    assert!(!fixture.cli.branch_contains(&missing, &base).unwrap());
    assert!(!fixture.cli.reachable_checked(&absent).unwrap());
}

#[test]
fn branch_tip_rejects_fatal_git_errors() {
    let fixture = RepoFixture::init(false);
    // 讓 git 自己回報 repository 損毀（128），與不存在的 ref 區分。
    std::fs::write(fixture.dir.path().join(".git/HEAD"), b"invalid\n").unwrap();
    let error = fixture
        .cli
        .branch_tip(&BranchName::from("main"))
        .unwrap_err();
    assert!(error.to_string().contains("128"), "{error}");
}

#[test]
fn checked_history_distinguishes_missing_commits_and_branches() {
    use thala_domain::git_operation::ExpectedResult;
    use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
    let fixture = RepoFixture::init(false);
    let main = BranchName::from("main");
    let base = fixture.cli.branch_tip(&main).unwrap();
    let absent = CommitId::from("5".repeat(40));
    let absent_branch = BranchName::from("missing");
    assert_eq!(fixture.cli.parents_checked(&absent).unwrap(), None);
    assert_eq!(
        fixture
            .cli
            .find_by_expected_result_checked(
                &absent_branch,
                &base,
                None,
                MergeStrategy::Squash,
                &ExpectedResult::MergeCommit(base.clone()),
            )
            .unwrap(),
        None
    );
    let tree = fixture.cli.tree_id_of(&base).unwrap();
    assert!(fixture
        .cli
        .conflict_preview_matches(&base, &base, &tree, None)
        .unwrap());
    for (target, source) in [(&absent, &base), (&base, &absent)] {
        assert_eq!(
            fixture.cli.changed_paths_checked(target, source).unwrap(),
            None
        );
        assert!(!fixture
            .cli
            .conflict_preview_matches(source, target, &tree, None)
            .unwrap());
        let preview = fixture
            .cli
            .merge_preview_checked(
                &TargetTip {
                    repo: "example".into(),
                    branch: main.clone(),
                    commit: target.clone(),
                },
                source,
                MergeStrategy::MergeCommit,
            )
            .unwrap();
        assert!(preview.result_tree.as_ref().is_empty());
        assert!(preview.conflicts.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn fatal_ancestry_query_is_still_an_error_when_both_inputs_exist() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = RepoFixture::init(false);
    let main = BranchName::from("main");
    let base = fixture.cli.branch_tip(&main).unwrap();
    let wrapper = fixture.dir.path().join("fail-merge-base");
    std::fs::write(
        &wrapper,
        r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = "merge-base" ]; then exit 128; fi
done
exec git "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    fixture.cli.git_bin = wrapper;
    let error = fixture.cli.branch_contains(&main, &base).unwrap_err();
    assert!(error.to_string().contains("128"), "{error}");
    std::fs::remove_file(&fixture.cli.git_bin).unwrap();
    assert!(matches!(
        fixture.cli.branch_contains(&main, &base),
        Err(thala_git::cli::GitCliError::Start { .. })
    ));
}
