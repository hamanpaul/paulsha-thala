use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Barrier};
use std::thread;
#[cfg(unix)]
use std::time::{Duration, Instant};

use thala_domain::ids::{BranchName, CommitId};
use thala_git::cli::GitCli;
use thala_git::fixture::RepoFixture;
use thala_git::worktree::raw_bytes_digest;

#[path = "../src/git_env.rs"]
mod git_env;

fn git(fixture: &RepoFixture, args: &[&str]) -> Output {
    let (mut command, _global_config) =
        git_env::isolated_git_command(&fixture.cli.git_bin, fixture.dir.path(), args, &[])
            .expect("construct isolated test git command");
    command.output().expect("run fixture git command")
}

fn successful_git(fixture: &RepoFixture, args: &[&str]) -> Output {
    let output = git(fixture, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn raw_git(fixture: &RepoFixture, args: &[&str]) -> Output {
    let global = tempfile::NamedTempFile::new().expect("create empty global config");
    let xdg = tempfile::tempdir().expect("create empty XDG config directory");
    let mut command = Command::new(&fixture.cli.git_bin);
    command
        .current_dir(fixture.dir.path())
        .args(args)
        .env("HOME", fixture.dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global.path())
        .env("XDG_CONFIG_HOME", xdg.path())
        .env("GIT_ATTR_NOSYSTEM", "1");
    for name in git_env::GIT_ENV_VARS_TO_REMOVE {
        command.env_remove(name);
    }
    command.output().expect("run isolated control git command")
}

fn control_script(directory: &Path, name: &str, marker: &Path, output: &str) -> PathBuf {
    let path = directory.join(name);
    let marker = marker
        .to_string_lossy()
        .replace('\\', "/")
        .replace('\'', "'\\''");
    fs::write(
        &path,
        format!("#!/bin/sh\nprintf '%s\\n' '{name}' >> '{marker}'\n{output}\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
    }
    path
}

fn command_value(path: &Path) -> String {
    format!("\"{}\"", path.to_string_lossy().replace('\\', "/"))
}

fn assert_control_ran(marker: &Path, name: &str) {
    let output = fs::read_to_string(marker).expect("read control marker");
    assert!(
        output.lines().any(|line| line == name),
        "expected {name}, marker={output:?}"
    );
}

fn write_fake_git(directory: &Path, script_body: &str) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT_FAKE: AtomicUsize = AtomicUsize::new(0);
    let sequence = NEXT_FAKE.fetch_add(1, Ordering::Relaxed);
    #[cfg(unix)]
    let path = directory.join(format!("fake-git-{sequence}"));
    #[cfg(windows)]
    let path = directory.join(format!("fake-git-{sequence}.cmd"));
    #[cfg(unix)]
    let script = format!("#!/bin/sh\n{script_body}\n");
    #[cfg(windows)]
    let script = format!("@echo off\r\n{script_body}\r\n");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(script.as_bytes()).unwrap();
    file.sync_all().unwrap();
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
    }
    path
}

fn record<'a>(
    records: &'a [thala_git::worktree::GitWorktreeRecord],
    path: &Path,
) -> &'a thala_git::worktree::GitWorktreeRecord {
    let canonical = path.canonicalize().unwrap_or_else(|_| {
        path.parent()
            .expect("worktree path has parent")
            .canonicalize()
            .expect("canonicalize worktree parent")
            .join(path.file_name().expect("worktree path has a file name"))
    });
    records
        .iter()
        .find(|record| paths_match(&record.path, &canonical))
        .expect("worktree record exists")
}

fn paths_match(git_path: &str, path: &Path) -> bool {
    let canonical = path.to_string_lossy();
    #[cfg(windows)]
    let normalize = |value: &str| {
        value
            .strip_prefix("\\\\?\\")
            .unwrap_or(value)
            .replace('\\', "/")
            .to_ascii_lowercase()
    };
    #[cfg(not(windows))]
    let normalize = |value: &str| value.to_owned();
    normalize(git_path) == normalize(&canonical)
}

#[test]
fn git_worktree_add_list_remove_prune_round_trip() {
    let fixture = RepoFixture::init(false);
    let checkout = fixture.commit_file("tracked.txt", b"base\n", "base");
    let parent = tempfile::tempdir().expect("create worktree parent");
    let path = parent.path().join("detached worktree");

    fixture
        .cli
        .worktree_add(&path, &checkout, None)
        .expect("add detached worktree");
    let listed = fixture.cli.worktree_list().expect("list worktrees");
    let linked = record(&listed, &path);
    assert_eq!(linked.head.as_ref(), Some(&checkout));
    assert_eq!(linked.branch, None);
    assert!(linked.detached);
    assert!(!linked.locked);
    assert!(!linked.prunable);
    assert_eq!(fixture.cli.head_branch(&path).unwrap(), None);
    assert_eq!(
        fixture.cli.head_commit(&path).unwrap(),
        Some(checkout.clone())
    );
    let tree = successful_git(&fixture, &["rev-parse", "--verify", "HEAD^{tree}"]);
    assert_eq!(
        fixture.cli.head_tree(&path).unwrap().unwrap().as_ref(),
        String::from_utf8(tree.stdout).unwrap().trim()
    );
    assert_eq!(
        fixture.cli.head_branch(fixture.dir.path()).unwrap(),
        Some("main".to_owned())
    );

    let canonical_path = path.canonicalize().expect("canonicalize added worktree");
    fixture
        .cli
        .worktree_remove(&path)
        .expect("remove linked worktree");
    fixture.cli.worktree_prune().expect("prune stale records");
    let after_remove = fixture.cli.worktree_list().expect("list after removal");
    assert_eq!(after_remove.len(), 1);
    assert!(!after_remove
        .iter()
        .any(|worktree| paths_match(&worktree.path, &canonical_path)));
}

#[test]
fn git_worktree_queries_fail_closed_for_non_repository_and_corrupt_index() {
    let fixture = RepoFixture::init(false);
    let non_repository = tempfile::tempdir().expect("create non-repository worktree path");

    assert!(fixture.cli.head_tree(non_repository.path()).is_err());
    assert!(fixture.cli.head_commit(non_repository.path()).is_err());
    assert!(fixture
        .cli
        .worktree_untracked_or_ignored(non_repository.path())
        .is_err());
    assert!(fixture
        .cli
        .tracked_file_baseline(non_repository.path())
        .is_err());

    fs::write(fixture.dir.path().join(".git/index"), b"broken index\n")
        .expect("corrupt temporary repository index");
    assert!(fixture
        .cli
        .worktree_untracked_or_ignored(fixture.dir.path())
        .is_err());
    assert!(fixture
        .cli
        .tracked_file_baseline(fixture.dir.path())
        .is_err());
}

#[test]
fn git_head_resolution_only_treats_exit_one_as_missing() {
    let fixture = RepoFixture::init(false);
    let temp = tempfile::tempdir().expect("create fake git directory");
    let code_one = write_fake_git(temp.path(), "exit 1");
    let cli = GitCli {
        repo_dir: fixture.dir.path().to_path_buf(),
        git_bin: code_one,
    };
    assert_eq!(cli.head_tree(fixture.dir.path()).unwrap(), None);
    assert_eq!(cli.head_commit(fixture.dir.path()).unwrap(), None);

    #[cfg(unix)]
    let failure_scripts = ["exit 128", "printf 'partial output\\n'\nexit 128"];
    #[cfg(windows)]
    let failure_scripts = ["exit /b 128", "echo partial output& exit /b 128"];
    for output in failure_scripts {
        let fake = write_fake_git(temp.path(), output);
        let cli = GitCli {
            repo_dir: fixture.dir.path().to_path_buf(),
            git_bin: fake,
        };
        assert!(cli.head_tree(fixture.dir.path()).is_err());
        assert!(cli.head_commit(fixture.dir.path()).is_err());
        assert!(cli
            .worktree_untracked_or_ignored(fixture.dir.path())
            .is_err());
        assert!(cli.tracked_file_baseline(fixture.dir.path()).is_err());
    }
}

#[test]
fn git_worktree_list_porcelain_parses_detached_and_prunable() {
    let fixture = RepoFixture::init(false);
    let checkout = fixture.commit_file("tracked.txt", b"base\n", "base");
    let parent = tempfile::tempdir().expect("create worktree parent");
    let detached_path = parent.path().join("detached");
    let no_reason_path = parent.path().join("no-reason-lock");
    let unlocked_path = parent.path().join("unlocked");
    let prunable_path = parent.path().join("prunable");

    fixture
        .cli
        .worktree_add(&detached_path, &checkout, None)
        .expect("add detached worktree");
    fixture
        .cli
        .worktree_add(&no_reason_path, &checkout, None)
        .expect("add worktree to lock without a reason");
    fixture
        .cli
        .worktree_add(&unlocked_path, &checkout, None)
        .expect("add unlocked worktree");
    fixture
        .cli
        .worktree_add(&prunable_path, &checkout, None)
        .expect("add second detached worktree");
    successful_git(
        &fixture,
        &[
            "worktree",
            "lock",
            "--reason=maintenance window",
            detached_path.to_str().unwrap(),
        ],
    );
    successful_git(
        &fixture,
        &["worktree", "lock", no_reason_path.to_str().unwrap()],
    );
    fs::remove_dir_all(&prunable_path).expect("remove worktree directory without unregistering");

    let porcelain = successful_git(&fixture, &["worktree", "list", "--porcelain", "-z"]);
    let fields = porcelain
        .stdout
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect::<Vec<_>>();
    assert!(fields
        .iter()
        .any(|field| field == "locked maintenance window"));
    assert!(fields.iter().any(|field| field == "locked"));
    assert!(fields
        .iter()
        .any(|field| field.starts_with("prunable ") && field.len() > "prunable ".len()));

    let listed = fixture.cli.worktree_list().expect("list worktrees");
    let detached = record(&listed, &detached_path);
    assert!(detached.detached);
    assert!(detached.locked);
    assert!(!detached.prunable);

    let no_reason = record(&listed, &no_reason_path);
    assert!(no_reason.detached);
    assert!(no_reason.locked);
    assert!(!no_reason.prunable);

    let unlocked = record(&listed, &unlocked_path);
    assert!(unlocked.detached);
    assert!(!unlocked.locked);
    assert!(!unlocked.prunable);

    let prunable = record(&listed, &prunable_path);
    assert!(prunable.detached);
    assert!(!prunable.locked);
    assert!(prunable.prunable);
    fixture
        .cli
        .worktree_prune()
        .expect("prune missing worktree");
    let after_prune = fixture.cli.worktree_list().expect("list after prune");
    assert_eq!(after_prune.len(), 4);
    assert!(!after_prune
        .iter()
        .any(|worktree| paths_match(&worktree.path, &prunable_path)));
}

#[test]
fn git_worktree_add_branch_and_remove_with_untracked_files() {
    let fixture = RepoFixture::init(false);
    let checkout = fixture.commit_file("tracked.txt", b"base\n", "base");
    let parent = tempfile::tempdir().expect("create worktree parent");
    let path = parent.path().join("branch worktree");
    let branch = BranchName::from("feature/worktree-branch");

    fixture
        .cli
        .worktree_add(&path, &checkout, Some(&branch))
        .expect("add branch worktree");
    fs::write(path.join("untracked.txt"), b"must be removed\n").expect("write untracked file");

    let listed = fixture.cli.worktree_list().expect("list worktrees");
    let linked = record(&listed, &path);
    assert_eq!(
        linked.branch.as_deref(),
        Some("refs/heads/feature/worktree-branch")
    );
    assert_eq!(
        fixture.cli.head_branch(&path).unwrap().as_deref(),
        Some("feature/worktree-branch")
    );
    fixture
        .cli
        .worktree_remove(&path)
        .expect("force-remove worktree with untracked file");
    assert!(!path.exists());
}

#[test]
fn git_worktree_add_branch_refuses_to_reset_an_existing_branch() {
    let fixture = RepoFixture::init(false);
    let original = fixture.commit_file("tracked.txt", b"base\n", "base");
    let checkout = fixture.commit_file("next.txt", b"next\n", "next");
    successful_git(&fixture, &["branch", "existing-branch", original.as_ref()]);
    let parent = tempfile::tempdir().expect("create worktree parent");
    let path = parent.path().join("existing-branch");

    assert!(fixture
        .cli
        .worktree_add(&path, &checkout, Some(&BranchName::from("existing-branch")))
        .is_err());
    assert!(!path.exists());
    assert_eq!(
        fixture
            .cli
            .for_each_ref("refs/heads/existing-branch")
            .unwrap()[0]
            .1,
        original
    );
}

#[test]
fn git_head_branch_uses_symbolic_full_ref_when_tag_has_same_short_name() {
    let fixture = RepoFixture::init(false);
    fixture.commit_file("tracked.txt", b"base\n", "base");
    successful_git(&fixture, &["branch", "topic"]);
    successful_git(&fixture, &["tag", "topic"]);
    successful_git(&fixture, &["switch", "topic"]);

    assert_eq!(
        fixture
            .cli
            .head_branch(fixture.dir.path())
            .unwrap()
            .as_deref(),
        Some("topic")
    );
}

#[test]
fn git_head_branch_rejects_symbolic_refs_outside_local_branches() {
    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"base\n", "base");
    successful_git(&fixture, &["tag", "tag-only", commit.as_ref()]);
    successful_git(&fixture, &["symbolic-ref", "HEAD", "refs/tags/tag-only"]);

    assert!(fixture.cli.head_branch(fixture.dir.path()).is_err());
}

#[test]
fn git_unborn_head_has_no_commit_or_tree() {
    let directory = tempfile::tempdir().expect("create empty repository");
    let (mut command, _global_config) = git_env::isolated_git_command(
        "git",
        directory.path(),
        ["init", "--quiet", "--initial-branch=main"],
        &[],
    )
    .expect("construct isolated git init command");
    let output = command.output().expect("initialize empty repository");
    assert!(
        output.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli = GitCli::open(directory.path()).expect("open empty repository");

    assert_eq!(cli.head_commit(directory.path()).unwrap(), None);
    assert_eq!(cli.head_tree(directory.path()).unwrap(), None);
}

#[test]
fn git_for_each_ref_prefix_lists_ship_refs() {
    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"base\n", "base");
    fixture
        .cli
        .update_ref_cas("refs/thala/ship/claim-a/ship-a", &commit, None)
        .expect("create ship ref");
    fixture
        .cli
        .update_ref_cas("refs/thala/candidates/claim-a/candidate-a", &commit, None)
        .expect("create candidate ref");

    assert_eq!(
        fixture
            .cli
            .for_each_ref("refs/thala/ship")
            .expect("list ship refs"),
        vec![("refs/thala/ship/claim-a/ship-a".into(), commit)]
    );
}

#[test]
fn git_local_branches_prefix() {
    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"base\n", "base");
    successful_git(
        &fixture,
        &[
            "update-ref",
            "refs/heads/thala/claim-a/stage-a",
            commit.as_ref(),
        ],
    );
    successful_git(
        &fixture,
        &[
            "update-ref",
            "refs/heads/thala/claim-b/stage-a",
            commit.as_ref(),
        ],
    );

    assert_eq!(
        fixture
            .cli
            .local_branches("thala/claim-a")
            .expect("list matching local branches"),
        vec![BranchName::from("thala/claim-a/stage-a")]
    );
}

#[test]
fn git_status_including_ignored_reports_ignored_files() {
    let fixture = RepoFixture::init(false);
    fixture.commit_file(".gitignore", b"ignored.txt\n", "ignore fixture file");
    fs::write(fixture.dir.path().join("ignored.txt"), b"ignored\n").expect("write ignored file");
    fs::write(fixture.dir.path().join("untracked.txt"), b"untracked\n")
        .expect("write untracked file");

    assert_eq!(
        fixture
            .cli
            .worktree_untracked_or_ignored(fixture.dir.path())
            .expect("list untracked and ignored files"),
        vec!["ignored.txt".to_owned(), "untracked.txt".to_owned()]
    );
}

#[test]
fn git_update_ref_cas_rejects_moved_target() {
    let fixture = RepoFixture::init(false);
    let first = fixture.commit_file("tracked.txt", b"first\n", "first");
    let second = fixture.commit_file("tracked.txt", b"second\n", "second");
    let reference = "refs/heads/moving";

    assert!(fixture
        .cli
        .update_ref_cas(reference, &first, None)
        .expect("create ref without old value"));
    assert!(fixture
        .cli
        .update_ref_cas(reference, &second, Some(&first))
        .expect("advance ref with matching old value"));
    assert!(!fixture
        .cli
        .update_ref_cas(reference, &first, Some(&first))
        .expect("reject stale expected old value"));
    assert_eq!(
        fixture.cli.for_each_ref(reference).expect("read moved ref")[0].1,
        second
    );
}

#[test]
fn git_update_ref_cas_rejects_non_refs_and_symbolic_refs() {
    let fixture = RepoFixture::init(false);
    let main = fixture.commit_file("tracked.txt", b"main\n", "main");
    let replacement = fixture.commit_file("tracked.txt", b"replacement\n", "replacement");
    let untouched = "refs/heads/untouched";
    successful_git(&fixture, &["update-ref", untouched, main.as_ref()]);

    assert!(fixture
        .cli
        .update_ref_cas("HEAD", &replacement, Some(&main))
        .is_err());

    let alias = "refs/heads/alias";
    successful_git(&fixture, &["symbolic-ref", alias, "refs/heads/main"]);
    assert!(fixture
        .cli
        .update_ref_cas(alias, &replacement, Some(&replacement))
        .is_err());
    assert_eq!(
        String::from_utf8(successful_git(&fixture, &["symbolic-ref", alias]).stdout)
            .unwrap()
            .trim(),
        "refs/heads/main"
    );

    let dangling = "refs/heads/dangling-alias";
    successful_git(&fixture, &["symbolic-ref", dangling, "refs/heads/missing"]);
    assert!(fixture
        .cli
        .update_ref_cas(dangling, &replacement, None)
        .is_err());
    assert_eq!(
        String::from_utf8(successful_git(&fixture, &["symbolic-ref", dangling]).stdout)
            .unwrap()
            .trim(),
        "refs/heads/missing"
    );
    assert_eq!(fixture.cli.for_each_ref(untouched).unwrap()[0].1, main);
}

#[test]
fn git_update_ref_cas_rejects_origs_head_without_creating_it() {
    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"base\n", "base");

    assert!(fixture
        .cli
        .update_ref_cas("ORIG_HEAD", &commit, None)
        .is_err());
    assert!(!fixture.dir.path().join(".git/ORIG_HEAD").exists());
}

#[cfg(unix)]
#[test]
fn git_update_ref_cas_does_not_dereference_a_ref_swapped_to_symref() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = RepoFixture::init(false);
    let original = fixture.commit_file("tracked.txt", b"original\n", "original");
    let replacement = fixture.commit_file("tracked.txt", b"replacement\n", "replacement");
    let alias = "refs/heads/racing-alias";
    let other = "refs/heads/untouched";
    successful_git(&fixture, &["update-ref", alias, original.as_ref()]);
    successful_git(&fixture, &["update-ref", other, original.as_ref()]);

    let wrapper_dir = tempfile::tempdir().expect("create git wrapper directory");
    let wrapper = wrapper_dir.path().join("git-swap-ref-to-symref");
    let marker = wrapper_dir.path().join("swapped");
    let delegate = shell_quote(&fixture.cli.git_bin);
    let marker = shell_quote(&marker);
    let script = format!(
        "#!/bin/sh\nsaw_update_ref=0\nsaw_alias=0\nfor arg in \"$@\"; do\n  [ \"$arg\" = update-ref ] && saw_update_ref=1\n  [ \"$arg\" = '{alias}' ] && saw_alias=1\ndone\nif [ \"$saw_update_ref\" = 1 ] && [ \"$saw_alias\" = 1 ] && [ ! -e '{marker}' ]; then\n  '{delegate}' update-ref -d '{alias}' '{original}' && '{delegate}' symbolic-ref '{alias}' '{other}' && : > '{marker}'\nfi\nexec '{delegate}' \"$@\"\n"
    );
    fs::write(&wrapper, script).unwrap();
    let mut permissions = fs::metadata(&wrapper).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).unwrap();
    let cli = GitCli {
        repo_dir: fixture.dir.path().to_path_buf(),
        git_bin: wrapper,
    };

    let update = cli.update_ref_cas(alias, &replacement, Some(&original));
    assert!(
        matches!(&update, Ok(true) | Err(_)),
        "unexpected update result: {update:?}"
    );

    assert_eq!(fixture.cli.for_each_ref(other).unwrap()[0].1, original);
    assert!(fs::read_to_string(wrapper_dir.path().join("swapped")).is_ok());
}

#[test]
fn git_update_ref_cas_concurrent_create_has_exactly_one_winner() {
    let fixture = RepoFixture::init(false);
    fixture.commit_file("tracked.txt", b"initial\n", "initial");
    let first = fixture.commit_file("tracked.txt", b"first\n", "first");
    let second = fixture.commit_file("tracked.txt", b"second\n", "second");
    let cli = Arc::new(fixture.cli.clone());
    let barrier = Arc::new(Barrier::new(3));
    let contenders = [first, second].map(|commit| {
        let cli = Arc::clone(&cli);
        let barrier = Arc::clone(&barrier);
        thread::spawn(move || {
            barrier.wait();
            cli.update_ref_cas("refs/heads/race", &commit, None)
                .expect("CAS ref creation")
        })
    });
    barrier.wait();
    let winners = contenders
        .into_iter()
        .map(|contender| contender.join().expect("CAS contender thread"))
        .filter(|won| *won)
        .count();

    assert_eq!(winners, 1);
    assert_eq!(
        fixture.cli.for_each_ref("refs/heads/race").unwrap().len(),
        1
    );
}

#[test]
fn git_read_blob_at_commit_ignores_worktree_edits() {
    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"committed bytes\n", "base");
    fs::write(
        fixture.dir.path().join("tracked.txt"),
        b"working tree edit\n",
    )
    .expect("edit working tree file");

    assert_eq!(
        fixture
            .cli
            .read_blob_at(&commit, "tracked.txt")
            .expect("read committed blob"),
        Some(b"committed bytes\n".to_vec())
    );
    assert_eq!(
        fixture
            .cli
            .list_tree_at(&commit, "tracked.txt")
            .expect("list committed tree path"),
        vec!["tracked.txt".to_owned()]
    );
    assert!(fixture
        .cli
        .list_tree_at(&commit, "")
        .expect("list complete committed tree")
        .contains(&"tracked.txt".to_owned()));
    successful_git(&fixture, &["add", "--", "tracked.txt"]);
    assert_eq!(
        fixture
            .cli
            .read_blob_at(&commit, "tracked.txt")
            .expect("read original commit after index staging"),
        Some(b"committed bytes\n".to_vec())
    );
}

#[test]
fn git_read_blob_at_missing_path_returns_none() {
    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"committed bytes\n", "base");

    assert_eq!(
        fixture.cli.read_blob_at(&commit, "missing.txt").unwrap(),
        None
    );
}

#[test]
fn git_commands_carry_hooks_path_and_safe_directory() {
    let fixture = RepoFixture::init(false);
    let (command, _global_config) = git_env::isolated_git_command(
        &fixture.cli.git_bin,
        fixture.dir.path(),
        ["-c", "core.quotePath=false", "diff", "--stat"],
        &[("GIT_ATTR_NOSYSTEM", OsString::from("0"))],
    )
    .expect("construct isolated git command");
    let args = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let config_values = args
        .windows(2)
        .filter_map(|pair| (pair[0] == "-c").then_some(pair[1].as_str()))
        .collect::<Vec<_>>();

    let hooks_path = config_values
        .iter()
        .find_map(|value| value.strip_prefix("core.hooksPath="))
        .expect("core.hooksPath config");
    let hooks_path = PathBuf::from(hooks_path);
    assert!(hooks_path.is_dir());
    assert_eq!(fs::read_dir(&hooks_path).unwrap().count(), 0);
    assert!(config_values.contains(&"core.fsmonitor=false"));
    let repo = git_env::git_path(&fixture.dir.path().canonicalize().unwrap());
    assert!(config_values.contains(&format!("safe.directory={repo}").as_str()));
    assert!(args.contains(&"--no-ext-diff".to_owned()));
    assert!(args.contains(&"--no-textconv".to_owned()));
    let xdg = command
        .get_envs()
        .find(|(key, _)| *key == "XDG_CONFIG_HOME")
        .unwrap()
        .1
        .unwrap();
    assert!(Path::new(xdg).is_dir());
    assert_ne!(xdg, fixture.dir.path().as_os_str());
    assert_eq!(
        command
            .get_envs()
            .find(|(key, _)| *key == "GIT_ATTR_NOSYSTEM")
            .unwrap()
            .1,
        Some(std::ffi::OsStr::new("1"))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(hooks_path).unwrap().permissions().mode() & 0o777,
            0o555
        );
    }

    let (diff_tree, _global_config) = git_env::isolated_git_command(
        &fixture.cli.git_bin,
        fixture.dir.path(),
        ["diff-tree", "--stat", "HEAD", "HEAD"],
        &[],
    )
    .expect("construct isolated diff-tree command");
    let diff_tree_args = diff_tree
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert!(diff_tree_args.contains(&"--no-ext-diff".to_owned()));
    assert!(diff_tree_args.contains(&"--no-textconv".to_owned()));
}

#[test]
fn git_tracked_file_baseline_reads_worktree_bytes_without_filters() {
    let fixture = RepoFixture::init(true);
    fixture.commit_file("tracked.txt", b"first line\nsecond line\n", "tracked text");
    fs::write(
        fixture.dir.path().join(".gitattributes"),
        b"* text=auto\n*.bin -text\ntracked.txt filter=probe diff=probe\n",
    )
    .expect("add filter attributes after initial commit");
    let probes = tempfile::tempdir().expect("create filter and hook probes");
    let clean_marker = probes.path().join("clean.txt");
    let smudge_marker = probes.path().join("smudge.txt");
    let process_marker = probes.path().join("process.txt");
    let external_marker = probes.path().join("external-diff.txt");
    let textconv_marker = probes.path().join("textconv.txt");
    let hook_marker = probes.path().join("hook.txt");
    let fsmonitor_marker = probes.path().join("fsmonitor.txt");
    let (clean_body, smudge_body, process_body, textconv_body, diff_body, fsmonitor_body) = (
        "cat",
        "cat",
        "exit 1",
        "cat \"$1\"",
        "exit 0",
        "printf '2\\n'",
    );
    let clean = control_script(probes.path(), "clean-probe", &clean_marker, clean_body);
    let smudge = control_script(probes.path(), "smudge-probe", &smudge_marker, smudge_body);
    let process = control_script(
        probes.path(),
        "process-probe",
        &process_marker,
        process_body,
    );
    let textconv = control_script(
        probes.path(),
        "textconv-probe",
        &textconv_marker,
        textconv_body,
    );
    let external_diff = control_script(
        probes.path(),
        "external-diff-probe",
        &external_marker,
        diff_body,
    );
    let fsmonitor = control_script(
        probes.path(),
        "fsmonitor-probe",
        &fsmonitor_marker,
        fsmonitor_body,
    );
    let clean = command_value(&clean);
    let smudge = command_value(&smudge);
    let process = command_value(&process);
    let textconv = command_value(&textconv);
    let external_diff = command_value(&external_diff);
    let fsmonitor = command_value(&fsmonitor);
    let set_config = |key: &str, value: &str| {
        let output = raw_git(&fixture, &["config", "--local", key, value]);
        assert!(
            output.status.success(),
            "git config failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    set_config("filter.probe.clean", &clean);
    assert!(
        raw_git(&fixture, &["add", "--renormalize", "--", "tracked.txt"])
            .status
            .success()
    );
    assert_control_ran(&clean_marker, "clean-probe");
    fs::write(&clean_marker, b"").unwrap();

    set_config("filter.probe.smudge", &smudge);
    fs::remove_file(fixture.dir.path().join("tracked.txt")).expect("remove for smudge control");
    assert!(raw_git(&fixture, &["checkout", "--", "tracked.txt"])
        .status
        .success());
    assert_control_ran(&smudge_marker, "smudge-probe");
    fs::write(&smudge_marker, b"").unwrap();

    set_config("filter.probe.process", &process);
    let _process_control = raw_git(&fixture, &["add", "--renormalize", "--", "tracked.txt"]);
    assert_control_ran(&process_marker, "process-probe");
    fs::write(&process_marker, b"").unwrap();
    assert!(raw_git(
        &fixture,
        &["config", "--local", "--unset", "filter.probe.process"]
    )
    .status
    .success());

    fs::write(
        fixture.dir.path().join("tracked.txt"),
        b"job changed\r\nbytes\r\n",
    )
    .expect("write job CRLF bytes");
    set_config("diff.external", &external_diff);
    let external_control = raw_git(&fixture, &["diff", "--ext-diff", "--", "tracked.txt"]);
    assert!(
        external_control.status.success(),
        "external diff control failed: {}",
        String::from_utf8_lossy(&external_control.stderr)
    );
    assert_control_ran(&external_marker, "external-diff-probe");
    fs::write(&external_marker, b"").unwrap();
    assert!(
        raw_git(&fixture, &["config", "--local", "--unset", "diff.external"])
            .status
            .success()
    );

    set_config("diff.probe.textconv", &textconv);
    let textconv_control = raw_git(&fixture, &["diff", "--textconv", "--", "tracked.txt"]);
    assert!(
        textconv_control.status.success(),
        "textconv control failed: {}",
        String::from_utf8_lossy(&textconv_control.stderr)
    );
    assert_control_ran(&textconv_marker, "textconv-probe");
    fs::write(&textconv_marker, b"").unwrap();

    let hooks = fixture.dir.path().join(".git/test-hooks");
    fs::create_dir_all(&hooks).expect("create hook probe directory");
    control_script(&hooks, "reference-transaction", &hook_marker, "exit 0");
    set_config("core.hooksPath", hooks.to_str().unwrap());
    let commit = fixture
        .cli
        .head_commit(fixture.dir.path())
        .unwrap()
        .unwrap();
    assert!(raw_git(
        &fixture,
        &["update-ref", "refs/heads/hook-control", commit.as_ref()]
    )
    .status
    .success());
    assert_control_ran(&hook_marker, "reference-transaction");
    fs::write(&hook_marker, b"").unwrap();

    set_config("core.fsmonitor", &fsmonitor);
    let fsmonitor_control = raw_git(&fixture, &["status", "--porcelain"]);
    assert!(fsmonitor_control.status.success());
    assert_control_ran(&fsmonitor_marker, "fsmonitor-probe");
    fs::write(&fsmonitor_marker, b"").unwrap();

    set_config("filter.probe.process", &process);
    set_config("diff.external", &external_diff);

    for marker in [
        &clean_marker,
        &smudge_marker,
        &process_marker,
        &external_marker,
        &textconv_marker,
        &hook_marker,
        &fsmonitor_marker,
    ] {
        fs::write(marker, b"").unwrap();
    }

    let worktree_bytes = b"job changed\r\nbytes\r\n";
    let baseline = fixture
        .cli
        .tracked_file_baseline(fixture.dir.path())
        .expect("read tracked file baseline");
    let tracked = baseline
        .iter()
        .find(|file| file.path == "tracked.txt")
        .unwrap_or_else(|| panic!("tracked file baseline exists: {baseline:?}"));
    assert_eq!(tracked.digest, raw_bytes_digest(worktree_bytes));
    assert_eq!(tracked.mode, 0o100644);
    for marker in [
        clean_marker,
        smudge_marker,
        process_marker,
        external_marker,
        textconv_marker,
        hook_marker,
        fsmonitor_marker,
    ] {
        assert!(
            fs::read_to_string(&marker).unwrap().is_empty(),
            "{marker:?}"
        );
    }
}

#[test]
fn git_commit_is_ancestor_detects_descendant_and_non_descendant() {
    let fixture = RepoFixture::init(false);
    let launch = fixture.commit_file("tracked.txt", b"launch\n", "launch");
    let descendant = fixture.commit_file("tracked.txt", b"descendant\n", "descendant");
    successful_git(
        &fixture,
        &["update-ref", "refs/heads/other", launch.as_ref()],
    );
    successful_git(&fixture, &["checkout", "other"]);
    let other_branch = fixture.commit_file("other.txt", b"other\n", "other branch");

    assert!(fixture.cli.commit_is_ancestor(&launch, &launch));
    assert!(fixture.cli.commit_is_ancestor(&launch, &descendant));
    assert!(!fixture.cli.commit_is_ancestor(&descendant, &other_branch));
    assert!(!fixture.cli.commit_is_ancestor(&descendant, &launch));
}

#[test]
fn git_commit_is_ancestor_returns_false_for_missing_commits_in_both_directions() {
    let fixture = RepoFixture::init(false);
    let existing = fixture.commit_file("tracked.txt", b"present\n", "present");
    let missing = CommitId::from("0000000000000000000000000000000000000000");

    assert!(!fixture.cli.commit_is_ancestor(&missing, &existing));
    assert!(!fixture.cli.commit_is_ancestor(&existing, &missing));
}

#[test]
fn git_commit_is_ancestor_checked_separates_not_ancestor_from_query_failure() {
    let fixture = RepoFixture::init(false);
    let launch = fixture.commit_file("tracked.txt", b"launch\n", "launch");
    let descendant = fixture.commit_file("tracked.txt", b"descendant\n", "descendant");
    let timeout = std::time::Duration::from_secs(30);

    assert!(fixture
        .cli
        .commit_is_ancestor_checked(&launch, &descendant, timeout)
        .unwrap());
    assert!(!fixture
        .cli
        .commit_is_ancestor_checked(&descendant, &launch, timeout)
        .unwrap());
    // A well-formed object id that is absent from the repository is a query failure.
    let absent = CommitId::from("0123456789abcdef0123456789abcdef01234567");
    for (ancestor, candidate) in [(&absent, &descendant), (&descendant, &absent)] {
        let error = fixture
            .cli
            .commit_is_ancestor_checked(ancestor, candidate, timeout)
            .expect_err("missing object must be an error, not Ok(false)");
        assert!(error.to_string().contains("exit status"), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn git_tracked_file_baseline_preserves_executable_and_symlink_modes() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let fixture = RepoFixture::init(false);
    let executable = fixture.dir.path().join("executable.sh");
    fs::write(&executable, b"#!/bin/sh\necho ok\n").unwrap();
    let mut permissions = fs::metadata(&executable).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&executable, permissions).unwrap();
    successful_git(&fixture, &["add", "--", "executable.sh"]);
    successful_git(&fixture, &["commit", "-m", "executable"]);

    symlink("target-name", fixture.dir.path().join("linked-name")).expect("create tracked symlink");
    successful_git(&fixture, &["add", "--", "linked-name"]);
    successful_git(&fixture, &["commit", "-m", "symlink"]);

    let baseline = fixture
        .cli
        .tracked_file_baseline(fixture.dir.path())
        .expect("read executable and symlink baseline");
    let executable = baseline
        .iter()
        .find(|file| file.path == "executable.sh")
        .unwrap();
    let symlink = baseline
        .iter()
        .find(|file| file.path == "linked-name")
        .unwrap();
    assert_eq!(executable.mode, 0o100755);
    assert_eq!(executable.digest, raw_bytes_digest(b"#!/bin/sh\necho ok\n"));
    assert_eq!(symlink.mode, 0o120000);
    assert_eq!(symlink.digest, raw_bytes_digest(b"target-name"));
}

#[cfg(unix)]
#[test]
fn git_tracked_file_baseline_detects_executable_mode_changed_after_commit() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = RepoFixture::init(false);
    fixture.commit_file("tracked.txt", b"#!/bin/sh\nexit 0\n", "tracked");
    let path = fixture.dir.path().join("tracked.txt");
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();

    let baseline = fixture
        .cli
        .tracked_file_baseline(fixture.dir.path())
        .expect("read changed executable mode");
    let tracked = baseline
        .iter()
        .find(|file| file.path == "tracked.txt")
        .unwrap();
    assert_eq!(tracked.mode, 0o100755);
}

#[test]
fn git_tracked_file_baseline_rejects_gitlinks_unmerged_missing_and_directory_paths() {
    let gitlink = RepoFixture::init(false);
    let commit = gitlink.commit_file("tracked.txt", b"base\n", "base");
    fs::create_dir(gitlink.dir.path().join("submodule")).unwrap();
    successful_git(
        &gitlink,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},submodule", commit.as_ref()),
        ],
    );
    assert!(gitlink
        .cli
        .tracked_file_baseline(gitlink.dir.path())
        .is_err());
    fs::remove_dir(gitlink.dir.path().join("submodule")).unwrap();
    fs::write(gitlink.dir.path().join("submodule"), b"ordinary file\n").unwrap();
    assert!(gitlink
        .cli
        .tracked_file_baseline(gitlink.dir.path())
        .is_err());

    let unmerged = RepoFixture::init(false);
    let base = unmerged.commit_file("src.txt", b"base\n", "base");
    successful_git(&unmerged, &["switch", "-c", "candidate", base.as_ref()]);
    unmerged.commit_file("src.txt", b"source\n", "source");
    successful_git(&unmerged, &["switch", "main"]);
    unmerged.commit_file("src.txt", b"target\n", "target");
    assert!(!git(&unmerged, &["merge", "candidate"]).status.success());
    assert!(unmerged
        .cli
        .tracked_file_baseline(unmerged.dir.path())
        .is_err());

    let missing = RepoFixture::init(false);
    missing.commit_file("tracked.txt", b"base\n", "base");
    fs::remove_file(missing.dir.path().join("tracked.txt")).unwrap();
    assert!(missing
        .cli
        .tracked_file_baseline(missing.dir.path())
        .is_err());

    let directory = RepoFixture::init(false);
    directory.commit_file("tracked.txt", b"base\n", "base");
    fs::remove_file(directory.dir.path().join("tracked.txt")).unwrap();
    fs::create_dir(directory.dir.path().join("tracked.txt")).unwrap();
    assert!(directory
        .cli
        .tracked_file_baseline(directory.dir.path())
        .is_err());
}

#[cfg(unix)]
#[test]
fn git_tracked_file_baseline_rejects_gitlink_symlink() {
    use std::os::unix::fs::symlink;

    let fixture = RepoFixture::init(false);
    let commit = fixture.commit_file("tracked.txt", b"base\n", "base");
    let submodule = fixture.dir.path().join("submodule");
    successful_git(
        &fixture,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},submodule", commit.as_ref()),
        ],
    );
    symlink("tracked.txt", &submodule).expect("replace gitlink path with symlink");

    assert!(fixture
        .cli
        .tracked_file_baseline(fixture.dir.path())
        .is_err());
}

#[cfg(unix)]
#[test]
fn git_cli_retries_etxtbsy_for_raw_and_input_commands() {
    for use_input in [false, true] {
        let fixture = RepoFixture::init(false);
        fixture.commit_file("tracked.txt", b"content\n", "tracked");
        let wrapper_dir = tempfile::tempdir().expect("create git wrapper directory");
        let wrapper = write_fake_git(
            wrapper_dir.path(),
            &format!("exec '{}' \"$@\"", shell_quote(&fixture.cli.git_bin)),
        );
        let cli = GitCli {
            repo_dir: fixture.dir.path().to_path_buf(),
            git_bin: wrapper.clone(),
        };
        let marker = wrapper_dir.path().join("writer-open");
        let mut writer = Command::new("sh")
            .args(["-c", "exec 9>>\"$1\"; : >\"$2\"; sleep 0.020", "sh"])
            .arg(&wrapper)
            .arg(&marker)
            .spawn()
            .expect("start process holding a write descriptor");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(marker.exists(), "writer did not acquire its descriptor");

        if use_input {
            cli.blob_manifest_hash(
                "fixture".into(),
                &[("tracked.txt".into(), PathBuf::from("tracked.txt"))],
            )
            .expect("run stdin-backed hash-object after ETXTBSY retry");
        } else {
            cli.for_each_ref("refs/heads")
                .expect("run output-backed for-each-ref after ETXTBSY retry");
        }
        assert!(writer
            .wait()
            .expect("wait for write descriptor holder")
            .success());
    }
}

#[cfg(unix)]
fn shell_quote(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "'\\''")
}
