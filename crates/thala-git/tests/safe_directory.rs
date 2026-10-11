#[cfg(unix)]
#[test]
fn git_in_worktree_uses_safe_directory_under_assumed_different_owner() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use thala_git::cli::GitCli;
    use thala_git::fixture::RepoFixture;

    let fixture = RepoFixture::init(false);
    let checkout = fixture.commit_file("tracked.txt", b"base\n", "base");
    let parent = tempfile::tempdir().expect("create worktree parent");
    let worktree = parent.path().join("detached");
    fixture
        .cli
        .worktree_add(&worktree, &checkout, None)
        .expect("add detached worktree");

    let wrapper_dir = tempfile::tempdir().expect("create git wrapper directory");
    let wrapper = wrapper_dir.path().join("git-assume-other-owner");
    let delegate = fixture.cli.git_bin.to_string_lossy().replace('\'', "'\\''");
    fs::write(
        &wrapper,
        format!("#!/bin/sh\nGIT_TEST_ASSUME_DIFFERENT_OWNER=1 exec '{delegate}' \"$@\"\n"),
    )
    .expect("write git wrapper");
    let mut permissions = fs::metadata(&wrapper).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).unwrap();

    let cli = GitCli {
        repo_dir: fixture.dir.path().to_path_buf(),
        git_bin: wrapper,
    };
    assert_eq!(cli.head_commit(&worktree).unwrap(), Some(checkout));
}
