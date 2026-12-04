#![cfg(feature = "test-support")]

mod common;

use common::daemon::{
    passive_core_env, PassiveCore, CORE_LOCK_ACQUIRED_FILE, CORE_LOCK_BARRIER_FILE,
    CORE_RESTART_RELEASE_PREFIX, CORE_RESTART_SCHEDULE_FILE,
};

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use thala_daemon::platform::ProcessTreePort;
use thala_domain::job::{JobIsolation, RuntimeInstanceSource};
use thala_domain::projection::{
    MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

#[cfg(windows)]
#[test]
fn windows_test_runtime_monitor_endpoint_uses_state_directory_digest() {
    let runtime = common::TestRuntime::new().unwrap();
    let state_dir = runtime.paths.state_dir.clone();
    let digest = thala_domain::digest::Digest::of(&state_dir).to_string();
    assert_eq!(
        runtime.paths.monitor_endpoint,
        format!(r"\\.\pipe\thala-monitor-{}", &digest[..8])
    );
}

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

fn wait_for_ready(
    daemon: &mut std::process::Child,
    runtime: &common::TestRuntime,
) -> serde_json::Value {
    let path = std::path::Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let mut progress = ProgressWait::new();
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
            let stderr = common::daemon::stderr_text(daemon);
            panic!(
                "daemon exited before ready ({status}): {stderr}; {}",
                common::wp7::runtime_directory_diagnostic(Path::new(&runtime.paths.state_dir))
            );
        }
        progress.check(runtime, daemon, "daemon did not publish its own readiness");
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
    (status, common::daemon::stderr_text(daemon))
}

#[test]
fn s11_12_daemon_startup_inventory_and_launch_quota_reread() {
    use serde_json::{json, Value};
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = common::TestRuntime::new().unwrap();
    let discovery_log_dir = runtime.root.path().join("daemon-discovery-log");
    fs::create_dir_all(&discovery_log_dir).unwrap();
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "discovery_log_dir": discovery_log_dir,
            "discovery_log_per_invocation": true,
        }))
        .unwrap();
    let mut config = daemon_config(&runtime);
    config.launch_quota_max_age_secs = 1;
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    drop(common::launch::open_test_store(&runtime).unwrap());

    // The Core is the passive stub. The real Core cannot load this claim, which has no target-branch
    // snapshot, and this test checks only the daemon's own launch-time discovery.
    let passive = PassiveCore::new(&runtime);
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(&runtime, &config, &passive.env()).unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);
    let has_startup_inventory = |logs: &[Value]| {
        [
            ("codex", json!(["--version"])),
            ("codex", json!(["login", "status"])),
            ("claude", json!(["--version"])),
            ("claude", json!(["auth", "status"])),
            ("agy", json!(["--version"])),
        ]
        .iter()
        .all(|(harness, argv)| {
            logs.iter().any(|entry| {
                entry.get("harness").and_then(Value::as_str) == Some(*harness)
                    && entry.get("argv") == Some(argv)
            })
        })
    };
    // Discovery runs one harness command at a time (discovery_concurrency = 1), and each fake
    // harness is a fresh Windows process. The loop returns as soon as the inventory is complete, so
    // this bound only matters when the runner is slow.
    let startup_logs = wait_with_progress(
        "daemon inventorying all configured harnesses",
        Duration::from_secs(30),
        Duration::from_secs(120),
        || {
            let logs = common::discovery::argv_log(&runtime).unwrap();
            (
                has_startup_inventory(&logs).then_some(logs),
                discovery_progress(&runtime),
            )
        },
        || discovery_wait_diagnostic(&runtime, &daemon.0),
    );

    // Let the inventory age past the launch freshness bound before a Ready job appears. Launch
    // compares whole wall-clock seconds with the observation the daemon persisted, so the wait
    // follows that same observation on the wall clock. A monotonic sleep is not enough: WSL2
    // steps the wall clock back about 1.3 s now and then, which leaves a one-second-old
    // inventory that the bound still treats as fresh. The margin keeps the bound crossed even
    // if such a step lands between this wait and the daemon's launch decision.
    let aged_secs = config.launch_quota_max_age_secs + 3;
    let aging_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let observed = persisted_codex_observed_unix(&runtime);
        if observed.is_some_and(|observed| unix_seconds().saturating_sub(observed) >= aged_secs) {
            break;
        }
        assert!(
            Instant::now() < aging_deadline,
            "persisted codex inventory never aged past the launch bound: observed={observed:?} now={}",
            unix_seconds()
        );
        thread::sleep(Duration::from_millis(20));
    }
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-daemon-quota-reread").build();
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .unwrap();
    drop(connection);

    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch_deadline = Instant::now() + Duration::from_secs(20);
    let launch: thala_domain::job::LaunchRecord = loop {
        let logs = common::discovery::argv_log(&runtime).unwrap();
        let codex_versions = logs
            .iter()
            .filter(|entry| {
                entry.get("harness").and_then(Value::as_str) == Some("codex")
                    && entry.get("argv") == Some(&json!(["--version"]))
            })
            .count();
        if codex_versions >= 2 && runtime_dir.join("launch.json").is_file() {
            break thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
        }
        assert!(
            Instant::now() < launch_deadline,
            "daemon did not complete the pre-launch discovery refresh; startup logs={startup_logs:?}; logs={logs:?}; runtime={}",
            common::wp7::runtime_directory_diagnostic(&runtime_dir)
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(launch.job, job.r#ref);
}

/// Polls `probe` until it yields a value, with no fixed deadline. `probe` returns the value (or `None`)
/// and a progress marker. A marker that changes restarts the stall window, so a slow runner keeps
/// waiting while it still makes progress. The wait panics when `stall` passes without progress, or
/// when `total` passes overall; the panic carries `what` and `diagnostic()`.
fn wait_with_progress<T, P: PartialEq>(
    what: &str,
    stall: Duration,
    total: Duration,
    mut probe: impl FnMut() -> (Option<T>, P),
    diagnostic: impl Fn() -> String,
) -> T {
    let started = Instant::now();
    let mut marker: Option<P> = None;
    let mut last_progress = started;
    loop {
        let (found, current) = probe();
        if let Some(value) = found {
            return value;
        }
        let now = Instant::now();
        if marker.as_ref() != Some(&current) {
            marker = Some(current);
            last_progress = now;
        }
        let stalled = now.duration_since(last_progress) >= stall;
        let overall = now.duration_since(started) >= total;
        let limit = if stalled {
            format!("no progress for {stall:?}")
        } else {
            format!("the {total:?} overall limit passed")
        };
        assert!(
            !stalled && !overall,
            "{what} timed out ({limit}): {}",
            diagnostic()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Progress marker of a discovery wait: harness invocations logged so far, and the agent_capability
/// snapshot count and newest sequence.
fn discovery_progress(runtime: &common::TestRuntime) -> (usize, Option<(i64, i64)>) {
    let invocations = common::discovery::argv_log(runtime).map_or(0, |logs| logs.len());
    let snapshot = latest_agent_capability_snapshot(runtime).map(|(count, seq, _)| (count, seq));
    (invocations, snapshot)
}

/// Diagnostic of a discovery wait that timed out: the snapshot rows, the fake harness argv log, and
/// the daemon's stderr.
fn discovery_wait_diagnostic(
    runtime: &common::TestRuntime,
    daemon: &std::process::Child,
) -> String {
    format!(
        "{}\nfake harness argv log: {:?}\ndaemon stderr:\n{}",
        discovery_store_diagnostic(runtime),
        common::discovery::argv_log(runtime),
        common::daemon::stderr_text(daemon)
    )
}

/// A refused discovery pass (the environment cannot be built) at daemon startup must not overwrite the
/// previous availability snapshot, must reach Doctor, and must leave the daemon serving.
#[test]
fn m3_wp13_daemon_refused_discovery_keeps_previous_snapshot() {
    use serde_json::json;
    use thala_domain::projection::{DoctorEntry, DoctorKind};

    let runtime = common::TestRuntime::new().unwrap();
    let discovery_log_dir = runtime.root.path().join("daemon-refusal-discovery-log");
    fs::create_dir_all(&discovery_log_dir).unwrap();
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "discovery_log_dir": discovery_log_dir,
            "discovery_log_per_invocation": true,
        }))
        .unwrap();
    let mut config = daemon_config(&runtime);
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    common::add_git_to_inherited_path(&mut config);
    drop(common::launch::open_test_store(&runtime).unwrap());

    // First start: the healthy environment inventories the agents and persists a snapshot.
    {
        let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
        wait_for_ready(&mut daemon.0, &runtime);
        wait_with_progress(
            "first daemon persisting an agent snapshot",
            Duration::from_secs(30),
            Duration::from_secs(120),
            || {
                let found = latest_agent_capability_snapshot(&runtime)
                    .filter(|(_, _, body)| body.to_ascii_lowercase().contains("codex"));
                (found, discovery_progress(&runtime))
            },
            || discovery_wait_diagnostic(&runtime, &daemon.0),
        );
    }
    // The first run may still persist a later per-harness pass while its daemon and Core wind down
    // (m4-wp5-r15-rulings). Baseline is the last snapshot once the first run has gone quiet.
    let previous = settled_agent_capability_snapshot(&runtime);

    // Second start: the discovery environment cannot be built, because the toolchain path is missing.
    config.toolchain_executables.insert(
        "cargo".into(),
        runtime
            .root
            .path()
            .join("missing-toolchain")
            .join("cargo")
            .to_string_lossy()
            .into_owned(),
    );
    common::add_git_to_inherited_path(&mut config);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);

    // The daemon keeps ticking, so a discovery result it would persist late has time to appear.
    thread::sleep(Duration::from_millis(
        config.tick_interval_ms.saturating_mul(3),
    ));
    let after = latest_agent_capability_snapshot(&runtime).expect("previous snapshot survives");
    assert_eq!(
        after, previous,
        "a refused discovery pass must not persist an empty or replacement agent snapshot"
    );

    // The refusal reaches Doctor through the daemon's own doctor file.
    let doctor_path = Path::new(&runtime.paths.state_dir).join("daemon-doctor.json");
    let is_refusal = |entry: &DoctorEntry| {
        entry.kind == DoctorKind::AgentUnavailable && entry.detail.starts_with("盤點環境不可用")
    };
    wait_with_progress(
        "refused startup discovery reaching daemon-doctor.json",
        Duration::from_secs(30),
        Duration::from_secs(120),
        || {
            let refused = fs::read(&doctor_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
                .is_some_and(|entries| entries.iter().any(is_refusal));
            (refused.then_some(()), discovery_progress(&runtime))
        },
        || discovery_wait_diagnostic(&runtime, &daemon.0),
    );

    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Doctor,
    };
    match thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request)
        .expect("monitor keeps serving after a refused discovery pass")
    {
        MonitorReply::Doctor(doctor) => assert!(
            doctor.entries.iter().any(is_refusal),
            "monitor Doctor lacks the discovery refusal: {:?}",
            doctor.entries
        ),
        _ => panic!("monitor answered Doctor with an unexpected reply"),
    }
}

/// Row count, newest sequence, and body of the agent_capability snapshots; `None` when unreadable.
/// Waits until the latest agent snapshot stays unchanged for one second (bounded at 60 seconds).
fn settled_agent_capability_snapshot(runtime: &common::TestRuntime) -> (i64, i64, String) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut last = latest_agent_capability_snapshot(runtime);
    let mut stable_since = std::time::Instant::now();
    loop {
        thread::sleep(Duration::from_millis(100));
        let current = latest_agent_capability_snapshot(runtime);
        if current != last {
            last = current;
            stable_since = std::time::Instant::now();
        } else if last.is_some() && stable_since.elapsed() >= Duration::from_secs(1) {
            return last.unwrap();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "first daemon run never settled its agent snapshot: {last:?}"
        );
    }
}

fn latest_agent_capability_snapshot(runtime: &common::TestRuntime) -> Option<(i64, i64, String)> {
    let connection = thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).ok()?;
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE kind = 'agent_capability'",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let (seq, body): (i64, String) = connection
        .query_row(
            "SELECT observed_seq, body_json FROM snapshots WHERE kind = 'agent_capability' \
             ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    Some((count, seq, body))
}

/// Wall-clock whole seconds, the clock and unit launch uses to judge inventory age.
fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// `observed_unix` of the codex record in the daemon's latest persisted inventory snapshot, or
/// `None` while that snapshot is not readable yet.
fn persisted_codex_observed_unix(runtime: &common::TestRuntime) -> Option<u64> {
    let connection = thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).ok()?;
    let body: String = connection
        .query_row(
            "SELECT body_json FROM snapshots WHERE kind = 'agent_capability' \
             ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let snapshot: serde_json::Value = serde_json::from_str(&body).ok()?;
    snapshot
        .pointer("/agent_capability/discovered")?
        .as_array()?
        .iter()
        .find(|record| {
            record
                .get("harness")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|harness| harness.eq_ignore_ascii_case("codex"))
        })?
        .get("observed_unix")?
        .as_u64()
}

fn daemon_config(runtime: &common::TestRuntime) -> thala_daemon::config::DaemonConfig {
    common::daemon_config(runtime).unwrap()
}

/// Discovery snapshots the daemon persisted, for a failed startup inventory: each agent_capability
/// row's observed sequence and the start of its body.
fn discovery_store_diagnostic(runtime: &common::TestRuntime) -> String {
    let connection = match thala_store::connection::open_path(Path::new(&runtime.paths.state_db)) {
        Ok(connection) => connection,
        Err(error) => return format!("discovery store: cannot open state db: {error}"),
    };
    let rows = connection
        .prepare(
            "SELECT observed_seq, substr(body_json, 1, 400) FROM snapshots \
             WHERE kind = 'agent_capability' ORDER BY observed_seq",
        )
        .and_then(|mut statement| {
            statement
                .query_map([], |row| {
                    Ok(format!(
                        "observed_seq={} body={}",
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()
        });
    match rows {
        Ok(rows) => format!(
            "agent_capability snapshots ({}):\n{}",
            rows.len(),
            rows.join("\n")
        ),
        Err(error) => format!("discovery store: query failed: {error}"),
    }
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
    launch_fixture_with_report(config, connection, job, runtime_instance_id, process_tree).0
}

/// Like [`launch_fixture_with_process_tree`], and also returns launch's own report (the harnesses it
/// asked to refresh and its doctor entries), so a test that fails later can show what launch saw.
fn launch_fixture_with_report(
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    job: &thala_domain::job::Job,
    runtime_instance_id: &str,
    process_tree: &dyn ProcessTreePort,
) -> (Vec<std::process::Child>, String) {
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
    let mut doctor = Vec::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        config,
        connection,
        runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut children,
        process_tree,
    )
    .unwrap();
    let report = format!("launch_ready_jobs returned {refresh:?}; doctor entries: {doctor:?}");
    // Shown only when a later wait in the test fails: launch's doctor entries explain a refused or
    // abandoned launch.
    eprintln!("{report}");
    assert_eq!(children.len(), 1, "one Ready job creates one wrapper");
    (children, report)
}

fn wait_for_runtime_file(runtime: &common::TestRuntime, job: &thala_domain::job::Job) {
    let directory = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let record = wait_with_progress(
        "wrapper publishing runtime.json",
        Duration::from_secs(30),
        Duration::from_secs(120),
        || {
            let record = thala_daemon::envelope_io::read_json::<thala_domain::job::RuntimeRecord>(
                directory.join("runtime.json"),
            )
            .ok();
            let progress = fs::read_dir(&directory).ok().map(|entries| {
                let mut entries = entries
                    .filter_map(Result::ok)
                    .map(|entry| (entry.file_name(), entry.metadata().ok().map(|m| m.len())))
                    .collect::<Vec<_>>();
                entries.sort();
                entries
            });
            (record, progress)
        },
        || common::wp7::launch_tree_diagnostic(&runtime.paths, Some(&job.r#ref)),
    );
    assert_eq!(record.job, job.r#ref);
}

fn remove_stale_unix_monitor_endpoint(config: &thala_daemon::config::DaemonConfig) {
    #[cfg(unix)]
    if Path::new(&config.paths.monitor_endpoint).exists() {
        fs::remove_file(&config.paths.monitor_endpoint).unwrap();
    }
    #[cfg(windows)]
    let _ = config;
}

/// Holds the fake job until the test writes the returned release file. The timeout only bounds a
/// leaked job after a failed test, and is far longer than any window in which the job must live.
fn configure_job_release_gate(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> PathBuf {
    let release = runtime.root.path().join("release-fake-harness");
    let scenario = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture must point at the fake harness scenario");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario).unwrap()).unwrap();
    value["wait_for_release_file"] = serde_json::json!(release);
    // This is only orphan cleanup. It must outlast two 120-second readiness watchdogs so a
    // successful but slow restart cannot end the job before the liveness assertion.
    value["wait_timeout_ms"] = serde_json::json!(300_000);
    fs::write(scenario, serde_json::to_vec(&value).unwrap()).unwrap();
    release
}

/// The fake harness blocks at launch until the test creates `release` (the `wait_for_release_file`
/// synchronization point). Used where a test must control exactly when a job exits.
fn configure_release_file(config: &thala_daemon::config::DaemonConfig, release: &Path) {
    let scenario = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture must point at the fake harness scenario");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario).unwrap()).unwrap();
    value["wait_for_release_file"] = serde_json::json!(release);
    value["wait_timeout_ms"] = serde_json::json!(60_000);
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
    // Waits for a positive event only; Windows pwsh cold starts can take several seconds.
    let deadline = Instant::now() + Duration::from_secs(30);
    while fs::read_to_string(count)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default()
        < 1
    {
        assert!(
            Instant::now() < deadline,
            "fake harness did not start; exec count file {count:?} holds {:?}\n{}\n{}",
            fs::read_to_string(count).ok(),
            common::wp7::harness_executable_diagnostic(&config.harness_executables),
            common::wp7::launch_tree_diagnostic(&config.paths, None)
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn s11_2_daemon_ready_file_round_trips_through_monitor_reader() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    common::add_git_to_inherited_path(&mut config);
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
        protocol: MonitorProtocolVersion(3),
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
    let mut config = daemon_config(&runtime);
    common::add_git_to_inherited_path(&mut config);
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
    common::add_git_to_inherited_path(&mut config);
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
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::RuntimeStatus,
        },
    )
    .unwrap();
    assert!(matches!(status, MonitorReply::RuntimeStatus(view)
        if view.runtime_instance_id.as_deref() == Some(expected_runtime_instance_id.as_str()) && view.isolation.is_none()));
}

/// A `core-stop` flag left in the state directory before the daemon starts belongs to an earlier Core
/// generation. The daemon must clear it before spawning its Core, or the new Core exits right after
/// publishing its identity (Windows stop protocol) and never completes a tick.
#[test]
fn s17f_wp12b_daemon_clears_stale_core_stop_before_core_spawn() {
    let runtime = common::TestRuntime::new().unwrap();
    let state_dir = Path::new(&runtime.paths.state_dir);
    fs::write(state_dir.join("core-stop"), b"stop").unwrap();
    // This Core is real and runs git on its inherited PATH, so on Windows the fixture must carry the Git
    // directory.
    let mut config = daemon_config(&runtime);
    common::add_git_to_inherited_path(&mut config);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);

    assert!(
        common::poll_until(Duration::from_secs(10), || state_dir
            .join("core-tick.json")
            .is_file()),
        "Core did not complete its first tick after a stale core-stop flag; stderr: {}",
        common::daemon::stderr_text(&daemon.0)
    );
    assert!(
        !state_dir.join("core-stop").exists(),
        "the daemon must remove the stale core-stop flag before spawning a Core"
    );
    let stderr = common::daemon::stderr_text(&daemon.0);
    assert!(
        stderr.contains("removed stale core-stop flag before spawning Core"),
        "stderr: {stderr}"
    );
}

#[test]
fn s11_2_second_daemon_refuses_to_start() {
    for lock_contents in [b"".as_slice(), b"{ half-written".as_slice()] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = daemon_config(&runtime);
        common::add_git_to_inherited_path(&mut config);
        config.same_uid_execution_enabled = false;
        let lock_path = Path::new(&runtime.paths.state_dir).join("daemon.lock");
        fs::write(&lock_path, lock_contents).unwrap();
        let mut first = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
        // The first daemon's identity is daemon-ready.json (wait_for_ready checks its pid). daemon.lock
        // is not read while it is locked: on Windows LockFileEx makes other handles' reads fail with
        // ERROR_LOCK_VIOLATION (m3-wp7-r6-rulings).
        let _ready = wait_for_ready(&mut first.0, &runtime);
        // Guarded like the first daemon: if the singleton fails, the second process must not outlive the test.
        let mut second = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
        let (status, stderr) = wait_for_exit(&mut second.0);
        assert!(!status.success());
        assert!(stderr.contains("daemon.lock is held"), "stderr: {stderr}");
        first.0.kill().unwrap();
        first.0.wait().unwrap();
        // The lock is released once the first daemon exits. The second daemon must not have rewritten
        // the preexisting bytes, which are diagnostic only.
        assert_eq!(fs::read(&lock_path).unwrap(), lock_contents);
    }
}

#[test]
fn s17c_8_runtime_instance_reused_across_daemon_restart() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    common::add_git_to_inherited_path(&mut config);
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

/// m3-wp10-r14-rulings (c): the epoch-gate waits fail only without progress, not at a fixed deadline.
/// Progress is a changed mtime of core-tick.json, daemon-doctor.json or daemon-ready.json, a new facts
/// row, or new daemon stderr. A wait fails after 30 s without progress, or after 120 s in total.
const EPOCH_WAIT_STALL_LIMIT: Duration = Duration::from_secs(30);
const EPOCH_WAIT_TOTAL_LIMIT: Duration = Duration::from_secs(120);

type EpochWaitSignature = (
    Option<std::time::SystemTime>,
    Option<std::time::SystemTime>,
    Option<std::time::SystemTime>,
    i64,
    usize,
);

fn epoch_wait_signature(
    runtime: &common::TestRuntime,
    daemon: &std::process::Child,
) -> EpochWaitSignature {
    let state = Path::new(&runtime.paths.state_dir);
    let modified = |name: &str| fs::metadata(state.join(name)).ok()?.modified().ok();
    let facts_sequence = common::launch::open_test_store(runtime)
        .ok()
        .and_then(|connection| {
            connection
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
        })
        .unwrap_or_default();
    (
        modified("core-tick.json"),
        modified("daemon-doctor.json"),
        modified("daemon-ready.json"),
        facts_sequence,
        common::daemon::stderr_text(daemon).len(),
    )
}

struct ProgressWait {
    started: Instant,
    last_progress: Instant,
    last_signature: Option<EpochWaitSignature>,
}

impl ProgressWait {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            last_progress: now,
            last_signature: None,
        }
    }

    /// Panics once the wait stalls or runs over its total budget; the message carries daemon stderr.
    fn check(&mut self, runtime: &common::TestRuntime, daemon: &std::process::Child, what: &str) {
        let signature = epoch_wait_signature(runtime, daemon);
        if self.last_signature != Some(signature) {
            self.last_signature = Some(signature);
            self.last_progress = Instant::now();
        }
        let stalled = self.last_progress.elapsed() >= EPOCH_WAIT_STALL_LIMIT;
        let overall = self.started.elapsed() >= EPOCH_WAIT_TOTAL_LIMIT;
        if stalled || overall {
            let reason = if stalled {
                format!("no progress for {EPOCH_WAIT_STALL_LIMIT:?}")
            } else {
                format!("still waiting after {EPOCH_WAIT_TOTAL_LIMIT:?}")
            };
            panic!(
                "{what} ({reason})\ndaemon stderr:\n{}",
                common::daemon::stderr_text(daemon)
            );
        }
    }
}

#[test]
fn m3_wp7_runtime_epoch_gate_retries_after_live_job_exits_without_daemon_restart() {
    use thala_domain::projection::DoctorKind;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    // m3-wp7-r12-rulings (e): the job is released by this test, not by a sleep, so the closed gate is
    // observed for as long as the test needs.
    let release = runtime.root.path().join("epoch-gate-release");
    configure_release_file(&config, &release);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    let previous_instance = prepare_test_runtime_instance(&connection);
    let wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &previous_instance,
        &process_tree,
    ));
    wait_for_fake_harness_start(&config);
    let epoch_file = runtime.root.path().join("runtime-epoch.txt");
    fs::write(&epoch_file, b"ri-wp7-test").unwrap();
    let epoch_path = epoch_file.to_string_lossy().into_owned();
    let daemon_env = [
        ("THALA_TEST_RUNTIME_EPOCH_FILE", epoch_path.as_str()),
        common::daemon::FAST_CORE_RESTART_ENV[0],
        common::daemon::FAST_CORE_RESTART_ENV[1],
    ];
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(&runtime, &config, &daemon_env).unwrap(),
    );
    let ready_before = wait_for_ready(&mut daemon.0, &runtime);
    assert_eq!(ready_before["runtime_instance_id"], previous_instance);
    fs::write(&epoch_file, b"ri-wp7-next").unwrap();

    let doctor_request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Doctor,
    };
    let mut doctor_wait = ProgressWait::new();
    loop {
        let report =
            thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &doctor_request)
                .expect("monitor remains live while the epoch gate is closed");
        if matches!(report, MonitorReply::Doctor(ref doctor)
            if doctor.entries.iter().any(|entry| entry.kind == DoctorKind::JobUndetermined && entry.job.as_ref() == Some(&job.r#ref)))
        {
            break;
        }
        doctor_wait.check(
            &runtime,
            &daemon.0,
            "epoch gate did not retain its Doctor entry",
        );
        thread::sleep(Duration::from_millis(10));
    }
    let while_alive: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(&runtime.paths.state_dir).join("daemon-ready.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(while_alive["runtime_instance_id"], previous_instance);
    let job_runtime: thala_domain::job::RuntimeRecord = thala_daemon::envelope_io::read_json(
        Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
            .join("runtime.json"),
    )
    .unwrap();
    #[cfg(unix)]
    let alive =
        thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&job_runtime);
    #[cfg(windows)]
    let alive =
        thala_daemon::platform::windows::process_tree_port(Default::default()).probe(&job_runtime);
    assert_eq!(
        thala_domain::job::inspect_outcome(&alive),
        thala_domain::job::InspectOutcome::Alive,
        "the epoch change must not kill the live job"
    );
    // Only now does the job exit; the gate reopens on a later tick.
    fs::write(&release, b"release").unwrap();

    let expected_epoch = "ri-wp7-next";
    let mut ready_wait = ProgressWait::new();
    let ready_path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let updated = loop {
        let ready: serde_json::Value =
            serde_json::from_slice(&fs::read(&ready_path).unwrap()).unwrap();
        if ready["runtime_instance_id"] != ready_before["runtime_instance_id"] {
            break ready;
        }
        ready_wait.check(
            &runtime,
            &daemon.0,
            "daemon did not reopen the epoch gate after job exit",
        );
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon must stay alive through epoch recovery"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .unwrap();
    assert_eq!(instance.epoch, expected_epoch);
    assert_eq!(updated["runtime_instance_id"], instance.runtime_instance_id);
    // m3-wp7-r12-rulings (d): the gate records the exit it waited for as runtime_instance_changed (§6.8).
    let exit_reason: String = connection
        .query_row(
            "SELECT reason FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("the gate records the exit of the job it waited for");
    assert_eq!(exit_reason, "runtime_instance_changed");
    // The Doctor snapshot is rewritten at the end of the tick that closes the gate, so it can
    // still name the job for one tick after daemon-ready.json has moved to the new instance.
    let mut settle_wait = ProgressWait::new();
    loop {
        let latest_doctor =
            thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &doctor_request)
                .unwrap();
        if matches!(latest_doctor, MonitorReply::Doctor(ref doctor)
            if doctor.entries.iter().all(|entry| entry.job.as_ref() != Some(&job.r#ref)))
        {
            break;
        }
        settle_wait.check(
            &runtime,
            &daemon.0,
            "Doctor kept the job entry after the epoch gate passed",
        );
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon must stay alive while the Doctor snapshot settles"
        );
        thread::sleep(Duration::from_millis(10));
    }
    daemon.0.kill().unwrap();
    daemon.0.wait().unwrap();
    drop(wrappers);
}

/// m3-wp10 round 15: the epoch gate's pass that blocked on a live job is held at the test pause. The job
/// then exits and Core collects it (`terminal_collected = 1`) before the next pass. That pass must still
/// wait for the job's exit row and must write it, not open the gate without it.
#[test]
fn m3_wp10_r15_epoch_gate_keeps_job_collected_between_passes_until_exit_row() {
    run_epoch_gate_collected_between_passes(false);
}

/// m3-wp10 round 16: a collected job whose runtime.json and launch.json are both gone has no tree to probe.
/// The gate records its exit from the collection state and opens without waiting forever.
#[test]
fn m3_wp10_r16_collected_job_without_runtime_or_launch_records_gets_exit_row() {
    run_epoch_gate_collected_between_passes(true);
}

fn run_epoch_gate_collected_between_passes(remove_records: bool) {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let release = runtime.root.path().join("epoch-gate-release");
    configure_release_file(&config, &release);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    let previous_instance = prepare_test_runtime_instance(&connection);
    let wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &previous_instance,
        &process_tree,
    ));
    wait_for_fake_harness_start(&config);
    let epoch_file = runtime.root.path().join("runtime-epoch.txt");
    fs::write(&epoch_file, b"ri-wp7-test").unwrap();
    let epoch_path = epoch_file.to_string_lossy().into_owned();
    // The pause is armed before the epoch changes, so the first blocked gate pass holds at it.
    let pause_path = runtime.root.path().join("epoch-gate-pause");
    let pause_entered = runtime.root.path().join("epoch-gate-pause.entered");
    fs::write(&pause_path, b"pause").unwrap();
    let pause_str = pause_path.to_string_lossy().into_owned();
    let daemon_env = [
        ("THALA_TEST_RUNTIME_EPOCH_FILE", epoch_path.as_str()),
        ("THALA_TEST_DAEMON_EPOCH_GATE_PAUSE", pause_str.as_str()),
        common::daemon::FAST_CORE_RESTART_ENV[0],
        common::daemon::FAST_CORE_RESTART_ENV[1],
    ];
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(&runtime, &config, &daemon_env).unwrap(),
    );
    let ready_before = wait_for_ready(&mut daemon.0, &runtime);
    assert_eq!(ready_before["runtime_instance_id"], previous_instance);
    fs::write(&epoch_file, b"ri-wp7-next").unwrap();

    // The first gate pass sees the live job, blocks, and holds at the pause.
    let mut entered_wait = ProgressWait::new();
    while !pause_entered.exists() {
        entered_wait.check(
            &runtime,
            &daemon.0,
            "epoch gate did not reach the test pause",
        );
        thread::sleep(Duration::from_millis(10));
    }
    let runtime_json_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("runtime.json");
    assert!(
        runtime_json_path.exists(),
        "the launched job keeps its runtime record"
    );

    // The job exits and Core collects it while the gate is held, so the next pass no longer sees it
    // as uncollected.
    fs::write(&release, b"release").unwrap();
    let mut collected_wait = ProgressWait::new();
    loop {
        let (state, collected): (String, i64) = connection
            .query_row(
                "SELECT state, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        if state == "terminal" && collected == 1 {
            break;
        }
        collected_wait.check(
            &runtime,
            &daemon.0,
            "Core did not collect the job during the gate pause",
        );
        thread::sleep(Duration::from_millis(10));
    }
    if remove_records {
        let runtime_dir = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
        fs::remove_file(runtime_dir.join("launch.json")).unwrap();
    }
    let exits_before_release: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        exits_before_release, 0,
        "no exit row exists while the gate is held"
    );

    // Release the pause. The next pass must record the collected job's exit before it opens the gate.
    fs::remove_file(&pause_path).unwrap();
    let ready_path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let mut ready_wait = ProgressWait::new();
    let updated = loop {
        let ready: serde_json::Value =
            serde_json::from_slice(&fs::read(&ready_path).unwrap()).unwrap();
        if ready["runtime_instance_id"] != ready_before["runtime_instance_id"] {
            break ready;
        }
        ready_wait.check(
            &runtime,
            &daemon.0,
            "daemon did not reopen the epoch gate after the collected job exited",
        );
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon must stay alive through epoch recovery"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .unwrap();
    assert_eq!(updated["runtime_instance_id"], instance.runtime_instance_id);
    let exit_reason: String = connection
        .query_row(
            "SELECT reason FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("the gate records the exit of a job that Core collected between passes");
    assert_eq!(exit_reason, "runtime_instance_changed");
    daemon.0.kill().unwrap();
    daemon.0.wait().unwrap();
    drop(wrappers);
}

#[test]
fn c8_b_daemon_sigkill_rediscovers_by_durable_identity() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    // The Core is the passive stub: a real Core would derive and harvest this job itself.
    let passive = PassiveCore::new(&runtime);
    let release = configure_job_release_gate(&runtime, &config);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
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

    let stub_env = passive_core_env(&passive, &common::daemon::FAST_CORE_RESTART_ENV);
    let mut first =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready(&mut first.0, &runtime);
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    remove_stale_unix_monitor_endpoint(&config);

    let mut restarted =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready(&mut restarted.0, &runtime);
    let after: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(
        after, before,
        "restart must retain the durable runtime identity"
    );
    #[cfg(unix)]
    let facts = thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&after);
    #[cfg(windows)]
    let facts =
        thala_daemon::platform::windows::process_tree_port(Default::default()).probe(&after);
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

    fs::write(&release, b"restart verified; job may finish").unwrap();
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
    // This fixture drives harvest through stub_core_harvest, just like the other C8-b fixtures.
    // A real Core can collect terminal.json before that call and make it return AlreadyCollected.
    let passive = PassiveCore::new(&runtime);
    let release = configure_job_release_gate(&runtime, &config);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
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
    fs::write(&release, b"daemon is down; job may finish").unwrap();
    wrappers.0.remove(0).wait().unwrap();
    disable_background_discovery(&mut config);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(runtime_dir.join("terminal.json").is_file());
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
    assert_eq!(terminal.job, job.r#ref);
    assert_eq!(terminal.exit_code, Some(0));
    assert!(!terminal.timed_out);

    let mut restarted = RunningDaemon(
        common::daemon::spawn_daemon_with_env(&runtime, &config, &passive.env()).unwrap(),
    );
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
    let outcome = common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    assert!(
        matches!(outcome, thala_store::write::HarvestOutcome::Collected(_)),
        "manual harvest outcome: {outcome:?}"
    );
    let rows = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].r#ref, job.r#ref);
    assert_eq!(rows[0].generation, job.generation);
    assert!(matches!(
        rows[0].state,
        thala_domain::job::JobState::Terminal {
            collected: true,
            ..
        }
    ));
    let results = thala_store::facts::load_job_results(&connection, &job.claim).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].binding.job, job.r#ref);
    assert_eq!(results[0].terminal_exit, Some(0));
    assert!(matches!(
        results[0].outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
}

#[test]
fn c8_b_new_daemon_can_inspect_cancel_collect_without_being_parent() {
    use rusqlite::OptionalExtension;
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    // The Core is the passive stub: a real Core would derive and harvest this job itself.
    let passive = PassiveCore::new(&runtime);
    let _release = configure_job_release_gate(&runtime, &config);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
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
    let alive = thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&record);
    #[cfg(windows)]
    let alive =
        thala_daemon::platform::windows::process_tree_port(Default::default()).probe(&record);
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

    let stub_env = passive_core_env(&passive, &common::daemon::FAST_CORE_RESTART_ENV);
    let mut restarted =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready(&mut restarted.0, &runtime);
    wrappers.0.remove(0).wait().unwrap();
    assert!(runtime_dir.join("terminal.json").is_file());
    #[cfg(unix)]
    let facts = thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&record);
    #[cfg(windows)]
    let facts =
        thala_daemon::platform::windows::process_tree_port(Default::default()).probe(&record);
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

#[cfg(windows)]
#[test]
fn s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name() {
    use rusqlite::OptionalExtension;
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason, ProcessTreeRef};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let _release = configure_job_release_gate(&runtime, &config);
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let (launched, launch_report) = launch_fixture_with_report(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    );
    let mut wrappers = RunningWrappers(launched);
    wait_for_runtime_file(&runtime, &job);
    wait_for_fake_harness_start(&config);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let ProcessTreeRef::JobObject { name } = &record.process_tree else {
        panic!("Windows runtime must persist a named Job Object");
    };
    assert_eq!(
        name,
        &thala_daemon::platform::windows::job_object_name(&launch),
        "the new daemon must be able to reconstruct the named object identity"
    );

    let mut first_daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut first_daemon.0, &runtime);
    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::StaleAttempt,
        detail: NonEmptyString::new("cancel survives daemon restart").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    // The runtime directory must still exist here. If it is gone, launch or rediscovery moved it:
    // the diagnostic lists the isolation root and each wrapper's stderr log.
    assert!(
        runtime_dir.is_dir(),
        "job runtime directory is missing before cancel.json; {launch_report}; {}",
        common::wp7::launch_tree_diagnostic(&config.paths, Some(&job.r#ref))
    );
    // The daemon persists cancel.json itself once it sees the SQLite row, through the same
    // `cancel.json.tmp` name. Writing the file first keeps the two writers from overlapping: the
    // writer that loses such a race fails its rename with ERROR_FILE_NOT_FOUND (observed on the
    // Windows CI of feature/m3-wp7-ci-r12).
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("cancel.json"), &intent)
        .unwrap_or_else(|error| {
            panic!(
                "cancel.json write failed: {error}; daemon stderr:\n{}\n{}",
                common::daemon::stderr_text(&first_daemon.0),
                common::wp7::launch_tree_diagnostic(&config.paths, Some(&job.r#ref))
            )
        });
    thala_store::write::request_job_cancel(&connection, &intent).unwrap();
    first_daemon.0.kill().unwrap();
    first_daemon.0.wait().unwrap();
    assert_eq!(
        thala_domain::job::inspect_outcome(&process_tree.probe(&record)),
        thala_domain::job::InspectOutcome::Alive,
        "job object membership keeps the tree alive after TerminateProcess(daemon)"
    );

    let mut restarted = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut restarted.0, &runtime);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let inspect = process_tree.probe(&record);
        if thala_domain::job::inspect_outcome(&inspect) == thala_domain::job::InspectOutcome::Exited
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "restarted daemon did not reopen and cancel Job Object"
        );
        thread::sleep(Duration::from_millis(20));
    }
    wrappers.0.remove(0).wait().unwrap();
    let exit_reason_deadline = Instant::now() + Duration::from_secs(5);
    let reason = loop {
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
            Instant::now() < exit_reason_deadline,
            "restarted daemon did not persist the process-tree exit"
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(reason, "tree_exited");
    // The restarted daemon's Core ticks harvest a launched row as soon as its exit row exists, so
    // the stub below can lose that race and report `AlreadyCollected` (Windows CI r4/r7/r8/r9 with
    // the same final assertion). Wait (bounded at 30 s) for the collected flag Core persists, then
    // harvest through the stub: either outcome means the job was collected.
    let collect_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let collected: Option<i64> = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        if collected == Some(1) {
            break;
        }
        assert!(
            Instant::now() < collect_deadline,
            "job was not collected after the process-tree exit; {}",
            common::wp7::launch_tree_diagnostic(&config.paths, Some(&job.r#ref))
        );
        thread::sleep(Duration::from_millis(20));
    }
    let harvest = common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    assert!(
        matches!(
            harvest,
            thala_store::write::HarvestOutcome::Collected(_)
                | thala_store::write::HarvestOutcome::AlreadyCollected
        ),
        "stub harvest after collection returned {harvest:?}; {}",
        common::wp7::launch_tree_diagnostic(&config.paths, Some(&job.r#ref))
    );
    restarted.0.kill().unwrap();
    restarted.0.wait().unwrap();
}

#[test]
fn s11_cancel_after_daemon_restart_uses_durable_identity() {
    use rusqlite::OptionalExtension;
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason};

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 30_000;
    let _release = configure_job_release_gate(&runtime, &config);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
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
    let mut first = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut first.0, &runtime);
    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::StaleAttempt,
        detail: NonEmptyString::new("durable cancel restart fixture").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    thala_store::write::request_job_cancel(&connection, &intent).unwrap();
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    #[cfg(unix)]
    remove_stale_unix_monitor_endpoint(&config);
    config.tick_interval_ms = 10;

    let mut restarted = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut restarted.0, &runtime);
    let cancel_path = runtime_dir.join("cancel.json");
    let cancel_deadline = Instant::now() + Duration::from_secs(3);
    while !cancel_path.is_file() {
        assert!(
            Instant::now() < cancel_deadline,
            "daemon did not materialize the SQLite cancel request"
        );
        thread::sleep(Duration::from_millis(10));
    }
    wrappers.0.remove(0).wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let facts = match &record.process_tree {
            #[cfg(unix)]
            thala_domain::job::ProcessTreeRef::ProcessGroup { .. } => {
                thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&record)
            }
            #[cfg(windows)]
            thala_domain::job::ProcessTreeRef::JobObject { .. } => {
                thala_daemon::platform::windows::process_tree_port(Default::default())
                    .probe(&record)
            }
            _ => panic!("runtime process tree kind does not match this platform"),
        };
        if thala_domain::job::inspect_outcome(&facts) == thala_domain::job::InspectOutcome::Exited {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "restart did not honor durable cancel.json"
        );
        thread::sleep(Duration::from_millis(20));
    }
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
            Instant::now() < deadline,
            "restart did not persist process exit"
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(exit_reason, "tree_exited");
    // The restarted daemon runs a real Core, which may harvest the job before this stub does
    // (same race as s11_2; m3-wp10 ruling): the first stub call accepts either outcome, and the
    // second must observe the durable collected flag.
    let first = common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    assert!(
        matches!(
            first,
            thala_store::write::HarvestOutcome::Collected(_)
                | thala_store::write::HarvestOutcome::AlreadyCollected
        ),
        "first stub harvest after the restart returned {first:?}"
    );
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::AlreadyCollected
    ));
    restarted.0.kill().unwrap();
    restarted.0.wait().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn linux_m3_wp7_daemon_cancels_running_local_gate_from_sqlite_without_harness_table() {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, NonEmptyString, ReservationId, Seq};
    use thala_domain::job::RuntimeInstanceSource;
    use thala_domain::job::{CancelIntent, CancelReason, InputManifest, Job, JobRef, JobState};
    use thala_domain::persona::Persona;

    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = true;
    config.tick_interval_ms = 10;
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3()
        .accepted_candidate("tree-local-gate", "T0")
        .build();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "unit-gate")
        .unwrap()
        .clone();
    let job_ref = JobRef {
        job: JobId::from("job-local-gate-cancel"),
        attempt: 1,
    };
    let reservation = ReservationId::from("reservation-local-gate-cancel");
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: thala_domain::authorization::AgentModel::local_gate(),
        shell: common::platform_shell(),
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(facts.candidates[0].id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: reservation.clone(),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = Budget::new(
        BudgetId::from("budget-local-gate-cancel"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("estimate-local-gate-cancel"),
            budget: budget.id.clone(),
            reservation: reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from("reserve-local-gate-cancel"),
            budget: budget.id,
            reservation,
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    facts.jobs.push(job.clone());
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .unwrap();

    let command = if cfg!(windows) {
        "Start-Sleep -Seconds 30"
    } else {
        "sleep 30"
    };
    let mut launch = common::gate_launch(&runtime, command);
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.persona = job.persona;
    launch.agent_model = job.agent_model.clone();
    launch.stage_contract_digest = job.stage_contract_digest;
    launch.input_manifest_digest = job.input.digest();
    launch.skill_list_digest = job.input.skill_list_digest;
    launch.runtime_instance_id = runtime_instance.runtime_instance_id.clone();
    launch.isolation = thala_domain::job::JobIsolation::SameUidOptIn;
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&launch.job_home).unwrap();
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config_path = runtime.root.path().join("daemon-local-gate-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    let mut wrapper = process_tree
        .spawn_wrapper(
            &launch_path.to_string_lossy(),
            &config_path.to_string_lossy(),
            &launch,
        )
        .unwrap();
    let runtime_path = runtime_dir.join("runtime.json");
    let terminal_path = runtime_dir.join("terminal.json");
    let runtime_deadline = Instant::now() + Duration::from_secs(5);
    while !runtime_path.is_file() {
        if terminal_path.is_file() {
            let terminal: thala_domain::job::TerminalRecord =
                thala_daemon::envelope_io::read_json(&terminal_path).unwrap();
            panic!("local_gate wrapper rejected launch before runtime: {terminal:?}");
        }
        assert!(
            Instant::now() < runtime_deadline,
            "local_gate wrapper did not write runtime.json"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::launch_job(
        &connection,
        &job.r#ref,
        &runtime_record.envelope,
        runtime_record.launched_unix,
    )
    .unwrap();
    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::StaleAttempt,
        detail: NonEmptyString::new("cancel running local gate").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    thala_store::write::request_job_cancel(&connection, &intent).unwrap();

    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);
    let cancel_path = runtime_dir.join("cancel.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cancel_path.is_file()
        || thala_domain::job::inspect_outcome(&process_tree.probe(&runtime_record))
            != thala_domain::job::InspectOutcome::Exited
    {
        assert!(
            Instant::now() < deadline,
            "daemon did not cancel the running local gate"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let persisted: CancelIntent = thala_daemon::envelope_io::read_json(&cancel_path).unwrap();
    assert_eq!(persisted, intent);
    let status = daemon.0.kill();
    assert!(status.is_ok());
    daemon.0.wait().unwrap();
    let _ = wrapper.wait();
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
    let partial_lock = b"{ half-written";
    fs::write(&core_lock, partial_lock).unwrap();
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&core_lock)
        .unwrap();
    lock_file.try_lock().unwrap();
    thala_daemon::envelope_io::write_json_atomic(&core_runtime, &identity).unwrap();

    let mut first = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut first.0, &runtime);
    let runtime_before = fs::read(&core_runtime).unwrap();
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
    assert_eq!(
        thala_daemon::platform::process_start_time(core.0.id()).unwrap(),
        start_time,
        "the same Core remains alive and owned after daemon restart"
    );
    assert_eq!(fs::read(&core_runtime).unwrap(), runtime_before);
    second.0.kill().unwrap();
    second.0.wait().unwrap();
    drop(lock_file);
    assert_eq!(fs::read(&core_lock).unwrap(), partial_lock);
}

#[test]
fn c8_core_spawn_lock_reconciles_after_daemon_crashes_before_runtime_identity() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    let test_executable = std::env::current_exe().unwrap();
    let marker = runtime.root.path().join(CORE_LOCK_ACQUIRED_FILE);
    let barrier = runtime.root.path().join(CORE_LOCK_BARRIER_FILE);
    let stop = runtime.root.path().join("stop-core-lock-stub");
    let spawns = runtime.root.path().join("core-stub-spawns");
    let core_lock_path = Path::new(&runtime.paths.state_dir).join("core.lock");
    fs::write(&core_lock_path, b"").unwrap();
    // Armed before the daemon spawns the stub: the stub holds core.lock and publishes no identity
    // while the barrier exists. The daemon forwards only its fixed set of stub variables, so the
    // barrier is found beside the stop file rather than through a dedicated variable.
    fs::write(&barrier, b"armed").unwrap();
    let _stop_guard = CoreLockStubStopGuard(stop.clone());
    let test_executable = test_executable.to_string_lossy().into_owned();
    let stop = stop.to_string_lossy().into_owned();
    let spawns = spawns.to_string_lossy().into_owned();
    let first_env = [
        ("THALA_TEST_CORE_STUB_EXECUTABLE", test_executable.as_str()),
        ("THALA_TEST_CORE_STUB_STOP_PATH", stop.as_str()),
        ("THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH", spawns.as_str()),
    ];

    let mut first = common::daemon::spawn_daemon_with_env(&runtime, &config, &first_env).unwrap();
    let marker_deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        if let Some(status) = first.try_wait().unwrap() {
            panic!("daemon exited before Core lock handshake: {status}");
        }
        assert!(
            Instant::now() < marker_deadline,
            "Core lock handshake timed out"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let core_runtime = Path::new(&runtime.paths.state_dir).join("core-runtime.json");
    assert!(
        !core_runtime.exists(),
        "daemon has not published Core identity before the injected crash point"
    );
    first.kill().unwrap();
    first.wait().unwrap();

    let restart_env = [
        ("THALA_TEST_CORE_STUB_EXECUTABLE", test_executable.as_str()),
        ("THALA_TEST_CORE_STUB_STOP_PATH", stop.as_str()),
        ("THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH", spawns.as_str()),
    ];
    let mut restarted =
        common::daemon::spawn_daemon_with_env(&runtime, &config, &restart_env).unwrap();
    wait_for_ready(&mut restarted, &runtime);
    assert!(
        !core_runtime.exists(),
        "a held Core lock without a runtime identity remains unidentified"
    );
    assert_eq!(
        fs::read_to_string(&spawns).unwrap().lines().count(),
        1,
        "unknown identity does not cause a second Core spawn"
    );
    fs::remove_file(&barrier).unwrap();
    let recovery_deadline = Instant::now() + Duration::from_secs(5);
    while !core_runtime.is_file() {
        assert!(
            Instant::now() < recovery_deadline,
            "restarted daemon did not reconcile the locked Core identity"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let recovered: serde_json::Value =
        serde_json::from_slice(&fs::read(&core_runtime).unwrap()).unwrap();
    let core_pid = recovered["pid"].as_u64().unwrap() as u32;
    assert!(
        thala_daemon::platform::process_start_time(core_pid).is_ok(),
        "the runtime file identifies the live lock holder"
    );
    assert_eq!(
        fs::read_to_string(&spawns).unwrap().lines().count(),
        1,
        "restart does not spawn a second Core"
    );

    let _ = restarted.kill();
    let _ = restarted.wait();
    fs::write(&stop, b"stop").unwrap();
    let core_exit_deadline = Instant::now() + Duration::from_secs(3);
    while thala_daemon::platform::process_start_time(core_pid).is_ok() {
        assert!(
            Instant::now() < core_exit_deadline,
            "stub Core did not stop"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(&core_lock_path).unwrap(), b"");
}

// The test arms the barrier file before the daemon spawns the stub. The stub side of this handshake
// is `common::daemon::run_passive_core_stub`.

struct CoreLockStubStopGuard(PathBuf);

impl Drop for CoreLockStubStopGuard {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, b"stop");
    }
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

/// The daemon runs this test as its passive Core stub (see `common::daemon::PassiveCore`).
#[test]
fn c8_core_lock_stub_process_child() {
    common::daemon::run_passive_core_stub();
}

/// Releases the long-lived Cores of the restart-schedule test when the test ends, so no stub outlives it.
struct CoreRestartScheduleGuard(PathBuf);

impl Drop for CoreRestartScheduleGuard {
    fn drop(&mut self) {
        for index in [10, 20] {
            let _ = fs::write(
                self.0.join(format!("{CORE_RESTART_RELEASE_PREFIX}{index}")),
                b"release",
            );
        }
    }
}

/// Fails the test as soon as Doctor reports that the Core restart budget is exhausted.
fn assert_core_restarts_not_exhausted(
    config: &thala_daemon::config::DaemonConfig,
    daemon: &mut std::process::Child,
) {
    use thala_domain::projection::DoctorKind;
    let reply = thala_daemon::monitor::client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::Doctor,
        },
    )
    .expect("monitor answers Doctor during the restart schedule");
    if let MonitorReply::Doctor(doctor) = reply {
        assert!(
            !doctor
                .entries
                .iter()
                .any(|entry| entry.kind == DoctorKind::CoreRestartsExhausted),
            "the Core restart budget was exhausted; daemon stderr:\n{}",
            common::daemon::stderr_text(daemon)
        );
    }
    assert!(
        daemon.try_wait().unwrap().is_none(),
        "daemon exited during the restart schedule"
    );
}

/// Waits until at least `target` Core spawns are recorded, checking Doctor on every poll.
fn wait_for_core_spawns(
    config: &thala_daemon::config::DaemonConfig,
    daemon: &mut std::process::Child,
    spawns: &Path,
    target: usize,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert_core_restarts_not_exhausted(config, daemon);
        let count = fs::read_to_string(spawns)
            .map(|text| text.lines().count())
            .unwrap_or(0);
        if count >= target {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Core spawn {target} did not start; {count} spawns so far; daemon stderr:\n{}",
            common::daemon::stderr_text(daemon)
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn c8_a_core_restart_backoff_stops_after_ten_fast_deaths() {
    use thala_domain::projection::DoctorKind;

    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = false;
    let test_deadlines = [
        ("THALA_TEST_CORE_RESTART_WINDOW_MS", "300"),
        ("THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS", "10"),
        ("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS", "600"),
        ("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "10"),
    ];
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(&runtime, &config, &test_deadlines).unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);

    let doctor_request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Doctor,
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    // Every pass assigns the result of its monitor request before the assertions read it.
    let mut last_monitor_result: String;
    loop {
        match thala_daemon::monitor::client::request(
            &config.paths.monitor_endpoint,
            &doctor_request,
        ) {
            Ok(MonitorReply::Doctor(doctor)) => {
                if doctor
                    .entries
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::CoreRestartsExhausted)
                {
                    break;
                }
                last_monitor_result = format!(
                    "doctor reply has {} entries, none CoreRestartsExhausted",
                    doctor.entries.len()
                );
            }
            Ok(other) => last_monitor_result = format!("unexpected reply: {other:?}"),
            Err(error) => last_monitor_result = format!("monitor request failed: {error}"),
        }
        assert!(
            Instant::now() < deadline,
            "Core restart exhaustion was not reported; last monitor result: {last_monitor_result}"
        );
        if let Some(status) = daemon.0.try_wait().unwrap() {
            panic!(
                "daemon must keep serving after Core exhaustion; daemon exited with {status}; \
                 last monitor result: {last_monitor_result}"
            );
        }
        thread::sleep(Duration::from_millis(20));
    }

    assert!(daemon.0.try_wait().unwrap().is_none());
    let status = thala_daemon::monitor::client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::RuntimeStatus,
        },
    )
    .expect("monitor remains responsive after Core restart exhaustion");
    assert!(matches!(status, MonitorReply::RuntimeStatus(_)));
}

/// m3-wp7-r12-rulings (f)(1): nine fast deaths, one Core that lives past the restart window, then nine more
/// fast deaths must not exhaust the restart budget. Without the reset of the fast-death count, the tenth
/// death of the first run would exhaust it, and this test would fail at Core 10.
#[test]
fn c8_a_core_restart_fast_death_count_resets_after_a_long_lived_core() {
    const WINDOW_MS: u64 = 1_000;
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = false;
    let test_executable = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let spawns = runtime.root.path().join("core-restart-spawns");
    let stop = runtime.root.path().join("stop-core-restart-schedule");
    fs::write(
        runtime.root.path().join(CORE_RESTART_SCHEDULE_FILE),
        b"armed",
    )
    .unwrap();
    // Declared before the daemon, so the daemon is stopped first and the stubs are released after it.
    let _releases = CoreRestartScheduleGuard(runtime.root.path().to_path_buf());
    let stop = stop.to_string_lossy().into_owned();
    let spawns_path = spawns.to_string_lossy().into_owned();
    let window = WINDOW_MS.to_string();
    let daemon_env = [
        ("THALA_TEST_CORE_STUB_EXECUTABLE", test_executable.as_str()),
        ("THALA_TEST_CORE_STUB_STOP_PATH", stop.as_str()),
        (
            "THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH",
            spawns_path.as_str(),
        ),
        ("THALA_TEST_CORE_RESTART_WINDOW_MS", window.as_str()),
        ("THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS", "10"),
        ("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS", "20"),
        ("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "10"),
    ];
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(&runtime, &config, &daemon_env).unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);

    // Cores 1 to 9 die at once. Core 10 is the first long-lived Core.
    wait_for_core_spawns(&config, &mut daemon.0, &spawns, 10);
    // Core 10 stays up for twice the window after its spawn was observed, so its life exceeds the window.
    thread::sleep(Duration::from_millis(2 * WINDOW_MS));
    fs::write(
        runtime
            .root
            .path()
            .join(format!("{CORE_RESTART_RELEASE_PREFIX}10")),
        b"release",
    )
    .unwrap();
    // Cores 11 to 19 are nine fast deaths after the reset. Core 20 starts only after the ninth of them
    // has been counted, so the budget has not been exhausted at that point.
    wait_for_core_spawns(&config, &mut daemon.0, &spawns, 20);
    assert_core_restarts_not_exhausted(&config, &mut daemon.0);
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

    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    common::initialize_test_store(&config).unwrap();
    let config_path = runtime.root.path().join("daemon-boot-epoch-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args(["--config", &config_path.to_string_lossy()])
        .env_clear()
        .envs(&config.inherited_env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    common::add_git_to_command_path(&mut command);
    for table in &config.harness_tables {
        let executable = config
            .harness_executables
            .get(&table.harness)
            .expect("fixture config resolves fake harness");
        command.env(&table.executable_env, executable);
    }
    let mut daemon = RunningDaemon(common::daemon::DaemonProcess::new(
        common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap(),
        Path::new(&runtime.paths.state_dir),
    ));
    wait_for_ready(&mut daemon.0, &runtime);
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    let instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .expect("daemon records its boot epoch before ready");
    assert_eq!(instance.source, RuntimeInstanceSource::BootEpoch);
    assert_eq!(instance.epoch, first.to_string());
    daemon.0.kill().unwrap();
    daemon.0.wait().unwrap();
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
    common::add_git_to_inherited_path(&mut config);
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

/// Test-support Core restart schedule for a fixture whose Core stub exits at once. The production
/// schedule doubles after every fast death (1, 2, 4 ... s). This schedule keeps a constant 10-second
/// backoff, far longer than the exit-recording deadline of the test below (3 s), so the wait does not
/// depend on the machine's speed (m3-wp7-r12-rulings (e)). The one-millisecond window counts every
/// death as a long-lived Core, so the fast-death counter never reaches its exhaustion limit.
const PINNED_CORE_RESTART_ENV: [(&str, &str); 3] = [
    ("THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS", "10000"),
    ("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS", "10000"),
    ("THALA_TEST_CORE_RESTART_WINDOW_MS", "1"),
];

/// The Core identity file, or None while the daemon is replacing it.
fn read_core_identity(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

#[test]
fn s11_2_core_restart_backoff_does_not_block_exit_recording() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    // This test needs the Core to die so that the daemon restarts it under backoff. The passive stub
    // exits right after it publishes its identity, and it derives nothing that could interfere with
    // the job.
    let passive = PassiveCore::new(&runtime);
    passive.exit_on_spawn();
    let release = runtime.root.path().join("release-fake-harness");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture scenario is configured");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(10_000);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    config.tick_interval_ms = 20;
    drop(connection);

    let stub_env = passive_core_env(&passive, &PINNED_CORE_RESTART_ENV);
    let mut daemon =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    wait_for_fake_harness_start(&config);
    let state_dir = Path::new(&runtime.paths.state_dir);
    let core_runtime = state_dir.join("core-runtime.json");
    let identity_deadline = Instant::now() + Duration::from_secs(4);
    let first = loop {
        if let Some(identity) = read_core_identity(&core_runtime) {
            break identity;
        }
        assert!(
            Instant::now() < identity_deadline,
            "Core identity was not readable; {}",
            common::daemon::core_restart_diagnostic(&mut daemon.0, &runtime)
        );
        thread::sleep(Duration::from_millis(10));
    };
    let first_pid = first["pid"].as_u64().unwrap() as u32;
    // The first Core exits at once. Its restart waits out the 10-second backoff, so no Core runs while
    // the job exits.
    let dead_core_deadline = Instant::now() + Duration::from_secs(2);
    while thala_daemon::platform::process_start_time(first_pid).is_ok() {
        assert!(
            Instant::now() < dead_core_deadline,
            "stub Core stayed alive"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let terminal = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("terminal.json");
    assert!(
        !terminal.exists(),
        "fake harness must remain blocked until explicitly released"
    );

    let released_at = Instant::now();
    fs::write(&release, b"release").unwrap();
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    // The exit must be recorded within 3 s, a third of the 10-second backoff (m3-wp7-r12-rulings (e)).
    let deadline = released_at + Duration::from_secs(3);
    loop {
        let exits: i64 = connection
            .query_row(
                "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if exits == 1 {
            assert!(
                released_at.elapsed() <= Duration::from_secs(3),
                "daemon recorded the exit within one tick"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core backoff blocked daemon rediscovery after job exit"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn linux_s11_2_daemon_sigterm_leaves_jobs_running() {
    s11_2_daemon_shutdown_leaves_jobs_running();
}

#[cfg(windows)]
#[test]
fn windows_s11_2_daemon_ctrl_break_leaves_jobs_running() {
    s11_2_daemon_shutdown_leaves_jobs_running();
}

#[cfg(unix)]
#[test]
fn linux_s11_2_second_shutdown_signal_exits_immediately() {
    s11_2_second_shutdown_signal_exits_immediately();
}

#[cfg(windows)]
#[test]
fn windows_s11_2_second_ctrl_break_exits_immediately() {
    s11_2_second_shutdown_signal_exits_immediately();
}

fn s11_2_second_shutdown_signal_exits_immediately() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let _release = configure_job_release_gate(&runtime, &config);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    ));
    wait_for_fake_harness_start(&config);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    let hold_path = runtime.root.path().join("hold-main-shutdown");
    let marker_path = runtime.root.path().join("main-shutdown-entered");
    let hold_value = hold_path.to_string_lossy().into_owned();
    let marker_value = marker_path.to_string_lossy().into_owned();
    let mut daemon = RunningDaemon(
        spawn_daemon_for_shutdown_with_env(
            &runtime,
            &config,
            &[
                ("THALA_TEST_HOLD_MAIN_SHUTDOWN", hold_value.as_str()),
                ("THALA_TEST_MAIN_SHUTDOWN_MARKER", marker_value.as_str()),
            ],
        )
        .unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);
    let ready_path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    send_shutdown_signal(&daemon.0).unwrap();
    let barrier_deadline = Instant::now() + Duration::from_secs(3);
    while !marker_path.is_file() {
        assert!(
            Instant::now() < barrier_deadline,
            "daemon did not reach shutdown barrier"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        ready_path.is_file(),
        "main-loop cleanup is held behind the barrier"
    );
    let second_signal_at = Instant::now();
    send_shutdown_signal(&daemon.0).unwrap();
    let (status, stderr) = wait_for_exit(&mut daemon.0);
    assert!(status.success(), "daemon stderr: {stderr}");
    assert!(
        second_signal_at.elapsed() < Duration::from_secs(2),
        "second shutdown signal did not exit immediately"
    );
    assert!(
        !ready_path.exists(),
        "second signal removes readiness before fast exit"
    );
    #[cfg(unix)]
    let facts =
        thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&runtime_record);
    #[cfg(windows)]
    let facts = thala_daemon::platform::windows::process_tree_port(Default::default())
        .probe(&runtime_record);
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Alive,
        "second signal leaves the job process tree running"
    );
    drop(wrappers);
}

fn s11_2_daemon_shutdown_leaves_jobs_running() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let release = configure_job_release_gate(&runtime, &config);
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let mut wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    ));
    wait_for_fake_harness_start(&config);
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();

    let state_dir = Path::new(&runtime.paths.state_dir);
    let mut core = RunningFakeCore(spawn_shutdown_core(state_dir, &runtime_instance_id));
    // The held OS lock establishes liveness; the separate runtime file carries the identity.
    // Wait until the Core stub has published that file before the daemon reconciles it.
    wait_for_core_lock_holder(state_dir, core.0.id());
    drop(connection);

    let mut daemon = RunningDaemon(spawn_daemon_for_shutdown(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    #[cfg(unix)]
    {
        let adopted: serde_json::Value =
            serde_json::from_slice(&fs::read(state_dir.join("core-runtime.json")).unwrap())
                .unwrap();
        assert_eq!(
            adopted["pid"],
            core.0.id(),
            "daemon adopts the core-runtime.json identity"
        );
    }
    let ready_path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    send_shutdown_signal(&daemon.0).unwrap();
    let (status, stderr) = wait_for_exit(&mut daemon.0);
    assert!(status.success(), "daemon stderr: {stderr}");
    assert!(!ready_path.exists(), "ready file is removed on shutdown");

    let core_exit_deadline = Instant::now() + Duration::from_secs(3);
    while core.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < core_exit_deadline, "Core did not stop");
        thread::sleep(Duration::from_millis(10));
    }
    let process_tree = platform_process_tree();
    assert_eq!(
        thala_domain::job::inspect_outcome(&process_tree.probe(&runtime_record)),
        thala_domain::job::InspectOutcome::Alive,
        "daemon shutdown leaves the launched job process tree running"
    );

    // The restarted daemon gets a passive Core stub, as the first daemon had. A real Core would
    // collect the terminal record by itself, and the daemon would then never record the exit.
    let passive = PassiveCore::new(&runtime);
    let mut restarted = RunningDaemon(
        spawn_daemon_for_shutdown_with_env(&runtime, &config, &passive.env()).unwrap(),
    );
    wait_for_ready(&mut restarted.0, &runtime);
    // Release the job only after the restarted daemon is ready, so that daemon observes the exit.
    fs::write(&release, b"release").unwrap();
    let terminal_path = runtime_dir.join("terminal.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !terminal_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "job did not finish after daemon restart"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    loop {
        let exits: i64 = connection
            .query_row(
                "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if exits == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon restart did not record job exit"
        );
        thread::sleep(Duration::from_millis(20));
    }
    common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    let collected: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(collected, 1, "stub Core collects the completed job once");

    send_shutdown_signal(&restarted.0).unwrap();
    let (status, stderr) = wait_for_exit(&mut restarted.0);
    assert!(status.success(), "restarted daemon stderr: {stderr}");
    wrappers.0.clear();
}

#[cfg(target_os = "linux")]
#[test]
// Pair with thala-init's supervisor signal-forwarding fixture: this half exercises the real daemon
// and launch process tree, while the init unit test proves it forwards TERM without killing them.
fn s17c_1_sigterm_forwarded_daemon_graceful_jobs_untouched() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let _release = configure_job_release_gate(&runtime, &config);
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    let runtime_instance_id = prepare_test_runtime_instance(&connection);
    let mut wrappers = RunningWrappers(launch_fixture_with_process_tree(
        &config,
        &connection,
        &job,
        &runtime_instance_id,
        &process_tree,
    ));
    wait_for_fake_harness_start(&config);
    wait_for_runtime_file(&runtime, &job);
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    drop(connection);

    let mut daemon = RunningDaemon(spawn_daemon_for_shutdown(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let ready_path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    send_shutdown_signal(&daemon.0).unwrap();
    let (status, stderr) = wait_for_exit(&mut daemon.0);

    assert!(status.success(), "daemon stderr: {stderr}");
    assert!(
        !ready_path.exists(),
        "daemon-ready.json survived graceful shutdown"
    );
    assert_eq!(
        thala_domain::job::inspect_outcome(&platform_process_tree().probe(&runtime_record)),
        thala_domain::job::InspectOutcome::Alive,
        "the real daemon's launched setsid job must remain alive after SIGTERM"
    );
    process_tree
        .kill_tree(&runtime_record, 1)
        .expect("fixture should clean up its launched process tree");
    for wrapper in &mut wrappers.0 {
        let _ = wrapper.kill();
        let _ = wrapper.wait();
    }
}

/// The Core stub publishes its identity separately from the OS lock, so the daemon adopts it
/// rather than spawning a second Core.
#[cfg(unix)]
fn spawn_shutdown_core(state_dir: &Path, runtime_instance_id: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "c8_core_lock_stub_process_child", "--nocapture"])
        .env_clear()
        .env("THALA_TEST_CORE_LOCK_PATH", state_dir.join("core.lock"))
        .env(
            "THALA_TEST_CORE_RUNTIME_PATH",
            state_dir.join("core-runtime.json"),
        )
        .env("THALA_TEST_CORE_RUNTIME_INSTANCE", runtime_instance_id)
        .env(
            "THALA_TEST_CORE_STUB_STOP_PATH",
            state_dir.join("core-stop"),
        )
        .spawn()
        .unwrap()
}

#[cfg(windows)]
fn spawn_shutdown_core(state_dir: &Path, runtime_instance_id: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "s11_2_core_shutdown_process_child",
            "--nocapture",
        ])
        .env_clear()
        .env("THALA_TEST_CORE_SHUTDOWN_CHILD", "1")
        .env("THALA_TEST_CORE_LOCK_PATH", state_dir.join("core.lock"))
        .env(
            "THALA_TEST_CORE_RUNTIME_PATH",
            state_dir.join("core-runtime.json"),
        )
        .env("THALA_TEST_CORE_RUNTIME_INSTANCE", runtime_instance_id)
        .env("THALA_TEST_CORE_STOP_FILE", state_dir.join("core-stop"))
        .spawn()
        .unwrap()
}

/// Wait until the Core stub has published its identity in `core-runtime.json`.
fn wait_for_core_lock_holder(state_dir: &Path, pid: u32) {
    let runtime_path = state_dir.join("core-runtime.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let published = fs::read(&runtime_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        if published.is_some_and(|identity| identity["pid"] == pid) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Core stub did not publish its core-runtime.json identity"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
#[test]
fn s11_2_core_shutdown_process_child() {
    if std::env::var_os("THALA_TEST_CORE_SHUTDOWN_CHILD").is_none() {
        return;
    }
    #[allow(clippy::incompatible_msrv)]
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(std::env::var_os("THALA_TEST_CORE_LOCK_PATH").unwrap())
        .unwrap();
    lock.try_lock().unwrap();
    let identity = serde_json::json!({
        "pid": std::process::id(),
        "process_start_time": thala_daemon::platform::process_start_time(std::process::id()).unwrap(),
        "nonce": "0123456789abcdef0123456789abcdef",
        "runtime_instance_id": std::env::var("THALA_TEST_CORE_RUNTIME_INSTANCE").unwrap(),
    });
    let runtime_path = PathBuf::from(std::env::var_os("THALA_TEST_CORE_RUNTIME_PATH").unwrap());
    thala_daemon::envelope_io::write_json_atomic(&runtime_path, &identity).unwrap();
    let stop_file = std::env::var_os("THALA_TEST_CORE_STOP_FILE").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !Path::new(&stop_file).exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(Path::new(&stop_file).exists(), "Core stop file was written");
}

fn spawn_daemon_for_shutdown(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> std::io::Result<common::daemon::DaemonProcess> {
    spawn_daemon_for_shutdown_with_env(runtime, config, &[])
}

fn spawn_daemon_for_shutdown_with_env(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    daemon_env: &[(&str, &str)],
) -> std::io::Result<common::daemon::DaemonProcess> {
    #[cfg(unix)]
    {
        common::daemon::spawn_daemon_with_env(runtime, config, daemon_env)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        common::initialize_test_store(config)?;
        let config_path = runtime.root.path().join("daemon-shutdown-config.json");
        fs::write(&config_path, serde_json::to_vec(config)?)?;
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
        command
            .args(["--config", &config_path.to_string_lossy()])
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP)
            .env_clear()
            .envs(&config.inherited_env)
            .envs(daemon_env.iter().copied())
            .env("THALA_RUNTIME_INSTANCE_ID", "ri-wp7-test")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null());
        common::add_git_to_command_path(&mut command);
        for table in &config.harness_tables {
            let executable = config
                .harness_executables
                .get(&table.harness)
                .ok_or_else(|| std::io::Error::other("fake harness is unresolved"))?;
            command.env(&table.executable_env, executable);
        }
        let child = common::daemon::spawn_with_stderr_log(&mut command, runtime)?;
        Ok(common::daemon::DaemonProcess::new(
            child,
            Path::new(&runtime.paths.state_dir),
        ))
    }
}

fn send_shutdown_signal(daemon: &std::process::Child) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        thala_daemon::platform::unix::send_sigterm(daemon.id())
    }
    #[cfg(windows)]
    {
        thala_daemon::platform::windows::send_ctrl_break_to_process_group(daemon.id())
    }
}

fn platform_process_tree() -> impl ProcessTreePort {
    #[cfg(unix)]
    {
        thala_daemon::platform::unix::process_tree_port(Default::default())
    }
    #[cfg(windows)]
    {
        thala_daemon::platform::windows::process_tree_port(Default::default())
    }
}
