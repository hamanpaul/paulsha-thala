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
    assert!(fixture
        .cli
        .branch_contains(&main, &CommitId::from("bad-object"))
        .is_err());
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
