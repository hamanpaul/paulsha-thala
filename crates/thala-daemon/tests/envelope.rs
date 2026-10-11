#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
#[cfg(feature = "test-support")]
use std::process::Command;

use thala_daemon::envelope_io::{read_json, write_json_atomic};
use thala_domain::agent::BuildInputKind;
use thala_domain::job::{LaunchRecord, RuntimeEnvelope};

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
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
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
fn ci_crash_point_child_invokes_hook() {
    if let (Some(launch), Some(config), Some(point)) = (
        std::env::var_os("THALA_CRASH_POINT_LAUNCH"),
        std::env::var_os("THALA_CRASH_POINT_CONFIG"),
        std::env::var_os("THALA_CRASH_POINT"),
    ) {
        let point: thala_daemon::crash_point::CrashPoint =
            serde_json::from_str(&point.to_string_lossy()).unwrap();
        thala_daemon::crash_point::arm(Some(point));
        let config = thala_daemon::config::load_config(config).unwrap();
        let _ = common::run_wrapper(launch, &config);
        panic!("armed crash point did not abort");
    }
}

#[test]
fn ci_crash_point_enabled_aborts_child_process() {
    for (name, point) in [
        (
            "runtime",
            thala_daemon::crash_point::CrashPoint::WrapperRuntimeTmpWritten,
        ),
        (
            "terminal",
            thala_daemon::crash_point::CrashPoint::WrapperTerminalTmpWritten,
        ),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join(name);
        let launch = common::gate_launch(&runtime, "printf 'crash-point-output\\n'");
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let config_path = runtime.root.path().join("daemon-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ci_crash_point_child_invokes_hook"])
            .env(
                "THALA_CRASH_POINT_LAUNCH",
                launch_path.to_string_lossy().as_ref(),
            )
            .env(
                "THALA_CRASH_POINT_CONFIG",
                config_path.to_string_lossy().as_ref(),
            )
            .env("THALA_CRASH_POINT", serde_json::to_string(&point).unwrap())
            .status()
            .unwrap();
        assert!(!status.success(), "armed crash point returned successfully");
        let target = runtime_dir.join(format!("{name}.json"));
        assert!(!target.exists(), "crashed .tmp was visible as {name}.json");
        assert!(target.with_extension("json.tmp").is_file());
        assert!(read_json::<RuntimeEnvelope>(&target).is_err());
    }
}

#[test]
fn ci_crash_point_uses_snake_case_wire_name() {
    let point = thala_daemon::crash_point::CrashPoint::WrapperAfterRuntimeJson;
    assert_eq!(
        serde_json::to_string(&point).unwrap(),
        "\"wrapper_after_runtime_json\""
    );
}

#[test]
fn s11_5_stale_temporary_file_does_not_block_atomic_write() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("atomic.json");
    fs::write(target.with_extension("json.tmp"), b"stale partial data").unwrap();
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
fn s11_3_launch_build_input_mapping_and_legacy_json_compatibility() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: config
            .toolchain_executables
            .get("git")
            .map(PathBuf::from)
            .unwrap(),
    };
    let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
    let launch_commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();

    for (suffix, input, expected) in [
        ("none", None, BuildInputKind::NoCandidate),
        (
            "current",
            Some(BuildInputKind::CurrentCandidate),
            BuildInputKind::CurrentCandidate,
        ),
        (
            "ship",
            Some(BuildInputKind::ShipCandidate),
            BuildInputKind::ShipCandidate,
        ),
    ] {
        let mut launch = common::gate_launch(&runtime, "true");
        launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
        launch.launch_commit = Some(launch_commit.clone());
        launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
        launch.build_input = input;
        let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join(suffix);
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();

        let terminal = common::run_wrapper(&launch_path, &config).unwrap();
        let build_location = terminal.build_location.unwrap();
        assert_eq!(build_location.input, expected, "{suffix}");
        assert!(
            !build_location.mutating_job,
            "gate jobs are not mutating jobs"
        );
    }

    let legacy = common::gate_launch(&runtime, "true");
    let mut legacy_json = serde_json::to_value(&legacy).unwrap();
    legacy_json.as_object_mut().unwrap().remove("build_input");
    let decoded: LaunchRecord = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(decoded.build_input, None);
    assert!(!serde_json::to_value(decoded)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("build_input"));
}

#[test]
fn s11_3_invalid_launch_version_writes_config_invalid_without_running_job() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("invalid-launch");
    let marker = runtime.root.path().join("must-not-run");
    let mut launch = common::gate_launch(&runtime, &format!("touch '{}'", marker.display()));
    launch.format_version = 99;
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(!marker.exists());
}

#[test]
fn s11_3_mismatched_wrapper_nonce_writes_config_invalid_without_running_job() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("invalid-nonce");
    let marker = runtime.root.path().join("must-not-run");
    let launch = common::gate_launch(&runtime, &format!("touch '{}'", marker.display()));
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let args = common::wrapper_args(&launch_path, "wrong-nonce");

    let terminal = thala_daemon::wrapper::run_wrapper(&launch_path, &config, &args).unwrap();

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(!marker.exists());
}

#[cfg(windows)]
#[test]
fn windows_s11_5_atomic_json_replace_succeeds() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("atomic.json");
    let first = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 1,
        process_start_time: 2,
        process_group_id: 1,
        nonce: "first".into(),
    };
    let second = RuntimeEnvelope {
        nonce: "second".into(),
        ..first.clone()
    };

    write_json_atomic(&target, &first).unwrap();
    write_json_atomic(&target, &second).unwrap();

    assert_eq!(read_json::<RuntimeEnvelope>(&target).unwrap(), second);
}

#[test]
fn ci_launcher_child_runs_wrapper() {
    let (Some(launch), Some(config)) = (
        std::env::var_os("THALA_LAUNCHER_DEATH_LAUNCH"),
        std::env::var_os("THALA_LAUNCHER_DEATH_CONFIG"),
    ) else {
        return;
    };
    let launch = PathBuf::from(launch);
    let config = thala_daemon::config::load_config(config).unwrap();
    let _ = common::run_wrapper(&launch, &config).unwrap();
}

#[cfg(unix)]
#[test]
fn linux_s11_5_logs_survive_launcher_death() {
    logs_continue_after_launcher_kill("for i in $(seq 1 20); do printf 'tick\\n'; sleep 0.2; done");
}

#[cfg(windows)]
#[test]
fn windows_s11_5_logs_survive_launcher_death() {
    logs_continue_after_launcher_kill(
        "1..20 | ForEach-Object { 'tick'; Start-Sleep -Milliseconds 200 }",
    );
}

fn logs_continue_after_launcher_kill(command_text: &str) {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("launcher-death");
    let launch = common::gate_launch(&runtime, command_text);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let config_path = runtime.root.path().join("launcher-death-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let log = runtime_dir.join("stdout.log");
    let mut launcher = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "ci_launcher_child_runs_wrapper"])
        .env_clear()
        .env("THALA_LAUNCHER_DEATH_LAUNCH", &launch_path)
        .env("THALA_LAUNCHER_DEATH_CONFIG", &config_path)
        .env("HOME", &runtime.paths.credential_source_home)
        .env("USERPROFILE", &runtime.paths.credential_source_home)
        .env("PATH", "/usr/bin:/bin")
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let initial_bytes = loop {
        if let Ok(bytes) = fs::read(&log) {
            if bytes.iter().filter(|byte| **byte == b'\n').count() >= 2 {
                break bytes.len();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "launcher did not start writing job output"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    launcher.kill().unwrap();
    let _ = launcher.wait().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(450));
    let after_kill = fs::read(&log).unwrap();
    assert!(
        after_kill.len() > initial_bytes,
        "job log stopped with launcher"
    );
}

#[cfg(unix)]
#[test]
fn wrapper_preserves_adapter_retry_after_seconds() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "model": "gpt-6-astra",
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
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.rate_limit_retry_after_secs, Some(37));
    assert_eq!(
        terminal.observed_agent_model,
        Some(thala_domain::authorization::AgentModel {
            harness: "codex".into(),
            model: "gpt-6-astra".into(),
        })
    );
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
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.payload, None);
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::OutputUnparseable));
}
