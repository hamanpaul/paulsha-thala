#![cfg(feature = "test-support")]

mod common;

use std::fs;
#[cfg(target_os = "linux")]
use std::io;
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

struct RunningDaemon(std::process::Child);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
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
            let mut stderr = String::new();
            daemon
                .stderr
                .take()
                .expect("daemon stderr is piped")
                .read_to_string(&mut stderr)
                .expect("read daemon stderr");
            panic!("daemon exited before ready ({status}): {stderr}");
        }
        assert!(
            Instant::now() < deadline,
            "root daemon did not become ready"
        );
        thread::sleep(Duration::from_millis(20));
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
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    drop(connection);
    assert_eq!(
        fs::symlink_metadata(&runtime.paths.state_db).unwrap().uid(),
        0,
        "fixture database must be root-owned to exercise the mismatch"
    );

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "mismatched database owner was accepted"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    daemon
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(!status.success());
    assert!(
        stderr.contains("state database owner does not match Core UID"),
        "stderr: {stderr}"
    );
    assert!(!Path::new(&runtime.paths.state_dir)
        .join("daemon-ready.json")
        .exists());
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
        protocol: MonitorProtocolVersion(1),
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
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);

    // The real Core is still a stub (WP10). Once the daemon records the fake job's tree exit,
    // the test plays Core and harvests the terminal record.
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
            "daemon did not record the fake job exit"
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
