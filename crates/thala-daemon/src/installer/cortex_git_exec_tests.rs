use super::cortex_git_exec::{CommandGitPort, GitPort};
use std::process::Command;

#[test]
fn git_port_ignores_external_git_config() {
    if std::env::var_os("THALA_GIT_CONFIG_TEST_CHILD").is_some() {
        git_port_reads_and_conditionally_deletes_ref();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".gitconfig"), "[invalid\n").unwrap();
    let xdg = dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("git")).unwrap();
    std::fs::write(xdg.join("git/config"), "[invalid\n").unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "installer::cortex_git_exec_tests::git_port_ignores_external_git_config",
        ])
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
            .args([
                "--exact",
                "installer::cortex_git_exec_tests::git_port_ignores_inherited_repository_selection",
            ])
            .env("THALA_GIT_FIXTURE_REPO", &a)
            .env(key, value)
            .status()
            .unwrap();
        assert!(status.success(), "{key}");
        run(&b, &["show-ref", "--verify", "refs/heads/listed"]);
        run(&a, &["branch", "listed"]);
    }
}

#[test]
fn git_port_reads_and_conditionally_deletes_ref() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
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
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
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
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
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

#[test]
fn verification_reports_each_category_separately() {
    use super::cortex_git::{GitCloneRecord, GitRecord, GitRefRecord, GitWorktreeRecord};
    use super::cortex_git_exec::verify_git_absent;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let output = Command::new("git")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .arg("-C")
        .arg(root)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let record = GitRecord {
        schema_version: 1,
        refs: vec![GitRefRecord {
            id: "r".into(),
            common_dir: root.into(),
            repo_slug: "fixture".into(),
            ref_name: "refs/heads/missing".into(),
            oid: "1".repeat(40),
            evidence: "fixture".into(),
        }],
        worktrees: vec![GitWorktreeRecord {
            id: "w".into(),
            common_dir: root.into(),
            path: format!("{root}/tree"),
            metadata: "gone".into(),
            head_oid: "1".repeat(40),
            prunable: true,
            evidence: "fixture".into(),
        }],
        clones: vec![GitCloneRecord {
            id: "c".into(),
            path: format!("{root}/clone"),
            common_dir: root.into(),
            jobs_path: format!("{root}/jobs"),
            field: "worktree".into(),
            value: format!("{root}/clone"),
        }],
    };
    let result = verify_git_absent(&CommandGitPort, &record);
    assert_eq!(result.refs[0].as_ref().unwrap(), &true);
    assert_eq!(result.worktrees[0].as_ref().unwrap(), &true);
    assert_eq!(result.clones[0].as_ref().unwrap(), &true);
    std::fs::create_dir(dir.path().join("clone")).unwrap();
    assert!(!verify_git_absent(&CommandGitPort, &record).clones[0]
        .as_ref()
        .unwrap());
}

#[test]
fn ref_oid_rejects_revision_expressions() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["commit", "--allow-empty", "-qm", "fixture"],
        vec!["branch", "fixture"],
    ] {
        assert!(Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .status()
            .unwrap()
            .success());
    }
    for name in [
        "refs/heads/fixture~0",
        "refs/heads/fixture^{}",
        "refs/heads/fixture@{0}",
    ] {
        assert!(CommandGitPort.ref_oid(dir.path(), name).is_err(), "{name}");
    }
}

#[test]
fn git_ref_batch_rejects_changed_oid_before_deleting_anything() {
    use super::cortex_git::{GitRecord, GitRefRecord};
    use super::cortex_git_exec::execute_git;
    use super::cortex_removal_exec::MemoryRemovalJournalRecord;
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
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
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    run(&["branch", "first"]);
    run(&["branch", "second"]);
    let oid = run(&["rev-parse", "HEAD"]);
    let record = GitRecord {
        schema_version: 1,
        refs: ["first", "second"]
            .iter()
            .map(|name| GitRefRecord {
                id: (*name).into(),
                common_dir: dir.path().join(".git").to_str().unwrap().into(),
                repo_slug: "fixture".into(),
                ref_name: format!("refs/heads/{name}"),
                oid: if *name == "second" {
                    "1".repeat(40)
                } else {
                    oid.clone()
                },
                evidence: "fixture".into(),
            })
            .collect(),
        worktrees: vec![],
        clones: vec![],
    };
    assert!(execute_git(
        &CommandGitPort,
        &record,
        &[],
        &mut MemoryRemovalJournalRecord::default()
    )
    .is_err());
    assert_eq!(run(&["rev-parse", "refs/heads/first"]), oid);
    assert_eq!(run(&["rev-parse", "refs/heads/second"]), oid);
}

#[test]
fn completed_ref_resume_rejects_recreated_ref() {
    use super::cortex_git::{GitRecord, GitRefRecord};
    use super::cortex_git_exec::execute_git;
    use super::cortex_removal::RemovalActionRecord;
    use super::cortex_removal_exec::{MemoryRemovalJournalRecord, RemovalJournalPort};
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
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
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    run(&["branch", "first"]);
    run(&["branch", "second"]);
    let oid = run(&["rev-parse", "HEAD"]);
    let record = GitRecord {
        schema_version: 1,
        refs: ["first", "second"]
            .iter()
            .map(|name| GitRefRecord {
                id: (*name).into(),
                common_dir: dir.path().join(".git").to_str().unwrap().into(),
                repo_slug: "fixture".into(),
                ref_name: format!("refs/heads/{name}"),
                oid: oid.clone(),
                evidence: "fixture".into(),
            })
            .collect(),
        worktrees: vec![],
        clones: vec![],
    };
    let mut journal = MemoryRemovalJournalRecord::default();
    let action = RemovalActionRecord::Remove;
    journal
        .record_intent("git:delete_ref:first", &action)
        .unwrap();
    run(&["update-ref", "-d", "refs/heads/first", &oid]);
    journal
        .record_completed("git:delete_ref:first", &action)
        .unwrap();
    run(&["update-ref", "refs/heads/first", &oid]);
    assert!(execute_git(&CommandGitPort, &record, &[], &mut journal).is_err());
    assert_eq!(run(&["rev-parse", "refs/heads/second"]), oid);
    run(&["update-ref", "-d", "refs/heads/first", &oid]);
    execute_git(&CommandGitPort, &record, &[], &mut journal).unwrap();
    assert!(CommandGitPort
        .ref_oid(dir.path(), "refs/heads/second")
        .unwrap()
        .is_none());
}

#[test]
fn git_port_observes_prunable_worktree_and_independent_clone() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let tree = dir.path().join("tree");
    let clone = dir.path().join("clone");
    std::fs::create_dir(&repo).unwrap();
    let run = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .arg("-C")
            .arg(cwd)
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
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&repo, &["init", "-q"]);
    run(&repo, &["commit", "--allow-empty", "-qm", "fixture"]);
    let oid = run(&repo, &["rev-parse", "HEAD"]);
    run(
        &repo,
        &["worktree", "add", "--detach", tree.to_str().unwrap()],
    );
    std::fs::remove_dir_all(&tree).unwrap();
    run(
        &repo,
        &[
            "clone",
            "--no-hardlinks",
            "-q",
            repo.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    let port = CommandGitPort;
    let trees = port.worktrees(&repo).unwrap();
    let registration = trees
        .iter()
        .find(|entry| {
            entry
                .lines()
                .any(|line| line.strip_prefix("worktree ") == tree.to_str())
        })
        .unwrap();
    assert!(registration
        .lines()
        .any(|line| line.starts_with("prunable ")));
    assert!(registration
        .lines()
        .any(|line| line == format!("HEAD {oid}")));
    assert_eq!(port.heads(&clone).unwrap().len(), 1);
    assert_eq!(port.clone_unreachable_count(&clone, &oid).unwrap(), 0);
    assert!(port.status_empty(&clone).unwrap());
    std::fs::write(clone.join("untracked"), "fixture").unwrap();
    assert!(!port.status_empty(&clone).unwrap());
    run(&clone, &["stash", "push", "-u", "-q"]);
    assert_eq!(port.stash_count(&clone).unwrap(), 1);
}

#[test]
fn symbolic_ref_is_refused_and_target_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    run(&["branch", "protected"]);
    let oid = run(&["rev-parse", "refs/heads/protected"]);
    run(&["symbolic-ref", "refs/heads/listed", "refs/heads/protected"]);
    assert!(CommandGitPort
        .ref_oid(dir.path(), "refs/heads/listed")
        .is_err());
    assert!(CommandGitPort
        .delete_ref(dir.path(), "refs/heads/listed", &oid)
        .is_err());
    assert_eq!(run(&["rev-parse", "refs/heads/protected"]), oid);
}

#[test]
fn execute_removes_only_listed_prunable_registration() {
    use super::cortex_git::{GitRecord, GitWorktreeRecord};
    use super::cortex_git_exec::execute_git;
    use super::cortex_removal_exec::MemoryRemovalJournalRecord;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let tree = dir.path().join("tree");
    std::fs::create_dir(&repo).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    let oid = run(&["rev-parse", "HEAD"]);
    run(&["worktree", "add", "--detach", tree.to_str().unwrap()]);
    std::fs::remove_dir_all(&tree).unwrap();
    let metadata = repo.join(".git/worktrees/tree");
    let record = GitRecord {
        schema_version: 1,
        refs: vec![],
        clones: vec![],
        worktrees: vec![GitWorktreeRecord {
            id: "tree".into(),
            common_dir: repo.join(".git").to_str().unwrap().into(),
            path: tree.to_str().unwrap().into(),
            metadata: "tree".into(),
            head_oid: oid,
            prunable: true,
            evidence: "fixture".into(),
        }],
    };
    let gitdir = metadata.join("gitdir");
    let original = std::fs::read(&gitdir).unwrap();
    std::fs::write(&gitdir, b"/tmp/other/.git\n").unwrap();
    assert!(execute_git(
        &CommandGitPort,
        &record,
        &[],
        &mut MemoryRemovalJournalRecord::default()
    )
    .is_err());
    assert!(metadata.exists());
    std::fs::write(&gitdir, original).unwrap();
    std::fs::create_dir(&tree).unwrap();
    assert!(execute_git(
        &CommandGitPort,
        &record,
        &[],
        &mut MemoryRemovalJournalRecord::default()
    )
    .is_err());
    assert!(metadata.exists());
    std::fs::remove_dir(&tree).unwrap();
    let mut journal = MemoryRemovalJournalRecord::default();
    execute_git(&CommandGitPort, &record, &[], &mut journal).unwrap();
    assert!(!metadata.exists());
    execute_git(&CommandGitPort, &record, &[], &mut journal).unwrap();
}

#[test]
fn changed_ref_stops_mixed_batch_before_removing_worktree_metadata() {
    use super::cortex_git::{GitRecord, GitRefRecord, GitWorktreeRecord};
    use super::cortex_git_exec::execute_git;
    use super::cortex_removal_exec::MemoryRemovalJournalRecord;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let tree = dir.path().join("tree");
    std::fs::create_dir(&repo).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "first"]);
    run(&["branch", "first"]);
    run(&["branch", "second"]);
    let oid = run(&["rev-parse", "HEAD"]);
    run(&["worktree", "add", "--detach", tree.to_str().unwrap()]);
    std::fs::remove_dir_all(&tree).unwrap();
    let common = repo.join(".git").to_str().unwrap().to_owned();
    let record = GitRecord {
        schema_version: 1,
        refs: ["first", "second"]
            .iter()
            .map(|name| GitRefRecord {
                id: (*name).into(),
                common_dir: common.clone(),
                repo_slug: "fixture".into(),
                ref_name: format!("refs/heads/{name}"),
                oid: oid.clone(),
                evidence: "fixture".into(),
            })
            .collect(),
        worktrees: vec![GitWorktreeRecord {
            id: "tree".into(),
            common_dir: common,
            path: tree.to_str().unwrap().into(),
            metadata: "tree".into(),
            head_oid: oid.clone(),
            prunable: true,
            evidence: "fixture".into(),
        }],
        clones: vec![],
    };
    run(&["commit", "--allow-empty", "-qm", "second"]);
    let new_oid = run(&["rev-parse", "HEAD"]);
    run(&["update-ref", "refs/heads/second", &new_oid]);
    assert!(execute_git(
        &CommandGitPort,
        &record,
        &[],
        &mut MemoryRemovalJournalRecord::default()
    )
    .is_err());
    assert_eq!(run(&["rev-parse", "refs/heads/first"]), oid);
    assert_eq!(run(&["rev-parse", "refs/heads/second"]), new_oid);
    assert!(repo.join(".git/worktrees/tree").is_dir());
}

#[test]
fn c9_git_metadata_removed_exactly() {
    use super::cortex_git::{GitRecord, GitRefRecord, GitWorktreeRecord};
    use super::cortex_git_exec::{execute_git, verify_git_absent};
    use super::cortex_removal_exec::MemoryRemovalJournalRecord;
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let tree = dir.path().join("tree");
    let other = dir.path().join("other");
    std::fs::create_dir(&repo).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", args);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "fixture"]);
    let oid = run(&["rev-parse", "HEAD"]);
    let hash = format!("{:x}", Sha256::digest(b"fixture"));
    let names = vec![
        "refs/heads/remove-a".to_owned(),
        "refs/heads/remove-b".to_owned(),
        format!("refs/cortex/mirror/{}/one", &hash[..16]),
        format!("refs/cortex/mirror/{}/two", &hash[..16]),
    ];
    for name in &names {
        run(&["update-ref", name, &oid]);
    }
    run(&["branch", "keep"]);
    run(&["tag", "keep"]);
    run(&["update-ref", "refs/remotes/origin/keep", &oid]);
    std::fs::write(repo.join("untracked"), "fixture").unwrap();
    run(&["stash", "push", "-u", "-q"]);
    let stash = run(&["rev-parse", "refs/stash"]);
    run(&["worktree", "add", "--detach", tree.to_str().unwrap()]);
    run(&["worktree", "add", "--detach", other.to_str().unwrap()]);
    std::fs::remove_dir_all(&tree).unwrap();
    let common = repo.join(".git").to_str().unwrap().to_owned();
    let record = GitRecord {
        schema_version: 1,
        refs: names
            .iter()
            .enumerate()
            .map(|(i, name)| GitRefRecord {
                id: format!("ref-{i}"),
                common_dir: common.clone(),
                repo_slug: "fixture".into(),
                ref_name: name.clone(),
                oid: oid.clone(),
                evidence: "fixture".into(),
            })
            .collect(),
        worktrees: vec![GitWorktreeRecord {
            id: "tree".into(),
            common_dir: common,
            path: tree.to_str().unwrap().into(),
            metadata: "tree".into(),
            head_oid: oid.clone(),
            prunable: true,
            evidence: "fixture".into(),
        }],
        clones: vec![],
    };
    execute_git(
        &CommandGitPort,
        &record,
        &[],
        &mut MemoryRemovalJournalRecord::default(),
    )
    .unwrap();
    let result = verify_git_absent(&CommandGitPort, &record);
    assert!(result.refs.iter().all(|v| matches!(v, Ok(true))));
    assert!(result.worktrees.iter().all(|v| matches!(v, Ok(true))));
    assert!(result.clones.is_empty());
    for name in [
        "refs/heads/keep",
        "refs/tags/keep",
        "refs/remotes/origin/keep",
    ] {
        assert_eq!(run(&["rev-parse", name]), oid);
    }
    assert_eq!(run(&["rev-parse", "refs/stash"]), stash);
    assert!(repo.join(".git/worktrees/other").is_dir());
    assert!(other.is_dir());
}

#[test]
fn clone_execution_rechecks_clean_reachable_and_stash() {
    use super::cortex_git::{GitCloneRecord, GitRecord, GitRefRecord};
    use super::cortex_git_exec::execute_git;
    use super::cortex_removal_exec::MemoryRemovalJournalRecord;
    for change in [
        "clean",
        "dirty",
        "hidden_dirty",
        "commit",
        "stash",
        "reachable",
        "main_only",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let clone = dir.path().join("clone");
        std::fs::create_dir(&main).unwrap();
        let run = |repo: &std::path::Path, args: &[&str]| {
            let result = Command::new("git")
                .env_remove("GIT_OBJECT_DIRECTORY")
                .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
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
                "{:?}: {}",
                args,
                String::from_utf8_lossy(&result.stderr)
            );
        };
        run(&main, &["init", "-q"]);
        run(&main, &["commit", "--allow-empty", "-qm", "base"]);
        run(
            dir.path(),
            &[
                "clone",
                "--no-hardlinks",
                "-q",
                main.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        if change == "hidden_dirty" {
            run(&clone, &["config", "status.showUntrackedFiles", "no"]);
            std::fs::write(clone.join("new"), "data").unwrap();
        }
        if change == "main_only" {
            run(&main, &["branch", "observed"]);
            run(&clone, &["remote", "remove", "origin"]);
        }
        let jobs = dir.path().join("jobs.json");
        std::fs::write(
            &jobs,
            serde_json::json!({"jobs": [{"worktree": clone.to_str().unwrap()}]}).to_string(),
        )
        .unwrap();
        let record = GitRecord {
            schema_version: 1,
            refs: if change == "main_only" {
                vec![GitRefRecord {
                    id: "observed".into(),
                    common_dir: main.join(".git").to_str().unwrap().into(),
                    repo_slug: "fixture".into(),
                    ref_name: "refs/heads/observed".into(),
                    oid: CommandGitPort
                        .ref_oid(&main, "refs/heads/observed")
                        .unwrap()
                        .unwrap(),
                    evidence: "fixture".into(),
                }]
            } else {
                vec![]
            },
            worktrees: vec![],
            clones: vec![GitCloneRecord {
                id: "clone".into(),
                path: clone.to_str().unwrap().into(),
                common_dir: main.join(".git").to_str().unwrap().into(),
                jobs_path: jobs.to_str().unwrap().into(),
                field: "worktree".into(),
                value: clone.to_str().unwrap().into(),
            }],
        };
        struct ChangeBeforeSecondObservation<'a> {
            calls: std::cell::Cell<usize>,
            change: &'a str,
            main: &'a std::path::Path,
        }
        impl GitPort for ChangeBeforeSecondObservation<'_> {
            fn ref_oid(&self, p: &std::path::Path, n: &str) -> Result<Option<String>, String> {
                CommandGitPort.ref_oid(p, n)
            }
            fn delete_ref(&self, p: &std::path::Path, n: &str, o: &str) -> Result<(), String> {
                CommandGitPort.delete_ref(p, n, o)
            }
            fn worktrees(&self, p: &std::path::Path) -> Result<Vec<String>, String> {
                CommandGitPort.worktrees(p)
            }
            fn heads(&self, p: &std::path::Path) -> Result<Vec<(String, String)>, String> {
                let calls = self.calls.get() + 1;
                self.calls.set(calls);
                if calls == 2 {
                    let run = |repo: &std::path::Path, args: &[&str]| {
                        let status = Command::new("git")
                            .env_remove("GIT_OBJECT_DIRECTORY")
                            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                            .arg("-C")
                            .arg(repo)
                            .args(args)
                            .env("GIT_CONFIG_NOSYSTEM", "1")
                            .env("GIT_CONFIG_GLOBAL", "/dev/null")
                            .env("GIT_AUTHOR_NAME", "fixture")
                            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                            .env("GIT_COMMITTER_NAME", "fixture")
                            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
                            .status()
                            .unwrap();
                        assert!(status.success());
                    };
                    match self.change {
                        "dirty" => std::fs::write(p.join("new"), "data").unwrap(),
                        "commit" => run(p, &["commit", "--allow-empty", "-qm", "new"]),
                        "stash" => {
                            std::fs::write(p.join("new"), "data").unwrap();
                            run(p, &["stash", "push", "-u", "-q"]);
                        }
                        "reachable" => {
                            run(self.main, &["commit", "--allow-empty", "-qm", "new"]);
                            run(p, &["pull", "-q", "--ff-only"]);
                        }
                        _ => (),
                    }
                }
                CommandGitPort.heads(p)
            }
            fn retained_refs(
                &self,
                p: &std::path::Path,
                e: &[String],
            ) -> Result<Vec<String>, String> {
                CommandGitPort.retained_refs(p, e)
            }
            fn status_empty(&self, p: &std::path::Path) -> Result<bool, String> {
                CommandGitPort.status_empty(p)
            }
            fn stash_count(&self, p: &std::path::Path) -> Result<usize, String> {
                CommandGitPort.stash_count(p)
            }
            fn clone_unreachable_count(
                &self,
                p: &std::path::Path,
                o: &str,
            ) -> Result<usize, String> {
                CommandGitPort.clone_unreachable_count(p, o)
            }
            fn main_unreachable_count(
                &self,
                p: &std::path::Path,
                o: &str,
                e: &[String],
            ) -> Result<usize, String> {
                CommandGitPort.main_unreachable_count(p, o, e)
            }
        }
        let port = ChangeBeforeSecondObservation {
            calls: std::cell::Cell::new(0),
            change,
            main: &main,
        };
        let result = execute_git(
            &port,
            &record,
            &[],
            &mut MemoryRemovalJournalRecord::default(),
        );
        assert_eq!(
            port.calls.get(),
            if change == "hidden_dirty" { 1 } else { 2 },
            "{change}: {result:?}"
        );
        assert_eq!(
            result.is_ok(),
            matches!(change, "clean" | "main_only"),
            "{change}: {result:?}"
        );
        assert_eq!(clone.exists(), !matches!(change, "clean" | "main_only"));
        if change == "hidden_dirty" {
            assert_eq!(std::fs::read(clone.join("new")).unwrap(), b"data");
        }
    }
}
