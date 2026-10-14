#![cfg(unix)]

//! `GitCli::commit_object_exists` 的行為測試。以假 git（印出固定 `cat-file --batch-check`
//! 回應的 shell script）取代真 git，只驗證回應解讀：`Ok(true)`、`Ok(false)` 或 `Err`。

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use tempfile::TempDir;
use thala_domain::ids::CommitId;
use thala_git::cli::GitCli;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

struct FakeGit {
    _dir: TempDir,
    cli: GitCli,
}

/// 建立一個忽略 stdin、固定輸出 `response` 的假 git，並回傳指向它的 `GitCli`。
fn fake_git(response: &str) -> FakeGit {
    let dir = tempfile::tempdir().expect("create fake git directory");
    let script: PathBuf = dir.path().join("fake-git");
    let body = format!(
        "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{}'\n",
        response.replace('\'', "'\\''")
    );
    fs::write(&script, body).expect("write fake git script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
        .expect("make fake git executable");
    let cli = GitCli {
        repo_dir: dir.path().to_path_buf(),
        git_bin: script,
    };
    FakeGit { _dir: dir, cli }
}

fn check(response: &str) -> Result<bool, thala_git::cli::GitCliError> {
    let fake = fake_git(response);
    fake.cli.commit_object_exists(&CommitId::from(COMMIT))
}

#[test]
fn commit_object_exists_reports_present_and_missing_objects() {
    assert!(check(&format!("{COMMIT} commit 200\n")).expect("commit response is readable"),);
    assert!(!check(&format!("{COMMIT} missing\n")).expect("missing response is a clean miss"));
}

#[test]
fn commit_object_exists_rejects_empty_or_unexpected_batch_check_output() {
    assert!(
        check("").is_err(),
        "empty batch-check output must be an error"
    );
    assert!(
        check("garbage\n").is_err(),
        "unexpected batch-check output must be an error"
    );
}

#[test]
fn commit_object_exists_rejects_ambiguous_object_name() {
    assert!(
        check(&format!("{COMMIT} ambiguous\n")).is_err(),
        "an ambiguous object name must be an error, not a missing object"
    );
}

#[test]
fn commit_object_exists_rejects_non_commit_object_type() {
    assert!(
        check(&format!("{COMMIT} blob 12\n")).is_err(),
        "an object that is not a commit must be an error"
    );
}

#[test]
fn commit_object_exists_reports_child_stderr_when_git_exits_without_reading_stdin() {
    // 假 git 不讀 stdin 就以錯誤退出：寫入端可能拿到 EPIPE，但錯誤內容必須是子行程的 stderr。
    let dir = tempfile::tempdir().expect("create fake git directory");
    let script: PathBuf = dir.path().join("fake-git-exits-early");
    fs::write(
        &script,
        "#!/bin/sh\nprintf 'fake git refused the request\\n' >&2\nexit 3\n",
    )
    .expect("write fake git script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
        .expect("make fake git executable");
    let cli = GitCli {
        repo_dir: dir.path().to_path_buf(),
        git_bin: script,
    };

    for _ in 0..50 {
        let error = cli
            .commit_object_exists(&CommitId::from(COMMIT))
            .expect_err("a failing git child must surface as an error");
        let message = error.to_string();
        assert!(
            message.contains("fake git refused the request"),
            "child stderr must be reported: {message}"
        );
        assert!(
            !message.contains("Broken pipe"),
            "stdin EPIPE must not mask the child's error: {message}"
        );
    }
}
