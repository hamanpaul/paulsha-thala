#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::PathBuf;

use common::worktree::{checkout, expected_build, intent, job, seed_intent, seeded_connection};
use common::{daemon_config, TestRuntime};
use thala_domain::digest::Digest;
use thala_domain::next_step::Diagnostic;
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
        record.path.replace('\\', "/") == target.to_string_lossy().replace('\\', "/")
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
            .filter(|record| record.path.replace('\\', "/") == target.to_string_lossy())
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
        .find(|record| record.path.replace('\\', "/") == target.to_string_lossy())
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
    assert_eq!(event_kinds(&connection, &intent.id), ["intended"]);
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
    use std::os::unix::fs::MetadataExt;

    let runtime = TestRuntime::new_root_mode().unwrap();
    let job = job(Some(expected_build()));
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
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
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let checkout = checkout(&runtime);
    fs::create_dir_all(
        PathBuf::from(&runtime.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt)),
    )
    .unwrap();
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
