#![cfg(feature = "test-support")]

mod common;

use std::fs;

use common::daemon::{prompt_launch, write_prompt};
use common::{write_launch, TestRuntime};
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};
use std::time::Duration;
use thala_domain::agent::BuildInputKind;
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, ShipCandidateId};
use thala_domain::job::{InputManifest, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord};

#[test]
fn s11_7_harness_receives_prompt_on_stdin_without_prompt_in_argv() {
    let runtime = TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("prompt-job");
    let prompt = "Review this exact request: quotes \"\", percent %, and unicode 東京.";
    write_prompt(&runtime_dir, prompt).unwrap();
    let capture = runtime.root.path().join("prompt.stdin");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"stdin_capture_path": capture}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    write_launch(&runtime_dir, &launch).unwrap();

    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(
        fs::read(runtime.root.path().join("prompt.stdin")).unwrap(),
        prompt.as_bytes()
    );
    let argv_log =
        fs::read_to_string(runtime.root.path().join("job-homes/job-test/argv.log")).unwrap();
    let event: serde_json::Value = serde_json::from_str(argv_log.lines().next().unwrap()).unwrap();
    assert!(event["argv"].as_array().unwrap().iter().all(|argument| {
        argument
            .as_str()
            .is_some_and(|value| value != prompt && !value.contains("prompt-job/prompt.md"))
    }));
}

#[test]
fn s11_7_launch_build_input_is_derived_from_job_input() {
    let manifest = |candidate_input, ship_candidate_input| InputManifest {
        skill_list_digest: Digest::of(&"skills"),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input,
        ship_candidate_input,
        memory_bundle: None,
        expected_build: None,
    };

    assert_eq!(
        thala_daemon::launch::build_input_kind(&manifest(
            Some(CandidateId::from("candidate")),
            None
        )),
        BuildInputKind::CurrentCandidate
    );
    assert_eq!(
        thala_daemon::launch::build_input_kind(&manifest(
            None,
            Some(ShipCandidateId::from("ship"))
        )),
        BuildInputKind::ShipCandidate
    );
    assert_eq!(
        thala_daemon::launch::build_input_kind(&manifest(None, None)),
        BuildInputKind::NoCandidate
    );
}

#[test]
fn s11_7_runtime_json_timeout_returns_without_killing_wrapper() {
    let runtime = TestRuntime::new().unwrap();
    let path = runtime.root.path().join("runtime.json");
    let started = std::time::Instant::now();
    #[cfg(unix)]
    let mut wrapper = Command::new("/bin/sleep")
        .arg("30")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut wrapper = {
        let system_root = std::env::var("SystemRoot").unwrap();
        Command::new(
            std::path::Path::new(&system_root)
                .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        )
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
    };

    let error = thala_daemon::launch::wait_for_spawned_wrapper_runtime(
        &mut wrapper,
        &path,
        Duration::from_millis(5),
    )
    .expect_err("missing runtime.json must time out");

    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!path.exists());
    assert!(
        wrapper.try_wait().unwrap().is_none(),
        "timeout must not kill the wrapper"
    );
    wrapper.kill().unwrap();
    wrapper.wait().unwrap();
}

#[test]
fn s11_7_runtime_json_must_match_launch_nonce_and_instance() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 17,
            process_start_time: 19,
            process_group_id: 17,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 17 },
        isolation: launch.isolation,
        launched_unix: 100,
    };

    thala_daemon::launch::validate_runtime_identity(&launch, &record).unwrap();
    let mut wrong_nonce = record.clone();
    wrong_nonce.envelope.nonce.push_str("-wrong");
    assert!(thala_daemon::launch::validate_runtime_identity(&launch, &wrong_nonce).is_err());
    let mut wrong_instance = record;
    wrong_instance.envelope.runtime_instance_id.push_str("-old");
    assert!(thala_daemon::launch::validate_runtime_identity(&launch, &wrong_instance).is_err());
}
