use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use thala_domain::digest::Digest;
use thala_domain::ids::BranchName;
use thala_git::fixture::RepoFixture;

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
    let path = canonical.to_string_lossy().into_owned();
    records
        .iter()
        .find(|record| record.path == path)
        .expect("worktree record exists")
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
    assert!(fixture
        .cli
        .worktree_list()
        .expect("list after removal")
        .iter()
        .all(|worktree| worktree.path != canonical_path.to_string_lossy()));
}

#[test]
fn git_worktree_list_porcelain_parses_detached_and_prunable() {
    let fixture = RepoFixture::init(false);
    let checkout = fixture.commit_file("tracked.txt", b"base\n", "base");
    let parent = tempfile::tempdir().expect("create worktree parent");
    let detached_path = parent.path().join("detached");
    let prunable_path = parent.path().join("prunable");

    fixture
        .cli
        .worktree_add(&detached_path, &checkout, None)
        .expect("add detached worktree");
    fixture
        .cli
        .worktree_add(&prunable_path, &checkout, None)
        .expect("add second detached worktree");
    successful_git(
        &fixture,
        &[
            "worktree",
            "lock",
            "--reason",
            "fixture lock",
            detached_path.to_str().unwrap(),
        ],
    );
    fs::remove_dir_all(&prunable_path).expect("remove worktree directory without unregistering");

    let listed = fixture.cli.worktree_list().expect("list worktrees");
    let detached = record(&listed, &detached_path);
    assert!(detached.detached);
    assert!(detached.locked);
    assert!(!detached.prunable);

    let prunable = record(&listed, &prunable_path);
    assert!(prunable.detached);
    assert!(!prunable.locked);
    assert!(prunable.prunable);
    fixture
        .cli
        .worktree_prune()
        .expect("prune missing worktree");
    assert!(fixture
        .cli
        .worktree_list()
        .expect("list after prune")
        .iter()
        .all(|worktree| worktree.path != prunable_path.to_string_lossy()));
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
    let repo = fixture
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(config_values.contains(&format!("safe.directory={repo}").as_str()));
    assert!(args.contains(&"--no-ext-diff".to_owned()));
    assert!(args.contains(&"--no-textconv".to_owned()));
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
}

#[test]
fn git_tracked_file_baseline_reads_worktree_bytes_without_filters() {
    let fixture = RepoFixture::init(true);
    let content = b"first line\nsecond line\n";
    fixture.commit_file("tracked.txt", content, "tracked text");
    fs::remove_file(fixture.dir.path().join("tracked.txt")).expect("remove checkout file");
    successful_git(&fixture, &["checkout", "--", "tracked.txt"]);
    assert!(fixture.dir.path().join("tracked.txt").is_file());
    fs::write(
        fixture.dir.path().join(".gitattributes"),
        b"* text=auto\n*.bin -text\ntracked.txt filter=not-run diff=not-run\n",
    )
    .expect("add filter attributes after initial commit");
    successful_git(
        &fixture,
        &[
            "config",
            "filter.not-run.clean",
            "command-that-must-not-run",
        ],
    );
    successful_git(
        &fixture,
        &[
            "config",
            "filter.not-run.smudge",
            "command-that-must-not-run",
        ],
    );
    successful_git(
        &fixture,
        &[
            "config",
            "filter.not-run.process",
            "command-that-must-not-run",
        ],
    );
    successful_git(
        &fixture,
        &[
            "config",
            "diff.not-run.command",
            "command-that-must-not-run",
        ],
    );

    let worktree_bytes = fs::read(fixture.dir.path().join("tracked.txt")).expect("read checkout");
    assert!(worktree_bytes.contains(&b'\r'));
    let baseline = fixture
        .cli
        .tracked_file_baseline(fixture.dir.path())
        .expect("read tracked file baseline");
    let tracked = baseline
        .iter()
        .find(|file| file.path == "tracked.txt")
        .unwrap_or_else(|| panic!("tracked file baseline exists: {baseline:?}"));
    assert_eq!(tracked.digest, Digest::of(&worktree_bytes));
    assert_eq!(tracked.mode, 0o100644);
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
