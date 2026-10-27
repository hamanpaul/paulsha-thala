#![cfg(feature = "test-support")]

mod common;

use std::fs;

use common::daemon::{prompt_launch, write_prompt};
use common::{gate_launch, write_launch, TestRuntime};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use thala_domain::agent::BuildInputKind;
use thala_domain::agent::FailureMarker;
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, ShipCandidateId};
use thala_domain::job::{InputManifest, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord};

#[test]
fn s12a_per_provider_limit_counts_pi_profiles_separately_after_config_reload() {
    use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord, HarnessKind};
    use thala_domain::budget::{BudgetUnitKind, Units};
    use thala_domain::ids::{JobId, StageId};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_domain::measurement::{provider_of, ProviderClassKind};
    use thala_domain::projection::DoctorKind;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::trial::ProviderKind;

    let original = ApiProfileRecord {
        profile: "anthropic".into(),
        endpoint: ApiEndpointKind::Anthropic,
        base_url: "https://example.invalid".into(),
        models: vec!["pi-running-model".into()],
        key_file: "pi/anthropic".into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(1),
        budget_version: 1,
        provider_env: BTreeMap::new(),
    };
    let retained = ApiProfileRecord {
        profile: "vertex".into(),
        endpoint: ApiEndpointKind::GoogleVertex,
        models: vec!["other-model".into()],
        key_file: "pi/vertex".into(),
        ..original.clone()
    };
    let invalid = ApiProfileRecord {
        base_url: String::new(),
        ..original.clone()
    };
    let unclassified = ApiProfileRecord {
        endpoint: ApiEndpointKind::LiteLlm,
        ..original.clone()
    };
    for (case, profiles, expected_spawns) in [
        ("missing", vec![retained], 0),
        ("empty", vec![], 0),
        ("duplicate", vec![original.clone(), original.clone()], 0),
        ("invalid", vec![invalid], 0),
        ("classified", vec![original.clone()], 0),
        // LiteLLM（Unclassified）不是 pi 的合法 endpoint：§9.4／D-14／Q-B12(a)，pi_provider_flag
        // 回 None → config_invalid。expect 零 spawn（fail-closed）。
        ("unclassified", vec![unclassified], 0),
    ] {
        let (runtime, mut config, seed_connection, ready) =
            common::launch_recovery::ready_launch_fixture();
        let mut facts =
            thala_store::facts::load_claim_facts(&seed_connection, &ready.claim).unwrap();
        facts.authorization.max_concurrent_jobs_global = 8;
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
        let mut ready = ready;
        ready.agent_model = thala_testkit::builders::reviewer_model();
        facts.jobs = vec![ready.clone()];
        let mut discovery = match &facts.snapshots[&SnapshotKind::AgentCapability].body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered[0].clone(),
            _ => panic!("fixture must have discovery"),
        };
        discovery.harness = HarnessKind::Claude;
        discovery.available_models = vec![ready.agent_model.model.clone()];
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                facts.observed_seq,
                SnapshotBody::AgentCapability {
                    available: vec![ready.agent_model.clone()],
                    discovered: vec![discovery.clone()],
                },
            )
            .unwrap(),
        );
        let connection = thala_store::connection::open_in_memory().unwrap();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        // Durable, uncollected pi job from before the configuration reload. This fixture tests
        // the launch boundary, without requiring a live pi process or any provider credentials.
        let mut running = ready.clone();
        running.r#ref.job = JobId::from("pi-before-reload");
        running.stage = StageId::from("other-stage");
        running.agent_model.harness = "pi".into();
        running.agent_model.model = "pi-running-model".into();
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "ri-before-reload".into(),
            pid: 100,
            process_start_time: 101,
            process_group_id: 100,
            nonce: "pi-before-reload".into(),
        };
        running.state = JobState::Launched(envelope.clone());
        running.last_runtime_envelope = Some(envelope);
        thala_store::write::insert_job(&connection, &running).unwrap();
        assert_eq!(
            provider_of(&running.agent_model, std::slice::from_ref(&original)),
            Some(ProviderClassKind::Classified(ProviderKind::Anthropic))
        );
        config.api_profiles = profiles;
        config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
            global: 8,
            default_per_subscription: 8,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::from([(ProviderKind::Anthropic, 1)]),
        });
        let scenario = runtime
            .write_scenario(&serde_json::json!({"paid_call": false}))
            .unwrap();
        common::launch::add_fake_harness_environment(
            &mut config,
            runtime.fake_harness_env("claude", &scenario).unwrap(),
        );
        let config = serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        let process_tree = common::launch::TestProcessTree::new();
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        let refresh = thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "ri-after-reload",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Claude, discovery)]),
            &mut doctor,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        for wrapper in &mut wrappers {
            assert!(wrapper.wait().unwrap().success());
        }
        assert!(refresh.is_empty(), "{case}: discovery must be fresh");
        assert_eq!(process_tree.spawn_count(), expected_spawns, "{case}");
        if expected_spawns == 0 {
            let jobs = thala_store::facts::load_jobs(&connection, &ready.claim).unwrap();
            assert!(jobs
                .iter()
                .any(|job| job.r#ref == ready.r#ref && job.state == JobState::Ready));
            if case != "unclassified" {
                assert!(
                    thala_store::facts::load_launch_refusals(&connection, &ready.claim)
                        .unwrap()
                        .iter()
                        .any(|(job, _)| job == &ready.r#ref)
                );
            }
            // LiteLLM（Unclassified）在 launch_one 早期以 io error 拒絕（無 refusal / doctor），
            // 仍算 fail-closed（零 spawn、不轉 launched）；refusal/doctor 僅針對经 may_launch
            // 拒絕的非法 profile 案例。
            if case != "classified" && case != "unclassified" {
                assert!(
                    doctor.iter().any(|entry| {
                        entry.kind == DoctorKind::AgentUnavailable
                            && entry.job.as_ref() == Some(&ready.r#ref)
                            && entry.detail.contains("pi-running-model")
                            && entry.detail.contains("profile")
                    }),
                    "{case}: classification failure needs a diagnostic: {doctor:?}"
                );
            }
        }
    }
}

#[test]
fn s12a_ready_pi_job_without_profile_fails_closed_after_config_reload() {
    use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord, HarnessKind};
    use thala_domain::budget::{BudgetUnitKind, Units};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_domain::projection::DoctorKind;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::trial::ProviderKind;

    let original = ApiProfileRecord {
        profile: "anthropic".into(),
        endpoint: ApiEndpointKind::Anthropic,
        base_url: "https://example.invalid".into(),
        models: vec!["pi-ready-model".into()],
        key_file: "pi/anthropic".into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(1),
        budget_version: 1,
        provider_env: BTreeMap::new(),
    };
    let retained = ApiProfileRecord {
        profile: "vertex".into(),
        endpoint: ApiEndpointKind::GoogleVertex,
        models: vec!["other-model".into()],
        key_file: "pi/vertex".into(),
        ..original.clone()
    };
    let invalid = ApiProfileRecord {
        base_url: String::new(),
        ..original.clone()
    };
    let unclassified = ApiProfileRecord {
        endpoint: ApiEndpointKind::LiteLlm,
        ..original.clone()
    };
    for (case, profiles, expected_spawns) in [
        ("missing", vec![retained], 0),
        ("empty", vec![], 0),
        ("duplicate", vec![original.clone(), original.clone()], 0),
        ("invalid", vec![invalid], 0),
        // LiteLLM（Unclassified）不是 pi 的合法 endpoint：§9.4／D-14／Q-B12(a)，pi_provider_flag
        // 回 None → config_invalid。expect 零 spawn（fail-closed）。
        ("unclassified", vec![unclassified], 0),
        ("classified", vec![original.clone()], 1),
    ] {
        let (runtime, mut config, seed_connection, ready) =
            common::launch_recovery::ready_launch_fixture();
        for table in &mut config.harness_tables {
            if table.harness == HarnessKind::Pi {
                table.dispatch_enabled = true;
            }
        }
        let mut facts =
            thala_store::facts::load_claim_facts(&seed_connection, &ready.claim).unwrap();
        facts.authorization.max_concurrent_jobs_global = 8;
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
        let mut ready = ready;
        ready.agent_model.harness = "pi".into();
        ready.agent_model.model = "pi-ready-model".into();
        facts.authorization.allowed_agent_models = vec![ready.agent_model.clone()];
        facts.jobs = vec![ready.clone()];
        let mut discovery = match &facts.snapshots[&SnapshotKind::AgentCapability].body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered[0].clone(),
            _ => panic!("fixture must have discovery"),
        };
        discovery.harness = HarnessKind::Pi;
        discovery.available_models = vec![ready.agent_model.model.clone()];
        discovery.login = thala_domain::agent::LoginState::LoggedIn;
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                facts.observed_seq,
                SnapshotBody::AgentCapability {
                    available: vec![ready.agent_model.clone()],
                    discovered: vec![discovery.clone()],
                },
            )
            .unwrap(),
        );
        let connection = thala_store::connection::open_in_memory().unwrap();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        config.api_profiles = profiles;
        config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
            global: 8,
            default_per_subscription: 8,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::from([(ProviderKind::Anthropic, 1)]),
        });
        let scenario = runtime
            .write_scenario(&serde_json::json!({"paid_call": false}))
            .unwrap();
        common::launch::add_fake_harness_environment(
            &mut config,
            runtime.fake_harness_env("pi", &scenario).unwrap(),
        );
        let config = serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        let process_tree = common::launch::TestProcessTree::new();
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        let refresh = thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "ri-after-reload",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Pi, discovery)]),
            &mut doctor,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        for wrapper in &mut wrappers {
            assert!(wrapper.wait().unwrap().success());
        }
        assert!(refresh.is_empty(), "{case}: discovery must be fresh");
        assert_eq!(process_tree.spawn_count(), expected_spawns, "{case}");
        let jobs = thala_store::facts::load_jobs(&connection, &ready.claim).unwrap();
        if expected_spawns == 0 {
            assert!(
                jobs.iter()
                    .any(|job| job.r#ref == ready.r#ref && job.state == JobState::Ready),
                "{case}: job must remain in Ready"
            );
            if case != "unclassified" {
                // LiteLLM（Unclassified）在 launch_one 早期以 io error 拒絕（無 refusal /
                // doctor），仍算 fail-closed（零 spawn、不轉 launched）；refusal / doctor 僅
                // 針對经 may_launch 拒絕的非法 profile 案例。
                assert!(
                    thala_store::facts::load_launch_refusals(&connection, &ready.claim)
                        .unwrap()
                        .iter()
                        .any(|(job, _)| job == &ready.r#ref),
                    "{case}: refusal must be recorded"
                );
                assert!(
                    doctor.iter().any(|entry| {
                        entry.kind == DoctorKind::AgentUnavailable
                            && entry.job.as_ref() == Some(&ready.r#ref)
                            && entry.detail.contains("pi-ready-model")
                            && entry.detail.contains("profile")
                    }),
                    "{case}: classification failure needs a diagnostic: {doctor:?}"
                );
            }
        } else {
            assert!(
                jobs.iter()
                    .any(|job| job.r#ref == ready.r#ref
                        && matches!(job.state, JobState::Launched(_))),
                "{case}: job must transition to Launched"
            );
        }
    }
}

#[test]
fn s11_7_harness_missing_prompt_fails_closed_without_starting_harness() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("missing-prompt");
    write_launch(&runtime_dir, &launch).unwrap();
    write_prompt(&runtime_dir, "required prompt").unwrap();
    fs::remove_file(runtime_dir.join("prompt.md")).unwrap();

    let terminal = common::run_wrapper(
        runtime_dir.join("launch.json"),
        &common::daemon_config(&runtime).unwrap(),
    )
    .expect("missing prompt must produce a terminal record");

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&FailureMarker::ConfigInvalid));
    assert!(!runtime
        .root
        .path()
        .join("job-homes/job-test/argv.log")
        .exists());
}

#[test]
fn s11_7_gate_launch_does_not_require_prompt_file() {
    let runtime = TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("gate-no-prompt");
    let launch = gate_launch(&runtime, &common::echo_command("gate-without-prompt"));
    write_launch(&runtime_dir, &launch).unwrap();

    let terminal = common::run_wrapper(
        runtime_dir.join("launch.json"),
        &common::daemon_config(&runtime).unwrap(),
    )
    .expect("gate launch must keep empty stdin without a prompt file");

    let stdout = log_or_note(&runtime_dir.join("stdout.log"));
    assert_eq!(
        terminal.exit_code,
        Some(0),
        "terminal={terminal:?}\nstdout.log:\n{stdout}\nstderr.log:\n{}\nwrapper.stderr.log:\n{}",
        log_or_note(&runtime_dir.join("stderr.log")),
        log_or_note(&runtime_dir.join("wrapper.stderr.log")),
    );
    assert!(
        stdout.contains("gate-without-prompt"),
        "stdout.log:\n{stdout}"
    );
}

/// Reads a runtime log for a failure message; a missing log is reported by name, not as a panic.
fn log_or_note(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    fs::read_to_string(path).unwrap_or_else(|error| format!("<{name} unavailable: {error}>"))
}

#[test]
fn s11_7_fake_harness_panic_keeps_runtime_and_writes_diagnostics() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "panic_on_launch": true
        }))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("panic-diagnostics");
    write_prompt(&runtime_dir, "exercise fake harness panic").unwrap();
    write_launch(&runtime_dir, &launch).unwrap();

    let config = common::daemon_config(&runtime).unwrap();
    let config_path = runtime_dir.join("daemon-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    // On Windows the wrapper attaches to the launch's named Job Object but never creates it, so
    // the test holds that Job for the child's lifetime the way common::run_wrapper does.
    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();
    let mut wrapper = common::wrapper_child_command(
        &runtime_dir.join("launch.json"),
        &launch,
        &config,
        &config_path,
    )
    .expect("test wrapper command");
    let output = wrapper.output().expect("run fake harness wrapper child");
    assert!(
        output.status.success(),
        "wrapper child failed with {}\nstdout:\n{}\nstderr:\n{}\nwrapper.stderr.log:\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        log_or_note(&runtime_dir.join("wrapper.stderr.log")),
        common::wp7::runtime_directory_diagnostic(&runtime_dir)
    );

    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();

    assert_eq!(terminal.exit_code, Some(101));
    assert!(runtime_dir.join("runtime.json").is_file());
    let stderr = fs::read_to_string(runtime_dir.join("stderr.log")).unwrap();
    assert!(
        stderr.contains("fake harness panic requested by scenario"),
        "fake harness panic was not recorded: {stderr}"
    );
    assert!(runtime_dir.join("wrapper.stderr.log").is_file());
}

#[cfg(unix)]
#[test]
fn linux_config_invalid_names_the_failed_launch_check_in_wrapper_stderr() {
    use thala_daemon::launch::WRAPPER_STDERR_LOG;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();

    // argv[0] outside the configured harness executable fails only harness_launch_configuration.
    let mut argv_launch = prompt_launch(&runtime, &scenario).unwrap();
    argv_launch.argv[0] = "/bin/true".into();
    let argv_dir = Path::new(&runtime.paths.runtime_root).join("config-invalid-argv");
    write_prompt(&argv_dir, "exercise launch validation").unwrap();
    write_launch(&argv_dir, &argv_launch).unwrap();
    let terminal = common::run_wrapper(
        argv_dir.join("launch.json"),
        &common::daemon_config(&runtime).unwrap(),
    )
    .unwrap();
    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&FailureMarker::ConfigInvalid));
    let stderr = fs::read_to_string(argv_dir.join(WRAPPER_STDERR_LOG)).unwrap();
    assert!(
        stderr.contains("thala wrapper config_invalid: harness_launch_configuration: "),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains("launch_environment: "), "stderr: {stderr}");

    // A reserved THALA_* key in launch.env fails only launch_environment.
    let mut env_launch = gate_launch(&runtime, "printf should-not-run");
    env_launch.env.insert("THALA_UNTRUSTED".into(), "1".into());
    let env_dir = Path::new(&runtime.paths.runtime_root).join("config-invalid-env");
    write_launch(&env_dir, &env_launch).unwrap();
    let terminal = common::run_wrapper(
        env_dir.join("launch.json"),
        &common::daemon_config(&runtime).unwrap(),
    )
    .unwrap();
    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&FailureMarker::ConfigInvalid));
    let stderr = fs::read_to_string(env_dir.join(WRAPPER_STDERR_LOG)).unwrap();
    assert!(
        stderr.contains("thala wrapper config_invalid: launch_environment: "),
        "stderr: {stderr}"
    );
    assert!(
        !stderr.contains("harness_launch_configuration: "),
        "stderr: {stderr}"
    );
}

#[test]
fn s11_7_runtime_diagnostic_reports_launch_context_without_environment_values() {
    let runtime = tempfile::tempdir().unwrap();
    fs::write(
        runtime.path().join("launch.json"),
        serde_json::json!({
            "argv": [r"C:\thala\fake\codex.exe", "exec"],
            "shell_program": r"C:\Program Files\PowerShell\pwsh.exe",
            "worktree_path": null,
            "job_home": r"C:\thala\job-home",
            "env": {"TOKEN": "must-not-appear"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        runtime.path().join("daemon-config.json"),
        serde_json::json!({
            "paths": {"monitor_endpoint": r"\\.\pipe\thala-monitor-deadbeef"}
        })
        .to_string(),
    )
    .unwrap();

    let diagnostic = common::wp7::runtime_directory_diagnostic(runtime.path());
    assert!(diagnostic.contains(r"argv[0]=C:\thala\fake\codex.exe"));
    assert!(diagnostic.contains(r"shell_program=C:\Program Files\PowerShell\pwsh.exe"));
    assert!(diagnostic.contains(r"cwd=C:\thala\job-home"));
    assert!(diagnostic.contains(r"monitor_endpoint=\\.\pipe\thala-monitor-deadbeef"));
    assert!(!diagnostic.contains("must-not-appear"));
}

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
fn s11_7_launch_refused_when_any_recheck_fails() {
    use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey, Units};
    use thala_domain::ids::{LedgerEntryId, Seq};
    use thala_domain::job::{JobIsolation, LaunchRefusal};

    for refusal in [
        LaunchRefusal::JobNotCurrent,
        LaunchRefusal::AuthorizationDoesNotApply,
        LaunchRefusal::AgentModelIneligible,
        LaunchRefusal::ReservationInvalid,
        LaunchRefusal::PinnedSnapshotMissing,
    ] {
        let (runtime, mut config, connection, job) =
            common::launch_recovery::ready_launch_fixture();
        let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
        let discovery = facts
            .snapshots
            .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => {
                    discovered
                        .iter()
                        .find(|record| record.harness == thala_domain::agent::HarnessKind::Codex)
                        .cloned()
                }
                _ => None,
            })
            .unwrap();
        match refusal {
            LaunchRefusal::JobNotCurrent => {
                connection
                    .execute_batch(
                        "CREATE TEMP TRIGGER wp7_l0_supersede_after_worktree_created
                         AFTER INSERT ON main.worktree_events
                         WHEN NEW.kind = 'created'
                         BEGIN
                           UPDATE jobs SET is_current = 0
                           WHERE state = 'ready' AND is_current = 1;
                         END;",
                    )
                    .unwrap();
            }
            LaunchRefusal::AuthorizationDoesNotApply => {
                let mut authorization = facts.authorization.clone();
                authorization.version += 1;
                authorization.same_uid_opt_in = false;
                thala_store::write::insert_authorization_version(
                    &connection,
                    &job.claim,
                    authorization.version,
                    &authorization,
                )
                .unwrap();
            }
            LaunchRefusal::AgentModelIneligible => {
                config
                    .harness_tables
                    .iter_mut()
                    .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
                    .unwrap()
                    .dispatch_enabled = false;
            }
            LaunchRefusal::ReservationInvalid => {
                let reserve = facts
                    .ledger
                    .iter()
                    .find(|entry| {
                        entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve
                    })
                    .unwrap();
                let max_seq: i64 = connection
                    .query_row(
                        "SELECT coalesce(max(seq), 0) FROM budget_ledger",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                thala_store::write::insert_ledger_entry(
                    &connection,
                    &LedgerEntry {
                        id: LedgerEntryId::from("wp7-l0-preclosed-reservation"),
                        budget: reserve.budget.clone(),
                        reservation: job.reservation.clone(),
                        kind: LedgerKind::Settle,
                        amount: Units(0),
                        job: Some(job.r#ref.clone()),
                        settlement_key: Some(SettlementKey::new("wp7-l0-preclosed")),
                        seq: Seq(u64::try_from(max_seq).unwrap() + 1),
                    },
                )
                .unwrap();
            }
            LaunchRefusal::PinnedSnapshotMissing => {
                let snapshot = facts
                    .snapshots
                    .get(&thala_domain::snapshot::SnapshotKind::SkillList)
                    .unwrap();
                thala_store::write::isolate_snapshot(
                    &connection,
                    &snapshot.id,
                    "WP7 launch refusal fixture",
                )
                .unwrap();
            }
        }

        let process_tree = common::launch::TestProcessTree::new();
        let mut doctor_entries = Vec::new();
        let mut wrappers = Vec::new();
        for _ in 0..2 {
            thala_daemon::launch::launch_ready_jobs(
                &config,
                &connection,
                "ri-launch-refusal",
                Some(JobIsolation::SameUidOptIn),
                &BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery.clone())]),
                &mut doctor_entries,
                &mut wrappers,
                &process_tree,
            )
            .unwrap();
        }

        assert_eq!(process_tree.spawn_count(), 0, "{refusal:?}");
        assert!(!Path::new(&runtime.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
            .exists());
        assert_eq!(
            thala_store::facts::load_launch_refusals(&connection, &job.claim).unwrap(),
            vec![(job.r#ref.clone(), vec![refusal])],
            "durable refusal for {refusal:?}"
        );
        let hint_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM notifications WHERE claim_id = ?1 AND kind = 'launch_refused'",
                [job.claim.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(hint_count, 1, "identical {refusal:?} only emits one hint");
        assert!(matches!(
            thala_store::facts::load_jobs(&connection, &job.claim)
                .unwrap()
                .into_iter()
                .find(|candidate| candidate.r#ref == job.r#ref)
                .unwrap()
                .state,
            thala_domain::job::JobState::Ready
        ));
    }
}

#[test]
fn s11_7_stale_discovery_requests_refresh_before_launch() {
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, JobState};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let mut stale_discovery = facts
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
    stale_discovery.observed_unix = 0;

    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-stale-discovery-refresh",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, stale_discovery)]),
        &mut Vec::new(),
        &mut Vec::new(),
        &process_tree,
    )
    .unwrap();

    assert_eq!(refresh, vec![HarnessKind::Codex]);
    assert_eq!(process_tree.spawn_count(), 0);
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .exists());
}

#[test]
fn s11_6_launch_refuses_when_same_uid_opt_in_was_withdrawn() {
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
    let refusals = thala_store::facts::load_launch_refusals(&connection, &job.claim).unwrap();
    assert_eq!(
        refusals,
        vec![(
            job.r#ref.clone(),
            vec![LaunchRefusal::AuthorizationDoesNotApply]
        )]
    );
}

#[test]
fn s11_7_launch_argv_uses_resolved_absolute_executable_env_path() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap();
    let executable = runtime.harness_executables.get(&table.harness).unwrap();

    let argv = thala_daemon::launch::harness_launch_argv(
        &launch,
        table,
        executable,
        "/tmp/prompt.md",
        true,
    )
    .unwrap();

    assert_eq!(argv[0], *executable);
    assert!(std::path::Path::new(&argv[0]).is_absolute());
    assert!(argv[1..].iter().any(|argument| argument == "gpt-6-luna"));
    assert!(argv[1..]
        .iter()
        .all(|argument| argument != "/tmp/prompt.md"));
}

#[test]
fn s11_7_bin_main_resolves_executable_env_to_absolute_argv_zero() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap();
    let configured = runtime.harness_executables.get(&table.harness).unwrap();
    let environment = BTreeMap::from([(table.executable_env.clone(), configured.clone())]);

    let resolved = thala_daemon::config::resolve_harness_executables(
        std::slice::from_ref(table),
        &environment,
    )
    .unwrap();
    let executable = resolved.get(&table.harness).unwrap();
    let argv = thala_daemon::launch::harness_launch_argv(
        &launch,
        table,
        executable,
        "/tmp/prompt.md",
        true,
    )
    .unwrap();

    assert!(std::path::Path::new(executable).is_absolute());
    assert_eq!(&argv[0], executable);
    assert!(argv[1..]
        .iter()
        .all(|argument| !argument.contains("prompt.md")));
}

#[cfg(unix)]
#[test]
fn s11_7_linux_launch_runs_fake_harness_with_prompt_stdin_and_absolute_argv_zero() {
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let capture = runtime.root.path().join("launch-prompt.stdin");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "stdin_capture_path": capture,
        }))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let codex_table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let credential_path = codex_table
        .credential_files
        .first()
        .expect("Codex table pins a credential file")
        .clone();
    let credential_source = Path::new(&config.paths.credential_source_home).join(&credential_path);
    fs::create_dir_all(credential_source.parent().unwrap()).unwrap();
    fs::write(&credential_source, b"test-only fake credential").unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-launch-e2e").build();
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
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
        observed_unix: now.saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery.clone(),
        None,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-e2e",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert!(refresh.is_empty());
    assert_eq!(process_tree.spawn_count(), 1);
    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert!(matches!(
        jobs.iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let job_home = Path::new(&config.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(Path::new(&launch.skill_mount).is_dir());
    assert_eq!(
        fs::read(job_home.join(credential_path)).unwrap(),
        b"test-only fake credential",
        "launch copies only the command table's listed credential into the job HOME"
    );
    let executable = config.harness_executables.get(&HarnessKind::Codex).unwrap();
    assert_eq!(launch.argv[0], *executable);
    assert!(std::path::Path::new(&launch.argv[0]).is_absolute());
    assert_eq!(launch.build_input, Some(BuildInputKind::NoCandidate));
    let prompt = fs::read(runtime_dir.join("prompt.md")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !runtime.root.path().join("launch-prompt.stdin").exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        fs::read(runtime.root.path().join("launch-prompt.stdin")).unwrap(),
        prompt
    );
    let argv_log =
        fs::read_to_string(runtime.root.path().join("job-homes/job-test/argv.log")).unwrap();
    let event: serde_json::Value = serde_json::from_str(argv_log.lines().next().unwrap()).unwrap();
    assert!(event["argv"].as_array().unwrap().iter().all(|argument| {
        argument.as_str().is_some_and(|value| {
            !value.contains("launch-prompt.stdin") && !value.contains("prompt.md")
        })
    }));
}

#[cfg(unix)]
#[test]
fn s9_6_prompt_file_matches_launch_record_skill_mount_and_materialized_skills() {
    for usage_reporting in [false, true] {
        assert_prompt_file_matches_launch_record(usage_reporting);
    }
}

#[cfg(unix)]
fn assert_prompt_file_matches_launch_record(usage_reporting: bool) {
    use std::collections::BTreeMap;
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::ids::Seq;
    use thala_domain::job::JobIsolation;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let codex_table = config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    codex_table.skill_usage_reporting = usage_reporting;
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();

    // Two skills in the fixture root, scanned and pinned into the claim so that the launch
    // materializes both and the prompt must list them in scan order.
    let skills_root = PathBuf::from(&config.paths.skills_root);
    for name in ["alpha-skill", "beta-skill"] {
        common::skills::create_skill(&skills_root, name).unwrap();
    }
    let scanned = thala_daemon::skills::scan_skill_root(
        &skills_root,
        Path::new(&config.paths.skill_cache_root),
        Seq(0),
    )
    .unwrap();
    let skill_digest = scanned.list_digest();

    let mut facts = ClaimFactsBuilder::new("claim-launch-prompt-wiring").build();
    facts.authorization.same_uid_opt_in = true;
    facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            scanned.scanned_seq,
            SnapshotBody::SkillList(scanned.clone()),
        )
        .unwrap(),
    );
    if let Some(plan) = facts.plan.as_mut() {
        plan.skill_list_digest = skill_digest;
        for stage in &mut plan.stages {
            stage.required_skill_names.clear();
            stage.required_skill_digests.clear();
        }
    }
    for job in &mut facts.jobs {
        job.input.skill_list_digest = skill_digest;
    }
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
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
        observed_unix: now.saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery.clone(),
        None,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-prompt-wiring",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert!(refresh.is_empty());
    assert_eq!(process_tree.spawn_count(), 1);

    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let prompt = fs::read_to_string(runtime_dir.join("prompt.md")).unwrap();

    // (1) reporting branch text follows the harness table flag.
    if usage_reporting {
        assert!(prompt.contains("須回報"), "{prompt}");
        assert!(!prompt.contains("請勿加入"), "{prompt}");
    } else {
        assert!(prompt.contains("請勿加入"), "{prompt}");
        assert!(!prompt.contains("須回報"), "{prompt}");
    }

    let skills = prompt
        .split("\n# Skills\n")
        .nth(1)
        .and_then(|section| section.split("\n# Goal").next())
        .expect("skills section");
    // (2) the mount directory in the prompt is the launch record's skill mount.
    assert!(
        skills.contains(&format!("`{}`", launch.skill_mount)),
        "{skills}"
    );
    // (3) listed name/digest pairs match the materialized skills in order.
    let listed = skills
        .split("本 job 可用的 skill（name、digest）：\n")
        .nth(1)
        .and_then(|section| section.split("使用回報：").next())
        .expect("skill list block")
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(|entry| {
            let (name, digest) = entry.rsplit_once(' ').expect("name and digest");
            (name.to_owned(), digest.to_owned())
        })
        .collect::<Vec<_>>();
    let expected = launch
        .materialized_skills
        .iter()
        .map(|(name, digest)| (name.clone(), digest.to_string()))
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), 2, "both fixture skills materialize");
    assert_eq!(listed, expected);
}

#[cfg(unix)]
#[test]
fn m3_wp10_r2_planning_ready_job_launches_without_plan_with_spec_prompt() {
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::ids::StageId;
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let capture = runtime.root.path().join("planning-prompt.stdin");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "stdin_capture_path": capture,
        }))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let codex_table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let credential_path = codex_table
        .credential_files
        .first()
        .expect("Codex table pins a credential file")
        .clone();
    let credential_source = Path::new(&config.paths.credential_source_home).join(&credential_path);
    fs::create_dir_all(credential_source.parent().unwrap()).unwrap();
    fs::write(&credential_source, b"test-only fake credential").unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );

    // 沒有 plan 的 claim：planning ReadyJob 的 stage 只能由 bootstrap planner 解析。
    let mut facts = ClaimFactsBuilder::new("claim-launch-planning").build();
    facts.plan = None;
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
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
        observed_unix: now.saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let stage =
        thala_domain::next_step::stage_for_ready_job(&facts, &StageId::from(StageId::PLANNING))
            .expect("a claim without a plan resolves the bootstrap planning stage");
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_planner_fixture(
        &connection,
        &mut facts,
        stage,
        discovery.clone(),
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-planning",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert!(refresh.is_empty());
    assert_eq!(process_tree.spawn_count(), 1);
    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert!(matches!(
        jobs.iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));

    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let prompt = fs::read_to_string(runtime_dir.join("prompt.md")).unwrap();
    assert!(prompt.starts_with("# Required skills\n無\n"), "{prompt}");
    assert!(
        prompt.contains(&format!(
            "\n# Goal\n{}\n\n# Scope\n{}\n",
            facts.spec.goal, facts.spec.scope
        )),
        "{prompt}"
    );
    assert!(prompt.contains("\n\n# Constraints\n"), "{prompt}");
    for constraint in &facts.spec.constraints {
        assert!(prompt.contains(constraint), "{prompt}");
    }
    assert!(prompt.contains("\n# Acceptance criteria\n"), "{prompt}");
    assert!(!facts.spec.acceptance_criteria.is_empty());
    for criterion in &facts.spec.acceptance_criteria {
        assert!(prompt.contains(&criterion.statement), "{prompt}");
    }
    assert!(
        prompt.contains("\n# Stage\npersona: planner\nstage: planning\n"),
        "{prompt}"
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    while !capture.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(&capture).unwrap(), prompt.as_bytes());
}

#[cfg(unix)]
#[test]
fn s11_7_linux_launch_resolves_harness_interpreter_from_toolchain_executables() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let interpreter = config
        .toolchain_executables
        .get("python3")
        .expect("the configured harness interpreter is explicitly declared");
    let shim = runtime.fake_harness_dir.join("codex-python-shim");
    fs::write(
        &shim,
        "#!/usr/bin/env python3\nimport os, pathlib, sys\npathlib.Path(os.environ['FAKE_SHIM_RESULT']).write_bytes(sys.stdin.buffer.read())\n",
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let shim_path = shim.canonicalize().unwrap().to_string_lossy().into_owned();
    config
        .harness_executables
        .insert(thala_domain::agent::HarnessKind::Codex, shim_path.clone());
    let result_path = runtime.root.path().join("shim-stdin.bin");
    launch.argv = vec![shim_path];
    launch.env.insert(
        "FAKE_SHIM_RESULT".into(),
        result_path.to_string_lossy().into_owned(),
    );
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("python-shim-launch");
    common::write_launch(&runtime_dir, &launch).unwrap();
    let prompt = "launch prompt delivered to interpreter shim\n";
    common::daemon::write_prompt(&runtime_dir, prompt).unwrap();

    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0), "terminal={terminal:?}");
    assert_eq!(fs::read(&result_path).unwrap(), prompt.as_bytes());
    let job_python = Path::new(&launch.job_home).join(".thala-bin/python3");
    assert_eq!(fs::read_link(job_python).unwrap(), Path::new(interpreter));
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

#[test]
fn s11_7_k2_launch_rejects_index_lock_before_spawning_wrapper() {
    assert_k2_launch_rejects_incomplete_index("index-lock");
}

#[test]
fn s11_7_k2_launch_rejects_index_tree_different_from_head() {
    assert_k2_launch_rejects_incomplete_index("index-tree");
}

#[test]
fn s11_7_k2_launch_rejects_nonzero_index_stage() {
    assert_k2_launch_rejects_incomplete_index("nonzero-stage");
}

fn assert_k2_launch_rejects_incomplete_index(corruption: &str) {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-k2-launch").build();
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head.clone(),
        discovery.clone(),
        None,
    )
    .unwrap();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == job.stage)
        .unwrap();
    let intent = thala_domain::worktree::worktree_intent_for(
        &job.r#ref,
        stage,
        &job.claim,
        None,
        &config.paths.worktree_root,
    );
    let worktree_path = Path::new(&intent.path);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &head,
        JobIsolation::SameUidOptIn,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();
    assert!(
        diagnostics.is_empty(),
        "initial K1 worktree creation: {diagnostics:?}"
    );
    assert!(
        doctor.is_empty(),
        "initial K1 worktree creation: {doctor:?}"
    );

    match corruption {
        "index-lock" => {
            fs::write(worktree_admin_dir(worktree_path).join("index.lock"), b"").unwrap();
        }
        "index-tree" => {
            fs::write(worktree_path.join("README.md"), "staged change\n").unwrap();
            git.run_with_timeout_in_worktree(
                worktree_path,
                ["add", "README.md"],
                Duration::from_secs(5),
            )
            .unwrap();
        }
        "nonzero-stage" => {
            let blob = git
                .run_with_timeout_in_worktree(
                    worktree_path,
                    ["rev-parse", "HEAD:README.md"],
                    Duration::from_secs(5),
                )
                .unwrap();
            let blob = String::from_utf8(blob.stdout).unwrap().trim().to_owned();
            let git_executable = &config.toolchain_executables["git"];
            let mut remove = Command::new(git_executable);
            remove
                .current_dir(worktree_path)
                .args(["update-index", "--force-remove", "README.md"])
                .env_clear()
                .envs(&config.inherited_env)
                .env("HOME", &runtime.paths.credential_source_home)
                .env("USERPROFILE", &runtime.paths.credential_source_home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config);
            common::add_git_to_command_path(&mut remove);
            assert!(remove.status().unwrap().success());

            let mut update = Command::new(git_executable);
            update
                .current_dir(worktree_path)
                .args(["update-index", "--index-info"])
                .env_clear()
                .envs(&config.inherited_env)
                .env("HOME", &runtime.paths.credential_source_home)
                .env("USERPROFILE", &runtime.paths.credential_source_home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            common::add_git_to_command_path(&mut update);
            let mut child = update.spawn().unwrap();
            let index_info = format!(
                "100644 {blob} 1\tREADME.md\n100644 {blob} 2\tREADME.md\n100644 {blob} 3\tREADME.md\n"
            );
            child
                .stdin
                .take()
                .unwrap()
                .write_all(index_info.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "could not create nonzero index stages: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        _ => panic!("unknown K2 corruption fixture: {corruption}"),
    }

    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-k2-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(
        process_tree.spawn_count(),
        0,
        "invalid K2 index was launched"
    );
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!runtime
        .root
        .path()
        .join("job-homes/job-test/exec.count")
        .exists());
}

fn worktree_admin_dir(worktree: &Path) -> std::path::PathBuf {
    let git_file = fs::read_to_string(worktree.join(".git")).unwrap();
    let git_dir = Path::new(git_file.trim().strip_prefix("gitdir: ").unwrap());
    if git_dir.is_absolute() {
        git_dir.to_path_buf()
    } else {
        worktree.join(git_dir)
    }
}

#[test]
fn s11_7_launch_worktree_add_failure_keeps_ready_reports_doctor_and_does_not_spawn() {
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, JobState};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id == job.stage))
        .unwrap();
    let intent = thala_domain::worktree::worktree_intent_for(
        &job.r#ref,
        stage,
        &job.claim,
        job.input.ship_candidate_input.as_ref(),
        &config.paths.worktree_root,
    );
    let target = Path::new(&intent.path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, "injected worktree add collision").unwrap();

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
    let process_tree = common::launch::TestProcessTree::new();
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-worktree-add-failure",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::WorktreeAddFailed
            && entry.claim.as_ref() == Some(&job.claim)
    }));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("launch.json")
        .exists());
}

#[test]
fn s7_2_capacity_global_one_two_ready_claims_launch_one_at_a_time() {
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::JobIsolation;
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut first_facts = ClaimFactsBuilder::new("claim-capacity-first").build();
    let model = first_facts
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let first = common::wp7::install_ready_builder_claim(
        &connection,
        &mut first_facts,
        "job-capacity-first",
        "reservation-capacity-first",
        "budget-capacity-first",
        head.clone(),
        discovery.clone(),
        1,
        None,
    )
    .unwrap();
    let mut second_facts = ClaimFactsBuilder::new("claim-capacity-second").build();
    let second = common::wp7::install_ready_builder_claim(
        &connection,
        &mut second_facts,
        "job-capacity-second",
        "reservation-capacity-second",
        "budget-capacity-second",
        head,
        discovery.clone(),
        1,
        None,
    )
    .unwrap();
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let discoveries = BTreeMap::from([(HarnessKind::Codex, discovery)]);

    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-capacity-one",
        Some(JobIsolation::SameUidOptIn),
        &discoveries,
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    assert_eq!(wrappers.len(), 1);
    let first_runtime = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", first.r#ref.job, first.r#ref.attempt));
    let second_runtime = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", second.r#ref.job, second.r#ref.attempt));
    let launched_job = if first_runtime.join("runtime.json").is_file() {
        assert!(!second_runtime.join("runtime.json").exists());
        &first
    } else {
        assert!(second_runtime.join("runtime.json").is_file());
        assert!(!first_runtime.join("runtime.json").exists());
        &second
    };
    let launched_runtime = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        launched_job.r#ref.job, launched_job.r#ref.attempt
    ));
    let terminal_path = launched_runtime.join("terminal.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !terminal_path.is_file() {
        assert!(Instant::now() < deadline, "fake harness did not finish");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, launched_job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    for wrapper in wrappers.drain(..) {
        let _ = common::wait_for_child(wrapper, Duration::from_secs(5)).unwrap();
    }

    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-capacity-one",
        Some(JobIsolation::SameUidOptIn),
        &discoveries,
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 2);
    assert_eq!(wrappers.len(), 1);
    assert!(first_runtime.join("runtime.json").is_file());
    assert!(second_runtime.join("runtime.json").is_file());
    for (job, claim) in [(&first, &first.claim), (&second, &second.claim)] {
        assert_eq!(job.r#ref.attempt, 1);
        let stored = thala_store::facts::load_jobs(&connection, claim).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].r#ref, job.r#ref);
        let reserve_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = 'reserve'",
                [job.reservation.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reserve_count, 1);
    }
    assert!(
        !doctor_entries.iter().any(|entry| {
            matches!(
                entry.kind,
                thala_domain::projection::DoctorKind::JobUndetermined
                    | thala_domain::projection::DoctorKind::WorktreeAddFailed
            )
        }),
        "{doctor_entries:?}"
    );
}

#[test]
fn s7_2_capacity_tightened_existing_ready_advance_one_by_one() {
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.worktree_capacity = 3;
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut first_facts = ClaimFactsBuilder::new("claim-tight-capacity-1").build();
    let model = first_facts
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut jobs = Vec::new();
    for ordinal in 1..=3 {
        let facts = if ordinal == 1 {
            &mut first_facts
        } else {
            let mut facts =
                ClaimFactsBuilder::new(&format!("claim-tight-capacity-{ordinal}")).build();
            let job = common::wp7::install_ready_builder_claim(
                &connection,
                &mut facts,
                &format!("job-tight-capacity-{ordinal}"),
                &format!("reservation-tight-capacity-{ordinal}"),
                &format!("budget-tight-capacity-{ordinal}"),
                head.clone(),
                discovery.clone(),
                3,
                None,
            )
            .unwrap();
            jobs.push(job);
            continue;
        };
        let job = common::wp7::install_ready_builder_claim(
            &connection,
            facts,
            &format!("job-tight-capacity-{ordinal}"),
            &format!("reservation-tight-capacity-{ordinal}"),
            &format!("budget-tight-capacity-{ordinal}"),
            head.clone(),
            discovery.clone(),
            3,
            None,
        )
        .unwrap();
        jobs.push(job);
    }
    for job in &jobs {
        let mut tightened = thala_store::facts::load_claim_facts(&connection, &job.claim)
            .unwrap()
            .authorization;
        tightened.version += 1;
        tightened.max_concurrent_jobs_global = 1;
        thala_store::write::insert_authorization_version(
            &connection,
            &job.claim,
            tightened.version,
            &tightened,
        )
        .unwrap();
    }
    let mut fourth_claim = ClaimFactsBuilder::new("claim-tight-capacity-fourth").build();
    common::wp7::install_capacity_claim(
        &connection,
        &mut fourth_claim,
        head.clone(),
        discovery.clone(),
        1,
        "budget-tight-capacity-fourth",
    )
    .unwrap();
    let fourth_facts =
        thala_store::facts::load_claim_facts(&connection, &fourth_claim.claim.id).unwrap();
    let fourth_budget = fourth_facts.budgets.first().unwrap();
    let mut fourth_job = jobs[0].clone();
    fourth_job.r#ref.job = thala_domain::ids::JobId::from("job-tight-capacity-fourth");
    fourth_job.claim = fourth_facts.claim.id.clone();
    fourth_job.reservation =
        thala_domain::ids::ReservationId::from("reservation-tight-capacity-fourth");
    let fourth_dispatch = thala_store::write::DispatchRecord {
        job: fourth_job.clone(),
        estimate: thala_domain::budget::LedgerEntry {
            id: thala_domain::ids::LedgerEntryId::from("ledger-tight-capacity-fourth-estimate"),
            budget: fourth_budget.id.clone(),
            reservation: fourth_job.reservation.clone(),
            kind: thala_domain::budget::LedgerKind::Estimate,
            amount: thala_domain::budget::Units(1),
            job: None,
            settlement_key: None,
            seq: thala_domain::ids::Seq(0),
        },
        reserve: thala_domain::budget::LedgerEntry {
            id: thala_domain::ids::LedgerEntryId::from("ledger-tight-capacity-fourth-reserve"),
            budget: fourth_budget.id.clone(),
            reservation: fourth_job.reservation.clone(),
            kind: thala_domain::budget::LedgerKind::Reserve,
            amount: thala_domain::budget::Units(1),
            job: None,
            settlement_key: None,
            seq: thala_domain::ids::Seq(0),
        },
    };
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let discoveries = BTreeMap::from([(HarnessKind::Codex, discovery)]);

    for expected_spawns in 1..=3 {
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "ri-tight-capacity",
            Some(JobIsolation::SameUidOptIn),
            &discoveries,
            &mut doctor_entries,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(process_tree.spawn_count(), expected_spawns);
        assert_eq!(wrappers.len(), 1);
        if expected_spawns == 1 {
            assert_eq!(
                thala_store::write::dispatch_job(
                    &connection,
                    &fourth_dispatch,
                    config.worktree_capacity,
                    200,
                )
                .unwrap(),
                thala_store::write::DispatchOutcome::CapacityFull
            );
            assert!(
                thala_store::facts::load_jobs(&connection, &fourth_facts.claim.id)
                    .unwrap()
                    .is_empty(),
                "capacity rejection must not materialize the fourth Ready job"
            );
        }
        let launched_job = jobs
            .iter()
            .find(|job| {
                matches!(
                    thala_store::facts::load_jobs(&connection, &job.claim)
                        .unwrap()
                        .into_iter()
                        .find(|stored| stored.r#ref == job.r#ref)
                        .unwrap()
                        .state,
                    JobState::Launched(_)
                )
            })
            .expect("exactly one non-harvested attempt is launched");
        let runtime_dir = Path::new(&config.paths.runtime_root).join(format!(
            "job-{}@{}",
            launched_job.r#ref.job, launched_job.r#ref.attempt
        ));
        let terminal_path = runtime_dir.join("terminal.json");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !terminal_path.is_file() {
            assert!(Instant::now() < deadline, "fake harness did not finish");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            common::launch_recovery::stub_core_harvest(&connection, &config, launched_job).unwrap(),
            thala_store::write::HarvestOutcome::Collected(_)
        ));
        for wrapper in wrappers.drain(..) {
            let _ = common::wait_for_child(wrapper, Duration::from_secs(5)).unwrap();
        }

        for original in &jobs {
            let stored = thala_store::facts::load_jobs(&connection, &original.claim).unwrap();
            assert_eq!(
                stored.len(),
                1,
                "Ready binding was superseded: {original:?}"
            );
            assert_eq!(stored[0].r#ref, original.r#ref);
            assert_eq!(stored[0].r#ref.attempt, 1);
            let reserve_count: i64 = connection
                .query_row(
                    "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = 'reserve'",
                    [original.reservation.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(reserve_count, 1);
        }
    }
    assert!(
        doctor_entries.iter().all(|entry| {
            !matches!(
                entry.kind,
                thala_domain::projection::DoctorKind::JobUndetermined
                    | thala_domain::projection::DoctorKind::WorktreeAddFailed
            )
        }),
        "{doctor_entries:?}"
    );
}

#[test]
fn wp9_gap_05_tighten_without_flag_keeps_running_job() {
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind};
    use thala_domain::job::{JobIsolation, JobState, LaunchRefusal};
    use thala_testkit::builders::ClaimFactsBuilder;

    let (runtime, config, connection, running_job) =
        common::launch_recovery::ready_launch_fixture();
    let release = runtime.root.path().join("release-tightened-job");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture scenario is configured")
        .clone();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(&scenario_path).unwrap()).unwrap();
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(10_000);
    fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let first_facts =
        thala_store::facts::load_claim_facts(&connection, &running_job.claim).unwrap();
    let discovery = first_facts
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
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut pending_facts = ClaimFactsBuilder::new("claim-tightened-pending").build();
    let model = pending_facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let pending_discovery = DiscoveryRecord {
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(60),
        available_models: vec![model],
        ..discovery.clone()
    };
    let pending_job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut pending_facts,
        "job-tightened-pending",
        "reservation-tightened-pending",
        "budget-tightened-pending",
        head,
        pending_discovery.clone(),
        2,
        None,
    )
    .unwrap();
    let mut pending_authorization =
        thala_store::facts::load_claim_facts(&connection, &pending_job.claim)
            .unwrap()
            .authorization;
    pending_authorization.version += 1;
    pending_authorization.max_concurrent_jobs_per_subscription = 2;
    pending_authorization.same_uid_opt_in = false;
    pending_authorization.cancel_running_on_tighten = false;
    thala_store::write::insert_authorization_version(
        &connection,
        &pending_job.claim,
        pending_authorization.version,
        &pending_authorization,
    )
    .unwrap();

    let process_tree = common::launch::TestProcessTree::new();
    let discoveries = BTreeMap::from([(HarnessKind::Codex, discovery)]);
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-tighten-false",
        Some(JobIsolation::SameUidOptIn),
        &discoveries,
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    assert_eq!(wrappers.len(), 1);
    let fake_exec_count = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .expect("fixture injects fake harness count path");
    let start_deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(fake_exec_count)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default()
        < 1
    {
        assert!(
            Instant::now() < start_deadline,
            "fake harness did not start"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let mut running_authorization =
        thala_store::facts::load_claim_facts(&connection, &running_job.claim)
            .unwrap()
            .authorization;
    running_authorization.version += 1;
    running_authorization.max_concurrent_jobs_global = 2;
    running_authorization.max_concurrent_jobs_per_subscription = 2;
    running_authorization.same_uid_opt_in = false;
    running_authorization.cancel_running_on_tighten = false;
    thala_store::write::insert_authorization_version(
        &connection,
        &running_job.claim,
        running_authorization.version,
        &running_authorization,
    )
    .unwrap();

    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-tighten-false",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, pending_discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(
        process_tree.spawn_count(),
        1,
        "unauthorized Ready job did not spawn"
    );
    assert_eq!(wrappers.len(), 1, "the running wrapper remains supervised");
    assert!(wrappers[0].try_wait().unwrap().is_none());
    let running_dir = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        running_job.r#ref.job, running_job.r#ref.attempt
    ));
    assert!(!running_dir.join("cancel.json").exists());
    let refusal =
        thala_store::facts::load_launch_refusals(&connection, &pending_job.claim).unwrap();
    assert_eq!(
        refusal,
        vec![(
            pending_job.r#ref.clone(),
            vec![LaunchRefusal::AuthorizationDoesNotApply]
        )]
    );
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &running_job.claim)
            .unwrap()
            .into_iter()
            .find(|job| job.r#ref == running_job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &pending_job.claim)
            .unwrap()
            .into_iter()
            .find(|job| job.r#ref == pending_job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));

    fs::write(&release, b"release").unwrap();
    let terminal_path = running_dir.join("terminal.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !terminal_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "running fake harness did not finish"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &running_job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    assert!(
        doctor_entries.iter().all(|entry| {
            !matches!(
                entry.kind,
                thala_domain::projection::DoctorKind::JobUndetermined
                    | thala_domain::projection::DoctorKind::WorktreeAddFailed
            )
        }),
        "{doctor_entries:?}"
    );
    for wrapper in wrappers {
        let _ = common::wait_for_child(wrapper, Duration::from_secs(5)).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn s12_6_windows_powershell_5_refused_for_gate() {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState, Shell};
    use thala_domain::projection::DoctorKind;
    use thala_testkit::builders::ClaimFactsBuilder;

    assert!(thala_daemon::wrapper::powershell_gate_supported("5.1.19041").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.3.12").is_err());

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.powershell_bin = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_owned();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let mut facts = ClaimFactsBuilder::new("claim-powershell-unsupported").build();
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
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::wp7::install_ready_builder_claim_with_shell(
        &connection,
        &mut facts,
        "job-powershell-unsupported",
        "reservation-powershell-unsupported",
        "budget-powershell-unsupported",
        head,
        discovery.clone(),
        1,
        None,
        Shell::PowerShell,
    )
    .unwrap();

    let process_tree = common::launch::TestProcessTree::new();
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-powershell-unsupported",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(wrappers.is_empty());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == DoctorKind::AgentUnavailable
            && entry.job.as_ref() == Some(&job.r#ref)
            && entry.detail.contains("shell unsupported")
            && entry.detail.contains("5.1")
    }));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .exists());
}

#[test]
fn s11_7_gitlink_baseline_error_is_doctor_and_does_not_spawn() {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::ids::BuildId;
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let prior = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    runtime
        .git_fixture(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},submodule", prior),
        ])
        .unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "record gitlink"])
        .unwrap();

    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-gitlink-launch").build();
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery.clone(),
        Some(BuildId(Digest::of(&"gitlink-build"))),
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-gitlink-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::WorktreeAddFailed
            && entry.claim.as_ref() == Some(&job.claim)
            && entry.detail.contains("gitlink")
    }));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!runtime
        .root
        .path()
        .join("job-homes/job-test/exec.count")
        .exists());
}

#[test]
fn s11_7_keep_for_doctor_ready_job_not_relaunched() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::write(runtime_dir.join("launch.json"), b"not a launch record").unwrap();

    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-ready-doctor",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        thala_domain::job::JobState::Ready
    ));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some(), "undetermined launch must remain pending");
    let launch_bytes = fs::read(runtime_dir.join("launch.json")).unwrap();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-ready-doctor",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-ready-doctor",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(
        fs::read(runtime_dir.join("launch.json")).unwrap(),
        launch_bytes
    );

    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let launch_bytes = fs::read(runtime_dir.join("launch.json")).unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(process_tree.kill_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(runtime_dir.is_dir());
    assert_eq!(
        fs::read(runtime_dir.join("launch.json")).unwrap(),
        launch_bytes
    );
}

#[test]
fn s11_7_wrapper_delayed_runtime_json_is_adopted_not_relaunched() {
    let (_runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let process_tree = DelayedRuntimeWrapper::new(1_500);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
    thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
        &config,
        &connection,
        "ri-wp7-test",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
        Duration::from_millis(500),
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 1);
    assert_eq!(
        process_tree.kill_count(),
        0,
        "runtime timeout never signals the live wrapper"
    );
    assert_eq!(wrappers.len(), 1);
    assert!(
        wrappers[0].try_wait().unwrap().is_none(),
        "the real delayed wrapper must still be alive at the injected timeout"
    );
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(runtime_dir.is_dir());
    assert!(runtime_dir.join("launch.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some(), "timeout must keep the stage occupied");

    wait_for_file(&runtime_dir.join("terminal.json"));
    #[cfg(unix)]
    let process_probe = thala_daemon::platform::unix::process_tree_port(Default::default());
    #[cfg(windows)]
    let process_probe = thala_daemon::platform::windows::process_tree_port(Default::default());
    doctor_entries.clear();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-test",
        &mut doctor_entries,
        &process_probe,
    )
    .unwrap();
    let launched = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert!(matches!(
        launched.state,
        thala_domain::job::JobState::Launched(_)
    ));
    assert!(doctor_entries.is_empty());
    let count_path = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .map(Path::new)
        .unwrap();
    assert_eq!(fs::read_to_string(count_path).unwrap().trim(), "1");
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    assert_eq!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::AlreadyCollected
    );
    for wrapper in &mut wrappers {
        let _ = wrapper.wait();
    }
}

#[test]
fn m3_wp7_runtime_and_terminal_after_timeout_before_nonce_absence_are_adopted_once() {
    let (_runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let process_tree = DelayedRuntimeWrapper::terminal_between_timeout_and_nonce_scan(250);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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

    thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
        &config,
        &connection,
        "ri-wp7-test",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
        Duration::from_millis(100),
    )
    .unwrap();

    let stored = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert!(matches!(
        stored.state,
        thala_domain::job::JobState::Launched(_)
    ));
    assert_eq!(process_tree.spawn_count(), 1, "the attempt spawns once");
    assert!(runtime_dir.join("runtime.json").is_file());
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(
        doctor_entries
            .iter()
            .all(|entry| { entry.kind != thala_domain::projection::DoctorKind::JobUndetermined }),
        "timeout recovery must not leave JobUndetermined: {doctor_entries:?}"
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        pending.is_some(),
        "Launched retains its durable launch marker under the WP4 exit rule"
    );
    let count_path = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .map(Path::new)
        .unwrap();
    assert_eq!(fs::read_to_string(count_path).unwrap().trim(), "1");
    for wrapper in &mut wrappers {
        let _ = wrapper.wait();
    }
}

#[test]
fn s11_7_delayed_runtime_wrapper_child() {
    let Ok(launch_path) = std::env::var("THALA_TEST_DELAYED_WRAPPER_LAUNCH") else {
        return;
    };
    let config_path = std::env::var("THALA_TEST_DELAYED_WRAPPER_CONFIG").unwrap();
    let nonce = std::env::var("THALA_TEST_DELAYED_WRAPPER_NONCE").unwrap();
    let delay_ms = std::env::var("THALA_TEST_DELAYED_WRAPPER_MS")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    std::thread::sleep(Duration::from_millis(delay_ms));
    if std::env::var("THALA_TEST_DELAYED_WRAPPER_WRITE_RUNTIME").is_ok_and(|value| value == "false")
    {
        return;
    }
    // The spawner put its nonce in this child's argv before the delay. A launch.json that now
    // carries another nonce was replaced while this child waited; name that instead of letting
    // run_wrapper write config_invalid for a launch this child was not spawned for.
    let file_launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).unwrap();
    assert!(
        file_launch.nonce == nonce,
        "launch.json was replaced during the delayed wrapper spawn (job {}@{}, runtime_instance_id {})",
        file_launch.job.job,
        file_launch.job.attempt,
        file_launch.runtime_instance_id
    );
    let config = thala_daemon::config::load_config(config_path).unwrap();
    #[cfg(unix)]
    thala_daemon::platform::unix::authorize_test_wrapper_reaper(&nonce);
    let args = vec![
        "job-wrapper".into(),
        "--launch".into(),
        launch_path.clone(),
        "--config".into(),
        std::env::var("THALA_TEST_DELAYED_WRAPPER_CONFIG").unwrap(),
        format!("--thala-nonce={nonce}"),
    ];
    thala_daemon::wrapper::run_wrapper(launch_path, &config, &args).unwrap();
}

struct DelayedRuntimeWrapper {
    delay_ms: u64,
    write_runtime_record: bool,
    nonce_scan_readable: bool,
    alive: std::sync::atomic::AtomicBool,
    fail_kill: bool,
    spawns: AtomicUsize,
    kills: AtomicUsize,
    wait_for_terminal_before_nonce_absence: bool,
    runtime_path: std::sync::Mutex<Option<PathBuf>>,
    #[cfg(windows)]
    job_handles: std::sync::Mutex<Vec<std::os::windows::io::OwnedHandle>>,
}

impl DelayedRuntimeWrapper {
    fn new(delay_ms: u64) -> Self {
        Self::with_behavior(delay_ms, true, true, false)
    }

    fn with_nonce_scan(delay_ms: u64, nonce_scan: Option<bool>) -> Self {
        Self::with_behavior(
            delay_ms,
            true,
            nonce_scan.is_some(),
            nonce_scan.unwrap_or(true),
        )
    }

    fn without_runtime_record(delay_ms: u64, fail_kill: bool) -> Self {
        Self::with_behavior(delay_ms, false, true, fail_kill)
    }

    fn terminal_between_timeout_and_nonce_scan(delay_ms: u64) -> Self {
        let mut wrapper = Self::with_behavior(delay_ms, true, true, false);
        wrapper.wait_for_terminal_before_nonce_absence = true;
        wrapper
    }

    fn with_behavior(
        delay_ms: u64,
        write_runtime_record: bool,
        nonce_scan_readable: bool,
        fail_kill: bool,
    ) -> Self {
        Self {
            delay_ms,
            write_runtime_record,
            nonce_scan_readable,
            alive: std::sync::atomic::AtomicBool::new(true),
            fail_kill,
            spawns: AtomicUsize::new(0),
            kills: AtomicUsize::new(0),
            wait_for_terminal_before_nonce_absence: false,
            runtime_path: std::sync::Mutex::new(None),
            #[cfg(windows)]
            job_handles: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn spawn_count(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }

    fn kill_count(&self) -> usize {
        self.kills.load(Ordering::SeqCst)
    }
}

impl thala_daemon::platform::ProcessTreePort for DelayedRuntimeWrapper {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, thala_daemon::platform::LaunchError> {
        *self
            .runtime_path
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Path::new(launch_path).with_file_name("runtime.json"));
        let mut command = Command::new(
            std::env::current_exe()
                .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?,
        );
        command
            .args([
                "--exact",
                "s11_7_delayed_runtime_wrapper_child",
                "--nocapture",
            ])
            .env_clear()
            .envs(&launch.env)
            .env("THALA_TEST_DELAYED_WRAPPER_LAUNCH", launch_path)
            .env("THALA_TEST_DELAYED_WRAPPER_CONFIG", config_path)
            .env("THALA_TEST_DELAYED_WRAPPER_NONCE", &launch.nonce)
            .env("THALA_TEST_DELAYED_WRAPPER_MS", self.delay_ms.to_string())
            .env(
                "THALA_TEST_DELAYED_WRAPPER_WRITE_RUNTIME",
                self.write_runtime_record.to_string(),
            )
            .env("HOME", &launch.job_home)
            .env("USERPROFILE", &launch.job_home)
            .env("PATH", launch.env.get("PATH").cloned().unwrap_or_default())
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        common::add_git_to_command_path(&mut command);
        #[cfg(windows)]
        let job_handle = {
            let handle = thala_daemon::platform::windows_job::create_named_job_object(
                &thala_daemon::platform::windows::job_object_name(launch),
            )
            .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
            thala_daemon::platform::windows_job::make_job_object_handle_inheritable(&handle)
                .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
            handle
        };
        #[cfg(unix)]
        thala_daemon::platform::unix::install_session_leader(&mut command);
        let child = command
            .spawn()
            .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
        #[cfg(windows)]
        thala_daemon::platform::windows_job::make_job_object_handle_noninheritable(&job_handle)
            .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
        #[cfg(windows)]
        self.job_handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(job_handle);
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Ok(child)
    }

    fn probe(&self, runtime: &RuntimeRecord) -> thala_domain::job::ProcessFacts {
        #[cfg(unix)]
        let platform = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let platform = thala_daemon::platform::windows::process_tree_port(Default::default());
        platform.probe(runtime)
    }

    fn nonce_process_exists(
        &self,
        nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        if self.wait_for_terminal_before_nonce_absence {
            if nonce.len() != 32 {
                return None;
            }
            let runtime_path = self
                .runtime_path
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()?;
            let terminal_path = runtime_path.with_file_name("terminal.json");
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while !terminal_path.is_file() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if !terminal_path.is_file() {
                return None;
            }
            self.alive.store(false, Ordering::SeqCst);
            return Some(false);
        }
        (nonce.len() == 32 && self.nonce_scan_readable).then(|| self.alive.load(Ordering::SeqCst))
    }

    fn kill_tree(
        &self,
        runtime: &RuntimeRecord,
        grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        #[cfg(unix)]
        let platform = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let platform = thala_daemon::platform::windows::process_tree_port(Default::default());
        platform.kill_tree(runtime, grace_secs)
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        self.kills.fetch_add(1, Ordering::SeqCst);
        if self.fail_kill {
            return Err(thala_daemon::platform::LaunchError::Platform(
                "injected nonce kill failure".into(),
            ));
        }
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }
}

fn wait_for_file(path: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !path.is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {path:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn s11_7_runtime_json_timeout_with_unreadable_scan_keeps_for_doctor() {
    let (_runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let process_tree = DelayedRuntimeWrapper::with_nonce_scan(1_500, None);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
    thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
        &config,
        &connection,
        "ri-wp7-test",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
        Duration::from_millis(500),
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 1);
    assert_eq!(process_tree.kill_count(), 0);
    assert_eq!(wrappers.len(), 1);
    assert!(
        wrappers[0].try_wait().unwrap().is_none(),
        "wrapper must remain alive while its runtime record is delayed"
    );
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(runtime_dir.is_dir());
    assert!(runtime_dir.join("launch.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());
    wait_for_file(&runtime_dir.join("terminal.json"));
    assert!(runtime_dir.join("runtime.json").is_file());
    let _ = wrappers[0].wait();
}

#[test]
fn s11_7_synthetic_runtime_json_timeout_unconfirmed_states() {
    // (a) Current Ready wrapper remains alive and launch_pending continues to hold the stage.
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 0);
    assert!(runtime_dir.is_dir());
    assert!(!runtime_dir.join("cancel.json").exists());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());

    // (b) Superseding makes the still-running wrapper cancellable by its durable nonce.
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 1);
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists());
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .next()
        .unwrap()
        .path();
    let cancel: thala_domain::job::CancelIntent =
        thala_daemon::envelope_io::read_json(isolated.join("cancel.json")).unwrap();
    assert_eq!(cancel.job, job.r#ref);
    assert_eq!(cancel.reason, thala_domain::job::CancelReason::StaleAttempt);
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None);

    // (c) Kill failure is fail-closed: preserve both directory and pending state for Doctor.
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, true);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 1);
    assert!(runtime_dir.is_dir());
    assert!(runtime_dir.join("cancel.json").is_file());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());
}

struct RuntimeAppearsDuringNonceScan {
    runtime_path: std::path::PathBuf,
    runtime: Option<RuntimeRecord>,
    terminal: Option<thala_domain::job::TerminalRecord>,
}

struct AlwaysFailSpawn {
    spawns: AtomicUsize,
}

impl AlwaysFailSpawn {
    fn new() -> Self {
        Self {
            spawns: AtomicUsize::new(0),
        }
    }
}

impl thala_daemon::platform::ProcessTreePort for AlwaysFailSpawn {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, thala_daemon::platform::LaunchError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(thala_daemon::platform::LaunchError::Spawn(
            "injected repeated spawn failure".to_owned(),
        ))
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> thala_domain::job::ProcessFacts {
        thala_domain::job::ProcessFacts {
            readable: true,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: Some(0),
        }
    }

    fn nonce_process_exists(
        &self,
        _nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        Some(false)
    }

    fn kill_tree(
        &self,
        _runtime: &RuntimeRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        unreachable!("no wrapper was spawned")
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        unreachable!("no wrapper was spawned")
    }
}

#[test]
fn m3_wp7_repeated_spawn_failures_isolate_same_attempt_to_unique_destinations() {
    let (_runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let process_tree = AlwaysFailSpawn::new();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
    let discoveries = BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]);
    for _ in 0..2 {
        thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
            &config,
            &connection,
            "ri-wp7-test",
            Some(thala_domain::job::JobIsolation::SameUidOptIn),
            &discoveries,
            &mut Vec::new(),
            &mut Vec::new(),
            &process_tree,
            Duration::from_millis(50),
        )
        .unwrap();
    }

    assert_eq!(process_tree.spawns.load(Ordering::SeqCst), 2);
    let destinations = fs::read_dir(&config.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with(&format!(
                "launch-abandoned-{}@{}-0-",
                job.r#ref.job, job.r#ref.attempt
            ))
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        destinations.len(),
        2,
        "same PID and attempt get unique recovery destinations"
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        pending, None,
        "confirmed spawn failures clear launch pending"
    );
}

impl thala_daemon::platform::ProcessTreePort for RuntimeAppearsDuringNonceScan {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, thala_daemon::platform::LaunchError> {
        unreachable!("rediscovery must not spawn a wrapper")
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> thala_domain::job::ProcessFacts {
        thala_domain::job::ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(true),
            nonce_matches: Some(true),
            tree_member_count: Some(1),
        }
    }

    fn nonce_process_exists(
        &self,
        nonce: &str,
        launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        assert_eq!(nonce, launch.nonce);
        if let Some(runtime) = &self.runtime {
            thala_daemon::envelope_io::write_json_atomic(&self.runtime_path, runtime).unwrap();
        }
        if let Some(terminal) = &self.terminal {
            thala_daemon::envelope_io::write_json_atomic(
                self.runtime_path.with_file_name("terminal.json"),
                terminal,
            )
            .unwrap();
        }
        Some(false)
    }

    fn kill_tree(
        &self,
        _runtime: &RuntimeRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        unreachable!("runtime appeared as an alive process")
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        unreachable!("runtime appeared as an alive process")
    }
}

#[test]
fn m3_wp7_ready_rediscovery_rereads_runtime_after_nonce_absence_scan() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let runtime_record = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 101,
            process_start_time: 202,
            process_group_id: 101,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: job.agent_model.clone(),
        #[cfg(unix)]
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 101 },
        #[cfg(windows)]
        process_tree: ProcessTreeRef::JobObject {
            name: thala_daemon::platform::windows::job_object_name(&launch),
        },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    let process_tree = RuntimeAppearsDuringNonceScan {
        runtime_path: runtime_dir.join("runtime.json"),
        runtime: Some(runtime_record),
        terminal: None,
    };
    let mut doctor_entries = Vec::new();

    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    let stored = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert!(matches!(
        stored.state,
        thala_domain::job::JobState::Launched(_)
    ));
    assert!(runtime_dir.join("runtime.json").is_file());
    assert!(doctor_entries.is_empty());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        pending.is_some(),
        "Launched keeps the durable begin_launch marker for ExitUnconfirmed reconciliation"
    );
}

#[test]
fn m3_wp7_terminal_without_late_runtime_keeps_ready_attempt_pending_for_doctor() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let terminal = thala_domain::job::TerminalRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        runtime_instance_id: launch.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        exit_code: Some(0),
        timed_out: false,
        stragglers_killed: 0,
        rate_limit_retry_after_secs: None,
        quota_windows: Vec::new(),
        observed_agent_model: None,
        payload: None,
        failure_markers: BTreeSet::new(),
        used_skills: Vec::new(),
        skill_usage_reported: false,
        skills_after: Vec::new(),
        build_location: None,
        workspace_check: None,
    };
    let process_tree = RuntimeAppearsDuringNonceScan {
        runtime_path: runtime_dir.join("runtime.json"),
        runtime: None,
        terminal: Some(terminal),
    };
    let mut doctor_entries = Vec::new();

    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    let stored = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert!(matches!(stored.state, thala_domain::job::JobState::Ready));
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        pending.is_some(),
        "terminal alone never authorizes a relaunch"
    );
}

#[test]
fn s11_7_runtime_json_timeout_never_kills_live_wrapper() {
    use thala_domain::job::{DispatchHoldReason, JobIsolation};

    // (a) A real launch times out while its nonce scan says the wrapper is still live.
    let (_runtime, config, connection, job, runtime_dir, process_tree, mut wrappers, mut doctor) =
        start_real_timeout_without_runtime(false);
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-test",
        &mut doctor,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 0);
    assert!(runtime_dir.is_dir());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(doctor.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let facts = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &job.claim,
        "ri-wp7-test",
        1_800_000_000,
    )
    .unwrap();
    assert_eq!(
        thala_domain::job::stage_dispatch_holds(&facts).get(&job.stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(job.r#ref.clone()))
    );
    let mut second_doctor = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-wp7-test",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut second_doctor,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(
        process_tree.spawn_count(),
        1,
        "timeout cannot launch a second wrapper"
    );
    for mut wrapper in wrappers.drain(..) {
        let _ = wrapper.kill();
        let _ = wrapper.wait();
    }

    // (b) Once superseded, a nonce-confirmed wrapper is killed and only then unblocks launch.
    let (_runtime, config, connection, job, runtime_dir, process_tree, mut wrappers, mut doctor) =
        start_real_timeout_without_runtime(false);
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    doctor.clear();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-test",
        &mut doctor,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 1);
    assert!(doctor.is_empty());
    assert!(!runtime_dir.exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None);
    let isolated = fs::read_dir(&config.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains(&format!("-0-{}", std::process::id()))
        })
        .unwrap()
        .path();
    let cancel: thala_domain::job::CancelIntent =
        thala_daemon::envelope_io::read_json(isolated.join("cancel.json")).unwrap();
    assert_eq!(cancel.reason, thala_domain::job::CancelReason::StaleAttempt);
    for mut wrapper in wrappers.drain(..) {
        let _ = wrapper.kill();
        let _ = wrapper.wait();
    }

    // (c) Failed nonce kill keeps the launch pending and the audit directory in place.
    let (_runtime, config, connection, job, runtime_dir, process_tree, mut wrappers, mut doctor) =
        start_real_timeout_without_runtime(true);
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    doctor.clear();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-test",
        &mut doctor,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 1);
    assert!(runtime_dir.is_dir());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(doctor.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());
    for mut wrapper in wrappers.drain(..) {
        let _ = wrapper.kill();
        let _ = wrapper.wait();
    }
}

fn start_real_timeout_without_runtime(
    fail_kill: bool,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
    std::path::PathBuf,
    DelayedRuntimeWrapper,
    Vec<std::process::Child>,
    Vec<thala_domain::projection::DoctorEntry>,
) {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let process_tree = DelayedRuntimeWrapper::without_runtime_record(1_500, fail_kill);
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
        &config,
        &connection,
        "ri-wp7-test",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
        Duration::from_millis(500),
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    assert_eq!(process_tree.kill_count(), 0);
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers[0].try_wait().unwrap().is_none());
    assert!(runtime_dir.join("launch.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    (
        runtime,
        config,
        connection,
        job,
        runtime_dir,
        process_tree,
        wrappers,
        doctor_entries,
    )
}

fn persist_ready_launch(
    runtime: &TestRuntime,
    _config: &thala_daemon::config::DaemonConfig,
    job: &thala_domain::job::Job,
) -> (std::path::PathBuf, thala_domain::job::LaunchRecord) {
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = prompt_launch(runtime, &scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = "ri-wp7-ready-recovery".into();
    launch.isolation = thala_domain::job::JobIsolation::SameUidOptIn;
    launch.job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt))
        .to_string_lossy()
        .into_owned();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    common::write_launch(&runtime_dir, &launch).unwrap();
    (runtime_dir, launch)
}

#[test]
fn s11_7_crash_during_launch_preparation_resumes_or_reclaims() {
    for point in [
        thala_daemon::crash_point::CrashPoint::LaunchAfterRuntimeDirCreated,
        thala_daemon::crash_point::CrashPoint::LaunchAfterJobHomeCreated,
        thala_daemon::crash_point::CrashPoint::WorktreeAfterIntent,
        thala_daemon::crash_point::CrashPoint::WorktreeAfterAdd,
        thala_daemon::crash_point::CrashPoint::LaunchAfterSkillsMaterialized,
        thala_daemon::crash_point::CrashPoint::LaunchAfterLaunchPendingRecorded,
        thala_daemon::crash_point::CrashPoint::LaunchAfterLaunchJson,
    ] {
        assert_launch_crash_recovers_once(point);
    }

    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let skill_mount = Path::new(&runtime.paths.skill_mount_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    for path in [&runtime_dir, &job_home, &skill_mount] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("partial"), b"interrupted preparation").unwrap();
    }

    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-recovery",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists());
    assert!(!job_home.exists());
    assert!(!skill_mount.exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        pending, None,
        "abandoned preparation must clear pending state"
    );
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .count();
    assert_eq!(isolated, 3, "all partial launch paths must be isolated");

    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&job_home).unwrap();
    fs::write(job_home.join("partial"), b"runtime dir was already moved").unwrap();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-recovery",
        &mut Vec::new(),
        &process_tree,
    )
    .unwrap();
    assert!(!job_home.exists());
    assert_eq!(
        fs::read_dir(&runtime.paths.isolation_root)
            .unwrap()
            .filter_map(Result::ok)
            .count(),
        1,
        "a leftover HOME is isolated after runtime-dir relocation"
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        pending, None,
        "relocated preparation must clear pending state"
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-recovery",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    for mut wrapper in wrappers {
        let _ = wrapper.wait();
    }
    let count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fake harness invocation counter"),
    );
    assert_eq!(fs::read_to_string(count_path).unwrap().trim(), "1");
}

#[test]
fn s11_7_launch_crash_subprocess_helper() {
    let Some(input_path) = std::env::var_os("THALA_TEST_LAUNCH_CRASH_INPUT") else {
        return;
    };
    use thala_domain::agent::{DiscoveryRecord, HarnessKind};

    let input: serde_json::Value = serde_json::from_slice(&fs::read(input_path).unwrap()).unwrap();
    let config: thala_daemon::config::DaemonConfig =
        serde_json::from_value(input["config"].clone()).unwrap();
    let point: thala_daemon::crash_point::CrashPoint =
        serde_json::from_value(input["crash_point"].clone()).unwrap();
    let discovery: DiscoveryRecord = serde_json::from_value(input["discovery"].clone()).unwrap();
    let runtime_instance_id = input["runtime_instance_id"].as_str().unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    thala_daemon::crash_point::arm(Some(point));
    let mut doctor_entries = Vec::new();
    let mut wrappers: Vec<std::process::Child> = Vec::new();
    let discoveries = std::collections::BTreeMap::from([(HarnessKind::Codex, discovery)]);
    let outcome = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &discoveries,
        &mut doctor_entries,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    );
    let report = common::launch_recovery::launch_return_report(
        &config,
        &connection,
        &outcome,
        &doctor_entries,
        point,
    );
    common::launch_recovery::record_no_crash_report(&config, &report);
    panic!("launch process returned without crashing at {point:?}\n{report}");
}

fn assert_launch_crash_recovers_once(point: thala_daemon::crash_point::CrashPoint) {
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("ready fixture includes fake Codex discovery");
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let input_path = runtime.root.path().join("launch-crash-input.json");
    fs::write(
        &input_path,
        serde_json::to_vec(&serde_json::json!({
            "config": &config,
            "crash_point": point,
            "discovery": &discovery,
            "runtime_instance_id": "ri-launch-preparation-crash",
        }))
        .unwrap(),
    )
    .unwrap();

    let (stdout, stderr) =
        common::launch_recovery::launch_subprocess_output_files(&config).unwrap();
    let mut crash_command = Command::new(std::env::current_exe().unwrap());
    crash_command
        .args([
            "--exact",
            "s11_7_launch_crash_subprocess_helper",
            "--nocapture",
        ])
        .env_clear()
        .env(
            "THALA_TEST_LAUNCH_CRASH_INPUT",
            input_path.to_string_lossy().as_ref(),
        )
        .current_dir(runtime.root.path())
        .stdout(stdout)
        .stderr(stderr);
    common::add_git_to_command_path(&mut crash_command);
    let status = crash_command.status().unwrap_or_else(|error| {
        panic!(
            "launch crash subprocess failed to start at {point:?}: {error}; {}",
            common::wp7::runtime_directory_diagnostic(&runtime_dir)
        )
    });
    assert!(
        common::launch_recovery::no_crash_report(Path::new(&config.paths.runtime_root)).is_none(),
        "launch returned without reaching {point:?}; {}",
        common::wp7::runtime_directory_diagnostic(&runtime_dir)
    );
    assert!(
        !status.success(),
        "test subprocess did not abort at {point:?}: {status}; {}",
        common::wp7::runtime_directory_diagnostic(&runtime_dir)
    );

    let job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let skill_mount = Path::new(&runtime.paths.skill_mount_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let recovery_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-crash",
        &mut doctor_entries,
        &recovery_tree,
    )
    .unwrap_or_else(|error| {
        panic!(
            "{point:?}: rediscovery failed: {error}; remaining runtime={}, home={}, skills={}",
            runtime_dir.exists(),
            job_home.exists(),
            skill_mount.exists()
        )
    });
    assert!(doctor_entries.is_empty(), "{point:?}: {doctor_entries:?}");
    assert!(
        !runtime_dir.exists(),
        "{point:?}: runtime dir was not isolated"
    );
    assert!(!job_home.exists(), "{point:?}: job HOME was not isolated");
    assert!(
        !skill_mount.exists(),
        "{point:?}: skill mount was not isolated"
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None, "{point:?}: launch_pending was not cleared");

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-crash",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1, "{point:?}");
    for mut wrapper in wrappers {
        let _ = wrapper.wait();
    }
    let count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fake harness invocation counter"),
    );
    assert_eq!(
        fs::read_to_string(count_path).unwrap().trim(),
        "1",
        "{point:?}"
    );
}
