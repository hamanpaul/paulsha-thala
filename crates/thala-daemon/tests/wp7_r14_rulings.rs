#![cfg(all(feature = "test-support", unix))]
// m3-wp7-r14-rulings: one daemon owns a runtime_root.
// The daemon takes <runtime_root>/runtime.lock after daemon.lock and before any runtime_root scan or launch,
// and holds it until its process exits. While a first daemon holds it, a second daemon with its own
// state_dir and state_db is refused before it scans, so an orphan in runtime_root stays where it is. Once
// the first daemon has ended, the second one starts and handles the runtime_root as its owner.

mod common;

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use thala_daemon::config::DaemonConfig;
use thala_domain::ids::JobId;
use thala_domain::job::{JobRef, LaunchKind};
use thala_domain::projection::{
    DoctorEntry, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

const DEADLINE: Duration = Duration::from_secs(30);

/// Stops the daemon when the test ends. A failing test also reports the daemon's stderr.
struct RunningDaemon(common::daemon::DaemonProcess);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        if thread::panicking() {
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

/// The second daemon's own state: its state_dir, state_db and monitor endpoint. Its runtime_root is the
/// first daemon's. The state_dir is created with mode 0700, the mode a daemon requires of its state_dir.
fn second_daemon_config(runtime: &common::TestRuntime, first: &DaemonConfig) -> DaemonConfig {
    let state_dir = runtime.root.path().join("state-second");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&state_dir)
        .unwrap();
    let mut config = first.clone();
    config.paths.state_dir = state_dir.to_string_lossy().into_owned();
    config.paths.state_db = state_dir
        .join("state.sqlite")
        .to_string_lossy()
        .into_owned();
    config.paths.monitor_endpoint = state_dir
        .join("monitor.sock")
        .to_string_lossy()
        .into_owned();
    config
}

/// Writes launch.json alone into `job-<job>@<attempt>`: a runtime directory whose jobs row is gone.
fn write_orphan_launch(
    config: &DaemonConfig,
    runtime: &common::TestRuntime,
    job: &JobRef,
    nonce: &str,
) -> PathBuf {
    let mut launch = common::launch_record(
        runtime,
        LaunchKind::Harness,
        Vec::new(),
        Default::default(),
        None,
    );
    launch.job = job.clone();
    launch.nonce = nonce.into();
    let directory =
        Path::new(&config.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
    thala_daemon::envelope_io::write_json_atomic(directory.join("launch.json"), &launch).unwrap();
    directory
}

/// Waits for the ready file that names this child. A SIGKILLed daemon leaves its ready file behind, so
/// the file's daemon_pid must match.
fn wait_for_ready(daemon: &mut Child, config: &DaemonConfig) -> serde_json::Value {
    let path = Path::new(&config.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + DEADLINE;
    loop {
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

/// Polls Doctor until an entry satisfies `wanted`, and returns that entry.
fn wait_for_doctor_entry(
    config: &DaemonConfig,
    daemon: &mut Child,
    wanted: impl Fn(&DoctorEntry) -> bool,
) -> DoctorEntry {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Ok(MonitorReply::Doctor(doctor)) = thala_daemon::monitor::client::request(
            &config.paths.monitor_endpoint,
            &MonitorRequest {
                protocol: MonitorProtocolVersion(2),
                query: MonitorQuery::Doctor,
            },
        ) {
            if let Some(entry) = doctor.entries.into_iter().find(|entry| wanted(entry)) {
                return entry;
            }
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon exited while Doctor was awaited: {}",
            common::daemon::stderr_text(daemon)
        );
        assert!(
            Instant::now() < deadline,
            "Doctor did not list the expected entry; daemon stderr:\n{}",
            common::daemon::stderr_text(daemon)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for the daemon to exit. A daemon still running at the deadline fails the test, and its guard stops it.
fn wait_for_exit(daemon: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "the daemon is still running after {:?}; daemon stderr:\n{}",
            DEADLINE,
            common::daemon::stderr_text(daemon)
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Probes `<runtime_root>/runtime.lock` from the test process. A daemon holding the lock makes the probe fail,
/// and a missing file is not held.
#[allow(clippy::incompatible_msrv)]
fn runtime_lock_is_held(config: &DaemonConfig) -> bool {
    let path = Path::new(&config.paths.runtime_root).join("runtime.lock");
    let file = match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(error) => panic!("cannot open {}: {error}", path.display()),
    };
    match file.try_lock() {
        Ok(()) => {
            // A concurrent fork may briefly inherit this description. Release the probe
            // explicitly so it cannot make the next daemon appear to have a competitor.
            file.unlock().unwrap();
            false
        }
        Err(fs::TryLockError::WouldBlock) => true,
        Err(fs::TryLockError::Error(error)) => {
            panic!("probe of {} failed: {error}", path.display())
        }
    }
}

/// Sorted names of the entries directly inside runtime_root.
fn runtime_root_names(config: &DaemonConfig) -> Vec<String> {
    let mut names = fs::read_dir(&config.paths.runtime_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

/// A dead orphan (no jobs row, launch.json only, and no live process under its nonce) is what a daemon moves
/// when its scan reaches it. The first daemon cannot isolate that orphan, because its isolation_root cannot be
/// created, so it keeps the orphan on every tick and Doctor says so. While the first daemon holds runtime_root,
/// the second daemon is refused before its scan and the orphan stays where it is. After the first daemon ends,
/// the second one starts and isolates the orphan.
#[test]
fn m3_wp7_r14_second_daemon_is_refused_before_it_scans_a_used_runtime_root() {
    let runtime = common::TestRuntime::new().unwrap();
    let normal = common::daemon_config(&runtime).unwrap();
    // A regular file where the isolation root's parent directory should be makes create_dir_all fail.
    let blocker = runtime.root.path().join("isolation-blocker");
    fs::write(&blocker, b"").unwrap();
    let mut first_config = normal.clone();
    first_config.paths.isolation_root = blocker.join("isolation").to_string_lossy().into_owned();
    let second_config = second_daemon_config(&runtime, &normal);
    let job = JobRef {
        job: JobId::from("r14-orphan"),
        attempt: 1,
    };
    let orphan = write_orphan_launch(&first_config, &runtime, &job, "r14-orphan-nonce");

    let mut first = RunningDaemon(common::daemon::spawn_daemon(&runtime, &first_config).unwrap());
    wait_for_ready(&mut first.0, &first_config);
    let entry = wait_for_doctor_entry(&first_config, &mut first.0, |entry| {
        entry.job.as_ref() == Some(&job)
    });
    assert!(entry.detail.contains("could not be isolated"), "{entry:?}");
    assert!(
        runtime_lock_is_held(&first_config),
        "the first daemon must hold runtime.lock"
    );

    // Keep the owner alive with its lock, but freeze its own filesystem writes.
    // Its storage probe creates/removes .thala-storage-probe in runtime_root;
    // comparing two live directory listings can otherwise blame the refused daemon.
    assert!(std::process::Command::new("kill")
        .args(["-STOP", &first.0.id().to_string()])
        .status()
        .unwrap()
        .success());
    let owner_status = format!("/proc/{}/status", first.0.id());
    assert!(
        common::poll_until(DEADLINE, || {
            fs::read_to_string(&owner_status).is_ok_and(|status| {
                status
                    .lines()
                    .any(|line| line.starts_with("State:") && line.contains("T (stopped)"))
            })
        }),
        "first daemon did not stop: {:?}",
        fs::read_to_string(&owner_status)
    );
    let names_before = runtime_root_names(&first_config);
    let mut second = RunningDaemon(common::daemon::spawn_daemon(&runtime, &second_config).unwrap());
    let status = wait_for_exit(&mut second.0);
    let stderr = common::daemon::stderr_text(&second.0);
    assert!(
        !status.success(),
        "the second daemon must be refused, but it exited with {status}: {stderr}"
    );
    assert!(
        stderr.contains("runtime_root") && stderr.contains("already used by another daemon"),
        "the refusal must say that runtime_root is in use: {stderr}"
    );
    assert_eq!(
        runtime_root_names(&first_config),
        names_before,
        "the refused daemon must not change runtime_root"
    );
    assert!(
        orphan.join("launch.json").is_file(),
        "the refused daemon must not move the orphan"
    );

    // The first daemon ends, and its lock goes with its process.
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    assert!(
        !runtime_lock_is_held(&first_config),
        "runtime.lock must be released when the first daemon ends"
    );

    let mut restarted =
        RunningDaemon(common::daemon::spawn_daemon(&runtime, &second_config).unwrap());
    wait_for_ready(&mut restarted.0, &second_config);
    let entry = wait_for_doctor_entry(&second_config, &mut restarted.0, |entry| {
        entry.job.as_ref() == Some(&job)
    });
    assert!(entry.detail.contains("was isolated"), "{entry:?}");
    assert!(
        !orphan.exists(),
        "the second daemon must isolate the orphan once it owns runtime_root"
    );
}

/// A missing runtime_root is created at startup, and the daemon holds runtime.lock inside it.
#[test]
fn m3_wp7_r14_daemon_creates_a_missing_runtime_root_and_holds_its_lock() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    fs::remove_dir(&config.paths.runtime_root).unwrap();

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &config);
    assert!(
        Path::new(&config.paths.runtime_root)
            .join("runtime.lock")
            .is_file(),
        "the daemon must create runtime.lock in the runtime_root it creates"
    );
    assert!(
        runtime_lock_is_held(&config),
        "the daemon must hold runtime.lock"
    );
}
