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
    ship_required.collect_with_real_core();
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
