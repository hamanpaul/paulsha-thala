#![cfg(all(unix, feature = "test-support"))]

use std::process::Command;
use thala_daemon::installer::cortex_git_exec::{CommandGitPort, GitPort};

#[test]
fn git_port_ignores_external_git_config() {
    if std::env::var_os("THALA_GIT_CONFIG_TEST_CHILD").is_some() {
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new("git")
            .env_clear()
            .arg("-C")
            .arg(dir.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(CommandGitPort.heads(dir.path()).unwrap().is_empty());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".gitconfig"), "[invalid\n").unwrap();
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("git")).unwrap();
    std::fs::write(xdg.join("git/config"), "[invalid\n").unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "git_port_ignores_external_git_config"])
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", xdg)
        .env("THALA_GIT_CONFIG_TEST_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn git_port_ignores_inherited_repository_selection() {
    if let Some(path) = std::env::var_os("THALA_GIT_FIXTURE_REPO") {
        let repo = std::path::Path::new(&path);
        let port = CommandGitPort;
        let oid = port.ref_oid(repo, "refs/heads/listed").unwrap().unwrap();
        assert!(port.worktrees(repo).unwrap()[0].contains(repo.to_str().unwrap()));
        assert!(port.status_empty(repo).unwrap());
        port.delete_ref(repo, "refs/heads/listed", &oid).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::fs::create_dir(&a).unwrap();
    let run = |repo: &std::path::Path, args: &[&str]| {
        let result = Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    run(&a, &["init", "-q"]);
    run(&a, &["commit", "--allow-empty", "-qm", "fixture"]);
    run(&a, &["branch", "listed"]);
    run(
        dir.path(),
        &[
            "clone",
            "--no-hardlinks",
            "-q",
            a.to_str().unwrap(),
            b.to_str().unwrap(),
        ],
    );
    run(&b, &["branch", "listed"]);
    std::fs::write(b.join("untracked"), "fixture").unwrap();
    for (key, value) in [
        ("GIT_DIR", b.join(".git")),
        ("GIT_COMMON_DIR", b.join(".git")),
        ("GIT_WORK_TREE", b.clone()),
        ("GIT_INDEX_FILE", b.join(".git/index")),
    ] {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "git_port_ignores_inherited_repository_selection"])
            .env("THALA_GIT_FIXTURE_REPO", &a)
            .env(key, value)
            .status()
            .unwrap();
        assert!(status.success(), "{key}");
        run(&b, &["show-ref", "--verify", "refs/heads/listed"]);
        run(&a, &["branch", "listed"]);
    }
}
