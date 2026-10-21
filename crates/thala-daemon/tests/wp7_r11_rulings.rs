#![cfg(feature = "test-support")]
// m3-wp7-r11-rulings
// (a) Before a new runtime instance is written, a Ready job is reconciled under the previous instance:
//     a runtime.json naming that instance is adopted (table 6-2 #8), not abandoned as unlaunched.
// (c) Linux shutdown waits while core.lock is held by a Core whose identity is not yet readable,
//     signals it once the identity appears, and returns only after the lock is released.
// The root-mode half of (b) lives in tests/uid_daemon.rs.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use thala_daemon::crash_point::CrashPoint;
use thala_domain::agent::{DiscoveryRecord, HarnessKind};
use thala_domain::job::{Job, JobState, RuntimeInstanceSource};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

struct RunningDaemon(common::daemon::DaemonProcess);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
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

/// Core stand-in for the shutdown tests. It takes core.lock, then waits while the barrier exists.
/// When the barrier is removed it publishes its identity, and it keeps the lock until the stop file
/// appears or the daemon's SIGTERM ends it. Dropping the guard kills it if the test did not.
#[cfg(target_os = "linux")]
struct CoreStub(Child);

#[cfg(target_os = "linux")]
impl CoreStub {
    fn spawn(state: &Path, stop: &Path, barrier: &Path, acquired: &Path) -> Self {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "wp7_r11_core_lock_stub_child", "--nocapture"])
            .env_clear()
            .env("THALA_TEST_R11_CORE_LOCK", state.join("core.lock"))
            .env("THALA_TEST_R11_RUNTIME", state.join("core-runtime.json"))
            .env("THALA_TEST_R11_INSTANCE", "ri-wp7-r11-stub")
            .env("THALA_TEST_R11_STOP", stop)
            .env("THALA_TEST_R11_BARRIER", barrier)
            .env("THALA_TEST_R11_ACQUIRED", acquired)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self(child)
    }
}

#[cfg(target_os = "linux")]
impl Drop for CoreStub {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The stub run by [`CoreStub::spawn`]. It is a no-op unless the stub variables are set.
#[test]
#[allow(clippy::incompatible_msrv)]
fn wp7_r11_core_lock_stub_child() {
    let Some(lock_path) = std::env::var_os("THALA_TEST_R11_CORE_LOCK") else {
        return;
    };
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .unwrap();
    lock.try_lock().unwrap();
    let path = |name: &str| {
        PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("{name} is required")))
    };
    let stop = path("THALA_TEST_R11_STOP");
    let barrier = path("THALA_TEST_R11_BARRIER");
    fs::write(path("THALA_TEST_R11_ACQUIRED"), b"locked").unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    while barrier.exists() && !stop.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if barrier.exists() {
        // Stopped before the identity was published: exit without publishing it.
        return;
    }
    let identity = serde_json::json!({
        "pid": std::process::id(),
        "process_start_time": thala_daemon::platform::process_start_time(std::process::id()).unwrap(),
        "nonce": "0123456789abcdef0123456789abcdef",
        "runtime_instance_id": std::env::var("THALA_TEST_R11_INSTANCE").unwrap(),
    });
    thala_daemon::envelope_io::write_json_atomic(path("THALA_TEST_R11_RUNTIME"), &identity)
        .unwrap();
    while !stop.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_path(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} did not appear within {timeout:?}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_ready(daemon: &mut Child, runtime: &common::TestRuntime) -> serde_json::Value {
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // A SIGKILLed daemon leaves its ready file behind; only this child's file proves readiness.
        if let Some(ready) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .filter(|ready| ready["daemon_pid"] == daemon.id())
        {
            return ready;
        }
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!(
                "daemon exited before ready ({status}): {}",
                common::daemon::stderr_text(daemon)
            );
        }
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn wait_for_exit(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "process {} did not exit within {timeout:?}",
            child.id()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn exec_count(config: &thala_daemon::config::DaemonConfig) -> String {
    let path = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .expect("fixture injects a fake harness count path");
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn job_state(connection: &thala_store::connection::Connection, job: &Job) -> JobState {
    thala_store::facts::load_jobs(connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .expect("the job row exists")
        .state
}

fn codex_discovery(connection: &thala_store::connection::Connection, job: &Job) -> DiscoveryRecord {
    let facts = thala_store::facts::load_claim_facts(connection, &job.claim).unwrap();
    facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("the fixture stores a Codex discovery record")
}

/// The daemon runs this test as its passive Core stub (see `common::daemon::PassiveCore`).
#[test]
fn c8_core_lock_stub_process_child() {
    common::daemon::run_passive_core_stub();
}

/// A launch that crashed after its wrapper spawned and before SQLite recorded it, under the runtime
/// instance the daemon held at that time. The job finishes while the daemon is down, then the daemon
/// restarts under a new epoch. The adopted launch is recorded and collected once; the attempt is not
/// relaunched (m3-wp7-r11-rulings (a); table 6-2 #8, #9; §10.5 assertion (v)).
#[test]
fn m3_wp7_r11_spawned_launch_is_adopted_under_previous_instance_across_epoch_change() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture points at the fake harness scenario")
        .clone();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(&scenario_path).unwrap()).unwrap();
    scenario["sleep_ms"] = serde_json::json!(800);
    fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let previous = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-r11-previous",
        1_800_000_000,
    )
    .unwrap();
    let discovery = codex_discovery(&connection, &job);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let status = common::launch_recovery::crash_launch_subprocess_under_instance(
        &runtime,
        &config,
        &discovery,
        CrashPoint::LaunchAfterSpawn,
        &previous.runtime_instance_id,
    )
    .expect("launch crash subprocess");
    assert!(!status.success(), "launch did not abort after spawn");

    // The wrapper outlives the aborted launcher and runs the attempt to its terminal record.
    wait_for_path(&runtime_dir.join("terminal.json"), Duration::from_secs(20));
    assert_eq!(
        job_state(&connection, &job),
        JobState::Ready,
        "the crashed launch was never recorded in SQLite"
    );
    assert_eq!(exec_count(&config), "1");

    let epoch_file = runtime.root.path().join("wp7-r11-epoch.txt");
    fs::write(&epoch_file, b"ri-wp7-r11-next").unwrap();
    let epoch_path = epoch_file.to_string_lossy().into_owned();
    // The Core is the passive stub: the test harvests the adopted launch itself at the end.
    let passive = common::daemon::PassiveCore::new(&runtime);
    let stub_env = common::daemon::passive_core_env(
        &passive,
        &[("THALA_TEST_RUNTIME_EPOCH_FILE", epoch_path.as_str())],
    );
    let mut daemon =
        RunningDaemon(common::daemon::spawn_daemon_with_env(&runtime, &config, &stub_env).unwrap());
    let ready = wait_for_ready(&mut daemon.0, &runtime);
    let next = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .expect("the daemon records a runtime instance");
    assert_eq!(next.epoch, "ri-wp7-r11-next");
    assert_ne!(next.runtime_instance_id, previous.runtime_instance_id);
    assert_eq!(ready["runtime_instance_id"], next.runtime_instance_id);

    // Several ticks under the new instance, long enough for discovery and the launch loop to run.
    // A relaunch would show up as a second execution here.
    thread::sleep(Duration::from_millis(2_500));
    assert!(
        daemon.0.try_wait().unwrap().is_none(),
        "daemon must stay alive"
    );
    assert_eq!(
        exec_count(&config),
        "1",
        "the fake harness executed the attempt more than once"
    );

    match job_state(&connection, &job) {
        JobState::Launched(envelope) => assert_eq!(
            envelope.runtime_instance_id, previous.runtime_instance_id,
            "the launch must be recorded under the instance that spawned it"
        ),
        other => panic!("the Ready launch was not adopted under the previous instance: {other:?}"),
    }
    let exit_reason: String = connection
        .query_row(
            "SELECT reason FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("the adopted launch records its confirmed exit");
    // §6.1.1 step 4 / §6.8: exits confirmed by the epoch gate carry runtime_instance_changed.
    assert_eq!(exit_reason, "runtime_instance_changed");

    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    assert_eq!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::AlreadyCollected
    );
    assert!(matches!(
        job_state(&connection, &job),
        JobState::Terminal { .. }
    ));
    assert_eq!(exec_count(&config), "1");
}

/// A daemon that is asked to stop while core.lock is held by a Core without a readable identity keeps
/// running. When the identity appears, it signals the Core, and it exits only after the lock is free.
#[cfg(target_os = "linux")]
#[test]
fn m3_wp7_r11_linux_shutdown_waits_for_delayed_core_identity_then_lock_release() {
    use std::os::unix::process::ExitStatusExt;

    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let state = PathBuf::from(&runtime.paths.state_dir);
    let stop = runtime.root.path().join("wp7-r11-stop");
    let barrier = runtime.root.path().join("wp7-r11-barrier");
    let acquired = runtime.root.path().join("wp7-r11-acquired");
    fs::write(&barrier, b"armed").unwrap();
    let mut core = CoreStub::spawn(&state, &stop, &barrier, &acquired);
    wait_for_path(&acquired, Duration::from_secs(10));

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    thala_daemon::platform::unix::send_sigterm(daemon.0.id()).unwrap();

    // The lock is held and the identity is unknown: shutdown must not complete.
    thread::sleep(Duration::from_millis(800));
    assert!(
        daemon.0.try_wait().unwrap().is_none(),
        "daemon exited while the Core still held core.lock"
    );
    assert!(
        core.0.try_wait().unwrap().is_none(),
        "the Core must still be running before it is signalled"
    );

    // The identity becomes readable on a later poll. The daemon signals the Core and then exits.
    fs::remove_file(&barrier).unwrap();
    let daemon_status = wait_for_exit(&mut daemon.0, Duration::from_secs(20));
    assert!(
        daemon_status.success(),
        "daemon shutdown status: {daemon_status}"
    );
    let core_status = wait_for_exit(&mut core.0, Duration::from_secs(5));
    assert_eq!(
        core_status.signal(),
        Some(libc::SIGTERM),
        "the Core must end by the daemon's SIGTERM"
    );
    assert!(!state.join("daemon-ready.json").exists());
}

/// The second shutdown signal is never deferred: while the first one waits for an unidentified Core,
/// the second removes daemon-ready.json and exits at once.
#[cfg(target_os = "linux")]
#[test]
fn m3_wp7_r11_second_shutdown_signal_exits_while_core_lock_is_still_held() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let state = PathBuf::from(&runtime.paths.state_dir);
    let stop = runtime.root.path().join("wp7-r11-stop");
    let barrier = runtime.root.path().join("wp7-r11-barrier");
    let acquired = runtime.root.path().join("wp7-r11-acquired");
    // The barrier stays armed, so this Core never publishes an identity.
    fs::write(&barrier, b"armed").unwrap();
    let mut core = CoreStub::spawn(&state, &stop, &barrier, &acquired);
    wait_for_path(&acquired, Duration::from_secs(10));

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    thala_daemon::platform::unix::send_sigterm(daemon.0.id()).unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(
        daemon.0.try_wait().unwrap().is_none(),
        "the first signal must wait for the Core"
    );

    thala_daemon::platform::unix::send_sigterm(daemon.0.id()).unwrap();
    let _ = wait_for_exit(&mut daemon.0, Duration::from_secs(5));
    assert!(!state.join("daemon-ready.json").exists());
    assert!(
        core.0.try_wait().unwrap().is_none(),
        "the second signal leaves the Core untouched"
    );
}

/// A launch that crashed after writing launch.json, with a runtime.json that does not validate. Table
/// 6-2 #12 applies only to a preparation with no runtime.json, so the attempt is kept for Doctor: its
/// directory stays in place and its launch stays pending (m3-wp7-r11-rulings (a)).
#[test]
fn m3_wp7_r11_unadoptable_runtime_json_is_kept_for_doctor_not_abandoned() {
    use thala_domain::projection::DoctorKind;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let discovery = codex_discovery(&connection, &job);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let status = common::launch_recovery::crash_launch_subprocess(
        &runtime,
        &config,
        &discovery,
        CrashPoint::LaunchAfterLaunchJson,
    )
    .expect("launch crash subprocess");
    assert!(!status.success(), "launch did not abort after launch.json");
    assert!(runtime_dir.join("launch.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    fs::write(runtime_dir.join("runtime.json"), b"{\"format_version\": 1}").unwrap();

    // No process carries the launch nonce, so only the runtime.json decides between abandon and keep.
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-launch-crash",
        &mut doctor,
        &process_tree,
    )
    .unwrap();

    assert!(
        runtime_dir.join("runtime.json").is_file(),
        "the unadoptable runtime.json must stay in place"
    );
    assert!(
        runtime_dir.is_dir(),
        "the attempt directory must not be isolated"
    );
    assert!(doctor.iter().any(|entry| {
        entry.kind == DoctorKind::JobUndetermined && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some(), "the launch stays pending for Doctor");
    assert_eq!(job_state(&connection, &job), JobState::Ready);
}
