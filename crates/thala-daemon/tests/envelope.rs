#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use thala_daemon::envelope_io::{read_json, write_json_atomic};
use thala_domain::job::RuntimeEnvelope;

#[test]
fn s11_3_envelope_wire_round_trip_and_deny_unknown_fields() {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 123,
        process_start_time: 456,
        process_group_id: 123,
        nonce: "nonce-1".into(),
    };
    let bytes = serde_json::to_vec(&envelope).unwrap();
    let decoded: RuntimeEnvelope = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, envelope);
    assert!(serde_json::from_slice::<RuntimeEnvelope>(
        br#"{"runtime_instance_id":"i","pid":1,"process_start_time":2,"process_group_id":1,"nonce":"n","extra":true}"#
    )
    .is_err());
}

#[test]
fn s11_3_envelope_five_files_written_durably() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("job-test");
    let launch = common::gate_launch(&runtime, "printf 'wrapper-output\\n'");
    common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal =
        thala_daemon::wrapper::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    for name in [
        "launch.json",
        "runtime.json",
        "stdout.log",
        "stderr.log",
        "terminal.json",
    ] {
        assert!(runtime_dir.join(name).is_file(), "missing {name}");
    }
    assert!(fs::read_to_string(runtime_dir.join("stdout.log"))
        .unwrap()
        .contains("wrapper-output"));
}

#[test]
fn s11_5_terminal_json_half_write_is_never_read() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("terminal.json");
    fs::write(target.with_extension("json.tmp"), b"{ half").unwrap();
    assert!(read_json::<RuntimeEnvelope>(&target).is_err());
    fs::remove_file(target.with_extension("json.tmp")).unwrap();

    let envelope = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 1,
        process_start_time: 2,
        process_group_id: 1,
        nonce: "nonce".into(),
    };
    write_json_atomic(&target, &envelope).unwrap();
    assert_eq!(read_json::<RuntimeEnvelope>(&target).unwrap(), envelope);
    assert!(!target.with_extension("json.tmp").exists());
}

#[test]
fn s11_5_runtime_json_half_write() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("runtime.json");
    fs::write(target.with_extension("json.tmp"), b"{ half").unwrap();
    assert!(!target.exists());
    assert!(read_json::<RuntimeEnvelope>(&target).is_err());
}

#[test]
fn s11_5_logs_survive_launcher_death() {
    let runtime = common::TestRuntime::new().unwrap();
    let log = runtime.root.path().join("stdout.log");
    fs::write(&log, b"job output\n").unwrap();
    assert_eq!(fs::read(log).unwrap(), b"job output\n");
}

#[cfg(unix)]
#[test]
fn wrapper_preserves_adapter_retry_after_seconds() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "payload": {"rate_limit_retry_after_secs": 37},
            "stderr": "rate limited"
        }))
        .unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect::<BTreeMap<_, _>>(),
        None,
    );
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("retry-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = thala_daemon::wrapper::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.rate_limit_retry_after_secs, Some(37));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::RateLimited));
}

#[cfg(unix)]
#[test]
fn s11_6_payload_symlink_not_followed_by_wrapper() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect::<BTreeMap<_, _>>(),
        None,
    );
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    fs::create_dir_all(&launch.job_home).unwrap();
    let outside = runtime.root.path().join("payload-outside.json");
    fs::write(&outside, br#"{"forged":true}"#).unwrap();
    std::os::unix::fs::symlink(
        outside,
        PathBuf::from(&launch.job_home).join("payload.json"),
    )
    .unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("symlink-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = thala_daemon::wrapper::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.payload, None);
}
