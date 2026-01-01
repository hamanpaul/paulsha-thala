#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::io;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

struct RunningDaemon(common::daemon::DaemonProcess);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // The test is failing: keep the daemon's own stderr in the report.
            eprintln!(
                "daemon stderr:\n{}",
                common::daemon::stop_daemon_and_read_stderr(&mut self.0)
            );
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_ready(daemon: &mut std::process::Child, runtime: &common::TestRuntime) {
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if path.is_file() {
            return;
        }
        if let Some(status) = daemon.try_wait().expect("daemon wait failed") {
            let stderr = common::daemon::stderr_text(daemon);
            panic!(
                "daemon exited before ready ({status}): {stderr}; {}",
                common::wp7::runtime_directory_diagnostic(Path::new(&runtime.paths.state_dir))
            );
        }
        assert!(
            Instant::now() < deadline,
            "root daemon did not become ready; {}",
            common::wp7::runtime_directory_diagnostic(Path::new(&runtime.paths.state_dir))
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Debug)]
struct Iso4DaemonJobSeed {
    stage_contract_digest: String,
    input_manifest_digest: String,
    input_manifest_json: String,
    skill_list_digest: String,
    workflow_identity: String,
    spec_content_digest: String,
    skill_list: thala_domain::skill::SkillListSnapshot,
}

/// Job row shared by the root daemon fixture and the non-root decode check.
/// Digests are 64-character lowercase hex. `skill_list_digest` is the digest of the skill list
/// this fixture writes, and `workflow_identity` decodes as a claim digest.
fn iso4_daemon_job_seed() -> Iso4DaemonJobSeed {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::digest::Digest;
    use thala_domain::ids::Seq;
    use thala_domain::job::InputManifest;
    use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};

    let skill_list = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "iso4-daemon".to_owned(),
            description: "iso4 daemon fixture skill".to_owned(),
            digest: Digest::of(&"iso4-daemon-skill-body"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(1),
        source: None,
    };
    let skill_list_digest = skill_list.list_digest();
    let manifest = InputManifest {
        skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    Iso4DaemonJobSeed {
        stage_contract_digest: Digest::of("iso4-daemon-stage").to_string(),
        input_manifest_digest: manifest.digest().to_string(),
        input_manifest_json: serde_json::to_string(&manifest).expect("iso4 input manifest"),
        skill_list_digest: skill_list_digest.to_string(),
        workflow_identity: Digest::of(&"iso4-daemon-workflow").to_string(),
        spec_content_digest: Digest::of(&"iso4-daemon-spec").to_string(),
        skill_list,
    }
}

fn insert_iso4_daemon_job(connection: &rusqlite::Connection) -> io::Result<()> {
    let seed = iso4_daemon_job_seed();
    let snapshot = thala_domain::snapshot::Snapshot::new(
        thala_domain::snapshot::SnapshotKind::SkillList,
        thala_domain::ids::Seq(8),
        thala_domain::snapshot::SnapshotBody::SkillList(seed.skill_list.clone()),
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    thala_store::write::insert_snapshot(connection, &snapshot)
        .map_err(|error| io::Error::other(error.to_string()))?;
    connection
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-iso4-daemon', 1, '{}', ?1, 1)",
            [&seed.spec_content_digest],
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    connection
        .execute(
            "INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES (?1, 'classify_children', 1, '{}')",
            [&seed.workflow_identity],
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    connection
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('claim-iso4-daemon', 'claim-iso4-daemon', NULL, NULL, 'org/repo', 'main',
                       'spec-iso4-daemon', 1, ?1, 1, 2)",
            [&seed.workflow_identity],
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    connection
        .execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                              agent_model, shell, stage_contract_digest, input_manifest_digest,
                              input_manifest_json, skill_list_digest, reservation_id,
                              generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-iso4-daemon', 1, 'claim-iso4-daemon', 'stage-1', 'builder',
                       'codex', 'model-x', 'bash', ?1, ?2, ?3, ?4,
                       'res-iso4-daemon', 0, 'ready', 1, 0, 3)",
            rusqlite::params![
                seed.stage_contract_digest,
                seed.input_manifest_digest,
                seed.input_manifest_json,
                seed.skill_list_digest,
            ],
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    connection
        .execute(
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
               VALUES ('job-iso4-daemon:1', 'builder', 39999, 39999, 'job-iso4-daemon', 1, 4)",
            [],
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

/// Directory owned by the leased UID at the top of `worktree_root`.
/// Cleanup deletes HOME／TMP／objects／candidate only when they are directories, and does not
/// remove this residue, so `cleanup_pending` stays true until the test deletes it.
/// HOME and the skill mount stay absent so the failure remains the writable-path step.
fn iso4_daemon_place_hold(worktree_root: &Path) -> PathBuf {
    let residue = worktree_root.join("iso4-unlaunched-residue");
    fs::create_dir(&residue).expect("unlaunched hold residue is a directory");
    residue
}

/// Directories on the formal unlaunched cleanup targets (TMP, attempt objects, candidate).
/// `remove_dir_all` clears a directory; a regular file at the same path returns ENOTDIR and is
/// not this fixture's hold. HOME and the skill mount stay absent so cleanup still reaches the
/// writable-path step. The worktree residue is outside these paths and keeps the lease until the
/// test removes it.
fn iso4_daemon_place_cleanup_targets(tmp: &Path, objects: &Path, candidate: &Path) -> Vec<PathBuf> {
    let attempt = Path::new("job-iso4-daemon@1");
    [tmp, objects, candidate]
        .into_iter()
        .map(|root| {
            let path = root.join(attempt);
            fs::create_dir_all(&path).expect("cleanup target is a directory");
            path
        })
        .collect()
}

#[test]
fn m5_iso4_daemon_fixture_manifest_decodes_with_skill_list_digest() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    insert_iso4_daemon_job(&connection).expect("insert iso4 daemon job");
    let jobs = thala_store::facts::load_jobs(
        &connection,
        &thala_domain::ids::ClaimId::from("claim-iso4-daemon"),
    )
    .expect("iso4 daemon fixture job must decode");
    assert_eq!(jobs.len(), 1);
    let seed = iso4_daemon_job_seed();
    let manifest = &jobs[0].input;
    assert_eq!(
        manifest.skill_list_digest.to_string(),
        seed.skill_list_digest
    );
    assert_eq!(seed.skill_list_digest.len(), 64, "{seed:?}");
    assert!(seed
        .skill_list_digest
        .bytes()
        .all(|byte| { byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase() }));
    assert_eq!(
        jobs[0].stage_contract_digest.to_string(),
        seed.stage_contract_digest
    );
    assert_eq!(seed.stage_contract_digest.len(), 64);
    assert_eq!(seed.input_manifest_digest, manifest.digest().to_string());
    assert!(manifest.expected_build.is_none());
    let stored_skill: String = connection
        .query_row(
            "SELECT skill_list_digest FROM jobs WHERE job_id = 'job-iso4-daemon'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored_skill, manifest.skill_list_digest.to_string());
    let workflow_identity: String = connection
        .query_row(
            "SELECT workflow_identity FROM claims WHERE claim_id = 'claim-iso4-daemon'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let spec_digest: String = connection
        .query_row(
            "SELECT content_digest FROM specs WHERE spec_id = 'spec-iso4-daemon'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    for (label, value) in [
        ("workflow_identity", workflow_identity.as_str()),
        ("spec content_digest", spec_digest.as_str()),
    ] {
        assert_eq!(
            value.len(),
            64,
            "{label} must be 64 lowercase hex, got {value}"
        );
        assert!(
            value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "{label} must be lowercase hex: {value}"
        );
    }
    thala_store::facts::load_open_claims(&connection)
        .expect("iso4 daemon fixture claim digests must decode");
    let loaded =
        thala_store::facts::load_skill_list_by_digest(&connection, &manifest.skill_list_digest)
            .expect("skill list lookup")
            .expect("fixture must write the skill list its digest names");
    assert_eq!(loaded.list_digest(), manifest.skill_list_digest);
    assert_eq!(loaded.list_digest().to_string(), stored_skill);
}

#[test]
fn m5_iso4_daemon_fixture_cleanup_target_is_directory_or_absent() {
    let temp = tempfile::tempdir().unwrap();
    let tmp = temp.path().join("tmp");
    let worktrees = temp.path().join("worktrees");
    fs::create_dir(&tmp).unwrap();
    fs::create_dir(&worktrees).unwrap();
    let hold = iso4_daemon_place_hold(&worktrees);
    assert!(
        hold.is_dir(),
        "cleanup hold must be a directory; a regular file makes remove_dir_all return ENOTDIR"
    );
    let objects = temp.path().join("attempt-objects");
    let candidate = temp.path().join("candidate-test");
    let targets = iso4_daemon_place_cleanup_targets(&tmp, &objects, &candidate);
    assert_eq!(targets.len(), 3);
    for path in &targets {
        assert!(
            path.is_dir(),
            "formal cleanup target must be a directory: {}",
            path.display()
        );
        assert!(
            !path.starts_with(&hold) && hold != *path,
            "lease hold must stay outside the directory the formal remover deletes"
        );
        fs::remove_dir_all(path).unwrap_or_else(|error| {
            panic!(
                "formal remove_dir_all must clear {}: {error}",
                path.display()
            )
        });
        assert!(
            !path.exists(),
            "cleanup target must be gone after remove_dir_all"
        );
    }
    assert!(
        hold.is_dir(),
        "removing cleanup targets must leave the lease hold"
    );
    let attempt_tmp = tmp.join("job-iso4-daemon@1");
    assert!(
        !attempt_tmp.exists() || attempt_tmp.is_dir(),
        "job tmp cleanup target must be a directory or absent"
    );
    for name in ["job-homes", "skill-mounts"] {
        let path = temp.path().join(name).join("job-iso4-daemon@1");
        assert!(
            fs::symlink_metadata(&path).is_err(),
            "{name} must stay absent so cleanup reaches the writable-path step"
        );
    }
}

#[test]
fn m5_iso4_daemon_fixture_regressions_py() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/tests/m5_rc_iso4_daemon_fixture_regressions.py");
    let output = std::process::Command::new("python3")
        .arg("-I")
        .arg(&script)
        .output()
        .expect("python3");
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// ISO-4：真正的 Container daemon 每輪發布本輪 UID cleanup hold，清理成功後移除該 hold。
#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires the isolated Linux Container root fixture and CI core persona UID 23003"]
fn m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use thala_domain::ids::{ClaimId, JobId};
    use thala_domain::job::JobRef;
    use thala_domain::projection::{DoctorEntry, DoctorKind};

    assert!(
        thala_daemon::platform::unix::is_root(),
        "run in the isolated Linux Container root fixture"
    );

    let mut runtime = common::TestRuntime::new_root_mode().unwrap();
    // Identity reads the four fixed roots. The suite mounts them empty and leaves
    // /state with the image owner; this fixture must not write volume-set.json itself.
    runtime.paths.state_dir = "/state".to_owned();
    runtime.paths.state_db = "/state/state.db".to_owned();
    runtime.paths.runtime_root = "/claim/runtime".to_owned();
    runtime.paths.worktree_root = "/claim/worktrees".to_owned();
    runtime.paths.isolation_root = "/claim/isolation".to_owned();
    runtime.paths.job_home_root = "/claim/job-homes".to_owned();
    runtime.paths.skill_mount_root = "/claim/skill-mounts".to_owned();
    runtime.paths.skill_cache_root = "/claim/skill-cache".to_owned();
    runtime.paths.job_tmp_root = "/claim/tmp".to_owned();
    runtime.paths.monitor_endpoint = "/state/monitor.sock".to_owned();
    runtime.repo_dir = std::path::PathBuf::from("/git/repo");
    let mut config = common::daemon_config(&runtime).unwrap();
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    config.same_uid_execution_enabled = false;
    config.tick_interval_ms = 100;

    let (core_uid, core_gid) = config
        .core_uid
        .expect("root fixture must configure Core UID");
    let verdict = thala_daemon::volume::check_identity(&config)
        .expect("blank container volumes must be accepted for initialization");
    assert_eq!(
        verdict,
        thala_domain::release::VolumeSetVerdict::FreshInit,
        "container fixture must take the fresh volume initialization path"
    );
    thala_daemon::layout::ensure_missing(&config)
        .expect("container layout must be created on the mounted volumes");
    let config_path = runtime.root.path().join("container-bootstrap.json");
    fs::write(
        &config_path,
        serde_json::to_vec(&config).expect("container bootstrap config"),
    )
    .expect("write container bootstrap config");
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o644))
        .expect("core uid must be able to read the bootstrap config");
    thala_daemon::db::open_or_init(&config, &config_path, &verdict, None, &config.inherited_env)
        .expect("formal container volume initialization");
    let database = Path::new(&config.paths.state_db);
    let database_metadata = fs::symlink_metadata(database).unwrap();
    assert_eq!(database_metadata.uid(), core_uid);
    assert_eq!(database_metadata.gid(), core_gid);
    let job = JobRef {
        job: JobId::from("job-iso4-daemon"),
        attempt: 1,
    };
    // Record the incident as Core so the database sidecars stay Core-owned.
    let incident_id = thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, || {
        let connection = thala_store::connection::open_path(database)
            .map_err(|error| io::Error::other(error.to_string()))?;
        insert_iso4_daemon_job(&connection)?;
        let incident_id = thala_store::write::record_isolation_incident(
            &connection,
            &job,
            &ClaimId::from("claim-iso4-daemon"),
            "before_agent",
            "leak",
            "peer readable",
            20,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        thala_store::write::resolve_isolation_incident(
            &connection,
            &incident_id,
            "retry",
            "owner retry",
            30,
            60,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(incident_id)
    })
    .expect("Core UID must record the unlaunched isolation incident");

    // A leased-UID directory under worktree_root keeps the cleanup pending. A regular file at
    // HOME／TMP／objects／candidate would make remove_dir_all return ENOTDIR instead.
    let residue = iso4_daemon_place_hold(Path::new(&config.paths.worktree_root));
    std::os::unix::fs::chown(&residue, Some(39999), Some(39999))
        .expect("root fixture chowns the unlaunched residue to the leased UID");
    let cleanup_targets = iso4_daemon_place_cleanup_targets(
        Path::new(&config.paths.job_tmp_root),
        Path::new(&config.paths.attempt_objects_root),
        Path::new(&config.paths.candidate_test_root),
    );
    for path in &cleanup_targets {
        std::os::unix::fs::chown(path, Some(39999), Some(39999))
            .expect("root fixture chowns the cleanup target directory to the leased UID");
    }
    let doctor_path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready_of(&mut daemon.0, &runtime);

    fn matching_holds<'a>(entries: &'a [DoctorEntry], job: &JobRef) -> Vec<&'a DoctorEntry> {
        entries
            .iter()
            .filter(|entry| {
                entry.kind == DoctorKind::UidLeaseHeld && entry.job.as_ref() == Some(job)
            })
            .collect()
    }
    fn wait_for_next_snapshot(
        path: &Path,
        previous_inode: u64,
        previous_modified: std::time::SystemTime,
        deadline: Instant,
    ) -> (Vec<DoctorEntry>, u64, std::time::SystemTime) {
        loop {
            if let Ok(bytes) = fs::read(path) {
                if let Ok(entries) = serde_json::from_slice::<Vec<DoctorEntry>>(&bytes) {
                    let metadata = fs::metadata(path).expect("doctor metadata");
                    let inode = metadata.ino();
                    let modified = metadata.modified().expect("doctor modification time");
                    if inode != previous_inode || modified != previous_modified {
                        return (entries, inode, modified);
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not publish a new doctor file"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    // Follow actual atomic file replacements. The first periodic publication must already contain
    // the hold; before the wiring this fails with a specific missing-entry assertion.
    let deadline = Instant::now() + Duration::from_secs(10);
    let initial_metadata = fs::metadata(&doctor_path).expect("startup doctor");
    let mut previous_inode = initial_metadata.ino();
    let mut previous_modified = initial_metadata.modified().expect("startup doctor mtime");
    for _ in 0..2 {
        let (entries, inode, modified) =
            wait_for_next_snapshot(&doctor_path, previous_inode, previous_modified, deadline);
        let holds = matching_holds(&entries, &job);
        assert_eq!(
            holds.len(),
            1,
            "formal daemon doctor publication lacks exactly one UidLeaseHeld for the failed cleanup: {entries:?}"
        );
        let detail = &holds[0].detail;
        assert!(
            detail.contains("清理 HOME／TMP／attempt objects／candidate失敗"),
            "{detail}"
        );
        assert!(detail.contains("可寫路徑或殘留尚未清完"), "{detail}");
        assert!(detail.contains(&incident_id), "{detail}");
        assert!(detail.contains("已持有 "), "{detail}");
        previous_inode = inode;
        previous_modified = modified;
        let connection = thala_store::connection::open_path(database).unwrap();
        let lease_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM uid_leases WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .unwrap();
        let cleanup_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM isolation_incident_cleanups WHERE incident_id = ?1",
                [&incident_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(lease_count, 1, "failed cleanup must retain the UID lease");
        assert_eq!(cleanup_count, 0, "failed cleanup must not record success");
    }

    fs::remove_dir_all(&residue).unwrap();
    let cleanup_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let connection = thala_store::connection::open_path(database).unwrap();
        let cleanup_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM isolation_incident_cleanups WHERE incident_id = ?1",
                [&incident_id],
                |row| row.get(0),
            )
            .unwrap();
        let lease_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM uid_leases WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if cleanup_count == 1 && lease_count == 0 {
            break;
        }
        assert!(
            Instant::now() < cleanup_deadline,
            "daemon did not finish cleanup"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let clean_deadline = Instant::now() + Duration::from_secs(10);
    let mut clean_publications = 0;
    let mut last_clean_inode = previous_inode;
    let mut last_clean_modified = previous_modified;
    while clean_publications < 2 {
        let (entries, inode, modified) = wait_for_next_snapshot(
            &doctor_path,
            last_clean_inode,
            last_clean_modified,
            clean_deadline,
        );
        if matching_holds(&entries, &job).is_empty() {
            clean_publications += 1;
        } else {
            clean_publications = 0;
        }
        last_clean_inode = inode;
        last_clean_modified = modified;
        // Do not require the whole doctor report to be empty; unrelated entries remain valid.
        assert!(matching_holds(&entries, &job).is_empty());
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires root and CI core persona UID 23003"]
fn root_fixture_has_core_owned_git_layout() {
    use std::os::unix::fs::MetadataExt;
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    for name in ["config", "refs", "worktrees", "hooks", "info", "logs"] {
        let metadata =
            fs::symlink_metadata(Path::new(&config.repo_dir).join(".git").join(name)).unwrap();
        assert_eq!(metadata.uid(), common::TEST_CORE_UID, "{name}");
        assert_eq!(metadata.mode() & 0o022, 0, "{name}");
    }
    let output = std::process::Command::new("git")
        .arg("-c")
        .arg(format!("safe.directory={}", config.repo_dir))
        .args(["-C", &config.repo_dir, "worktree", "prune"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for name in ["config", "refs", "worktrees", "hooks", "info", "logs"] {
        let metadata =
            fs::symlink_metadata(Path::new(&config.repo_dir).join(".git").join(name)).unwrap();
        assert_eq!(metadata.uid(), common::TEST_CORE_UID, "{name}");
        assert_eq!(metadata.mode() & 0o022, 0, "{name}");
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_root_daemon_db_sidecars_owned_by_core_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    let core_uid = common::TEST_CORE_UID;
    let core_gid = common::TEST_CORE_GID;
    thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, move || {
        thala_store::connection::open_path(&database)
            .map(|_| ())
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .expect("Core UID must initialize its state database");
    for suffix in ["-wal", "-shm"] {
        fs::write(format!("{}{suffix}", runtime.paths.state_db), b"").unwrap();
    }

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let mut sidecars = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let path = Path::new(&format!("{}{suffix}", runtime.paths.state_db)).to_path_buf();
        let metadata = fs::symlink_metadata(&path)
            .unwrap_or_else(|error| panic!("daemon did not create {suffix} sidecar: {error}"));
        assert!(
            metadata.is_file(),
            "sidecar must be a regular file: {path:?}"
        );
        assert_eq!(
            metadata.uid(),
            common::TEST_CORE_UID,
            "sidecar owner: {path:?}"
        );
        sidecars.push(path);
    }

    let query_path = Path::new(&runtime.paths.state_db).to_path_buf();
    let runtime_rows = thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, move || {
        let connection = thala_store::connection::open_path(&query_path)
            .map_err(|error| io::Error::other(error.to_string()))?;
        connection
            .query_row("SELECT count(*) FROM runtime_instances", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(io::Error::other)
    })
    .expect("Core UID must reopen the database after daemon sidecar repair");
    assert_eq!(runtime_rows, 1);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_daemon_refuses_root_mode_when_db_owner_mismatch() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let database = Path::new(&runtime.paths.state_db);
    fs::File::create_new(database).expect("pre-create root-owned database fixture");
    let connection = thala_store::connection::open_path(database).unwrap();
    drop(connection);
    assert_eq!(
        fs::symlink_metadata(database).unwrap().uid(),
        0,
        "database fixture must be root-owned to exercise the mismatch"
    );
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "mismatched database owner was accepted: {database:?}"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let stderr = common::daemon::stderr_text(&daemon);
    assert!(!status.success());
    assert!(
        stderr.contains("state database owner does not match Core UID"),
        "stderr: {stderr}"
    );
    assert!(!Path::new(&runtime.paths.state_dir)
        .join("daemon-ready.json")
        .exists());
}

/// Core stand-in for the root-mode test below. The daemon starts this test executable as the Core UID
/// with `--exact c8_core_lock_stub_process_child`. Each start is counted before core.lock is opened,
/// so a Core that fails to lock still shows up in the count.
#[test]
#[allow(clippy::incompatible_msrv)]
fn c8_core_lock_stub_process_child() {
    let Some(lock_path) = std::env::var_os("THALA_TEST_CORE_LOCK_PATH") else {
        return;
    };
    if let Some(count) = std::env::var_os("THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH") {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(count)
            .unwrap();
        file.write_all(b"spawn\n").unwrap();
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .unwrap();
    // The daemon takes core.lock briefly, right after spawning this Core, to reconcile it. A busy lock
    // is therefore retried; any other failure is still fatal.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("Core stub could not take core.lock: {error:?}"),
        }
    }
    let identity = serde_json::json!({
        "pid": std::process::id(),
        "process_start_time": thala_daemon::platform::process_start_time(std::process::id()).unwrap(),
        "nonce": "0123456789abcdef0123456789abcdef",
        "runtime_instance_id": std::env::var("THALA_TEST_CORE_RUNTIME_INSTANCE").unwrap(),
    });
    let runtime_path =
        std::path::PathBuf::from(std::env::var_os("THALA_TEST_CORE_RUNTIME_PATH").unwrap());
    thala_daemon::envelope_io::write_json_atomic(&runtime_path, &identity).unwrap();
    let stop =
        std::path::PathBuf::from(std::env::var_os("THALA_TEST_CORE_STUB_STOP_PATH").unwrap());
    let deadline = Instant::now() + Duration::from_secs(90);
    while !stop.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn wait_for_ready_of(daemon: &mut std::process::Child, runtime: &common::TestRuntime) {
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // A SIGKILLed daemon leaves its ready file behind; only this child's file proves readiness.
        let ready = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        if ready.is_some_and(|ready| ready["daemon_pid"] == daemon.id()) {
            return;
        }
        if let Some(status) = daemon.try_wait().expect("daemon wait failed") {
            panic!(
                "daemon exited before ready ({status}): {}",
                common::daemon::stderr_text(daemon)
            );
        }
        assert!(
            Instant::now() < deadline,
            "root daemon did not become ready"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// The pid of the Core identity the stub publishes in core-runtime.json.
#[cfg(target_os = "linux")]
fn wait_for_core_identity(state: &Path) -> u64 {
    let path = state.join("core-runtime.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pid = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|identity| identity["pid"].as_u64());
        if let Some(pid) = pid {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "the Core never published its identity"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn spawn_count(path: &Path) -> usize {
    fs::read_to_string(path).unwrap_or_default().lines().count()
}

/// Writes the stop file when dropped, so a Core stub the test started exits on every path.
#[cfg(target_os = "linux")]
struct StopFileGuard(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Drop for StopFileGuard {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, b"stop");
    }
}

/// m3-wp7-r11-rulings (b). The daemon, running as root, creates core.lock. In UID-separated mode the
/// file must come out owned by the Core UID with mode 0600, so a Core started as that UID can open it
/// read-write and take the lock. The daemon is then killed without stopping its Core, and the restarted
/// daemon reuses that Core without spawning another. A graceful stop signals the Core and returns once
/// core.lock is released.
#[test]
#[cfg(target_os = "linux")]
#[allow(clippy::incompatible_msrv)]
#[ignore = "requires root and CI core persona UID 23003"]
fn m3_wp7_r11_core_lock_owned_by_core_uid_and_reused_after_daemon_restart() {
    use std::os::unix::process::ExitStatusExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let state = Path::new(&runtime.paths.state_dir).to_path_buf();
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
        move || {
            thala_store::connection::open_path(&database)
                .map(|_| ())
                .map_err(|error| io::Error::other(error.to_string()))
        },
    )
    .expect("Core UID must initialize its state database");

    let stop = state.join("wp7-r11-core-stop");
    let spawns = state.join("wp7-r11-core-spawns");
    let _stop_guard = StopFileGuard(stop.clone());
    let executable = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let stop_text = stop.to_string_lossy().into_owned();
    let spawns_text = spawns.to_string_lossy().into_owned();
    let stub_env = [
        ("THALA_TEST_CORE_STUB_EXECUTABLE", executable.as_str()),
        ("THALA_TEST_CORE_STUB_STOP_PATH", stop_text.as_str()),
        (
            "THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH",
            spawns_text.as_str(),
        ),
    ];
    let core_lock = state.join("core.lock");
    assert!(
        !core_lock.exists(),
        "the daemon must create core.lock itself"
    );
    // The daemon only enters UID-separated mode when the shared git layout is Core-owned
    // (`root_git_layout_valid`); a fresh repository has no `worktrees/` (or `logs/`) until first use.
    {
        use std::os::unix::fs::PermissionsExt;
        let git_dir = Path::new(&config.repo_dir).join(".git");
        for shared in ["worktrees", "logs"] {
            let path = git_dir.join(shared);
            if !path.exists() {
                fs::create_dir(&path).unwrap();
            }
            thala_daemon::platform::unix::set_owner(
                &path,
                common::TEST_CORE_UID,
                common::TEST_CORE_GID,
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        }
    }

    let mut first =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready_of(&mut first.0, &runtime);
    let core_pid = wait_for_core_identity(&state);
    let metadata = fs::symlink_metadata(&core_lock).unwrap();
    assert_eq!(
        metadata.uid(),
        common::TEST_CORE_UID,
        "core.lock must be owned by the Core UID"
    );
    assert_eq!(
        metadata.gid(),
        common::TEST_CORE_GID,
        "core.lock must carry the Core GID"
    );
    assert_eq!(metadata.mode() & 0o777, 0o600, "core.lock mode");
    assert_eq!(spawn_count(&spawns), 1, "the first daemon starts one Core");

    // The daemon dies without stopping its Core, which keeps holding core.lock.
    first.0.kill().unwrap();
    first.0.wait().unwrap();

    let mut second =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready_of(&mut second.0, &runtime);
    thread::sleep(Duration::from_millis(500));
    assert!(
        second.0.try_wait().unwrap().is_none(),
        "the restarted daemon must stay alive"
    );
    assert_eq!(
        spawn_count(&spawns),
        1,
        "the restarted daemon must reuse the live Core instead of spawning another"
    );
    assert_eq!(wait_for_core_identity(&state), core_pid);
    let stderr = common::daemon::stderr_text(&second.0);
    assert!(
        stderr.contains(&format!("Core lock held by pid={core_pid}")),
        "stderr: {stderr}"
    );

    // Graceful stop: the daemon signals the live Core and exits once core.lock is released.
    thala_daemon::platform::unix::send_sigterm(second.0.id()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = second.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not exit after signalling its Core; stderr: {}",
            common::daemon::stderr_text(&second.0)
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "daemon shutdown status: {status}");
    assert_eq!(
        status.signal(),
        None,
        "shutdown must be a normal exit, not a signal"
    );
    let probe = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&core_lock)
        .unwrap();
    assert!(
        probe.try_lock().is_ok(),
        "core.lock must be free once the daemon has exited"
    );
}

#[test]
fn s11_6_same_uid_without_opt_in_launches_nothing() {
    use std::time::Instant;
    use thala_domain::job::JobState;
    use thala_domain::projection::{
        DoctorKind, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.same_uid_execution_enabled = false;
    drop(connection);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let ready: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(&runtime.paths.state_dir).join("daemon-ready.json")).unwrap(),
    )
    .unwrap();
    assert!(ready["isolation"].is_null());

    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Doctor,
    };
    let reply = thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request)
        .expect("observe-mode monitor remains available");
    let MonitorReply::Doctor(doctor) = reply else {
        panic!("monitor Doctor query returned a different response");
    };
    assert!(doctor
        .entries
        .iter()
        .any(|entry| entry.kind == DoctorKind::UidSeparationUnavailable));
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(
        !runtime_dir.exists(),
        "observe mode must not create a runtime dir"
    );
    let exec_count = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .map(Path::new)
        .expect("fake harness count path is configured");
    assert!(
        !exec_count.exists(),
        "observe mode must not start a harness"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    let state = loop {
        let connection =
            thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
        let state = thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state;
        if Instant::now() >= deadline || state != JobState::Ready {
            break state;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(state, JobState::Ready);
}

#[test]
fn s11_6_same_uid_opt_in_results_marked() {
    use rusqlite::OptionalExtension;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    assert!(config.same_uid_execution_enabled);
    drop(connection);
    // The Core is the passive stub, so the test plays Core and harvests the terminal record itself.
    let passive = common::daemon::PassiveCore::new(&runtime);
    let stub_env =
        common::daemon::passive_core_env(&passive, &common::daemon::FAST_CORE_RESTART_ENV);
    let mut daemon =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);

    // Once the daemon records the fake job's tree exit, the test harvests the terminal record.
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let exit_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let connection =
            thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
        let exited: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2)",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if exited && runtime_dir.join("terminal.json").is_file() {
            break;
        }
        assert!(
            Instant::now() < exit_deadline,
            "daemon did not record the fake job exit; {}",
            common::wp7::launch_tree_diagnostic(&runtime.paths, Some(&job.r#ref))
        );
        thread::sleep(Duration::from_millis(50));
    }
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));

    let isolation: Option<String> = connection
        .query_row(
            "SELECT r.isolation FROM job_results r JOIN jobs j ON j.job_id = r.job_id AND j.attempt = r.attempt WHERE j.job_id = ?1 AND j.attempt = ?2 ORDER BY r.result_seq DESC LIMIT 1",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(isolation.as_deref(), Some("same_uid_opt_in"));
}

/// Asserts that Git output captured before the builder attempt is byte-identical afterwards.
/// On mismatch the message carries both outputs as text plus a line diff for CI diagnosis.
#[cfg(target_os = "linux")]
fn assert_git_output_unchanged(label: &str, before: &[u8], after: &[u8]) {
    if before == after {
        return;
    }
    let before_text = String::from_utf8_lossy(before);
    let after_text = String::from_utf8_lossy(after);
    panic!(
        "{label} changed across the builder attempt ({} -> {} bytes)\n\
         --- before ---\n{before_text}\n\
         --- after ---\n{after_text}\n\
         --- line diff (- only before, + only after) ---\n{}",
        before.len(),
        after.len(),
        line_diff(&before_text, &after_text),
    );
}

/// Longest-common-subsequence line diff, used only when an assertion fails.
#[cfg(target_os = "linux")]
fn line_diff(before: &str, after: &str) -> String {
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();
    let (rows, cols) = (before_lines.len(), after_lines.len());
    // lcs[i][j] is the length of the longest common subsequence of before_lines[i..] and after_lines[j..].
    let mut lcs = vec![vec![0usize; cols + 1]; rows + 1];
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            lcs[i][j] = if before_lines[i] == after_lines[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut diff = String::new();
    let (mut i, mut j) = (0, 0);
    while i < rows || j < cols {
        if i < rows && j < cols && before_lines[i] == after_lines[j] {
            diff.push_str(&format!("  {}\n", before_lines[i]));
            i += 1;
            j += 1;
        } else if j == cols || (i < rows && lcs[i + 1][j] >= lcs[i][j + 1]) {
            diff.push_str(&format!("- {}\n", before_lines[i]));
            i += 1;
        } else {
            diff.push_str(&format!("+ {}\n", after_lines[j]));
            j += 1;
        }
    }
    diff
}

/// Reads the `git worktree list --porcelain` block whose path is `worktree`. When `head` is given,
/// that block's `HEAD` line is replaced; the listing is returned rewritten, together with the
/// block's original `HEAD` value. Panics unless exactly one block names `worktree`.
#[cfg(target_os = "linux")]
fn porcelain_for_worktree(
    porcelain: &[u8],
    worktree: &Path,
    head: Option<&str>,
) -> (String, String) {
    let porcelain = String::from_utf8_lossy(porcelain);
    let wanted = fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let mut in_block = false;
    let mut blocks = 0;
    let mut block_head = None;
    let mut rewritten = String::new();
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            let path = Path::new(path);
            let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            in_block = canonical == wanted;
            if in_block {
                blocks += 1;
            }
        }
        let head_value = if in_block {
            line.strip_prefix("HEAD ")
        } else {
            None
        };
        if let Some(value) = head_value {
            block_head = Some(value.to_owned());
            rewritten.push_str(&format!("HEAD {}\n", head.unwrap_or(value)));
        } else {
            rewritten.push_str(line);
            rewritten.push('\n');
        }
    }
    assert_eq!(
        blocks,
        1,
        "expected exactly one worktree block for {}:\n{porcelain}",
        worktree.display()
    );
    (
        rewritten,
        block_head.expect("the worktree block has a HEAD line"),
    )
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "executed by the sudo root-mode CI step with SUDO_UID cleared"]
fn linux_e7_uid_builder_cannot_write_refs_or_worktree_metadata() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use thala_domain::job::JobIsolation;
    use thala_domain::persona::Persona;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let job = common::worktree::job(Some(common::worktree::expected_build()));
    let checkout = common::worktree::checkout(&runtime);
    let target = Path::new(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = common::worktree::intent(&job, &target);
    let connection = common::worktree::seeded_connection(&job);
    let mut config = common::daemon_config(&runtime).unwrap();
    config.persona_uids.insert(
        Persona::Builder,
        (common::TEST_JOB_UID, common::TEST_JOB_GID),
    );
    config.core_uid = Some((common::TEST_CORE_UID, common::TEST_CORE_GID));
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::platform::unix::set_owner(&runtime_dir, 0, common::TEST_CORE_GID).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o750)).unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor_entries = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        JobIsolation::UidSeparated,
        &mut diagnostics,
        &mut doctor_entries,
    )
    .unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert!(doctor_entries.is_empty(), "{doctor_entries:?}");

    let safe_directory = format!("safe.directory={}", runtime.repo_dir.display());
    let root_git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", &safe_directory])
            .args(args)
            .current_dir(&runtime.repo_dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &config.paths.credential_source_home)
            .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "root Git command {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    root_git(&[
        "update-ref",
        "refs/heads/protected-target",
        checkout.as_ref(),
    ]);
    let refs_before = root_git(&["show-ref"]).stdout;
    let worktrees_before = root_git(&["worktree", "list", "--porcelain"]).stdout;
    let worktree = target.clone();
    let git_config = runtime.empty_git_config.clone();
    let home = Path::new(&config.paths.credential_source_home).to_path_buf();
    let run_as_job = move |args: Vec<String>| {
        let worktree = worktree.clone();
        let git_config = git_config.clone();
        let home = home.clone();
        thala_daemon::platform::unix::run_as_uid(
            common::TEST_JOB_UID,
            common::TEST_JOB_GID,
            move || {
                let output = Command::new("git")
                    .args(args)
                    .current_dir(worktree)
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", home)
                    .env("GIT_CONFIG_GLOBAL", git_config)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_ATTR_NOSYSTEM", "1")
                    .env("LC_ALL", "C")
                    .output()?;
                Ok((
                    output.status.success(),
                    String::from_utf8_lossy(&output.stdout).into_owned(),
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ))
            },
        )
        .unwrap()
    };
    let commit = checkout.to_string();
    for args in [
        vec![
            "update-ref".to_owned(),
            "refs/heads/protected-target".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/thala/claims/claim-worktree".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/thala/candidates/candidate-worktree".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/thala/ship/claim-worktree/candidate-worktree".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/heads/thala/claim-worktree/build/1".to_owned(),
            commit.clone(),
        ],
        vec![
            "branch".to_owned(),
            "builder-unauthorized-branch".to_owned(),
        ],
        vec![
            "worktree".to_owned(),
            "add".to_owned(),
            target
                .join("unauthorized-child")
                .to_string_lossy()
                .into_owned(),
            commit.clone(),
        ],
    ] {
        let (success, _stdout, stderr) = run_as_job(args.clone());
        assert!(!success, "builder unexpectedly succeeded at {:?}", args);
        assert!(
            stderr.contains("Permission denied") || stderr.contains("cannot lock ref"),
            "builder failure was not an access denial (Permission denied or valid-ref lock failure) for {:?}: {}",
            args,
            stderr
        );
    }
    // 被拒的嘗試之後、允許的 detached commit 之前：worktree 登記不得有任何變動。
    assert_git_output_unchanged(
        "git worktree list --porcelain (after rejected builder attempts)",
        &worktrees_before,
        &root_git(&["worktree", "list", "--porcelain"]).stdout,
    );
    let (commit_success, _stdout, commit_stderr) = run_as_job(vec![
        "-c".to_owned(),
        "user.name=Builder".to_owned(),
        "-c".to_owned(),
        "user.email=builder@example.invalid".to_owned(),
        "commit".to_owned(),
        "--allow-empty".to_owned(),
        "-m".to_owned(),
        "detached builder commit".to_owned(),
    ]);
    assert!(
        commit_success,
        "detached commit must remain available: {}",
        commit_stderr
    );
    let (head_success, head_stdout, head_stderr) =
        run_as_job(vec!["rev-parse".to_owned(), "HEAD".to_owned()]);
    assert!(head_success, "builder rev-parse failed: {}", head_stderr);
    let new_head = head_stdout.trim().to_owned();
    assert_ne!(
        new_head, commit,
        "the detached commit must create a new HEAD"
    );
    assert_git_output_unchanged(
        "git show-ref",
        &refs_before,
        &root_git(&["show-ref"]).stdout,
    );
    // commit 之後：builder worktree 的 HEAD 等於新 commit，porcelain 與基準相比只有該行不同。
    let worktrees_after = root_git(&["worktree", "list", "--porcelain"]).stdout;
    let (_, builder_head_after) = porcelain_for_worktree(&worktrees_after, &target, None);
    assert_eq!(
        builder_head_after, new_head,
        "builder worktree HEAD must equal the new detached commit"
    );
    let (expected_after, _) =
        porcelain_for_worktree(&worktrees_before, &target, Some(new_head.as_str()));
    assert_git_output_unchanged(
        "git worktree list --porcelain (builder HEAD line only)",
        expected_after.as_bytes(),
        &worktrees_after,
    );
}

#[test]
fn s11_6_same_uid_requires_authorization_opt_in_rechecked_at_launch() {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, LaunchRefusal};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    assert!(facts.authorization.same_uid_opt_in);
    let mut withdrawn = facts.authorization.clone();
    withdrawn.version += 1;
    withdrawn.same_uid_opt_in = false;
    thala_store::write::insert_authorization_version(
        &connection,
        &job.claim,
        withdrawn.version,
        &withdrawn,
    )
    .unwrap();

    let process_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-same-uid-launch-recheck",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(!runtime_dir.exists());
    assert_eq!(
        thala_store::facts::load_launch_refusals(&connection, &job.claim).unwrap(),
        vec![(
            job.r#ref.clone(),
            vec![LaunchRefusal::AuthorizationDoesNotApply]
        )]
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "需要 Linux root；只在主機第 14 步與 CI root-mode 步驟執行"]
fn managed_root_docker_socket_uses_release_probe_uid() {
    use sha2::{Digest as _, Sha256};
    use std::os::unix::fs::PermissionsExt;
    use thala_domain::{
        digest::Digest,
        ids::BuildId,
        release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord},
    };

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    config.release_probe_uid = Some((23012, 23012));
    let program = runtime.root.path().join("program");
    let releases = runtime.root.path().join("releases");
    config.paths.program_root = program.to_string_lossy().into_owned();
    config.paths.release_root = releases.to_string_lossy().into_owned();
    fs::create_dir_all(&releases).unwrap();
    fs::create_dir_all(program.join("bin")).unwrap();
    fs::create_dir_all(program.join("builtin-release")).unwrap();
    let binary = fs::read(env!("CARGO_BIN_EXE_thala-core")).unwrap();
    let sha = Digest(Sha256::digest(&binary).into());
    fs::write(program.join("bin/thala-core"), binary).unwrap();
    fs::set_permissions(
        program.join("bin/thala-core"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(sha.to_string()[..16].into()),
        source_tree: Some(BuildId(Digest([7; 32]))),
        binary_sha256: sha,
        schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        daemon_protocol: 1,
        monitor_wire: 3,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    };
    fs::write(
        program.join("builtin-release/manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        program.join("builtin-release/image-build-id"),
        Digest([7; 32]).to_string(),
    )
    .unwrap();
    let socket_dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    fs::set_permissions(socket_dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let socket = socket_dir.path().join("docker-fixture.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let targets = serde_json::json!({"unix": [socket], "tcp": []}).to_string();
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
        move || {
            thala_store::connection::open_path(&database)
                .map(|_| ())
                .map_err(|error| io::Error::other(error.to_string()))
        },
    )
    .expect("Core UID must initialize its state database");
    fs::set_permissions(&runtime.paths.state_db, fs::Permissions::from_mode(0o600)).unwrap();
    for mode in [0o666, 0o600] {
        fs::set_permissions(&socket, fs::Permissions::from_mode(mode)).unwrap();
        let mut daemon = common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &[("THALA_TEST_DOCKER_PROBE_TARGETS", &targets)],
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = daemon.try_wait().unwrap() {
                let stderr = common::daemon::stderr_text(&daemon);
                if mode == 0o600 {
                    assert!(
                        !stderr.contains("container preflight failed")
                            && !stderr.contains("Docker API"),
                        "daemon 提前結束 ({status}): {stderr}"
                    );
                    break;
                }
                assert!(
                    !status.success() && stderr.contains("Docker API reachable"),
                    "{status}: {stderr}"
                );
                let doctor = fs::read_to_string(
                    Path::new(&config.paths.state_dir).join("daemon-doctor.json"),
                )
                .unwrap();
                let entries: Vec<thala_domain::projection::DoctorEntry> =
                    serde_json::from_str(&doctor).unwrap();
                assert!(
                    entries.iter().any(|entry| entry.kind
                        == thala_domain::projection::DoctorKind::UidSeparationUnavailable
                        && entry.detail.contains("Docker API")),
                    "{doctor}"
                );
                break;
            }
            if mode == 0o600
                && Path::new(&config.paths.state_dir)
                    .join("core-runtime.json")
                    .exists()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "daemon 啟動逾時: {}",
                common::daemon::stderr_text(&daemon)
            );
            thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "需要 Linux root；只在主機第 14 步與 CI root-mode 步驟執行"]
fn managed_root_uid_exclusivity_rejects_collisions_before_layout() {
    use std::os::unix::fs::PermissionsExt;

    for bad_owner in [false, true] {
        let runtime = common::TestRuntime::new_root_mode().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.managed_release = true;
        config.release_probe_uid = Some((23012, 23012));
        if bad_owner {
            std::os::unix::fs::chown(&config.paths.job_tmp_root, Some(23999), Some(23999)).unwrap();
        } else {
            for uid in config.persona_uids.values_mut() {
                *uid = (23001, 23001);
            }
        }
        let targets =
            serde_json::json!({"unix": [runtime.root.path().join("missing.sock")], "tcp": []})
                .to_string();
        let database = Path::new(&runtime.paths.state_db).to_path_buf();
        thala_daemon::platform::unix::run_as_uid(
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
            move || {
                thala_store::connection::open_path(&database)
                    .map(|_| ())
                    .map_err(|error| io::Error::other(error.to_string()))
            },
        )
        .expect("Core UID must initialize its state database");
        fs::set_permissions(&runtime.paths.state_db, fs::Permissions::from_mode(0o600)).unwrap();
        let mut daemon = RunningDaemon(
            common::daemon::spawn_daemon_with_env(
                &runtime,
                &config,
                &[("THALA_TEST_DOCKER_PROBE_TARGETS", &targets)],
            )
            .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = daemon.0.try_wait().unwrap() {
                let stderr = common::daemon::stderr_text(&daemon.0);
                assert!(
                    !status.success() && stderr.contains("UID 專屬性"),
                    "{status}: {stderr}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "daemon 未在期限內結束");
            thread::sleep(Duration::from_millis(20));
        }
        let entries: Vec<thala_domain::projection::DoctorEntry> = serde_json::from_slice(
            &fs::read(Path::new(&config.paths.state_dir).join("daemon-doctor.json")).unwrap(),
        )
        .unwrap();
        let detail = &entries
            .iter()
            .find(|entry| {
                entry.kind == thala_domain::projection::DoctorKind::UidSeparationUnavailable
            })
            .unwrap()
            .detail;
        assert!(detail.starts_with("UID 專屬性"));
        if bad_owner {
            assert!(
                detail.contains("擁有根目錄") && detail.contains("job_tmp_root"),
                "{detail}"
            );
            assert_eq!(
                fs::metadata(&config.paths.job_tmp_root).unwrap().uid(),
                23999
            );
            assert_eq!(
                fs::metadata(&config.paths.job_tmp_root).unwrap().gid(),
                23999
            );
        } else {
            assert!(detail.contains("帳號"), "{detail}");
        }
    }
}
