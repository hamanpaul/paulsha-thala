#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use thala_domain::job::{JobStateKind, RediscoverFacts, RediscoverOutcome, RuntimeRecord};

#[test]
fn s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", launch.job.job, launch.job.attempt));
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config_path = runtime_dir.join("daemon-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();

    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args([
            "job-wrapper",
            "--launch",
            launch_path.to_str().unwrap(),
            "--config",
            config_path.to_str().unwrap(),
            &format!("--thala-nonce={}", launch.nonce),
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_CRASH_POINT", "wrapper_after_runtime_json")
        .env("HOME", &launch.job_home)
        .env("USERPROFILE", &launch.job_home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    thala_daemon::platform::unix::install_session_leader(&mut command);
    let status = command.status().unwrap();
    assert!(!status.success(), "wrapper did not stop at the crash point");

    let record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(record.job, launch.job);
    assert_eq!(record.envelope.nonce, launch.nonce);
    assert!(!runtime_dir.join("terminal.json").exists());
    let exec_count = Path::new(launch.env.get("THALA_FAKE_EXEC_COUNT").unwrap());
    assert!(
        !exec_count.exists(),
        "fake harness ran before the crash point"
    );

    #[cfg(unix)]
    let process_tree = thala_daemon::platform::unix::process_tree_port();
    #[cfg(windows)]
    let process_tree = thala_daemon::platform::windows::process_tree_port();
    let inspect = thala_daemon::rediscover::inspect_runtime(&process_tree, &record);
    assert_eq!(inspect, thala_domain::job::InspectOutcome::Exited);
    let ready = RediscoverFacts {
        job: launch.job.clone(),
        sqlite_state: Some(JobStateKind::Ready),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: None,
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(inspect),
        nonce_process_found: None,
        current_runtime_instance_id: launch.runtime_instance_id.clone(),
        cancel_requested: false,
    };
    let RediscoverOutcome::Adopt(envelope) = thala_domain::job::rediscover_decision(&ready) else {
        panic!("Ready wrapper runtime must be adopted after a confirmed exit");
    };
    assert_eq!(envelope.nonce, launch.nonce);

    let launched = RediscoverFacts {
        sqlite_state: Some(JobStateKind::Launched),
        sqlite_envelope: Some(envelope),
        ..ready
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&launched),
        RediscoverOutcome::ExitedWithoutTerminal
    );
}
