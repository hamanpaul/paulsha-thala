use super::cortex_git_exec::{CommandGitPort, GitPort};
use std::process::Command;

#[test]
fn git_port_reads_and_conditionally_deletes_ref() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    run(&["branch", "fixture"]);
    let oid = run(&["rev-parse", "refs/heads/fixture"]);
    let port = CommandGitPort;
    assert_eq!(
        port.ref_oid(dir.path(), "refs/heads/fixture").unwrap(),
        Some(oid.clone())
    );
    assert!(port
        .delete_ref(dir.path(), "refs/heads/fixture", &"1".repeat(40))
        .is_err());
    assert_eq!(
        port.ref_oid(dir.path(), "refs/heads/fixture").unwrap(),
        Some(oid.clone())
    );
    port.delete_ref(dir.path(), "refs/heads/fixture", &oid)
        .unwrap();
    assert_eq!(
        port.ref_oid(dir.path(), "refs/heads/fixture").unwrap(),
        None
    );
}

#[test]
fn git_port_observes_worktrees_heads_status_and_stash() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(output.status.success());
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    let port = CommandGitPort;
    assert_eq!(port.heads(dir.path()).unwrap().len(), 1);
    assert_eq!(port.worktrees(dir.path()).unwrap().len(), 1);
    assert!(port.status_empty(dir.path()).unwrap());
    assert_eq!(port.stash_count(dir.path()).unwrap(), 0);
    std::fs::write(dir.path().join("untracked"), "fixture").unwrap();
    assert!(!port.status_empty(dir.path()).unwrap());
    run(&["stash", "push", "-u", "-q"]);
    assert_eq!(port.stash_count(dir.path()).unwrap(), 1);
}

#[test]
fn main_reachability_excludes_listed_branch() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "base"]);
    run(&["checkout", "-qb", "doomed"]);
    run(&["commit", "--allow-empty", "-qm", "unique"]);
    let oid = run(&["rev-parse", "HEAD"]);
    assert_eq!(
        CommandGitPort
            .main_unreachable_count(dir.path(), &oid, &["refs/heads/doomed".into()])
            .unwrap(),
        1
    );
}
