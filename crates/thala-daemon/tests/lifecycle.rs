#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::io::Read;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use thala_daemon::platform::ProcessTreePort;
use thala_domain::job::{JobIsolation, RuntimeInstanceSource};
use thala_domain::projection::{
    MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

struct RunningDaemon(std::process::Child);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_ready(
    daemon: &mut std::process::Child,
    runtime: &common::TestRuntime,
) -> serde_json::Value {
    let path = std::path::Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(bytes) = fs::read(&path) {
            let ready: serde_json::Value =
                serde_json::from_slice(&bytes).expect("daemon-ready.json must be valid JSON");
            // A SIGKILLed daemon leaves its ready file behind; only this child's file proves readiness.
            if ready["daemon_pid"] == daemon.id() {
                return ready;
            }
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
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_exit(daemon: &mut std::process::Child) -> (std::process::ExitStatus, String) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if let Some(status) = daemon.try_wait().expect("daemon wait failed") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "second daemon did not refuse the singleton lock"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    daemon
        .stderr
        .take()
        .expect("daemon stderr is piped")
        .read_to_string(&mut stderr)
        .expect("read daemon stderr");
    (status, stderr)
}

fn daemon_config(runtime: &common::TestRuntime) -> thala_daemon::config::DaemonConfig {
    let mut config = common::daemon_config(runtime).unwrap();
    config.paths.monitor_endpoint = std::path::Path::new(&config.paths.state_dir)
        .join("monitor.sock")
        .to_string_lossy()
        .into_owned();
    config
}

fn injected_runtime_instance(runtime: &common::TestRuntime) -> String {
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    let record = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .expect("daemon records a runtime instance before ready");
    assert_eq!(record.source, RuntimeInstanceSource::Injected);
    assert_eq!(record.epoch, "ri-wp7-test");
    record.runtime_instance_id
}

fn launch_fixture_with_process_tree(
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    job: &thala_domain::job::Job,
    runtime_instance_id: &str,
    process_tree: &dyn ProcessTreePort,
) -> Vec<std::process::Child> {
    let facts = thala_store::facts::load_claim_facts(connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == thala_domain::agent::HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let mut children = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        config,
        connection,
        runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut children,
        process_tree,
    )
    .unwrap();
    assert_eq!(children.len(), 1, "one Ready job creates one wrapper");
    children
}

fn wait_for_runtime_file(runtime: &common::TestRuntime, job: &thala_domain::job::Job) {
    let path = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("runtime.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "wrapper did not write runtime.json"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn remove_stale_unix_monitor_endpoint(config: &thala_daemon::config::DaemonConfig) {
    #[cfg(unix)]
    if Path::new(&config.paths.monitor_endpoint).exists() {
        fs::remove_file(&config.paths.monitor_endpoint).unwrap();
    }
    #[cfg(windows)]
    let _ = config;
}

fn configure_harness_sleep(config: &thala_daemon::config::DaemonConfig, milliseconds: u64) {
    let scenario = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture must point at the fake harness scenario");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario).unwrap()).unwrap();
    value["sleep_ms"] = serde_json::json!(milliseconds);
    fs::write(scenario, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn disable_background_discovery(config: &mut thala_daemon::config::DaemonConfig) {
    config.harness_tables.clear();
    config.harness_executables.clear();
}

fn prepare_test_runtime_instance(connection: &thala_store::connection::Connection) -> String {
    thala_store::write::record_runtime_instance(
        connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .unwrap()
    .runtime_instance_id
}

struct RunningWrappers(Vec<std::process::Child>);

impl Drop for RunningWrappers {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_for_fake_harness_start(config: &thala_daemon::config::DaemonConfig) {
    let count = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .expect("fixture injects a fake harness count path");
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(count)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default()
        < 1
    {
        assert!(Instant::now() < deadline, "fake harness did not start");
        thread::sleep(Duration::from_millis(10));
    }
}

fn clear_scenario_delay_after_job_start(config: &thala_daemon::config::DaemonConfig) {
    let scenario = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture must point at the fake harness scenario");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("sleep_ms");
    fs::write(scenario, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[test]
fn s11_2_daemon_ready_file_round_trips_through_monitor_reader() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let _ready = wait_for_ready(&mut daemon.0, &runtime);
    let expected_runtime_instance_id = injected_runtime_instance(&runtime);
    let ready_path = std::path::Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let ready: serde_json::Value = serde_json::from_slice(&fs::read(&ready_path).unwrap()).unwrap();
    let expected_keys = [
        "daemon_pid",
        "daemon_start_unix",
        "isolation",
        "monitor_endpoint",
        "runtime_instance_id",
    ];
    let mut actual_keys = ready
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    actual_keys.sort_unstable();
    assert_eq!(actual_keys, expected_keys);
    assert_eq!(ready["runtime_instance_id"], expected_runtime_instance_id);
    assert_eq!(ready["daemon_pid"], daemon.0.id());
    assert_eq!(ready["monitor_endpoint"], config.paths.monitor_endpoint);
    assert_eq!(ready["isolation"], "same_uid_opt_in");

    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(1),
        query: MonitorQuery::RuntimeStatus,
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        match thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request) {
            Ok(MonitorReply::RuntimeStatus(status))
                if status.runtime_instance_id.as_deref()
                    == Some(expected_runtime_instance_id.as_str()) =>
            {
                break status
            }
            _ if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => panic!("monitor did not parse daemon-ready.json"),
        }
    };
    assert_eq!(status.isolation, Some(JobIsolation::SameUidOptIn));
}

#[test]
fn s17c_8_injected_runtime_instance_overrides_boot_epoch() {
    use thala_domain::job::runtime_instance_for;

    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let ready = wait_for_ready(&mut daemon.0, &runtime);
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    let injected = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .expect("daemon persisted its injected runtime instance");
    assert_eq!(injected.source, RuntimeInstanceSource::Injected);
    assert_eq!(injected.epoch, "ri-wp7-test");

    #[cfg(target_os = "linux")]
    let boot_epoch = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    #[cfg(windows)]
    let boot_epoch = thala_daemon::platform::windows_job::read_boot_id()
        .unwrap()
        .to_string();
    let (boot_instance, _) =
        runtime_instance_for(None, RuntimeInstanceSource::BootEpoch, boot_epoch.trim(), 1);
    assert_ne!(
        injected.runtime_instance_id, boot_instance.runtime_instance_id,
        "supervisor injection must override the host boot epoch"
    );
    assert_eq!(ready["runtime_instance_id"], injected.runtime_instance_id);
}

#[test]
fn s11_2_daemon_ready_file_after_startup() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = false;
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let ready = wait_for_ready(&mut daemon.0, &runtime);
    let expected_runtime_instance_id = injected_runtime_instance(&runtime);

    assert_eq!(ready["runtime_instance_id"], expected_runtime_instance_id);
    assert_eq!(ready["daemon_pid"], daemon.0.id());
    assert_eq!(ready["monitor_endpoint"], config.paths.monitor_endpoint);
    assert!(ready["isolation"].is_null());
    let fields = ready.as_object().unwrap();
    assert_eq!(fields.len(), 5);
    assert!(fields.contains_key("daemon_start_unix"));

    let status = thala_daemon::monitor::client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(1),
            query: MonitorQuery::RuntimeStatus,
        },
    )
    .unwrap();
    assert!(matches!(status, MonitorReply::RuntimeStatus(view)
        if view.runtime_instance_id.as_deref() == Some(expected_runtime_instance_id.as_str()) && view.isolation.is_none()));
}

#[test]
fn s11_2_second_daemon_refuses_to_start() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = false;
    let mut first = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let _ready = wait_for_ready(&mut first.0, &runtime);

    let mut second = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let (status, stderr) = wait_for_exit(&mut second);
    assert!(!status.success());
    assert!(
        stderr.contains("daemon.lock owner is alive"),
        "stderr: {stderr}"
    );
}

#[test]
fn s17c_8_runtime_instance_reused_across_daemon_restart() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    let mut identities = Vec::new();

    for _ in 0..3 {
        let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
        wait_for_ready(&mut daemon.0, &runtime);
        identities.push(injected_runtime_instance(&runtime));
        daemon.0.kill().unwrap();
        daemon.0.wait().unwrap();
        // SIGKILL leaves the monitor socket behind; the next daemon's monitor serve reclaims it at startup.
    }

    assert!(identities.windows(2).all(|pair| pair[0] == pair[1]));
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    let rows: i64 = connection
        .query_row("SELECT count(*) FROM runtime_instances", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1, "same-epoch daemon restarts reuse one runtime row");
}

#[test]
fn c8_b_daemon_sigkill_rediscovers_by_durable_identity() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.paths.monitor_endpoint = Path::new(&config.paths.state_dir)
        .join("monitor.sock")
        .to_string_lossy()
        .into_owned();
    configure_harness_sleep(&config, 10_000);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree;
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let mut wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    ));
    wait_for_runtime_file(&runtime, &job);
    disable_background_discovery(&mut config);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let before: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();

    let mut first = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut first.0, &runtime);
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    remove_stale_unix_monitor_endpoint(&config);

    let mut restarted = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut restarted.0, &runtime);
    let after: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(
        after, before,
        "restart must retain the durable runtime identity"
    );
    #[cfg(unix)]
    let facts = thala_daemon::platform::unix::process_tree_port().probe(&after);
    #[cfg(windows)]
    let facts = thala_daemon::platform::windows::process_tree_port().probe(&after);
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Alive,
        "the restarted daemon must reattach to the same live process tree"
    );
    let stored = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert_eq!(stored.len(), 1, "restart must not create another attempt");
    assert_eq!(stored[0].r#ref, job.r#ref);
    assert!(connection
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2)",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());

    wrappers.0[0].wait().unwrap();
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert!(!fs::read(runtime_dir.join("stdout.log")).unwrap().is_empty());
    let exit_deadline = Instant::now() + Duration::from_secs(5);
    while !connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2)",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    {
        assert!(
            Instant::now() < exit_deadline,
            "restarted daemon did not record the completed job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    let collected = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].generation, job.generation);
    assert!(matches!(
        collected[0].state,
        thala_domain::job::JobState::Terminal {
            collected: true,
            ..
        }
    ));
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(result_count, 1);
}

#[test]
fn c8_b_job_exit_while_daemon_down_is_collected() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.paths.monitor_endpoint = Path::new(&config.paths.state_dir)
        .join("monitor.sock")
        .to_string_lossy()
        .into_owned();
    configure_harness_sleep(&config, 100);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree;
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let mut wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    ));
    wait_for_runtime_file(&runtime, &job);
    wrappers.0.remove(0).wait().unwrap();
    disable_background_discovery(&mut config);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(runtime_dir.join("terminal.json").is_file());

    let mut restarted = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut restarted.0, &runtime);
    let exit_deadline = Instant::now() + Duration::from_secs(5);
    let exit_reason = loop {
        let result: Result<String, _> = connection.query_row(
            "SELECT reason FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        );
        if let Ok(reason) = result {
            break reason;
        }
        assert!(
            Instant::now() < exit_deadline,
            "restarted daemon did not record confirmed job exit"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(exit_reason, "tree_exited");
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    let rows = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert!(matches!(
        rows[0].state,
        thala_domain::job::JobState::Terminal {
            collected: true,
            ..
        }
    ));
}

#[test]
fn c8_b_new_daemon_can_inspect_cancel_collect_without_being_parent() {
    use rusqlite::OptionalExtension;
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason};

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.paths.monitor_endpoint = Path::new(&config.paths.state_dir)
        .join("monitor.sock")
        .to_string_lossy()
        .into_owned();
    configure_harness_sleep(&config, 10_000);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree;
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let mut wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    ));
    wait_for_runtime_file(&runtime, &job);
    wait_for_fake_harness_start(&config);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    #[cfg(unix)]
    let alive = thala_daemon::platform::unix::process_tree_port().probe(&record);
    #[cfg(windows)]
    let alive = thala_daemon::platform::windows::process_tree_port().probe(&record);
    assert_eq!(
        thala_domain::job::inspect_outcome(&alive),
        thala_domain::job::InspectOutcome::Alive,
        "the job is still live when the new daemon takes over"
    );
    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::StaleAttempt,
        detail: NonEmptyString::new("restart fixture cancellation").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    thala_store::write::request_job_cancel(&connection, &intent).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("cancel.json"), &intent).unwrap();
    clear_scenario_delay_after_job_start(&config);

    let mut restarted = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut restarted.0, &runtime);
    wrappers.0.remove(0).wait().unwrap();
    assert!(runtime_dir.join("terminal.json").is_file());
    #[cfg(unix)]
    let facts = thala_daemon::platform::unix::process_tree_port().probe(&record);
    #[cfg(windows)]
    let facts = thala_daemon::platform::windows::process_tree_port().probe(&record);
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Exited,
        "the new daemon must inspect the durable process identity without its parent handle"
    );
    // The restarted daemon records the cancelled tree's exit on a later tick, so poll for the row.
    let exit_deadline = Instant::now() + Duration::from_secs(5);
    let exit_reason = loop {
        let reason: Option<String> = connection
            .query_row(
                "SELECT reason FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        if let Some(reason) = reason {
            break reason;
        }
        assert!(
            Instant::now() < exit_deadline,
            "restarted daemon did not record the cancelled job exit"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(exit_reason, "tree_exited");
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::AlreadyCollected
    ));
}

#[test]
fn c8_core_singleton_after_daemon_restart() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    let core = RunningFakeCore(spawn_fake_core());
    let start_time = wait_for_process_start_time(core.0.id());
    let identity = serde_json::json!({
        "pid": core.0.id(),
        "process_start_time": start_time,
        "nonce": "0123456789abcdef0123456789abcdef",
        "runtime_instance_id": "ri-wp7-test",
    });
    let core_runtime = Path::new(&runtime.paths.state_dir).join("core-runtime.json");
    let core_lock = Path::new(&runtime.paths.state_dir).join("core.lock");
    thala_daemon::envelope_io::write_json_atomic(&core_runtime, &identity).unwrap();
    fs::write(&core_lock, serde_json::to_vec(&identity).unwrap()).unwrap();

    let mut first = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut first.0, &runtime);
    let runtime_before = fs::read(&core_runtime).unwrap();
    let lock_before = fs::read(&core_lock).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&runtime_before).unwrap()["pid"],
        core.0.id()
    );

    first.0.kill().unwrap();
    first.0.wait().unwrap();
    #[cfg(unix)]
    fs::remove_file(&config.paths.monitor_endpoint).unwrap();

    let mut second = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut second.0, &runtime);
    assert_eq!(fs::read(&core_runtime).unwrap(), runtime_before);
    assert_eq!(fs::read(&core_lock).unwrap(), lock_before);
    assert_eq!(
        thala_daemon::platform::process_start_time(core.0.id()).unwrap(),
        start_time,
        "the same Core remains alive and owned after daemon restart"
    );
}

struct RunningFakeCore(std::process::Child);

impl Drop for RunningFakeCore {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_fake_core() -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "c8_fake_core_process_child", "--nocapture"])
        .env_clear()
        .env("THALA_TEST_FAKE_CORE_CHILD", "1")
        .spawn()
        .unwrap()
}

fn wait_for_process_start_time(pid: u32) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(start_time) = thala_daemon::platform::process_start_time(pid) {
            return start_time;
        }
        assert!(
            Instant::now() < deadline,
            "fake Core process identity is unavailable"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn c8_fake_core_process_child() {
    if std::env::var_os("THALA_TEST_FAKE_CORE_CHILD").is_some() {
        thread::sleep(Duration::from_secs(60));
    }
}

#[test]
fn c8_a_core_restart_backoff_stops_after_ten_fast_deaths() {
    use thala_domain::projection::DoctorKind;

    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = false;
    config
        .inherited_env
        .insert("THALA_TEST_CORE_RESTART_WINDOW_MS".into(), "5000".into());
    config.inherited_env.insert(
        "THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS".into(),
        "1".into(),
    );
    config
        .inherited_env
        .insert("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS".into(), "1".into());
    config
        .inherited_env
        .insert("THALA_TEST_DAEMON_TICK_INTERVAL_MS".into(), "10".into());
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);

    let doctor_request = MonitorRequest {
        protocol: MonitorProtocolVersion(1),
        query: MonitorQuery::Doctor,
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(MonitorReply::Doctor(doctor)) =
            thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &doctor_request)
        {
            if doctor
                .entries
                .iter()
                .any(|entry| entry.kind == DoctorKind::CoreRestartsExhausted)
            {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Core restart exhaustion was not reported"
        );
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon must keep serving after Core exhaustion"
        );
        thread::sleep(Duration::from_millis(20));
    }

    assert!(daemon.0.try_wait().unwrap().is_none());
    let status = thala_daemon::monitor::client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(1),
            query: MonitorQuery::RuntimeStatus,
        },
    )
    .expect("monitor remains responsive after Core restart exhaustion");
    assert!(matches!(status, MonitorReply::RuntimeStatus(_)));
}

#[cfg(windows)]
#[test]
fn s17c_8_windows_boot_epoch_stable_within_boot() {
    let first = thala_daemon::platform::windows_job::read_boot_id().unwrap();
    thread::sleep(Duration::from_millis(20));
    let second = thala_daemon::platform::windows_job::read_boot_id().unwrap();
    assert_eq!(
        first, second,
        "time movement within the same boot cannot change epoch"
    );
}

#[cfg(unix)]
#[test]
fn s11_2_daemon_refuses_state_directory_with_group_or_other_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let state_dir = std::path::Path::new(&runtime.paths.state_dir);
    fs::set_permissions(state_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let config = daemon_config(&runtime);
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();

    let (status, stderr) = wait_for_exit(&mut daemon);
    assert!(!status.success());
    assert!(
        stderr.contains(&runtime.paths.state_dir),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("0755"), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn s11_2_monitor_serve_error_is_reported_by_daemon() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    let endpoint = std::path::Path::new(&config.paths.state_dir).join("monitor.sock");
    fs::write(&endpoint, b"occupied endpoint").unwrap();
    config.paths.monitor_endpoint = endpoint.to_string_lossy().into_owned();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();

    let (status, stderr) = wait_for_exit(&mut daemon);
    assert!(!status.success());
    assert!(
        stderr.contains("monitor endpoint exists and is not a Unix socket"),
        "stderr: {stderr}"
    );
}
