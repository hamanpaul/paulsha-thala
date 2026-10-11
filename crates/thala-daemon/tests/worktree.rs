#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::{Duration, Instant};

use common::worktree::{checkout, expected_build, intent, job, seed_intent, seeded_connection};
use common::{daemon_config, TestRuntime};
use thala_domain::digest::Digest;
use thala_domain::next_step::Diagnostic;
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput};
use thala_domain::projection::DoctorKind;
use thala_git::cli::GitCli;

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
    .unwrap();

    assert_eq!(digest, None);
    assert!(target.join("README.md").is_file());
    let listed = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap();
    assert!(listed.iter().any(|record| {
        thala_daemon::worktree::worktree_path_matches(&record.path, &target)
            && record.head.as_ref() == Some(&checkout)
            && record.detached
    }));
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
    .unwrap();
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
    .unwrap();

    let record = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .into_iter()
        .find(|record| thala_daemon::worktree::worktree_path_matches(&record.path, &target))
        .expect("ShipCandidate worktree is registered with Git");
    assert_eq!(record.head, Some(checkout));
    assert!(record.detached);
    assert!(record.branch.is_none());
    assert!(diagnostics.is_empty());
    assert!(doctor.is_empty());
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
fn s17f_worktree_intent_with_relative_root_creates_at_the_intended_path() {
    let runtime = TestRuntime::new().unwrap();
    let job = job(None);
    let relative_root = tempfile::Builder::new()
        .prefix(".wp12a-relative-")
        .tempdir_in(".")
        .unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let root = relative_root
        .path()
        .strip_prefix(&cwd)
        .unwrap()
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
    .unwrap();

    let target = Path::new(&intent.path);
    assert!(target.join("README.md").is_file());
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
    .unwrap()
    .expect("expected build requires a checkout baseline");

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
    .unwrap()
    .is_none());
    assert!(!runtime_dir.join("baseline.json").exists());
    assert_eq!(
        event_kinds(&connection, &intent.id),
        ["intended", "created"]
    );
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed));
}
