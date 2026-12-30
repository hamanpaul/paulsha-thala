#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use common::worktree::{checkout, expected_build, intent, job, seed_intent, seeded_connection};
use common::{daemon_config, TestRuntime};
use thala_domain::digest::Digest;
use thala_domain::next_step::Diagnostic;
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput};
use thala_domain::projection::DoctorKind;
use thala_git::cli::GitCli;

#[cfg(debug_assertions)]
static DELETED_PAUSE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Owns the process-wide Deleted pause hook for one test. Dropping it (normal return, assertion
/// failure, watchdog timeout or panic) releases a paused writer and clears a still-armed hook,
/// so one failing test can never leave "already armed" behind for the next one.
#[cfg(debug_assertions)]
struct DeletedPauseHook {
    worktree: thala_domain::ids::WorktreeId,
    release: PathBuf,
}

#[cfg(debug_assertions)]
impl DeletedPauseHook {
    fn arm(
        worktree: thala_domain::ids::WorktreeId,
        marker: PathBuf,
        release: PathBuf,
    ) -> Result<Self, String> {
        thala_store::write::arm_worktree_deleted_pause_for_test(
            worktree.clone(),
            marker,
            release.clone(),
        )?;
        Ok(Self { worktree, release })
    }
}

#[cfg(debug_assertions)]
impl Drop for DeletedPauseHook {
    fn drop(&mut self) {
        // Release first so a writer already paused on this hook can finish, then clear a hook
        // that nobody consumed.
        let _ = fs::write(&self.release, b"release");
        thala_store::write::disarm_worktree_deleted_pause_for_test(&self.worktree);
    }
}

fn event_kinds(
    connection: &rusqlite::Connection,
    id: &thala_domain::ids::WorktreeId,
) -> Vec<String> {
    let mut statement = connection
        .prepare("SELECT kind FROM worktree_events WHERE worktree_id = ?1 ORDER BY seq")
        .unwrap();
    statement
        .query_map([id.0.as_str()], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn chown_test_tree(path: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        for entry in fs::read_dir(path)? {
            chown_test_tree(&entry?.path(), uid, gid)?;
        }
    }
    thala_daemon::platform::unix::set_owner(path, uid, gid)
}

fn create(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    job: &thala_domain::job::Job,
    intent: &thala_domain::worktree::WorktreeIntent,
    checkout: &thala_domain::ids::CommitId,
    diagnostics: &mut Vec<Diagnostic>,
    doctor: &mut Vec<thala_domain::projection::DoctorEntry>,
) -> std::io::Result<Option<Digest>> {
    let config = daemon_config(runtime)?;
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        connection,
        job,
        intent,
        checkout,
        thala_domain::job::JobIsolation::SameUidOptIn,
        diagnostics,
        doctor,
    )
}

fn worktree_diagnostic_context(
    runtime: &TestRuntime,
    target: &Path,
    diagnostics: &[Diagnostic],
    doctor: &[thala_domain::projection::DoctorEntry],
) -> String {
    let entries = match fs::read_dir(target) {
        Ok(entries) => entries
            .map(|entry| match entry {
                Ok(entry) => format!(
                    "{} ({:?})",
                    entry.path().display(),
                    entry.file_type().map(|kind| {
                        if kind.is_dir() {
                            "directory"
                        } else if kind.is_symlink() {
                            "symlink"
                        } else {
                            "file"
                        }
                    })
                ),
                Err(error) => format!("<directory entry error: {error}>"),
            })
            .collect::<Vec<_>>(),
        Err(error) => vec![format!("<{}>", error)],
    };
    let git = GitCli::open(runtime.repo_dir.clone());
    let git_worktrees = git
        .as_ref()
        .map_err(ToString::to_string)
        .and_then(|git| git.worktree_list().map_err(|error| error.to_string()));
    let target_git_probe = git.as_ref().map_err(ToString::to_string).and_then(|git| {
        git.run_with_timeout_in_worktree(
            target,
            ["rev-parse", "--verify", "HEAD^{commit}"],
            Duration::from_secs(3),
        )
        .map_err(|error| error.to_string())
    });
    format!(
        "target={} canonical={:?} exists={} entries={entries:?}; git worktrees={git_worktrees:?}; target git probe={target_git_probe:?}; diagnostics={diagnostics:?}; doctor={doctor:?}",
        target.display(),
        target.canonicalize().ok(),
        target.exists()
    )
}

#[test]
fn s17f_k1_intent_without_worktree_is_created_and_registered_once() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    seed_intent(&connection, &intent);
    let checkout = checkout(&runtime);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    let digest = create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });

    assert_eq!(digest, None);
    assert!(
        target.join("README.md").is_file(),
        "{}",
        worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
    );
    let listed = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap();
    assert!(
        listed.iter().any(|record| {
            thala_daemon::worktree::worktree_path_matches(&record.path, &target)
                && record.head.as_ref() == Some(&checkout)
                && record.detached
        }),
        "{}",
        worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
    );
    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"]
    );

    create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "retry worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });
    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"],
        "retry must not append a second Created event"
    );
}

#[test]
fn s17f_k2_existing_detached_worktree_gets_created_without_second_add() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    seed_intent(&connection, &intent);
    let checkout = checkout(&runtime);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_add(&target, &checkout, None)
        .unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();

    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"]
    );
    assert_eq!(
        GitCli::open(runtime.repo_dir.clone())
            .unwrap()
            .worktree_list()
            .unwrap()
            .iter()
            .filter(|record| thala_daemon::worktree::worktree_path_matches(&record.path, &target))
            .count(),
        1
    );
}

#[test]
fn s17f_k2_only_adopts_a_registered_worktree_at_its_own_intent_path() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let recorded = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let foreign = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join("foreign-job")
        .join("1");
    let recorded_intent = intent(&job, &recorded);
    let connection = seeded_connection(&job);
    seed_intent(&connection, &recorded_intent);
    let checkout = checkout(&runtime);
    fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_add(&foreign, &checkout, None)
        .unwrap();
    // Same job attempt, so the same WorktreeId, but a path the recorded intent never named.
    let foreign_intent = intent(&job, &foreign);
    assert_eq!(foreign_intent.id, recorded_intent.id);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    let error = create(
        &runtime,
        &connection,
        &job,
        &foreign_intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .expect_err("an intent for another path must not adopt a registered worktree");

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(event_kinds(&connection, &recorded_intent.id), ["intended"]);
    assert!(
        foreign.join("README.md").is_file(),
        "the foreign worktree must be left in place"
    );
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());
}

#[test]
fn s10_1_ship_candidate_worktree_uses_detached_temporary_ref() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let mut intent = intent(&job, &target);
    let temp_ref = "refs/thala/ship/claim-worktree/candidate-worktree";
    intent.temp_ref = Some(temp_ref.into());
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .update_ref_cas(temp_ref, &checkout, None)
        .unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "ShipCandidate worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });

    let record = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .into_iter()
        .find(|record| thala_daemon::worktree::worktree_path_matches(&record.path, &target))
        .unwrap_or_else(|| {
            panic!(
                "ShipCandidate worktree is registered with Git; {}",
                worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
            )
        });
    assert_eq!(record.head, Some(checkout));
    assert!(record.detached);
    assert!(record.branch.is_none());
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());
}

#[test]
fn s10_1_ship_candidate_checkout_follows_temp_ref_not_the_caller_commit() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let mut intent = intent(&job, &target);
    let temp_ref = "refs/thala/ship/claim-worktree/candidate-newer";
    intent.temp_ref = Some(temp_ref.into());
    let connection = seeded_connection(&job);
    let older = checkout(&runtime);
    fs::write(runtime.repo_dir.join("later.txt"), "integration commit\n").unwrap();
    runtime.git_fixture(&["add", "later.txt"]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "integration commit"])
        .unwrap();
    let newer = checkout(&runtime);
    assert_ne!(older, newer);
    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .update_ref_cas(temp_ref, &newer, None)
        .unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    // The caller's checkout is deliberately stale; §10.1 requires the temporary ref to win.
    create(
        &runtime,
        &connection,
        &job,
        &intent,
        &older,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "ShipCandidate worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });

    let record = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .into_iter()
        .find(|record| thala_daemon::worktree::worktree_path_matches(&record.path, &target))
        .unwrap_or_else(|| {
            panic!(
                "ShipCandidate worktree is registered with Git; {}",
                worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
            )
        });
    assert_eq!(record.head, Some(newer));
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());
}

#[test]
fn git_timeout_drains_output_larger_than_pipe_capacity() {
    let runtime = TestRuntime::new().unwrap();
    let bulk = runtime.repo_dir.join("bulk-tracked");
    fs::create_dir_all(&bulk).unwrap();
    for index in 0..512 {
        let name = format!("tracked-{index:04}-{}.txt", "long-path-component".repeat(3));
        fs::write(bulk.join(name), b"tracked fixture\n").unwrap();
    }
    runtime.git_fixture(&["add", "bulk-tracked"]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "add large tracked fixture"])
        .unwrap();

    let output = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .run_with_timeout(["ls-files", "--stage", "-z"], Duration::from_secs(5))
        .unwrap();

    assert!(output.status.success());
    assert!(
        output.stdout.len() > 8 * 1024,
        "fixture must exceed the observed pipe capacity; bytes={}",
        output.stdout.len()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_git_timeout_covers_output_pipe_held_after_git_exit() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = TestRuntime::new().unwrap();
    let git_bin = runtime.root.path().join("git-that-leaves-a-pipe-holder");
    fs::write(
        &git_bin,
        b"#!/bin/sh\nprintf 'git stderr\\n' >&2\n(printf 'helper stderr\\n' >&2; sleep 2) &\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&git_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let git = GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin,
    };
    let started = Instant::now();

    let result = git.run_with_timeout(["version"], Duration::from_millis(100));

    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "pipe collection exceeded the command deadline: {:?}",
        started.elapsed()
    );
    let error = result.expect_err("output pipes held after Git exits must still hit the deadline");
    assert!(error.to_string().contains("timed out"), "{error}");
    assert!(error.to_string().contains("git stderr"), "{error}");
}

#[test]
fn s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "occupied by a regular file").unwrap();
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .is_none());

    assert_eq!(event_kinds(&connection, &intent.id), ["intended"]);
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "occupied by a regular file"
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "ready"
    );
    assert!(diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        Diagnostic::ResourcePolicy(message) if message.contains("worktree 建立失敗")
    )));
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
    assert_eq!(
        connection
            .query_row(
                "SELECT refusals_json FROM launch_refusals WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "[]"
    );
    let launch_refused_hints: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE claim_id = ?1 AND kind = 'launch_refused'",
            [job.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(launch_refused_hints, 1);
}

#[test]
fn s17f_worktree_add_stops_after_three_consecutive_failures() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "occupied by a regular file").unwrap();
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    for _ in 0..3 {
        assert!(create(
            &runtime,
            &connection,
            &job,
            &intent,
            &checkout,
            &mut diagnostics,
            &mut doctor,
        )
        .unwrap()
        .is_none());
    }
    fs::remove_file(&target).unwrap();
    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .is_none());
    assert!(!target.exists());
    assert_eq!(event_kinds(&connection, &intent.id), ["intended"]);
}

#[test]
fn s17f_2_unregistered_directory_isolated_not_deleted_live() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("keep.txt"), "live user data").unwrap();
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .is_none());

    assert!(
        !target.exists(),
        "the collision should be moved out of the managed path"
    );
    let retained = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("keep.txt"))
        .find(|path| path.is_file())
        .expect("isolated directory retains its file");
    assert_eq!(fs::read_to_string(retained).unwrap(), "live user data");
    assert!(event_kinds(&connection, &intent.id).is_empty());
    let intent_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktrees WHERE worktree_id = ?1",
            [intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        intent_count, 0,
        "a colliding path must be isolated before intent insertion"
    );
}

#[test]
fn s17f_2_worktree_add_failure_isolates_partial_directory_under_seeded_intent() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    seed_intent(&connection, &intent);
    let checkout = checkout(&runtime);
    // A non-empty, unregistered directory makes `git worktree add` fail after intent recording.
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("keep.txt"), "partial worktree data\n").unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .is_none());

    assert!(
        !target.exists(),
        "the partial directory must be moved out of the managed path"
    );
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().join("keep.txt").is_file())
        .unwrap_or_else(|| {
            panic!(
                "the partial directory is preserved under isolation_root; {}",
                worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
            )
        });
    assert!(isolated
        .file_name()
        .to_string_lossy()
        .starts_with("worktree-add-failed-"));
    assert_eq!(
        fs::read_to_string(isolated.path().join("keep.txt")).unwrap(),
        "partial worktree data\n"
    );
    assert_eq!(event_kinds(&connection, &intent.id), ["intended"]);
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
}

#[test]
fn s17f_worktree_intent_with_relative_root_creates_at_the_intended_path() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let relative_root = tempfile::Builder::new()
        .prefix(".wp12a-relative-")
        .tempdir_in(".")
        .unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let relative_root_path = relative_root.path().canonicalize().unwrap();
    let root = relative_root_path
        .strip_prefix(&cwd)
        .unwrap_or_else(|error| {
            panic!(
                "relative fixture root must be on the current volume: root={} cwd={} error={error}; {}",
                relative_root_path.display(),
                cwd.display(),
                worktree_diagnostic_context(&runtime, &relative_root_path, &[], &[])
            )
        })
        .join("worktrees");
    let root_text = root.to_string_lossy().into_owned();
    assert!(!Path::new(&root_text).is_absolute());
    let stage = Stage {
        id: job.stage.clone(),
        persona: Persona::Builder,
        inputs: vec![StageInput::Spec],
        outputs: Vec::new(),
        required_skill_digests: Default::default(),
        required_skill_names: Default::default(),
    };
    let intent = thala_domain::worktree::worktree_intent_for(
        &job.r#ref, &stage, &job.claim, None, &root_text,
    );
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    let mut config = daemon_config(&runtime).unwrap();
    config.paths.worktree_root = root_text;
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        thala_domain::job::JobIsolation::SameUidOptIn,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "relative-root worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, Path::new(&intent.path), &diagnostics, &doctor)
        )
    });

    let target = Path::new(&intent.path);
    assert!(
        target.join("README.md").is_file(),
        "{}",
        worktree_diagnostic_context(&runtime, target, &diagnostics, &doctor)
    );
    assert!(GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .iter()
        .any(|record| thala_daemon::worktree::worktree_path_matches(&record.path, target)));
    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"]
    );
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());

    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_remove(target)
        .unwrap();
}

#[test]
fn s17f_unregistered_git_worktree_collision_at_same_head_is_isolated_without_adoption() {
    assert_registered_collision_isolated(false, false);
}

#[test]
fn s17f_unregistered_git_worktree_collision_at_different_head_is_isolated_without_adoption() {
    assert_registered_collision_isolated(true, false);
}

#[test]
fn s17f_unregistered_git_worktree_collision_with_tracked_edits_is_isolated_without_adoption() {
    assert_registered_collision_isolated(false, true);
}

fn assert_registered_collision_isolated(different_head: bool, tracked_edit: bool) {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let expected_checkout = checkout(&runtime);
    let existing_checkout = if different_head {
        fs::write(runtime.repo_dir.join("later.txt"), "later commit\n").unwrap();
        runtime.git_fixture(&["add", "later.txt"]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", "later commit"])
            .unwrap();
        checkout(&runtime)
    } else {
        expected_checkout.clone()
    };
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_add(&target, &existing_checkout, None)
        .unwrap();
    if tracked_edit {
        fs::write(target.join("README.md"), "user tracked edit\n").unwrap();
    }
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &expected_checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .is_none());

    assert!(!target.exists());
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().is_dir())
        .expect("the colliding worktree is isolated");
    assert_eq!(
        fs::read_to_string(isolated.path().join("README.md")).unwrap(),
        if tracked_edit {
            "user tracked edit\n"
        } else {
            "temporary repository fixture\n"
        }
    );
    assert!(event_kinds(&connection, &intent.id).is_empty());
    let intent_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktrees WHERE worktree_id = ?1",
            [intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(intent_count, 0);
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
    assert!(
        GitCli::open(runtime.repo_dir.clone())
            .unwrap()
            .worktree_list()
            .unwrap()
            .iter()
            .any(|record| record.prunable),
        "moving the collision must leave its Git registration for scoped reconciliation"
    );
}

#[test]
fn s17f_k2_head_without_index_keeps_intent_uncreated() {
    assert_incomplete_registered_worktree("missing-index");
}

#[test]
fn s17f_k2_incomplete_checkout_keeps_intent_uncreated() {
    assert_incomplete_registered_worktree("missing-tracked-file");
}

#[test]
fn s17f_k2_locked_worktree_keeps_intent_uncreated() {
    assert_incomplete_registered_worktree("locked");
}

fn assert_incomplete_registered_worktree(failure: &str) {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    seed_intent(&connection, &intent);
    let checkout = checkout(&runtime);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    git.worktree_add(&target, &checkout, None).unwrap();
    match failure {
        "missing-index" => {
            let gitdir = fs::read_to_string(target.join(".git")).unwrap();
            let admin = PathBuf::from(gitdir.trim().strip_prefix("gitdir: ").unwrap());
            fs::remove_file(admin.join("index")).unwrap();
        }
        "missing-tracked-file" => fs::remove_file(target.join("README.md")).unwrap(),
        "locked" => {
            let gitdir = fs::read_to_string(target.join(".git")).unwrap();
            let admin = PathBuf::from(gitdir.trim().strip_prefix("gitdir: ").unwrap());
            fs::write(admin.join("locked"), "fixture lock\n").unwrap();
        }
        _ => unreachable!(),
    }
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .is_none());

    assert_eq!(event_kinds(&connection, &intent.id), ["intended"]);
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
}

#[cfg(unix)]
#[test]
fn s17f_worktree_add_times_out_and_kills_a_stalled_smudge_filter_group() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = TestRuntime::new().unwrap();
    let script = runtime.root.path().join("slow-filter.sh");
    let marker = runtime.root.path().join("filter-finished");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nsleep 1\nprintf late > '{}'\ncat\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        runtime.repo_dir.join(".gitattributes"),
        "slow.txt filter=stall\n",
    )
    .unwrap();
    fs::write(runtime.repo_dir.join("slow.txt"), "filter input\n").unwrap();
    runtime
        .git_fixture(&["add", ".gitattributes", "slow.txt"])
        .unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "add filter fixture"])
        .unwrap();
    runtime
        .git_fixture(&["config", "filter.stall.smudge", &script.to_string_lossy()])
        .unwrap();
    runtime
        .git_fixture(&["config", "filter.stall.required", "true"])
        .unwrap();
    let checkout = checkout(&runtime);
    let target = PathBuf::from(&runtime.paths.worktree_root).join("slow-filter-worktree");
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let started = Instant::now();

    let result = git.run_with_timeout(
        [
            "worktree",
            "add",
            "--detach",
            target.to_string_lossy().as_ref(),
            checkout.as_ref(),
        ],
        Duration::from_millis(150),
    );

    assert!(result.is_err(), "the stalled filter must hit the deadline");
    assert!(started.elapsed() < Duration::from_secs(5));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !marker.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !marker.exists(),
        "the filter child survived the Git deadline"
    );
}

#[test]
fn s7_4_2_expected_build_writes_baseline_json_with_raw_bytes_digest() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(Some(expected_build()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(runtime.repo_dir.join("run.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(
            runtime.repo_dir.join("run.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        runtime.git_fixture(&["add", "run.sh"]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", "add executable fixture"])
            .unwrap();
    }
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    let digest = create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "baseline worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    })
    .unwrap_or_else(|| {
        panic!(
            "expected build requires a checkout baseline; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });

    let baseline: Vec<thala_domain::job::TrackedFileBaseline> =
        thala_daemon::envelope_io::read_json(runtime_dir.join("baseline.json")).unwrap();
    assert_eq!(digest, Digest::of(&baseline));
    let readme = baseline
        .iter()
        .find(|file| file.path == "README.md")
        .unwrap();
    assert_eq!(
        readme.digest,
        thala_git::worktree::raw_bytes_digest(b"temporary repository fixture\n")
    );
    #[cfg(unix)]
    assert_eq!(
        baseline
            .iter()
            .find(|file| file.path == "run.sh")
            .unwrap()
            .mode,
        0o100755
    );
}

#[test]
fn s7_4_2_baseline_digest_is_recomputed_by_wp6_consumer_from_baseline_json() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(Some(expected_build()));
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    let digest = create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "baseline worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    })
    .unwrap_or_else(|| {
        panic!(
            "expected build requires a checkout baseline; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });

    // Recompute exactly as the WP6 consumers do (`gate_runner::read_baseline`): read the
    // stored baseline.json back and hash the deserialized Vec with Digest::of.
    let stored: Vec<thala_domain::job::TrackedFileBaseline> =
        thala_daemon::envelope_io::read_json(runtime_dir.join("baseline.json")).unwrap();
    assert!(
        stored.iter().any(|file| file.path == "README.md"),
        "the tracked README must be part of the stored baseline"
    );
    assert_eq!(
        digest,
        Digest::of(&stored),
        "the returned build digest must equal the WP6 consumer recomputation"
    );
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());
}

#[test]
fn s17f_worktree_add_accepts_symlink_text_when_core_symlinks_is_false() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(Some(expected_build()));
    fs::write(runtime.repo_dir.join("link-target.txt"), b"README.md").unwrap();
    let link_blob = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .run_with_timeout(
            ["hash-object", "-w", "link-target.txt"],
            Duration::from_secs(5),
        )
        .unwrap();
    let link_blob = String::from_utf8(link_blob.stdout)
        .unwrap()
        .trim()
        .to_owned();
    let link_entry = format!("120000,{link_blob},tracked-link");
    runtime
        .git_fixture(&["update-index", "--add", "--cacheinfo", &link_entry])
        .unwrap();
    runtime
        .git_fixture(&["config", "core.symlinks", "false"])
        .unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "record symbolic link"])
        .unwrap();
    let checkout = checkout(&runtime);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    let digest = create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap()
    .unwrap_or_else(|| {
        panic!(
            "core.symlinks=false checkout must verify as a link-text file; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    });

    let link = target.join("tracked-link");
    assert!(fs::metadata(&link).unwrap().is_file());
    assert_eq!(fs::read(&link).unwrap(), b"README.md");
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let baseline: Vec<thala_domain::job::TrackedFileBaseline> =
        thala_daemon::envelope_io::read_json(runtime_dir.join("baseline.json")).unwrap();
    let tracked_link = baseline
        .iter()
        .find(|file| file.path == "tracked-link")
        .expect("link-text checkout must be represented in baseline.json");
    // Windows keeps the index mode for a link-text file. Unix records the regular file that
    // core.symlinks=false actually wrote, so the expected mode is platform-specific.
    assert_eq!(
        tracked_link.mode,
        if cfg!(windows) { 0o120000 } else { 0o100644 }
    );
    assert_eq!(
        tracked_link.digest,
        thala_git::worktree::raw_bytes_digest(b"README.md")
    );
    assert_eq!(digest, Digest::of(&baseline));
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "executed by the sudo root-mode CI step with SUDO_UID cleared"]
fn linux_s11_6_root_worktree_add_succeeds_on_job_owned_worktree() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let runtime = TestRuntime::new_root_mode().unwrap();
    let job = job(Some(expected_build()));
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::write(runtime.repo_dir.join("run.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(
        runtime.repo_dir.join("run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    runtime.git_fixture(&["add", "run.sh"]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "add executable fixture"])
        .unwrap();
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    fs::create_dir_all(
        PathBuf::from(&runtime.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt)),
    )
    .unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    thala_daemon::platform::unix::set_owner(&runtime_dir, 0, common::TEST_CORE_GID).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o750)).unwrap();
    let mut config = daemon_config(&runtime).unwrap();
    config
        .persona_uids
        .insert(job.persona, (common::TEST_JOB_UID, common::TEST_JOB_GID));
    config.core_uid = Some((common::TEST_CORE_UID, common::TEST_CORE_GID));
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();

    assert_eq!(fs::metadata(&target).unwrap().uid(), common::TEST_JOB_UID);
    let baseline_path = runtime_dir.join("baseline.json");
    let baseline_metadata = fs::metadata(&baseline_path).unwrap();
    assert_eq!(baseline_metadata.uid(), 0);
    assert_eq!(baseline_metadata.gid(), common::TEST_CORE_GID);
    assert_eq!(baseline_metadata.permissions().mode() & 0o777, 0o640);
    let mut core_read = Command::new("/bin/cat");
    core_read
        .arg(&baseline_path)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .gid(common::TEST_CORE_GID)
        .uid(common::TEST_CORE_UID);
    assert!(
        core_read.status().unwrap().success(),
        "Core UID must read baseline.json"
    );
    let mut job_read = Command::new("/bin/cat");
    job_read
        .arg(&baseline_path)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .gid(common::TEST_JOB_GID)
        .uid(common::TEST_JOB_UID);
    assert!(
        !job_read.status().unwrap().success(),
        "job UID must not read baseline.json"
    );
    let mut job_write = Command::new("/bin/sh");
    job_write
        .args(["-c", "printf denied >> \"$1\"", "sh"])
        .arg(&baseline_path)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .gid(common::TEST_JOB_GID)
        .uid(common::TEST_JOB_UID);
    assert!(
        !job_write.status().unwrap().success(),
        "job UID must not write baseline.json"
    );
    assert_eq!(
        fs::metadata(target.join("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0o111,
        "ownership setup must preserve the checked out executable bit"
    );
    let admin = PathBuf::from(
        fs::read_to_string(target.join(".git"))
            .unwrap()
            .trim()
            .strip_prefix("gitdir: ")
            .unwrap()
            .to_owned(),
    );
    let admin_metadata = fs::metadata(&admin).unwrap();
    assert_eq!(admin_metadata.uid(), common::TEST_JOB_UID);
    assert_ne!(admin_metadata.permissions().mode() & 0o200, 0);
    assert_eq!(
        fs::metadata(runtime.repo_dir.join(".git/worktrees"))
            .unwrap()
            .uid(),
        common::TEST_CORE_UID
    );
    for path in [
        runtime.repo_dir.join(".git/config"),
        runtime.repo_dir.join(".git/refs"),
        runtime.repo_dir.join(".git/hooks"),
        runtime.repo_dir.join(".git/info"),
    ] {
        assert_eq!(fs::metadata(path).unwrap().uid(), common::TEST_CORE_UID);
    }
    let worktrees_mode = fs::metadata(runtime.repo_dir.join(".git/worktrees"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        worktrees_mode & 0o022,
        0,
        "job must not write shared worktrees"
    );
    assert_eq!(
        worktrees_mode & 0o005,
        0o005,
        "job must traverse shared worktrees"
    );
    let readme_mode = fs::metadata(target.join("README.md"))
        .unwrap()
        .permissions()
        .mode()
        & 0o200;
    assert_ne!(
        readme_mode, 0,
        "job-owned worktree files must remain writable"
    );
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());

    let mut reentry_diagnostics = Vec::new();
    let mut reentry_doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut reentry_diagnostics,
        &mut reentry_doctor,
    )
    .unwrap();
    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"],
        "K2 re-entry must not append a second Created event; {}",
        worktree_diagnostic_context(&runtime, &target, &reentry_diagnostics, &reentry_doctor)
    );
    assert!(reentry_diagnostics.is_empty());
    assert!(reentry_doctor.is_empty());

    let recovered_job = common::worktree::job(None);
    let recovered_target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(recovered_job.r#ref.job.as_ref())
        .join(recovered_job.r#ref.attempt.to_string());
    fs::create_dir_all(recovered_target.parent().unwrap()).unwrap();
    let recovered_intent = common::worktree::intent(&recovered_job, &recovered_target);
    let recovered_connection = seeded_connection(&recovered_job);
    seed_intent(&recovered_connection, &recovered_intent);
    let root_git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    root_git
        .worktree_add(&recovered_target, &checkout, None)
        .unwrap();
    let recovered_admin = fs::read_to_string(recovered_target.join(".git"))
        .unwrap()
        .trim()
        .strip_prefix("gitdir: ")
        .unwrap()
        .to_owned();
    chown_test_tree(
        &recovered_target,
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    )
    .unwrap();
    chown_test_tree(
        Path::new(&recovered_admin),
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    )
    .unwrap();
    let mut recovery_diagnostics = Vec::new();
    let mut recovery_doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &recovered_connection,
        &recovered_job,
        &recovered_intent,
        &checkout,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut recovery_diagnostics,
        &mut recovery_doctor,
    )
    .unwrap();
    assert_eq!(
        event_kinds(&recovered_connection, &recovered_intent.id),
        ["intended", "created"],
        "K2 recovery must verify a job-owned worktree before writing Created; {}",
        worktree_diagnostic_context(
            &runtime,
            &recovered_target,
            &recovery_diagnostics,
            &recovery_doctor
        )
    );
    assert!(recovery_diagnostics.is_empty());
    assert!(recovery_doctor.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "executed by the sudo root-mode CI step with SUDO_UID cleared"]
fn linux_s17f_registered_collision_isolated_without_chown_or_created() {
    use std::os::unix::fs::MetadataExt;

    let runtime = TestRuntime::new_root_mode().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let checkout = checkout(&runtime);
    GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_add(&target, &checkout, None)
        .unwrap();
    fs::write(target.join("keep.txt"), "root-owned collision\n").unwrap();
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let mut config = daemon_config(&runtime).unwrap();
    config
        .persona_uids
        .insert(job.persona, (common::TEST_JOB_UID, common::TEST_JOB_GID));
    config.core_uid = Some((common::TEST_CORE_UID, common::TEST_CORE_GID));
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();

    assert!(!target.exists());
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().join("keep.txt").is_file())
        .expect("the collision is preserved under isolation_root")
        .path();
    assert_eq!(
        fs::metadata(&isolated).unwrap().uid(),
        0,
        "the registered collision must not be chowned to the new job"
    );
    assert_eq!(fs::metadata(isolated.join("keep.txt")).unwrap().uid(), 0);
    assert_eq!(
        fs::read_to_string(isolated.join("keep.txt")).unwrap(),
        "root-owned collision\n"
    );
    assert!(event_kinds(&connection, &intent.id).is_empty());
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
}

#[test]
fn s9_6_baseline_fails_closed_when_tracked_tree_contains_gitlink() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(Some(expected_build()));
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let connection = seeded_connection(&job);
    let prior = checkout(&runtime);
    runtime
        .git_fixture(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},submodule", prior),
        ])
        .unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "record gitlink"])
        .unwrap();
    let checkout = checkout(&runtime);
    let intent = intent(&job, &target);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();

    assert!(create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap_or_else(|error| {
        panic!(
            "gitlink worktree creation returned an error: {error}; {}",
            worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
        )
    })
    .is_none());
    assert!(!runtime_dir.join("baseline.json").exists());
    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"],
        "{}",
        worktree_diagnostic_context(&runtime, &target, &diagnostics, &doctor)
    );
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
    assert!(doctor.iter().any(|entry| {
        entry.kind == DoctorKind::WorktreeAddFailed
            && entry.detail.contains("tracked tree 含 gitlink")
            && entry.detail.contains("m3-wp5-r1-rulings (a)")
    }));
}

#[test]
fn s17f_k2_index_lock_keeps_intent_uncreated() {
    assert_k2_index_incomplete("index-lock");
}

#[test]
fn s17f_k2_index_tree_mismatch_keeps_intent_uncreated() {
    assert_k2_index_incomplete("index-tree-mismatch");
}

#[test]
fn s17f_k2_nonzero_index_stage_keeps_intent_uncreated() {
    assert_k2_index_incomplete("nonzero-stage");
}

fn assert_k2_index_incomplete(case: &str) {
    use std::io::Write;
    use std::process::Stdio;

    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    seed_intent(&connection, &intent);
    let checkout = checkout(&runtime);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    git.worktree_add(&target, &checkout, None).unwrap();
    let gitdir = fs::read_to_string(target.join(".git")).unwrap();
    let admin = PathBuf::from(gitdir.trim().strip_prefix("gitdir: ").unwrap());

    match case {
        "index-lock" => fs::write(admin.join("index.lock"), b"held by another writer").unwrap(),
        "index-tree-mismatch" => {
            fs::write(target.join("README.md"), "staged but not committed\n").unwrap();
            git.run_with_timeout_in_worktree(&target, ["add", "README.md"], Duration::from_secs(5))
                .unwrap();
        }
        "nonzero-stage" => {
            let blob = git
                .run_with_timeout_in_worktree(
                    &target,
                    ["rev-parse", "HEAD:README.md"],
                    Duration::from_secs(5),
                )
                .unwrap();
            let blob = String::from_utf8(blob.stdout).unwrap().trim().to_owned();
            let mut child = std::process::Command::new("git")
                .arg("-C")
                .arg(&target)
                .args(["update-index", "--index-info"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(
                child.stdin.as_mut().unwrap(),
                "0 {}\tREADME.md\n100644 {blob} 1\tREADME.md",
                "0".repeat(40)
            )
            .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "git update-index failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        _ => unreachable!(),
    }

    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();
    let result = create(
        &runtime,
        &connection,
        &job,
        &intent,
        &checkout,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();

    assert!(result.is_none(), "{case} must not be adopted as Created");
    assert_eq!(event_kinds(&connection, &intent.id), ["intended"]);
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
}

#[test]
fn s17f_2_reconcile_moves_only_orphans_under_worktree_root() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let main_head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let outside_active = runtime.root.path().join("user-worktree");
    common::worktree_cleanup::add_worktree(&runtime, &outside_active).unwrap();
    let outside_prunable = runtime.root.path().join("removed-user-worktree");
    common::worktree_cleanup::add_worktree(&runtime, &outside_prunable).unwrap();
    fs::remove_dir_all(&outside_prunable).unwrap();

    let managed_orphan =
        common::worktree_cleanup::managed_orphan(&runtime, "orphan-before").unwrap();
    let first_doctor =
        common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_010).unwrap();

    assert!(runtime.repo_dir.join("README.md").is_file());
    assert_eq!(
        git.head_commit(&runtime.repo_dir).unwrap().unwrap(),
        main_head
    );
    assert!(outside_active.join("README.md").is_file());
    assert!(
        first_doctor.iter().any(|entry| {
            entry.kind == DoctorKind::WorktreeKept
                && entry.detail.contains("管理範圍外的 worktree，未處理")
                && entry
                    .detail
                    .contains(&outside_active.to_string_lossy().to_string())
        }),
        "doctor entries: {first_doctor:?}"
    );
    assert!(first_doctor.iter().any(|entry| {
        entry.kind == DoctorKind::WorktreeKept
            && entry
                .detail
                .contains("管理範圍外有可清除的 worktree 紀錄，未執行 prune")
            && entry
                .detail
                .contains(&outside_prunable.to_string_lossy().to_string())
    }));
    let isolated_path = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.file_name().unwrap().to_string_lossy().ends_with("-1"))
        .expect("managed orphan was moved under isolation_root");
    assert!(isolated_path.join("README.md").is_file());
    assert!(!managed_orphan.exists());
    assert!(git
        .worktree_list()
        .unwrap()
        .iter()
        .any(|record| { record.prunable && record.path.contains("removed-user-worktree") }));
    assert!(git.worktree_list().unwrap().iter().any(|record| {
        thala_daemon::worktree::worktree_path_matches(&record.path, &outside_active)
            && !record.prunable
    }));

    // The operator removes the external stale record; the next round may prune managed metadata.
    git.worktree_prune().unwrap();
    let second_orphan = common::worktree_cleanup::managed_orphan(&runtime, "orphan-after").unwrap();
    let second_raw = common::worktree_cleanup::normalized(&second_orphan);
    let second_doctor =
        common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_011).unwrap();
    assert!(second_doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeIsolated));
    assert!(
        git.worktree_list()
            .unwrap()
            .iter()
            .all(|record| !record.path.contains("orphan-after")),
        "second orphan's stale Git metadata should be pruned: {second_raw}"
    );
    assert!(outside_active.join("README.md").is_file());
}

#[cfg(unix)]
#[test]
fn s17f_2_reconcile_keeps_unsafe_registered_symlink_path() {
    use std::os::unix::fs::symlink;

    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let root = PathBuf::from(&runtime.paths.worktree_root);
    let link = root
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join("1");
    let outside = runtime.root.path().join("outside");
    fs::create_dir_all(outside.join("nested")).unwrap();
    fs::write(outside.join("nested/keep.txt"), "outside data").unwrap();
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(&outside, &link).unwrap();
    let intent = intent(&job, &link);
    seed_intent(&connection, &intent);

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_020).unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(
        fs::read_to_string(outside.join("nested/keep.txt")).unwrap(),
        "outside data"
    );
    assert!(doctor.iter().any(|entry| {
        entry.kind == DoctorKind::WorktreeKept
            && entry
                .detail
                .contains("unsafe registered worktree path kept")
    }));
}

#[test]
fn s17f_2_unregistered_directory_reconcile_isolated_not_deleted() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let orphan = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join("loose-directory")
        .join("1");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(
        orphan.join("keep.txt"),
        "must remain available for diagnosis",
    )
    .unwrap();

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_030).unwrap();
    assert!(!orphan.exists());
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("keep.txt"))
        .find(|path| path.is_file())
        .expect("orphan directory is retained in isolation_root");
    assert_eq!(
        fs::read_to_string(isolated).unwrap(),
        "must remain available for diagnosis"
    );
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeIsolated));
}

#[test]
fn s17f_2_reconcile_keeps_registered_parent_component_path() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let outside = runtime
        .root
        .path()
        .join("outside")
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "outside data").unwrap();
    let root = PathBuf::from(&runtime.paths.worktree_root);
    let path = format!(
        "{}/../outside/{}/{}/{}",
        root.display(),
        job.claim,
        job.r#ref.job,
        job.r#ref.attempt
    );
    let mut intent = intent(&job, &outside);
    intent.path = path;
    seed_intent(&connection, &intent);

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_031).unwrap();
    assert!(outside.join("keep.txt").is_file());
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "outside data"
    );
    assert!(doctor.iter().any(|entry| {
        entry.kind == DoctorKind::WorktreeKept
            && entry
                .detail
                .contains("unsafe registered worktree path kept")
    }));
}

#[test]
fn s17f_2_reconcile_does_not_move_parent_of_four_component_registered_worktree() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let root = PathBuf::from(&runtime.paths.worktree_root);
    let path = root
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join("1")
        .join("nested");
    common::worktree_cleanup::add_worktree(&runtime, &path).unwrap();
    let intent = intent(&job, &path);
    seed_intent(&connection, &intent);

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_032).unwrap();

    assert!(
        path.join("README.md").is_file(),
        "the unsafe four-component registered worktree must remain in place"
    );
    assert!(
        fs::read_dir(&runtime.paths.isolation_root)
            .unwrap()
            .next()
            .is_none(),
        "reconcile must not move the three-component parent of the unsafe worktree"
    );
    assert!(doctor.iter().any(|entry| {
        entry.kind == DoctorKind::WorktreeKept
            && entry
                .detail
                .contains("unsafe registered worktree path kept")
    }));
    assert!(thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .iter()
        .any(|record| common::worktree_cleanup::same_worktree_path(&record.path, &path)));
}

#[test]
fn s17f_2_reconcile_keeps_everything_when_repo_is_inside_worktree_root() {
    for depth in [0_usize, 1, 4] {
        let runtime = TestRuntime::new().unwrap();
        let mut config = daemon_config(&runtime).unwrap();
        let original_repo = runtime.repo_dir.clone();
        let (managed_root, repo) = match depth {
            0 => (original_repo.clone(), original_repo.clone()),
            1 => (
                original_repo.parent().unwrap().to_path_buf(),
                original_repo.clone(),
            ),
            4 => {
                let root = runtime.root.path().join("managed-root");
                let repo = root.join("one/two/three/four");
                fs::create_dir_all(repo.parent().unwrap()).unwrap();
                fs::rename(&original_repo, &repo).unwrap();
                (root, repo)
            }
            _ => unreachable!(),
        };
        config.paths.worktree_root = managed_root.to_string_lossy().into_owned();
        config.repo_dir = repo.to_string_lossy().into_owned();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let before_files = filesystem_snapshot(&managed_root);
        let before_worktrees = GitCli::open(repo.clone()).unwrap().worktree_list().unwrap();

        let doctor =
            thala_daemon::worktree::worktree_reconcile(&config, &connection, 1_800_000_040);

        assert_eq!(
            filesystem_snapshot(&managed_root),
            before_files,
            "repo depth {depth}"
        );
        assert_eq!(
            GitCli::open(repo).unwrap().worktree_list().unwrap(),
            before_worktrees,
            "repo depth {depth}"
        );
        assert!(
            doctor.iter().any(|entry| {
                entry.kind == DoctorKind::WorktreeKept
                    && entry.detail.contains("repo_dir")
                    && entry.detail.contains("設定不合理")
            }),
            "repo depth {depth}: {doctor:?}"
        );
    }
}

#[test]
fn s17f_4_deleted_append_rechecks_output_retention_after_concurrent_acceptance() {
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    };
    use thala_domain::ids::Seq;

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let scenario_path = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["write_file"] = serde_json::json!("atomic-delete-output.txt");
    scenario["write_content"] = serde_json::json!("accepted after the first cleanup check\n");
    scenario["git_actions"] = serde_json::json!([
        ["add", "atomic-delete-output.txt"],
        ["commit", "--quiet", "-m", "atomic delete race output"]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-wp12b-cleanup", &job)
            .unwrap();
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());
    let worktree = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .worktrees
        .into_iter()
        .find(|record| record.intent.job == job.r#ref)
        .unwrap();
    let launch_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("launch.json");
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(launch_path).unwrap();
    let source_commit = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(Path::new(&worktree.intent.path))
        .unwrap()
        .unwrap();
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        "ri-wp12b-cleanup",
        "tree_exited",
    )
    .unwrap();
    common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("atomic-delete-not-retained"),
            claim: Some(job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: source_commit.clone(),
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("fixture output was not retained")
                    .unwrap(),
            },
            seq: Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();

    let checked = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &job.claim,
        "ri-wp12b-cleanup",
        1_800_000_050,
    )
    .unwrap();
    let checked_record = checked
        .worktrees
        .iter()
        .find(|record| record.intent.id == worktree.intent.id)
        .unwrap();
    let condition = thala_domain::worktree::worktree_condition_with_exit(&checked, checked_record);
    assert_eq!(
        thala_domain::worktree::worktree_cleanup(checked_record, &condition),
        thala_domain::worktree::WorktreeOutcome::Delete,
        "the first check can pass before a concurrent dispatch records a candidate input"
    );

    let identity = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .candidate_identity_of(
            &job.claim,
            &source_commit,
            launch.launch_commit.as_ref().unwrap(),
        )
        .unwrap();
    let CandidateIdentity::Git {
        tree,
        base,
        work_diff,
    } = identity
    else {
        panic!("fixture candidate identity is Git-backed");
    };
    let candidate_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let candidate = Candidate::new(
        job.claim.clone(),
        CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(job.r#ref.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(job.r#ref.clone()),
                None,
                Seq(u64::try_from(candidate_seq + 1).unwrap()),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    );
    thala_store::write::insert_candidate(&connection, &candidate).unwrap();

    let second_connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    let mut dispatched = job.clone();
    let next_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id != job.stage)
        .expect("plan has a second stage that can consume the candidate");
    dispatched.r#ref.job = "job-wp12b-late-candidate-reader".into();
    dispatched.stage = next_stage.id.clone();
    dispatched.persona = next_stage.persona;
    dispatched.input.candidate_input = Some(candidate.id.clone());
    dispatched.reservation = "reservation-wp12b-late-candidate-reader".into();
    dispatched.state = thala_domain::job::JobState::Ready;
    dispatched.last_runtime_envelope = None;
    dispatched.current = true;
    let budget = facts.budgets.first().unwrap();
    let reservation = dispatched.reservation.clone();
    let ledger_entry = |suffix: &str, kind| thala_domain::budget::LedgerEntry {
        id: format!("{suffix}-wp12b-late-candidate-reader").into(),
        budget: budget.id.clone(),
        reservation: reservation.clone(),
        kind,
        amount: thala_domain::budget::Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let late_dispatch = thala_store::write::DispatchRecord {
        job: dispatched,
        estimate: ledger_entry("estimate", thala_domain::budget::LedgerKind::Estimate),
        reserve: ledger_entry("reserve", thala_domain::budget::LedgerKind::Reserve),
    };
    assert_eq!(
        thala_store::write::dispatch_job(
            &second_connection,
            &late_dispatch,
            config.worktree_capacity.max(8),
            1_800_000_051,
        )
        .unwrap(),
        thala_store::write::DispatchOutcome::Dispatched,
        "the second connection dispatches a job that consumes the accepted output"
    );

    let outcome = thala_store::write::append_worktree_deleted_if_deletable(
        &connection,
        &worktree.intent.id,
        1_800_000_051,
    )
    .unwrap();
    assert_eq!(
        outcome,
        thala_domain::worktree::WorktreeOutcome::Keep {
            reasons: vec![
                thala_domain::worktree::WorktreeReason::OutputNotPreserved,
                thala_domain::worktree::WorktreeReason::StillReferenced,
            ]
        }
    );
    assert!(
        !event_kinds(&connection, &worktree.intent.id).contains(&"deleted".into()),
        "a concurrent dispatch that references the output keeps the worktree"
    );
}

#[cfg(debug_assertions)]
#[test]
fn s17f_4_deleted_pause_is_not_consumed_by_an_unrelated_fixture() {
    let _serial = DELETED_PAUSE_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_owner_runtime, owner_config, owner_connection, owner_job) =
        common::worktree_cleanup::ready_builder_fixture();
    let mut owner_wrappers = common::core_loop::launch_fake_ready_job(
        &owner_config,
        &owner_connection,
        "ri-wp12b-cleanup",
        &owner_job,
    )
    .unwrap();
    assert!(owner_wrappers.remove(0).wait().unwrap().success());
    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-wp12b-cleanup", &job)
            .unwrap();
    assert!(wrappers.remove(0).wait().unwrap().success());
    let worktree = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .worktrees
        .pop()
        .unwrap();
    let marker = runtime.root.path().join("unrelated.paused");
    let release = runtime.root.path().join("unrelated.release");
    let owner_id = thala_domain::ids::WorktreeId(format!(
        "{}@{}",
        owner_job.r#ref.job, owner_job.r#ref.attempt
    ));
    let hook = DeletedPauseHook::arm(owner_id.clone(), marker.clone(), release.clone()).unwrap();
    let thread = std::thread::spawn(move || {
        thala_store::write::append_worktree_deleted_if_deletable(
            &connection,
            &worktree.intent.id,
            1_800_000_052,
        )
    });
    // Event-driven: the unrelated writer either finishes (correct) or hits the pause marker
    // (regression). The long deadline only bounds a runaway; scheduling delay cannot fail it.
    let settled = common::poll_until(Duration::from_secs(60), || {
        thread.is_finished() || marker.exists()
    });
    let consumed = marker.exists();
    // Release and clear the one-shot hook on every path (also if an assertion below panics).
    drop(hook);
    let completed = thread.join().unwrap().is_ok();
    assert!(
        settled && completed && !consumed,
        "an unrelated database consumed the cleanup pause for {owner_id:?}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn s17f_4_deleted_pause_hook_guard_clears_unconsumed_hook_on_every_branch() {
    let _serial = DELETED_PAUSE_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    let id = thala_domain::ids::WorktreeId("guard-job@1".into());
    let marker = directory.path().join("guard.paused");
    let release = directory.path().join("guard.release");
    // Timeout branch: the owner call is skipped, so nothing ever consumes the hook.
    let hook = DeletedPauseHook::arm(id.clone(), marker.clone(), release.clone()).unwrap();
    assert!(
        thala_store::write::arm_worktree_deleted_pause_for_test(
            id.clone(),
            marker.clone(),
            release.clone()
        )
        .is_err(),
        "an armed hook must reject a second arm (precondition of the leak)"
    );
    drop(hook);
    assert!(release.is_file(), "the guard releases a paused writer");
    // Panic branch: the guard clears the hook while unwinding.
    let (panic_id, panic_marker, panic_release) = (id.clone(), marker.clone(), release.clone());
    let panicking = std::panic::catch_unwind(move || {
        let _hook = DeletedPauseHook::arm(panic_id, panic_marker, panic_release)
            .expect("the timeout branch left the hook armed");
        panic!("simulated assertion failure while armed");
    });
    assert!(panicking.is_err());
    // Both branches left no armed hook behind: arming again succeeds.
    let next = DeletedPauseHook::arm(id, marker, release)
        .expect("a later test must be able to arm after an unconsumed or panicking one");
    drop(next);
}

#[cfg(debug_assertions)]
#[test]
#[allow(unsafe_code)] // SQLite trace callback is test-only; lifetime is guarded below.
fn s17f_4_deleted_append_keeps_recheck_and_write_in_one_immediate_transaction() {
    let _serial = DELETED_PAUSE_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
        CandidateRefRecord, Lineage,
    };
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{OperationId, Seq};

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let scenario_path = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["write_file"] = serde_json::json!("atomic-lock-output.txt");
    scenario["write_content"] = serde_json::json!("candidate for transactional cleanup\n");
    scenario["git_actions"] = serde_json::json!([
        ["add", "atomic-lock-output.txt"],
        ["commit", "--quiet", "-m", "atomic lock output"]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-wp12b-cleanup", &job)
            .unwrap();
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());
    let worktree = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .worktrees
        .into_iter()
        .find(|record| record.intent.job == job.r#ref)
        .unwrap();
    let launch_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("launch.json");
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(launch_path).unwrap();
    let source_commit = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(Path::new(&worktree.intent.path))
        .unwrap()
        .unwrap();
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        "ri-wp12b-cleanup",
        "tree_exited",
    )
    .unwrap();
    common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("atomic-lock-not-retained"),
            claim: Some(job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: source_commit.clone(),
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("fixture output not retained")
                    .unwrap(),
            },
            seq: Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();

    let identity = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .candidate_identity_of(
            &job.claim,
            &source_commit,
            launch.launch_commit.as_ref().unwrap(),
        )
        .unwrap();
    let CandidateIdentity::Git {
        tree,
        base,
        work_diff,
    } = identity
    else {
        panic!("fixture candidate identity is Git-backed");
    };
    let candidate_tree = tree.clone();
    let candidate_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let candidate = Candidate::new(
        job.claim.clone(),
        CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(job.r#ref.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(job.r#ref.clone()),
                None,
                Seq(u64::try_from(candidate_seq + 1).unwrap()),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    );
    thala_store::write::insert_candidate(&connection, &candidate).unwrap();
    let operation_id = OperationId::from("op-wp12b-atomic-lock-candidate-ref");
    let operation = GitOperation {
        id: operation_id.clone(),
        claim: job.claim.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(candidate_tree)),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(u64::try_from(candidate_seq + 2).unwrap()),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &operation).unwrap();
    let ref_name = format!("refs/thala/candidates/{}/{}", job.claim, candidate.id);
    assert!(GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .update_ref_cas(&ref_name, &source_commit, None)
        .unwrap());
    thala_store::write::record_git_operation_result(
        &connection,
        &operation_id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(u64::try_from(candidate_seq + 3).unwrap()),
        },
    )
    .unwrap();
    thala_store::write::insert_candidate_ref(
        &connection,
        &CandidateRefRecord {
            claim: job.claim.clone(),
            candidate: candidate.id.clone(),
            ref_name,
            created_by: operation_id,
            recycled_by: None,
            retain_until_unix: None,
        },
    )
    .unwrap();

    let mut dispatched = job.clone();
    let next_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id != job.stage)
        .expect("plan has a second stage that can consume the candidate");
    dispatched.r#ref.job = "job-wp12b-atomic-lock-reader".into();
    dispatched.stage = next_stage.id.clone();
    dispatched.persona = next_stage.persona;
    dispatched.input.candidate_input = Some(candidate.id.clone());
    dispatched.reservation = "reservation-wp12b-atomic-lock-reader".into();
    dispatched.state = thala_domain::job::JobState::Ready;
    dispatched.last_runtime_envelope = None;
    dispatched.current = true;
    let reservation = dispatched.reservation.clone();
    let budget = facts.budgets.first().unwrap();
    let ledger_entry = |suffix: &str, kind| thala_domain::budget::LedgerEntry {
        id: format!("{suffix}-wp12b-atomic-lock-reader").into(),
        budget: budget.id.clone(),
        reservation: reservation.clone(),
        kind,
        amount: thala_domain::budget::Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let late_job_id = dispatched.r#ref.job.as_ref().to_owned();
    let late_job_attempt = dispatched.r#ref.attempt;
    let late_dispatch = thala_store::write::DispatchRecord {
        job: dispatched,
        estimate: ledger_entry("estimate", thala_domain::budget::LedgerKind::Estimate),
        reserve: ledger_entry("reserve", thala_domain::budget::LedgerKind::Reserve),
    };
    let second_connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();

    let pause_dir = runtime.root.path().join("deleted-transaction-pause");
    fs::create_dir_all(&pause_dir).unwrap();
    let marker = pause_dir.join("checked.paused");
    let release = pause_dir.join("checked.release");
    let _pause_hook =
        DeletedPauseHook::arm(worktree.intent.id.clone(), marker.clone(), release.clone()).unwrap();

    let worktree_id = worktree.intent.id.clone();
    let delete_thread = std::thread::spawn(move || {
        let outcome = thala_store::write::append_worktree_deleted_if_deletable(
            &connection,
            &worktree_id,
            1_800_000_052,
        );
        (connection, outcome)
    });
    assert!(common::poll_until(Duration::from_secs(10), || marker.is_file()));
    let paused = thala_store::write::worktree_deleted_observation_for_test(&worktree.intent.id)
        .expect("cleanup records its pause observation before the marker is written");
    assert!(
        paused.in_transaction_at_pause,
        "cleanup must hold its Deleted transaction (not autocommit) at the recheck pause"
    );
    // 清理持有寫鎖並停在 recheck 之後、Deleted 寫入之前。第二連線的 dispatch 必須在寫鎖上等待，
    // 直到 Deleted 提交後才派工；這裡不拆開 recheck 與 Deleted 的原子交易。
    second_connection.busy_timeout(Duration::ZERO).unwrap();
    let competing_begin = second_connection.execute_batch("BEGIN IMMEDIATE");
    if competing_begin.is_ok() {
        second_connection.execute_batch("ROLLBACK").unwrap();
    }
    assert!(
        matches!(
            competing_begin,
            Err(rusqlite::Error::SqliteFailure(ref code, _))
                if matches!(
                    code.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        ),
        "a second writer cannot begin while the cleanup recheck is paused; got {competing_begin:?}"
    );

    // Observe the actual dispatch's first SQLite BUSY, not a scheduler delay.
    // The store retries a zero-timeout BEGIN and exposes its thread-local busy
    // count. SQLite's next statement trace runs on that same dispatch thread.
    struct BusySignal<'a> {
        connection: &'a rusqlite::Connection,
        sender: Box<std::sync::mpsc::SyncSender<()>>,
    }
    impl Drop for BusySignal<'_> {
        fn drop(&mut self) {
            // SAFETY: this connection is exclusively used by this thread. Remove
            // the callback before its boxed context is dropped, also on unwind.
            unsafe {
                rusqlite::ffi::sqlite3_trace_v2(
                    self.connection.handle(),
                    0,
                    None,
                    std::ptr::null_mut(),
                );
            }
        }
    }
    unsafe extern "C" fn notify_busy(
        _: std::ffi::c_uint,
        context: *mut std::ffi::c_void,
        _: *mut std::ffi::c_void,
        _: *mut std::ffi::c_void,
    ) -> std::ffi::c_int {
        if thala_store::write::thread_tx_trace_for_test().busy_waits > 0 {
            // SAFETY: BusySignal owns this context for the callback's lifetime.
            let sender = unsafe { &*context.cast::<std::sync::mpsc::SyncSender<()>>() };
            let _ = sender.try_send(());
        }
        0
    }
    let (busy_tx, busy_rx) = std::sync::mpsc::sync_channel(1);
    let dispatch_finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dispatch_finished_on_thread = std::sync::Arc::clone(&dispatch_finished);
    let worker_capacity = config.worktree_capacity.max(8);
    let dispatch_thread = std::thread::spawn(move || {
        let signal = BusySignal {
            connection: &second_connection,
            sender: Box::new(busy_tx),
        };
        // SAFETY: the boxed sender is stable and the guard unregisters the
        // callback before the context or connection can be destroyed.
        let registered = unsafe {
            rusqlite::ffi::sqlite3_trace_v2(
                second_connection.handle(),
                rusqlite::ffi::SQLITE_TRACE_STMT as u32,
                Some(notify_busy),
                (&*signal.sender as *const std::sync::mpsc::SyncSender<()>)
                    .cast_mut()
                    .cast(),
            )
        };
        assert_eq!(registered, rusqlite::ffi::SQLITE_OK);
        let outcome = thala_store::write::dispatch_job(
            &second_connection,
            &late_dispatch,
            worker_capacity,
            1_800_000_053,
        );
        dispatch_finished_on_thread.store(true, std::sync::atomic::Ordering::SeqCst);
        let trace = thala_store::write::thread_tx_trace_for_test();
        drop(signal);
        (second_connection, outcome, trace)
    });
    busy_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("late dispatch did not reach SQLite BUSY while cleanup was paused");
    assert!(
        !dispatch_finished.load(std::sync::atomic::Ordering::SeqCst),
        "the late dispatch must wait on the write lock while cleanup holds it"
    );
    assert!(
        !dispatch_thread.is_finished(),
        "the late dispatch thread must still be blocked on the write lock"
    );

    fs::write(&release, b"release").unwrap();
    let (connection, outcome) = delete_thread.join().unwrap();
    // 暫停點之後到 Deleted 寫入之前，清理執行緒不得再 BEGIN 或 COMMIT（複查與 Deleted 同一交易）。
    let done = thala_store::write::worktree_deleted_observation_for_test(&worktree.intent.id)
        .expect("cleanup records the Deleted write boundary");
    let deleted_write = done
        .at_deleted_write
        .expect("Deleted write was reached after the pause");
    assert_eq!(
        (deleted_write.begins, deleted_write.commits),
        (paused.at_pause.begins, paused.at_pause.commits),
        "no BEGIN or COMMIT may run between the recheck pause and the Deleted write"
    );
    assert_eq!(
        outcome.unwrap(),
        thala_domain::worktree::WorktreeOutcome::Delete
    );
    assert!(event_kinds(&connection, &worktree.intent.id).contains(&"deleted".into()));
    let (second_connection, dispatch_outcome, dispatch_trace) = dispatch_thread.join().unwrap();
    assert!(
        dispatch_trace.busy_waits >= 1,
        "the late dispatch must have hit the cleanup's write lock (SQLite busy callbacks)"
    );
    assert_eq!(
        dispatch_outcome.unwrap(),
        thala_store::write::DispatchOutcome::Dispatched
    );
    assert!(dispatch_finished.load(std::sync::atomic::Ordering::SeqCst));
    // 派工的 job 列必須在 Deleted 事件之後建立（seq 大於 Deleted 的 seq）。
    let deleted_seq: i64 = connection
        .query_row(
            "SELECT seq FROM worktree_events WHERE worktree_id = ?1 AND kind = 'deleted'",
            [worktree.intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let dispatched_seq: i64 = second_connection
        .query_row(
            "SELECT created_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![late_job_id.as_str(), late_job_attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        dispatched_seq > deleted_seq,
        "late job seq {dispatched_seq} must follow the Deleted seq {deleted_seq}"
    );
}

#[test]
fn s17f_2_reconcile_keeps_registered_two_component_worktree_path() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref());
    common::worktree_cleanup::add_worktree(&runtime, &path).unwrap();
    let intent = intent(&job, &path);
    seed_intent(&connection, &intent);

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_033).unwrap();

    assert!(path.join("README.md").is_file());
    assert!(fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .next()
        .is_none());
    assert!(doctor.iter().any(|entry| {
        entry.kind == DoctorKind::WorktreeKept
            && entry
                .detail
                .contains("unsafe registered worktree path kept")
    }));
}

#[test]
fn s17f_6_cleanup_zero_after_real_claim_close() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let checkout = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    git.worktree_add(&path, &checkout, None).unwrap();
    let branch = format!("thala/{}/build/1", job.claim);
    let temporary_ref = format!("refs/thala/ship/{}/cleanup-fixture", job.claim);
    git.run_with_timeout(
        [
            "update-ref",
            &format!("refs/heads/{branch}"),
            checkout.as_ref(),
        ],
        Duration::from_secs(5),
    )
    .unwrap();
    git.run_with_timeout(
        ["update-ref", &temporary_ref, checkout.as_ref()],
        Duration::from_secs(5),
    )
    .unwrap();
    let intent = thala_domain::worktree::WorktreeIntent {
        id: thala_domain::ids::WorktreeId(format!("{}@{}", job.r#ref.job, job.r#ref.attempt)),
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        path: path.to_string_lossy().replace('\\', "/"),
        branch: Some(thala_domain::ids::BranchName::from(branch.clone())),
        temp_ref: Some(temporary_ref.clone()),
    };
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("cleanup-zero-not-retained"),
            claim: Some(job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: checkout,
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("cleanup fixture has no output")
                    .unwrap(),
            },
            seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted,
    )
    .unwrap();
    thala_store::write::cancel_claim(&connection, &job.claim, "cleanup fixture", 1_800_000_300, 0)
        .unwrap();

    let first_doctor =
        common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_301).unwrap();
    assert!(!path.exists());
    assert!(first_doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::LocalBranchResidual));

    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-cleanup-zero-test",
        1_800_000_302,
    )
    .unwrap();
    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_303).unwrap();
    assert!(!git
        .local_branches(&format!("thala/{}/", job.claim))
        .unwrap()
        .iter()
        .any(|reference| reference.as_ref() == branch));
    assert!(git
        .for_each_ref(&format!("refs/thala/ship/{}/", job.claim))
        .unwrap()
        .is_empty());
    assert!(!doctor.iter().any(|entry| {
        matches!(
            entry.kind,
            DoctorKind::WorktreeKept
                | DoctorKind::LocalBranchResidual
                | DoctorKind::TemporaryRefResidual
        )
    }));

    let events = {
        let mut statement = connection
            .prepare("SELECT seq, kind FROM worktree_events WHERE worktree_id = ?1 ORDER BY seq")
            .unwrap();
        statement
            .query_map([intent.id.0.as_str()], |row| {
                let seq: i64 = row.get(0)?;
                let kind: String = row.get(1)?;
                Ok((seq, kind))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }
    .into_iter()
    .map(|(seq, kind)| {
        let event = match kind.as_str() {
            "intended" => thala_domain::worktree::WorktreeEvent::Intended,
            "created" => thala_domain::worktree::WorktreeEvent::Created,
            "deleted" => thala_domain::worktree::WorktreeEvent::Deleted,
            other => panic!("unexpected worktree event {other}"),
        };
        (thala_domain::ids::Seq(u64::try_from(seq).unwrap()), event)
    })
    .collect();
    let worktree_facts = thala_domain::worktree::WorktreeFacts {
        worktrees: vec![thala_domain::worktree::WorktreeRecord { intent, events }],
        local_branches: git
            .local_branches(&format!("thala/{}/", job.claim))
            .unwrap()
            .into_iter()
            .collect(),
        temporary_refs: git
            .for_each_ref(&format!("refs/thala/ship/{}/", job.claim))
            .unwrap()
            .into_iter()
            .map(|(reference, _)| reference)
            .collect(),
    };
    assert_eq!(
        thala_domain::worktree::cleanup_zero(&worktree_facts),
        Ok(())
    );

    cleanup_zero_after_real_builder_reviewer_gate_flow();
}

fn cleanup_zero_after_real_builder_reviewer_gate_flow() {
    use std::thread;
    use std::time::Instant;
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::Seq;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let (runtime, mut config, connection, builder) =
        common::worktree_cleanup::ready_builder_cargo_fixture();
    config.tick_interval_ms = 10;
    config.worktree_capacity = 4;

    let facts = thala_store::facts::load_claim_facts(&connection, &builder.claim).unwrap();
    let reviewer_model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "claude")
        .cloned()
        .expect("fixture authorizes a distinct Claude reviewer model");
    let capability = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .expect("builder fixture has a Codex capability snapshot");
    let SnapshotBody::AgentCapability {
        mut available,
        mut discovered,
    } = capability.body.clone()
    else {
        panic!("agent capability snapshot has its declared body");
    };
    if !available.iter().any(|model| model == &reviewer_model) {
        available.push(reviewer_model.clone());
    }
    discovered.retain(|record| record.harness != HarnessKind::Claude);
    discovered.push(DiscoveryRecord {
        harness: HarnessKind::Claude,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-claude".into()),
        available_models: vec![reviewer_model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time is after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    });
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
        SnapshotBody::AgentCapability {
            available: available
                .into_iter()
                .map(|model| AgentModel {
                    harness: model.harness,
                    model: model.model,
                })
                .collect(),
            discovered,
        },
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &snapshot).unwrap();

    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("builder fixture has an injected fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["paid_call"] = serde_json::json!(false);
    scenario["harness_from_executable"] = serde_json::json!(true);
    scenario["model_by_harness"] = serde_json::json!({
        "codex": builder.agent_model.model,
        "claude": reviewer_model.model
    });
    scenario["claude_assistant_identity"] = serde_json::json!(true);
    // WP12b r9：未設 exec_count_dir 時 helper 退回全域 THALA_FAKE_EXEC_COUNT（builder＋reviewer 共計 2），
    // 會把兩個不同 attempt 誤判為同一 attempt 重跑；改為每 job attempt 計數。
    scenario["exec_count_dir"] = serde_json::json!(runtime.root.path().join("exec-counts"));
    scenario["payload_by_harness"] = serde_json::json!({"codex": {}, "claude": {"findings": []}});
    scenario["write_file_by_harness"] = serde_json::json!({"codex": "wp12b-cleanup-output.txt"});
    scenario["write_content_by_harness"] =
        serde_json::json!({"codex": "builder candidate for Cleanup Zero\n"});
    scenario["git_actions_by_harness"] = serde_json::json!({
        "codex": [
            ["add", "wp12b-cleanup-output.txt"],
            ["commit", "--quiet", "-m", "builder candidate for Cleanup Zero"],
            ["commit", "--allow-empty", "--quiet", "-m", "second builder commit"]
        ]
    });
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config)
        .expect("start real daemon with its guarded real Core child");
    let collect_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let collected = connection
            .query_row(
                "SELECT count(DISTINCT stage_id) FROM jobs
                 WHERE claim_id = ?1 AND stage_id IN ('build', 'review', 'unit-gate')
                   AND terminal_collected = 1",
                [builder.claim.as_ref()],
                |row| row.get::<_, i64>(0),
            )
            .is_ok_and(|count| count == 3);
        if collected {
            break;
        }
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!(
                "real daemon exited before collecting builder, reviewer, and local gate jobs: {status}; {}",
                common::daemon::stderr_text(&daemon)
            );
        }
        if Instant::now() >= collect_deadline {
            let jobs = connection
                .prepare(
                    "SELECT job_id, attempt, stage_id, state, is_current, terminal_collected, pid, generation
                     FROM jobs WHERE claim_id = ?1 ORDER BY created_seq",
                )
                .unwrap()
                .query_map([builder.claim.as_ref()], |row| {
                    Ok(format!(
                        "job={} attempt={} stage={} state={} current={} collected={} pid={:?} generation={}",
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, Option<i64>>(6)?,
                        row.get::<_, i64>(7)?,
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            let core_stderr = fs::read_dir(runtime.root.path())
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with("core-stderr-"))
                })
                .map(|path| {
                    format!(
                        "{}:\n{}",
                        path.display(),
                        fs::read_to_string(&path).unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>();
            panic!(
                "real daemon/Core did not collect builder, reviewer, and local gate jobs\n\
                 jobs: {jobs:#?}\ncore stderr: {core_stderr:#?}\ndaemon stderr: {}",
                common::daemon::stderr_text(&daemon)
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    let flow_facts = thala_store::facts::load_claim_facts(&connection, &builder.claim).unwrap();
    let job_refs = flow_facts
        .jobs
        .iter()
        .map(|job| job.r#ref.clone())
        .collect::<Vec<_>>();
    assert!(flow_facts.candidates.iter().any(|candidate| {
        matches!(
            candidate.lineage.origin,
            thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                if flow_facts.jobs.iter().any(|job| job.r#ref == *origin && job.stage.as_ref() == "build")
        ) && candidate.accepted.is_some()
    }));
    let unit_gate_attempts = flow_facts
        .jobs
        .iter()
        .filter(|job| job.stage.as_ref() == "unit-gate")
        .map(|job| job.r#ref.attempt)
        .collect::<Vec<_>>();
    assert_eq!(
        unit_gate_attempts,
        vec![1],
        "unit gate must pass on attempt 1 without a SemanticRepair attempt 2"
    );
    let plan = flow_facts.plan.as_ref().expect("flow facts carry the plan");
    let unit_gate_stage = plan
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "unit-gate")
        .expect("plan has the unit-gate stage");
    let unit_gate_id = unit_gate_stage
        .outputs
        .iter()
        .find_map(|output| match output {
            thala_domain::plan::StageOutput::Evidence { gate } => Some(gate.clone()),
            _ => None,
        })
        .expect("unit-gate stage produces gate evidence");
    let unit_gate_identity = flow_facts
        .gates
        .iter()
        .find(|gate| gate.id == unit_gate_id)
        .expect("unit gate record")
        .identity();
    let unit_gate_attempt_one = flow_facts
        .jobs
        .iter()
        .find(|job| job.stage.as_ref() == "unit-gate" && job.r#ref.attempt == 1)
        .expect("unit-gate attempt 1 job")
        .r#ref
        .clone();
    assert!(
        flow_facts.evidence.iter().any(|evidence| {
            evidence.accepted
                && evidence.verdict == thala_domain::evidence::EvidenceVerdict::Pass
                && evidence.origin == unit_gate_attempt_one
                && matches!(
                    &evidence.producer,
                    thala_domain::evidence::EvidenceProducer::Gate { identity }
                        if *identity == unit_gate_identity
                )
        }),
        "unit-gate attempt 1 must leave an accepted Pass gate evidence for the unit gate identity"
    );
    let review_criteria = plan
        .acceptance_mapping
        .iter()
        .filter(|(_, producer)| {
            matches!(
                producer,
                thala_domain::plan::AcceptanceProducer::Stage(stage) if stage.as_ref() == "review"
            )
        })
        .map(|(criterion, _)| criterion.clone())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        !review_criteria.is_empty(),
        "plan maps acceptance criteria to the review stage"
    );
    assert!(
        flow_facts.evidence.iter().any(|evidence| {
            evidence.accepted
                && evidence.verdict == thala_domain::evidence::EvidenceVerdict::Pass
                && matches!(
                    evidence.producer,
                    thala_domain::evidence::EvidenceProducer::Reviewer { .. }
                )
                && evidence.criteria == review_criteria
        }),
        "reviewer must leave an accepted Pass evidence covering exactly the review stage criteria"
    );
    let produced_commits = flow_facts
        .git_operations
        .iter()
        .filter(|operation| {
            operation.kind == thala_domain::git_operation::GitOperationKind::CreateCandidateRef
                && operation.result.is_some()
        })
        .filter_map(|operation| operation.expected_source.clone())
        .collect::<Vec<_>>();

    thala_store::write::cancel_claim(
        &connection,
        &builder.claim,
        "WP12b builder reviewer gate Cleanup Zero fixture",
        1_800_000_010,
        0,
    )
    .unwrap();
    let cleanup_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let cleanup_zero = thala_store::facts::load_claim_facts(&connection, &builder.claim)
            .ok()
            .is_some_and(|facts| {
                let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
                let local_branches = git
                    .local_branches(&format!("thala/{}/", builder.claim))
                    .unwrap()
                    .into_iter()
                    .collect();
                let temporary_refs = git
                    .for_each_ref(&format!("refs/thala/ship/{}/", builder.claim))
                    .unwrap()
                    .into_iter()
                    .map(|(reference, _)| reference)
                    .collect();
                thala_domain::worktree::cleanup_zero(&thala_domain::worktree::WorktreeFacts {
                    worktrees: facts.worktrees,
                    local_branches,
                    temporary_refs,
                }) == Ok(())
            });
        if cleanup_zero {
            break;
        }
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!(
                "real daemon exited before reaching Cleanup Zero: {status}; {}",
                common::daemon::stderr_text(&daemon)
            );
        }
        assert!(
            Instant::now() < cleanup_deadline,
            "daemon startup/tick worktree_reconcile did not reach Cleanup Zero after close"
        );
        thread::sleep(Duration::from_millis(10));
    }
    drop(daemon);
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &builder.claim,
        &job_refs,
        &produced_commits,
        &[],
    );
}

#[test]
fn fake_harness_scenario_selects_role_by_executable_for_builder_and_reviewer() {
    use std::process::Command;

    let runtime = common::TestRuntime::new().unwrap();
    let scenario_path = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "harness_from_executable": true,
            "model_by_harness": {
                "codex": "codex-test-model",
                "claude": "claude-test-model"
            },
            "payload_by_harness": {
                "codex": {"builder": true},
                "claude": {"findings": []}
            }
        }))
        .unwrap();
    for (harness, configured, expected_harness, args, expected_payload, expected_model) in [
        (
            thala_domain::agent::HarnessKind::Codex,
            "claude",
            "codex",
            vec!["exec", "builder fixture"],
            serde_json::json!({"builder": true}),
            "codex-test-model",
        ),
        (
            thala_domain::agent::HarnessKind::Claude,
            "codex",
            "claude",
            vec!["-p", "review fixture"],
            serde_json::json!({"findings": []}),
            "claude-test-model",
        ),
    ] {
        let job_home = runtime.root.path().join(format!("{harness:?}-job-home"));
        fs::create_dir_all(&job_home).unwrap();
        let executable = runtime.harness_executables.get(&harness).unwrap();
        let status = Command::new(executable)
            .args(args)
            .env_clear()
            .env("THALA_FAKE_AS", configured)
            .env("THALA_FAKE_SCENARIO", &scenario_path)
            .env("HOME", &job_home)
            .env("USERPROFILE", &job_home)
            .status()
            .unwrap();
        assert!(status.success());
        let payload: serde_json::Value =
            serde_json::from_slice(&fs::read(job_home.join("payload.json")).unwrap()).unwrap();
        assert_eq!(payload["observed_agent_model"]["harness"], expected_harness);
        assert_eq!(
            payload["observed_agent_model"]["model"],
            serde_json::json!(expected_model)
        );
        for (key, value) in expected_payload.as_object().unwrap() {
            assert_eq!(&payload[key], value);
        }
    }
}

#[test]
fn s17f_4_cleanup_failure_history_is_not_current_doctor_state() {
    let job = job(None);
    let connection = seeded_connection(&job);
    let worktree_id = thala_domain::ids::WorktreeId("cleanup-history@1".into());
    connection
        .execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq, deleted_seq)
             VALUES (?1, ?2, ?3, ?4, '/tmp/cleanup-history', NULL, NULL, 3, 4)",
            rusqlite::params![
                worktree_id.0,
                job.r#ref.job.as_ref(),
                job.r#ref.attempt,
                job.claim.as_ref()
            ],
        )
        .unwrap();
    thala_store::write::record_worktree_cleanup_failed(
        &connection,
        &worktree_id,
        "injected remove failure",
    )
    .unwrap();

    let failure_events: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktree_events WHERE worktree_id = ?1 AND kind = 'cleanup_failed'",
            [worktree_id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        failure_events, 0,
        "Deleted records cannot gain CleanupFailed"
    );
    let doctor = thala_store::facts::load_doctor_facts(&connection).unwrap();
    assert!(
        !doctor
            .entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed),
        "historical failure rows must not be presented as a current daemon doctor condition"
    );
}

#[test]
fn s17f_4_remove_failure_after_deleted_is_retried_after_restart() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let checkout = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &checkout, None).unwrap();

    let mut intent = intent(&job, &path);
    intent.branch = None;
    seed_intent(&connection, &intent);
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("cleanup-retry-not-retained"),
            claim: Some(job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: checkout,
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("cleanup fixture has no output")
                    .unwrap(),
            },
            seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted,
    )
    .unwrap();

    #[cfg(unix)]
    let original_parent_mode = {
        use std::os::unix::fs::PermissionsExt;
        let parent = path.parent().unwrap();
        let mode = fs::metadata(parent).unwrap().permissions().mode();
        fs::set_permissions(parent, fs::Permissions::from_mode(mode & !0o222)).unwrap();
        mode
    };
    #[cfg(windows)]
    let locked_file = {
        use std::os::windows::fs::OpenOptionsExt;
        let file_path = path.join("cleanup-lock.bin");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(file_path)
            .unwrap()
    };

    let mut first_daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    loop {
        let failures: i64 = connection
            .query_row(
                "SELECT count(*) FROM worktree_cleanup_failures WHERE worktree_id = ?1",
                [intent.id.0.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        if failures == 1 {
            break;
        }
        if let Some(status) = first_daemon.try_wait().unwrap() {
            panic!("daemon exited before recording the remove failure: {status}");
        }
        std::thread::yield_now();
    }
    assert!(
        path.exists(),
        "failed remove retains the worktree directory"
    );
    if first_daemon.try_wait().unwrap().is_none() {
        first_daemon.kill().unwrap();
    }
    let _ = first_daemon.wait().unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            path.parent().unwrap(),
            fs::Permissions::from_mode(original_parent_mode),
        )
        .unwrap();
    }
    #[cfg(windows)]
    drop(locked_file);
    assert!(!event_kinds(&connection, &intent.id).contains(&"cleanup_failed".into()));
    assert!(!thala_store::facts::load_doctor_facts(&connection)
        .unwrap()
        .entries
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed));

    let mut restarted = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    while path.exists() {
        if let Some(status) = restarted.try_wait().unwrap() {
            use std::io::Read;
            let mut stderr = String::new();
            if let Some(mut stream) = restarted.stderr.take() {
                let _ = stream.read_to_string(&mut stderr);
            }
            let failure_count: i64 = connection
                .query_row(
                    "SELECT count(*) FROM worktree_cleanup_failures WHERE worktree_id = ?1",
                    [intent.id.0.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            let failures: Vec<String> = connection
                .prepare(
                    "SELECT reason FROM worktree_cleanup_failures WHERE worktree_id = ?1 ORDER BY attempt_no",
                )
                .unwrap()
                .query_map([intent.id.0.as_str()], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            panic!(
                "restarted daemon exited before retrying removal: {status}: {stderr}; cleanup failures={failure_count} {failures:?}; events={:?}",
                event_kinds(&connection, &intent.id),
            );
        }
        std::thread::yield_now();
    }
    if restarted.try_wait().unwrap().is_none() {
        restarted.kill().unwrap();
    }
    let _ = restarted.wait().unwrap();
    assert!(
        !path.exists(),
        "daemon restart completes the worktree removal"
    );
    assert!(!thala_store::facts::load_doctor_facts(&connection)
        .unwrap()
        .entries
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed));
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        &[],
        &[],
    );
}

#[test]
fn s17f_4_removed_worktree_directory_clears_current_doctor_but_keeps_failure_history() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let checkout = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &checkout, None).unwrap();

    let mut intent = intent(&job, &path);
    intent.branch = None;
    seed_intent(&connection, &intent);
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("cleanup-doctor-not-retained"),
            claim: Some(job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: checkout,
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("doctor fixture has no output")
                    .unwrap(),
            },
            seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted,
    )
    .unwrap();

    #[cfg(unix)]
    let original_parent_mode = {
        use std::os::unix::fs::PermissionsExt;
        let parent = path.parent().unwrap();
        let mode = fs::metadata(parent).unwrap().permissions().mode();
        fs::set_permissions(parent, fs::Permissions::from_mode(mode & !0o222)).unwrap();
        mode
    };
    #[cfg(windows)]
    let locked_file = {
        use std::os::windows::fs::OpenOptionsExt;
        let file_path = path.join("doctor-lock.bin");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(file_path)
            .unwrap()
    };

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let doctor_path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            fs::read(&doctor_path)
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<Vec<thala_domain::projection::DoctorEntry>>(&bytes)
                        .ok()
                })
                .is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed)
                })
        }),
        "the daemon doctor snapshot reports the injected remove failure"
    );
    let failure_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktree_cleanup_failures WHERE worktree_id = ?1",
            [intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(failure_count, 1);
    daemon.kill().unwrap();
    assert!(common::poll_until(Duration::from_secs(5), || {
        daemon.try_wait().unwrap().is_some()
    }));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            path.parent().unwrap(),
            fs::Permissions::from_mode(original_parent_mode),
        )
        .unwrap();
    }
    #[cfg(windows)]
    drop(locked_file);
    fs::remove_dir_all(&path).unwrap();

    let mut restarted = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            fs::read(&doctor_path)
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<Vec<thala_domain::projection::DoctorEntry>>(&bytes)
                        .ok()
                })
                .is_some_and(|entries| {
                    !entries
                        .iter()
                        .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed)
                })
        }),
        "the current daemon doctor snapshot drops the failure after the directory is removed"
    );
    let failure_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktree_cleanup_failures WHERE worktree_id = ?1",
            [intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(failure_count, 1, "cleanup failure history remains durable");
    restarted.kill().unwrap();
    assert!(common::poll_until(Duration::from_secs(5), || {
        restarted.try_wait().unwrap().is_some()
    }));
}

#[test]
fn s17f_delete_branch_retries_with_new_operation_after_ref_lock_is_released() {
    let (runtime, config, connection, job, branch, commit, lock_path) =
        deleted_branch_cleanup_fixture("retry-same-core");
    fs::write(&lock_path, b"hold ref lock").unwrap();

    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-wp12b-cleanup",
        1_800_000_060,
    )
    .unwrap();
    let first = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let first_attempt = first
        .git_operations
        .iter()
        .find(|operation| {
            operation.kind == thala_domain::git_operation::GitOperationKind::DeleteBranch
        })
        .unwrap();
    assert!(matches!(
        first_attempt.result,
        Some(thala_domain::git_operation::GitOperationResult::Failed {
            failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected { .. },
            ..
        })
    ));
    assert!(GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .for_each_ref(&format!("refs/heads/{branch}"))
        .unwrap()
        .iter()
        .any(|(_, actual)| actual == &commit));

    fs::remove_file(lock_path).unwrap();
    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-wp12b-cleanup",
        1_800_000_061,
    )
    .unwrap();
    let retried = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let attempts = retried
        .git_operations
        .iter()
        .filter(|operation| {
            operation.kind == thala_domain::git_operation::GitOperationKind::DeleteBranch
        })
        .collect::<Vec<_>>();
    assert_eq!(attempts.len(), 2, "retry uses a fresh GitOperation");
    assert_ne!(attempts[0].id, attempts[1].id);
    assert_eq!(attempts[0].expected_target.as_ref().unwrap().commit, commit);
    assert_eq!(attempts[1].expected_target.as_ref().unwrap().commit, commit);
    assert!(matches!(
        attempts[1].result,
        Some(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
    ));
    assert!(GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .for_each_ref(&format!("refs/heads/{branch}"))
        .unwrap()
        .is_empty());
}

#[test]
fn s17f_delete_branch_retry_recovers_after_core_restart() {
    let (runtime, config, connection, job, branch, commit, lock_path) =
        deleted_branch_cleanup_fixture("retry-after-restart");
    fs::write(&lock_path, b"hold ref lock").unwrap();
    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-wp12b-cleanup",
        1_800_000_062,
    )
    .unwrap();
    fs::remove_file(lock_path).unwrap();

    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-wp12b-cleanup-restarted",
        1_800_000_063,
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let attempts = facts
        .git_operations
        .iter()
        .filter(|operation| {
            operation.kind == thala_domain::git_operation::GitOperationKind::DeleteBranch
        })
        .collect::<Vec<_>>();
    assert_eq!(attempts.len(), 2, "restart retries with a new operation");
    assert_eq!(
        attempts[0].expected_target.as_ref().unwrap().commit,
        attempts[1].expected_target.as_ref().unwrap().commit
    );
    assert!(matches!(
        attempts[1].result,
        Some(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
    ));
    assert!(GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .for_each_ref(&format!("refs/heads/{branch}"))
        .unwrap()
        .is_empty());
    assert_eq!(attempts[0].expected_target.as_ref().unwrap().commit, commit);
}

#[test]
fn s17f_delete_branch_permanent_ref_conflict_is_not_retried_and_reports_residual() {
    use thala_domain::git_operation::{GitOperation, GitOperationFailure, GitOperationKind};
    use thala_domain::ids::{OperationId, Seq};
    use thala_domain::ports::GitHistoryPort;
    use thala_domain::ship_candidate::TargetTip;

    let (runtime, config, connection, job, branch, expected_commit, _) =
        deleted_branch_cleanup_fixture("permanent-ref-conflict");
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let expected_tree = git.tree_of(&expected_commit).unwrap();
    let alternate_commit = git
        .run_with_timeout(
            [
                "commit-tree",
                expected_tree.as_ref(),
                "-p",
                expected_commit.as_ref(),
                "-m",
                "unexpected local branch update",
            ],
            Duration::from_secs(10),
        )
        .unwrap();
    let alternate_commit = String::from_utf8(alternate_commit.stdout)
        .unwrap()
        .trim()
        .to_owned();
    let ref_name = format!("refs/heads/{branch}");
    git.run_with_timeout(
        [
            "update-ref",
            &ref_name,
            &alternate_commit,
            expected_commit.as_ref(),
        ],
        Duration::from_secs(10),
    )
    .unwrap();

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let operation = GitOperation {
        id: OperationId::from("s17f-permanent-delete-branch-conflict"),
        claim: job.claim.clone(),
        kind: GitOperationKind::DeleteBranch,
        expected_source: None,
        expected_target: Some(TargetTip {
            repo: facts.claim.repo,
            branch: branch.clone().into(),
            commit: expected_commit.clone(),
        }),
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(u64::try_from(next_seq + 1).unwrap()),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &operation).unwrap();
    thala_store::write::cancel_claim(
        &connection,
        &job.claim,
        "conflict fixture",
        1_800_000_070,
        0,
    )
    .unwrap();
    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-wp12b-cleanup",
        1_800_000_071,
    )
    .unwrap();

    let first = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let operations = first
        .git_operations
        .iter()
        .filter(|candidate| candidate.kind == GitOperationKind::DeleteBranch)
        .collect::<Vec<_>>();
    assert_eq!(
        operations.len(),
        1,
        "permanent conflict does not make a retry operation"
    );
    assert!(matches!(
        operations[0].result,
        Some(thala_domain::git_operation::GitOperationResult::Failed {
            failure: GitOperationFailure::ExpectedTargetMismatch { .. },
            ..
        })
    ));

    thala_daemon::core_loop::cleanup_for_test(
        &connection,
        &config,
        "ri-wp12b-cleanup-restarted",
        1_800_000_072,
    )
    .unwrap();
    let after_restart = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(
        after_restart
            .git_operations
            .iter()
            .filter(|candidate| candidate.kind == GitOperationKind::DeleteBranch)
            .count(),
        1,
        "a Core restart does not retry a branch that changed to another commit"
    );
    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_073).unwrap();
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::LocalBranchResidual));
    assert_eq!(
        git.for_each_ref(&ref_name).unwrap(),
        vec![(
            ref_name,
            thala_domain::ids::CommitId::from(alternate_commit)
        )]
    );
}

fn deleted_branch_cleanup_fixture(
    suffix: &str,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
    String,
    thala_domain::ids::CommitId,
    PathBuf,
) {
    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &commit, None).unwrap();
    let branch = format!("thala/{}/{suffix}", job.claim);
    git.run_with_timeout(
        [
            "update-ref",
            &format!("refs/heads/{branch}"),
            commit.as_ref(),
        ],
        Duration::from_secs(5),
    )
    .unwrap();
    let mut intent = intent(&job, &path);
    intent.branch = Some(branch.clone().into());
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: format!("{suffix}-not-retained").into(),
            claim: Some(job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: commit.clone(),
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("cleanup retry fixture").unwrap(),
            },
            seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted,
    )
    .unwrap();
    git.worktree_remove(&path).unwrap();
    let lock_path = runtime
        .repo_dir
        .join(".git/refs/heads")
        .join(branch.strip_prefix("refs/heads/").unwrap_or(&branch));
    let lock_path = PathBuf::from(format!("{}.lock", lock_path.display()));
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    (runtime, config, connection, job, branch, commit, lock_path)
}

#[test]
fn m7_deleted_worktree_is_checked_again_if_its_path_reappears() {
    let (runtime, config, connection, job, _, commit, _) =
        deleted_branch_cleanup_fixture("reappeared");
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    assert!(!path.exists());
    let reconcile =
        || thala_daemon::worktree::worktree_reconcile(&config, &connection, 1_800_000_042);
    assert!(reconcile().is_empty());

    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    git.worktree_add(&path, &commit, None).unwrap();
    assert!(path.join(".git").exists());
    let entries = reconcile();
    assert!(entries.is_empty(), "{entries:?}");
    assert!(!path.exists(), "已登記 Deleted 的路徑重新出現時仍要清理");
    assert_eq!(git.worktree_list().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn m7_deleted_worktree_with_a_symlink_parent_is_not_treated_as_absent() {
    let (runtime, config, connection, job, ..) = deleted_branch_cleanup_fixture("redirected");
    let parent = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref());
    let outside = runtime.root.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::remove_dir(&parent).unwrap();
    std::os::unix::fs::symlink(&outside, &parent).unwrap();
    assert!(!parent.join(job.r#ref.attempt.to_string()).exists());

    let entries = thala_daemon::worktree::worktree_reconcile(&config, &connection, 1_800_000_042);
    assert!(
        entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeKept
                && entry.job.as_ref() == Some(&job.r#ref)),
        "{entries:?}"
    );
    assert!(parent.is_symlink());
    assert!(outside.is_dir());
}

#[test]
fn s17f_2_reconcile_preserves_external_worktree_metadata_and_head_bitwise() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let connection = seeded_connection(&job);
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let main_head_path = runtime.repo_dir.join(".git/HEAD");
    let main_head_bytes = fs::read(&main_head_path).unwrap();
    let main_head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();

    let outside_active = runtime.root.path().join("user-worktree-live");
    common::worktree_cleanup::add_worktree(&runtime, &outside_active).unwrap();
    let active_admin = worktree_admin_directory(&outside_active);
    let active_tree_before = filesystem_snapshot(&outside_active);
    let active_admin_before = filesystem_snapshot(&active_admin);
    let active_head = git.head_commit(&outside_active).unwrap().unwrap();

    let outside_prunable = runtime.root.path().join("user-worktree-prunable");
    common::worktree_cleanup::add_worktree(&runtime, &outside_prunable).unwrap();
    let prunable_admin = worktree_admin_directory(&outside_prunable);
    fs::remove_dir_all(&outside_prunable).unwrap();
    let prunable_admin_before = filesystem_snapshot(&prunable_admin);

    let orphan = common::worktree_cleanup::managed_orphan(&runtime, "f-w11-bitwise").unwrap();
    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_500).unwrap();
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeIsolated));
    assert!(!orphan.exists());
    assert_eq!(filesystem_snapshot(&outside_active), active_tree_before);
    assert_eq!(filesystem_snapshot(&active_admin), active_admin_before);
    assert_eq!(filesystem_snapshot(&prunable_admin), prunable_admin_before);
    assert_eq!(fs::read(&main_head_path).unwrap(), main_head_bytes);
    assert_eq!(
        git.head_commit(&runtime.repo_dir).unwrap().unwrap(),
        main_head
    );
    assert_eq!(
        git.head_commit(&outside_active).unwrap().unwrap(),
        active_head
    );
    assert!(git.worktree_list().unwrap().iter().any(|record| {
        thala_daemon::worktree::worktree_path_matches(&record.path, &outside_active)
            && !record.prunable
    }));
    assert!(git
        .worktree_list()
        .unwrap()
        .iter()
        .any(|record| { record.prunable && record.path.contains("user-worktree-prunable") }));

    git.worktree_prune().unwrap();
    let second_orphan =
        common::worktree_cleanup::managed_orphan(&runtime, "f-w11-bitwise-2").unwrap();
    let second_doctor =
        common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_501).unwrap();
    assert!(second_doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeIsolated));
    assert!(!second_orphan.exists());
    assert_eq!(filesystem_snapshot(&outside_active), active_tree_before);
    assert_eq!(filesystem_snapshot(&active_admin), active_admin_before);
    assert_eq!(fs::read(&main_head_path).unwrap(), main_head_bytes);
    assert_eq!(
        git.head_commit(&runtime.repo_dir).unwrap().unwrap(),
        main_head
    );
    assert!(git
        .worktree_list()
        .unwrap()
        .iter()
        .all(|record| { !record.path.contains("f-w11-bitwise-2") }));
}

fn worktree_admin_directory(worktree: &Path) -> PathBuf {
    let contents = fs::read_to_string(worktree.join(".git")).unwrap();
    let admin = PathBuf::from(contents.trim().strip_prefix("gitdir: ").unwrap());
    if admin.is_absolute() {
        admin
    } else {
        worktree.join(admin)
    }
}

fn filesystem_snapshot(root: &Path) -> BTreeMap<PathBuf, (u8, u32, Vec<u8>)> {
    fn visit(root: &Path, current: &Path, snapshot: &mut BTreeMap<PathBuf, (u8, u32, Vec<u8>)>) {
        let metadata = fs::symlink_metadata(current).unwrap();
        let kind = if metadata.file_type().is_symlink() {
            3
        } else if metadata.is_dir() {
            1
        } else {
            2
        };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode()
        };
        #[cfg(not(unix))]
        let mode = u32::from(metadata.permissions().readonly());
        let bytes = if kind == 1 {
            Vec::new()
        } else if kind == 3 {
            fs::read_link(current)
                .unwrap()
                .to_string_lossy()
                .as_bytes()
                .to_vec()
        } else {
            fs::read(current).unwrap()
        };
        snapshot.insert(
            current.strip_prefix(root).unwrap().to_path_buf(),
            (kind, mode, bytes),
        );
        if kind == 1 {
            let mut entries = fs::read_dir(current)
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                visit(root, &entry.path(), snapshot);
            }
        }
    }

    let mut snapshot = BTreeMap::new();
    visit(root, root, &mut snapshot);
    snapshot
}

#[test]
fn s17f_assert_no_loss_no_orphan_checks_closed_claim_invariants() {
    let (runtime, _, connection, job) = common::launch_recovery::ready_launch_fixture();

    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        &[],
        &[],
    );
}

#[test]
fn s17f_fake_harness_records_execution_count_per_job_attempt() {
    let runtime = TestRuntime::new().unwrap();
    let count_dir = runtime.root.path().join("exec-counts");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "exec_count_dir": count_dir,
        }))
        .unwrap();
    let launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", launch.job.job, launch.job.attempt));
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = daemon_config(&runtime).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0));
    let count_path = count_dir.join(format!("{}@{}.count", launch.job.job, launch.job.attempt));
    assert_eq!(fs::read_to_string(count_path).unwrap().trim(), "1");
}

#[test]
fn s17f_2_reconcile_isolates_orphan_when_worktree_root_is_inside_repo() {
    let runtime = TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime).unwrap();
    let managed_root = runtime.repo_dir.join("worktrees");
    config.paths.worktree_root = managed_root.to_string_lossy().into_owned();
    let orphan = managed_root.join("unregistered-claim/job-orphan/1");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("keep.txt"), "preserve orphan data").unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let worktrees_before = git.worktree_list().unwrap();

    let doctor = thala_daemon::worktree::worktree_reconcile(&config, &connection, 1_800_000_041);

    assert!(
        !orphan.exists(),
        "orphan under repo/worktrees must be moved to isolation_root"
    );
    let isolated_data = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .map(Result::unwrap)
        .map(|entry| entry.path().join("keep.txt"))
        .find(|path| path.is_file())
        .expect("isolated orphan data is preserved");
    assert_eq!(
        fs::read_to_string(isolated_data).unwrap(),
        "preserve orphan data"
    );
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeIsolated));
    assert_eq!(git.worktree_list().unwrap(), worktrees_before);
    assert!(
        doctor
            .iter()
            .all(|entry| { !entry.detail.contains("管理範圍外的 worktree，未處理") }),
        "canonical main checkout must not be reported: {doctor:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the CI persona users"]
fn linux_root_preparation_protects_shared_objects() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn snapshot(path: &Path, base: &Path, result: &mut BTreeMap<PathBuf, (u32, u32, u32)>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        if metadata.file_type().is_symlink() {
            return;
        }
        result.insert(
            path.strip_prefix(base).unwrap().to_owned(),
            (metadata.uid(), metadata.gid(), metadata.mode() & 0o7777),
        );
        if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                snapshot(&entry.unwrap().path(), base, result);
            }
        }
    }
    fn shared_config(path: &Path) -> Option<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .find(|line| {
                line.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("sharedrepository")
            })
            .map(str::to_owned)
    }

    for root_preparation in [true, false] {
        let runtime = TestRuntime::new_root_mode().unwrap();
        let job = job(Some(expected_build()));
        let target = PathBuf::from(&runtime.paths.worktree_root)
            .join("claim-worktree")
            .join(job.r#ref.job.as_ref())
            .join(job.r#ref.attempt.to_string());
        let objects = runtime.repo_dir.join(".git/objects");
        let file = objects.join("fixture-object");
        let dir = objects.join("fixture-directory");
        fs::write(&file, b"fixture").unwrap();
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o440)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        let mut before = BTreeMap::new();
        snapshot(&objects, &objects, &mut before);
        let config_path = runtime.repo_dir.join(".git/config");
        let config_before = shared_config(&config_path);
        let mut config = daemon_config(&runtime).unwrap();
        let owner = if root_preparation {
            (0, 0)
        } else {
            (common::TEST_JOB_UID, common::TEST_JOB_GID)
        };
        config.persona_uids.insert(job.persona, owner);
        config.core_uid = Some((common::TEST_CORE_UID, common::TEST_CORE_GID));
        let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        fs::create_dir_all(&runtime_dir).unwrap();
        thala_daemon::platform::unix::set_owner(&runtime_dir, 0, common::TEST_CORE_GID).unwrap();
        fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o750)).unwrap();
        thala_daemon::worktree::ensure_worktree_created(
            &config,
            &seeded_connection(&job),
            &job,
            &intent(&job, &target),
            &checkout(&runtime),
            thala_domain::job::JobIsolation::UidSeparated,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap();
        let mut after = BTreeMap::new();
        snapshot(&objects, &objects, &mut after);
        let admin = worktree_admin_directory(&target);
        if root_preparation {
            assert_eq!(
                before.keys().collect::<Vec<_>>(),
                after.keys().collect::<Vec<_>>()
            );
            for (path, &(uid, gid, mode)) in &after {
                assert_eq!((uid, gid), (common::TEST_CORE_UID, common::TEST_CORE_GID));
                assert_eq!(
                    mode,
                    if objects.join(path).is_dir() {
                        0o755
                    } else {
                        0o444
                    }
                );
            }
            assert!(shared_config(&config_path).unwrap().contains("0640"));
            for path in ["refs", "refs/worktree", "refs/bisect", "refs/rewritten"] {
                let metadata = fs::metadata(admin.join(path)).unwrap();
                assert!(metadata.is_dir());
                assert_eq!(metadata.gid(), common::TEST_CORE_GID);
            }
        } else {
            assert_eq!(before, after);
            assert_eq!(shared_config(&config_path), config_before);
            let metadata = fs::metadata(admin).unwrap();
            assert_eq!((metadata.uid(), metadata.gid()), owner);
        }
    }
}

#[test]
fn superseded_unlaunched_worktree_is_reconciled() {
    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &commit, None).unwrap();
    let intent = intent(&job, &path);
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    assert!(thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted
    )
    .is_err());
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_000).unwrap();
    for update in [
        "UPDATE jobs SET pid = 123 WHERE job_id = ?1 AND attempt = ?2",
        "UPDATE jobs SET state = 'launched' WHERE job_id = ?1 AND attempt = ?2",
    ] {
        connection.execute_batch("SAVEPOINT trigger_case").unwrap();
        connection
            .execute(
                update,
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            )
            .unwrap();
        let error = connection.execute("INSERT INTO worktree_events(worktree_id, seq, kind) VALUES (?1, 9223372036854775807, 'deleted')", [&intent.id.0]).unwrap_err();
        assert!(
            error.to_string().contains("CandidateNotRetained"),
            "{error}"
        );
        connection
            .execute_batch("ROLLBACK TO trigger_case; RELEASE trigger_case")
            .unwrap();
    }
    common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_001).unwrap();
    let deleted: Option<i64> = connection
        .query_row(
            "SELECT deleted_seq FROM worktrees WHERE worktree_id = ?1",
            [&intent.id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(deleted.is_some());
    assert!(!path.exists());
}

#[test]
fn superseded_repair_worktree_releases_workspace_capacity() {
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction, WaitingCondition};
    use thala_domain::ports::DeterministicFallback;

    let (runtime, config, connection, mut job) = common::worktree_cleanup::ready_builder_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let mut authorization = facts.authorization;
    authorization.version += 1;
    authorization.max_concurrent_jobs_global = 1;
    thala_store::write::insert_authorization_version(
        &connection,
        &job.claim,
        authorization.version,
        &authorization,
    )
    .unwrap();
    connection
        .execute(
            "UPDATE claims SET authorization_version = ?1 WHERE claim_id = ?2",
            rusqlite::params![authorization.version, job.claim.as_ref()],
        )
        .unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_000).unwrap();
    job.r#ref.attempt = 2;
    thala_store::write::insert_job(&connection, &job).unwrap();
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &commit, None).unwrap();
    let intent = intent(&job, &path);
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let derive = || {
        let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
        let git = thala_testkit::builders::facts_git_for_test(&facts);
        let next = derive_next_step(&facts, &git, &DeterministicFallback);
        (facts.resources.workspace_capacity, next)
    };
    let (capacity, before) = derive();
    assert_eq!(capacity, 0);
    assert!(
        matches!(&before, Derivation::Continue(step) if step.actions().contains(&NextAction::Waiting(WaitingCondition::WorkspaceCapacity))),
        "{before:?}"
    );
    common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_002).unwrap();
    let deleted: Option<i64> = connection
        .query_row(
            "SELECT deleted_seq FROM worktrees WHERE worktree_id = ?1",
            [&intent.id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(deleted.is_some());
    let (capacity, after) = derive();
    assert_eq!(capacity, 1);
    assert!(
        !matches!(&after, Derivation::Continue(step) if step.actions().contains(&NextAction::Waiting(WaitingCondition::WorkspaceCapacity))),
        "{after:?}"
    );
}

#[test]
fn legacy_superseded_unlaunched_worktree_is_reconciled_on_first_pass() {
    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &commit, None).unwrap();
    let intent = intent(&job, &path);
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    // 模擬舊版留下的資料，不呼叫目前的 supersede 流程。
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
        )
        .unwrap();
    common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_001).unwrap();
    let deleted: Option<i64> = connection
        .query_row(
            "SELECT deleted_seq FROM worktrees WHERE worktree_id = ?1",
            [&intent.id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(deleted.is_some());
    assert!(!path.exists());
}

#[test]
fn superseded_pending_worktree_remains_live() {
    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    git.worktree_add(&path, &commit, None).unwrap();
    let intent = intent(&job, &path);
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    connection
        .execute(
            "UPDATE jobs SET launch_pending_seq = created_seq WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
        )
        .unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_000).unwrap();
    assert!(thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted
    )
    .is_err());
    common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_001).unwrap();
    let deleted: Option<i64> = connection
        .query_row(
            "SELECT deleted_seq FROM worktrees WHERE worktree_id = ?1",
            [&intent.id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(deleted.is_none());
    assert!(path.exists());
}
