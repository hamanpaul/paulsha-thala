#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::job::{InspectOutcome, RuntimeInstanceSource, RuntimeRecord};

fn harvest_after_terminal_damage(damage: &str) -> (Option<String>, Option<String>) {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-harvest-terminal-test",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    let terminal_path = runtime_dir.join("terminal.json");
    match damage {
        "half_write" => {
            fs::remove_file(&terminal_path).unwrap();
            fs::write(
                runtime_dir.join("terminal.json.tmp"),
                b"{\"format_version\":1",
            )
            .unwrap();
        }
        "corrupt" => fs::write(&terminal_path, b"not-json").unwrap(),
        _ => panic!("unknown terminal damage fixture"),
    }
    assert!(thala_daemon::rediscover::record_confirmed_exit(
        &connection,
        &job.r#ref,
        &runtime_record,
        InspectOutcome::Exited,
        "tree_exited",
    )
    .unwrap());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect damaged terminal"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    connection
        .query_row(
            "SELECT failure_class, acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read Core result")
}

#[test]
fn s11_5_terminal_json_half_write_is_never_read() {
    let (failure, acceptance) = harvest_after_terminal_damage("half_write");
    assert_eq!(failure.as_deref(), Some("process_crash"));
    assert_eq!(acceptance.as_deref(), Some("applied"));
}

#[test]
fn s11_5_corrupt_terminal_json_is_output_invalid() {
    let (failure, acceptance) = harvest_after_terminal_damage("corrupt");
    assert_eq!(failure.as_deref(), Some("output_invalid"));
    assert_eq!(acceptance.as_deref(), Some("applied"));
}

#[test]
fn s11_4_llm_payload_without_hashes_is_applied() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-no-payload-hashes",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture scenario exists");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["payload"] = serde_json::json!({"findings": []});
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect planner payload"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let (acceptance, binding_json, payload_json): (String, String, String) = connection
        .query_row(
            "SELECT acceptance, binding_json, payload_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read result assembled from terminal and launch facts");
    assert_eq!(acceptance, "applied");
    let binding: serde_json::Value = serde_json::from_str(&binding_json).unwrap();
    assert_eq!(binding["job"]["job"], job.r#ref.job.as_ref());
    assert_eq!(binding["job"]["attempt"], job.r#ref.attempt);
    let payload: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
    assert_eq!(payload["findings"], serde_json::json!([]));
    assert!(payload.get("binding").is_none());
    assert!(payload.get("input_manifest_digest").is_none());
}

#[test]
fn c4_379_harvest_payload_verdict_is_ignored() {
    let fixture = common::harvest::CoreHarvestFixture::gate("c4-379-gate-fail");
    fixture.update_terminal(|terminal| {
        terminal.exit_code = Some(1);
        terminal.payload = Some(serde_json::json!({"verdict": "pass"}));
    });

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
    assert_eq!(result.terminal_exit, Some(1));
    let evidence = fixture.evidence().expect("gate evidence is persisted");
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { ref findings } if findings.is_empty()
    ));
    assert!(evidence.accepted);
}

#[test]
fn c4_379_harvest_exit_zero_with_fail_payload_is_pass() {
    let fixture = common::harvest::CoreHarvestFixture::gate("c4-379-gate-pass");
    fixture.update_terminal(|terminal| {
        terminal.exit_code = Some(0);
        terminal.payload = Some(serde_json::json!({
            "verdict": "fail",
            "findings": [{"id": "payload-must-be-ignored"}]
        }));
    });

    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("gate evidence is persisted");
    assert_eq!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Pass
    );
    assert!(evidence.accepted);
}

#[test]
fn s8_2_gate_job_runs_command_without_harness() {
    let fixture = common::harvest::CoreHarvestFixture::gate("wp10-gate-command-no-harness");
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let launch_path = runtime_dir.join("launch.json");
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).expect("read gate launch");
    assert!(matches!(
        launch.kind,
        thala_domain::job::LaunchKind::Gate { runner: None, .. }
    ));
    fixture.remove_terminal();

    let terminal = common::run_wrapper(&launch_path, &fixture.config)
        .expect("run gate command through wrapper without a harness");
    assert_eq!(terminal.exit_code, Some(0));
    assert!(terminal.observed_agent_model.is_none());
    assert!(terminal.payload.is_none());
    let stdout = fs::read_to_string(runtime_dir.join("stdout.log")).expect("read gate output");
    assert!(stdout.contains("gate"), "gate command output: {stdout:?}");

    fixture.collect_with_real_core();
    let result = fixture.result();
    assert_eq!(result.terminal_exit, Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn s12_6_gate_exit_fidelity_bash_sequence_and_pipeline() {
    for (suffix, command) in [
        ("sequence", "false; echo done"),
        ("pipeline", "false | cat"),
        ("explicit-exit", "exit 3"),
    ] {
        let fixture = common::harvest::CoreHarvestFixture::gate(&format!("x1-{suffix}"));
        let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
            "job-{}@{}",
            fixture.job.r#ref.job, fixture.job.r#ref.attempt
        ));
        let launch_path = runtime_dir.join("launch.json");
        let mut launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(&launch_path).expect("read gate launch");
        let thala_domain::job::LaunchKind::Gate {
            command: launch_command,
            runner: None,
            ..
        } = &mut launch.kind
        else {
            panic!("fixture must be a shell-run gate without a runner");
        };
        *launch_command = command.to_owned();
        thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch)
            .expect("update isolated gate command");
        fixture.remove_terminal();

        let terminal = common::run_wrapper(&launch_path, &fixture.config)
            .expect("execute Bash gate command through wrapper");
        assert_ne!(terminal.exit_code, Some(0), "command: {command}");
        fixture.collect_with_real_core();

        let result = fixture.result();
        assert!(matches!(
            result.outcome,
            thala_domain::job::JobOutcome::Completed { .. }
        ));
        assert_ne!(result.terminal_exit, Some(0), "command: {command}");
        let evidence = fixture.evidence().expect("Core persists gate evidence");
        assert!(matches!(
            evidence.verdict,
            thala_domain::evidence::EvidenceVerdict::Fail { .. }
        ));
    }
}

#[cfg(windows)]
#[test]
fn windows_s12_6_gate_exit_fidelity_pwsh_native_core_half() {
    let fixture = common::harvest::CoreHarvestFixture::gate("x2-pwsh-native-exit");
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let launch_path = runtime_dir.join("launch.json");
    let mut launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).expect("read gate launch");
    let thala_domain::job::LaunchKind::Gate {
        command,
        runner: None,
        ..
    } = &mut launch.kind
    else {
        panic!("fixture must be a shell-run gate without a runner");
    };
    *command = "cmd /c exit 17; cmd /c exit 0; exit $LASTEXITCODE".to_owned();
    thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch)
        .expect("update isolated PowerShell gate command");
    fixture.remove_terminal();

    let terminal = common::run_wrapper(&launch_path, &fixture.config)
        .expect("execute PowerShell native-command gate through wrapper");
    assert_ne!(terminal.exit_code, Some(0));
    fixture.collect_with_real_core();

    assert!(matches!(
        fixture.result().outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
    assert_ne!(fixture.result().terminal_exit, Some(0));
    assert!(matches!(
        fixture
            .evidence()
            .expect("Core persists gate evidence")
            .verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { .. }
    ));
}

#[test]
fn c4_379_review_verdict_from_findings_not_payload_field() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("c4-379-review-findings");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [{"id": "review-finding", "disposition": "repair"}]
        }));
    });

    fixture.collect_with_real_core();

    let evidence = fixture
        .evidence()
        .unwrap_or_else(|| panic!("review evidence missing for {:?}", fixture.result()));
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { ref findings }
            if findings.len() == 1 && findings[0].id == "review-finding"
    ));
    assert!(evidence.accepted);
}

#[test]
fn v4_harvest_evidence_subject_and_provenance_from_job() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("v4-evidence-origin-binding");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [],
            "subject": {"candidate": "candidate-from-payload"},
            "agent_model": {"harness": "codex", "model": "payload-model"},
            "persona": "builder"
        }));
    });

    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("review evidence is persisted");
    assert_eq!(
        evidence.subject,
        thala_domain::evidence::EvidenceSubject::Candidate(
            fixture
                .job
                .input
                .candidate_input
                .clone()
                .expect("candidate input")
        )
    );
    assert_eq!(evidence.origin, fixture.job.r#ref);
    assert_eq!(evidence.provenance.agent_model, fixture.job.agent_model);
    assert_eq!(evidence.provenance.persona, fixture.job.persona);
}

#[test]
fn v4_stale_terminal_from_previous_attempt_refused() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("v4-stale-terminal");
    fixture.update_terminal(|terminal| {
        terminal.job.attempt = fixture.job.r#ref.attempt + 1;
        terminal.payload = Some(serde_json::json!({"findings": []}));
    });

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::OutputInvalid)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s9_4_skill_mutated_during_job_is_input_mutation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("s9-skill-mutation");
    assert!(!fixture.job.input.required_skill_digests.is_empty());
    fixture.update_terminal(|terminal| {
        terminal.skills_after.clear();
    });

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::InputMutation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s9_6_required_skill_omitted_is_contract_violation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("s9-required-skill-omitted");
    assert!(!fixture.job.input.required_skill_digests.is_empty());
    fixture.update_terminal(|terminal| {
        terminal.skill_usage_reported = true;
        terminal.used_skills.clear();
    });

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ContractViolation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("e7-unregistered-worktree");
    fixture.update_terminal(|terminal| {
        terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: false,
            registered_branch: None,
            worktrees_after: Default::default(),
            seed_digests_after: Default::default(),
        });
    });
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    fs::write(
        runtime_dir.join("unregistered-worktrees.json"),
        br#"{"paths":["../x"]}"#,
    )
    .expect("persist worktree observation from daemon reconciliation");

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::BranchMutation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s11_6_same_uid_ship_required_gate_evidence_not_accepted() {
    let ordinary = common::harvest::CoreHarvestFixture::measured_gate(
        "u10-ordinary-gate",
        thala_domain::agent::GateRunnerKind::CargoTest,
    );
    ordinary.collect_with_real_core();
    let ordinary_evidence = ordinary.evidence().expect("ordinary gate evidence");
    assert!(ordinary_evidence.accepted);

    let ship_required = common::harvest::CoreHarvestFixture::ship_required_gate("u10-ship-gate");
    let diagnostics = ship_required.collect_with_real_core_capturing_stderr();
    let result = ship_required.result();
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
    assert_eq!(
        result.binding.actual_build,
        ship_required.job.input.expected_build
    );
    let evidence = ship_required
        .evidence()
        .expect("ship-required gate evidence is preserved as history");
    assert!(!evidence.accepted);
    assert!(diagnostics.contains("NonApplicableEvidence"));
    assert!(diagnostics.contains(evidence.id.as_ref()));
    assert!(diagnostics.contains("NotAccepted"));
    let isolation: String = ship_required
        .connection
        .query_row(
            "SELECT isolation FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                ship_required.job.r#ref.job.as_ref(),
                ship_required.job.r#ref.attempt
            ],
            |row| row.get(0),
        )
        .expect("same-UID isolation is persisted");
    assert_eq!(isolation, "same_uid_opt_in");
}

#[test]
fn c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically_core_half() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("c8-unconfirmed-core");
    fixture.remove_terminal();
    let runtime_instance_id = "ri-harvest-c8-unconfirmed-core";
    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &fixture.config, runtime_instance_id)
            .expect("spawn Core without daemon");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let tick_path = Path::new(&fixture.config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not finish its first tick"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let collected: bool = fixture
        .connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read Core collection state");
    assert!(
        !collected,
        "Core must not synthesize exit without mechanical evidence"
    );
    assert_eq!(
        thala_store::facts::load_slot_usage(&fixture.connection)
            .expect("load held slot usage")
            .launched_global,
        1,
        "an unconfirmed process keeps its launch slot"
    );
    let facts = thala_store::facts::load_claim_facts_with_runtime(
        &fixture.connection,
        &fixture.job.claim,
        runtime_instance_id,
        1_800_000_001,
    )
    .expect("load Core facts with the current runtime identity");
    assert!(matches!(
        thala_domain::job::stage_dispatch_holds(&facts).get(&fixture.job.stage),
        Some(thala_domain::job::DispatchHoldReason::ExitUnconfirmed(job)) if job == &fixture.job.r#ref
    ));

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("c8-confirm4-core");
    assert!(fixture.job.input.expected_build.is_some());
    fixture.remove_terminal();
    let runtime_instance_id = "ri-harvest-c8-confirm4-core";
    let mut config = fixture.config.clone();
    config.tick_interval_ms = 5;
    let next_seq: i64 = fixture
        .connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read decision sequence");
    thala_store::write::insert_decision(
        &fixture.connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("c8-confirm4-blocked-resolved"),
            claim: Some(fixture.job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::BlockedResolved {
                reason_resolved: "Core fixture decision must not release the stage hold".into(),
            },
            seq: thala_domain::ids::Seq(
                u64::try_from(next_seq).expect("facts sequence is non-negative"),
            ),
        },
    )
    .expect("persist BlockedResolved fixture decision");
    let mut core = common::core_loop::spawn_core(&fixture.runtime, &config, runtime_instance_id)
        .expect("spawn Core without daemon");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let tick_path = Path::new(&fixture.config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not finish its first tick"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let mut observed_tick = fs::metadata(&tick_path)
        .and_then(|metadata| metadata.modified())
        .expect("read first Core tick time");
    for _ in 0..5 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let current_tick = fs::metadata(&tick_path)
                .and_then(|metadata| metadata.modified())
                .expect("read Core tick time");
            if current_tick > observed_tick {
                observed_tick = current_tick;
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Core did not complete another tick"
            );
            thread::sleep(Duration::from_millis(1));
        }

        let jobs = thala_store::facts::load_jobs(&fixture.connection, &fixture.job.claim)
            .expect("load jobs after Core reconciliation");
        let same_stage = jobs
            .iter()
            .filter(|job| job.stage == fixture.job.stage)
            .collect::<Vec<_>>();
        assert_eq!(
            same_stage.len(),
            1,
            "Core must not create a replacement attempt while exit is unconfirmed"
        );
        assert_eq!(same_stage[0].r#ref, fixture.job.r#ref);
        let facts = thala_store::facts::load_claim_facts_with_runtime(
            &fixture.connection,
            &fixture.job.claim,
            runtime_instance_id,
            1_800_000_001,
        )
        .expect("load Core facts with the current runtime identity");
        assert!(matches!(
            thala_domain::job::stage_dispatch_holds(&facts).get(&fixture.job.stage),
            Some(thala_domain::job::DispatchHoldReason::ExitUnconfirmed(job)) if job == &fixture.job.r#ref
        ));
    }

    thala_store::write::record_process_tree_exit(
        &fixture.connection,
        &fixture.job.r#ref,
        runtime_instance_id,
        "tree_exited",
    )
    .expect("record mechanical confirmation that the process exited");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read collection after mechanical confirmation");
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect after mechanical exit confirmation"
        );
        thread::sleep(Duration::from_millis(1));
    }

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash)
    );
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read post-confirmation result acceptance");
    assert_eq!(acceptance, "history_only");
}

#[test]
fn wp9_gap_05_timeout_is_harvested_as_failed_timeout_core_half() {
    let fixture =
        common::harvest::CoreHarvestFixture::reviewer_without_expected_build("cli4c-timeout-core");
    fixture.update_terminal(|terminal| {
        terminal.timed_out = true;
        terminal.exit_code = None;
        terminal.failure_markers.clear();
    });
    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::Timeout)
    );
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read Core result acceptance");
    assert_eq!(acceptance, "applied");
}

#[test]
fn wp9_gap_05_stale_attempt_cancelled() {
    let fixture = common::harvest::CoreHarvestFixture::non_current_reviewer("cli4d-stale-core");
    fixture.collect_with_real_core();

    let current: bool = fixture
        .connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read stale attempt flag");
    assert!(!current);
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read Core result acceptance");
    assert_eq!(acceptance, "history_only");
}

#[test]
fn wp9_gap_05_launch_racing_cancel_core_collects_closed_claim_as_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("cli4g-closed-claim-core");
    thala_store::write::cancel_claim(
        &fixture.connection,
        &fixture.job.claim,
        "cancelled while launch was racing",
        1_800_000_001,
        0,
    )
    .expect("close claim and persist its cancellation request");

    fixture.collect_with_real_core();

    let result = fixture.result();
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("closed-claim job is durably harvested");
    assert_eq!(acceptance, "history_only");
    let (current, collected): (bool, bool) = fixture
        .connection
        .query_row(
            "SELECT is_current, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read closed-claim job state after Core collection");
    assert!(!current);
    assert!(collected);
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Completed { .. } | thala_domain::job::JobOutcome::Failed(_)
    ));
}
