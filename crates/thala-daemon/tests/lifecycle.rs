#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::io::Read;
use std::thread;
use std::time::{Duration, Instant};
use thala_domain::job::JobIsolation;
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
            return serde_json::from_slice(&bytes).expect("daemon-ready.json must be valid JSON");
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

#[test]
fn s11_2_daemon_ready_file_round_trips_through_monitor_reader() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = daemon_config(&runtime);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let _ready = wait_for_ready(&mut daemon.0, &runtime);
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
    assert_eq!(ready["runtime_instance_id"], "ri-wp7-test");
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
                if status.runtime_instance_id.as_deref() == Some("ri-wp7-test") =>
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
fn s11_2_daemon_ready_file_after_startup() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime);
    config.same_uid_execution_enabled = false;
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let ready = wait_for_ready(&mut daemon.0, &runtime);

    assert_eq!(ready["runtime_instance_id"], "ri-wp7-test");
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
        if view.runtime_instance_id.as_deref() == Some("ri-wp7-test") && view.isolation.is_none()));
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
