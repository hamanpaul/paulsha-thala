//! WP14c r11: real-harness failures reproduced without AI, credentials or Docker.
#![cfg(feature = "test-support")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use thala_domain::{
    agent::HarnessKind,
    digest::Digest,
    ids::{JobId, ReservationId, Seq, StageId},
    job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope, Shell,
    },
    persona::Persona,
};

#[test]
fn c5_container_real_codex_argv_grants_job_home_write_access() {
    let runtime = common::TestRuntime::new().unwrap();
    let tables = common::discovery::harness_tables().unwrap();
    let table = tables
        .iter()
        .find(|t| t.harness == HarnessKind::Codex)
        .unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        table.launch_argv.clone(),
        BTreeMap::new(),
        None,
    );
    launch.argv = table.launch_argv.clone();
    let argv = thala_daemon::agents::adapter_for(HarnessKind::Codex, false, table)
        .unwrap()
        .launch_argv(&launch, "unused-prompt.md")
        .unwrap();
    assert!(std::path::Path::new(&launch.job_home).is_absolute());
    assert!(
        argv.windows(2)
            .any(|p| p == ["--add-dir", &launch.job_home]),
        "{argv:?}"
    );
    assert!(argv
        .windows(2)
        .any(|p| p == ["--sandbox", "workspace-write"]));
    assert_eq!(argv.last().map(String::as_str), Some("-"));
    assert!(!argv.iter().any(|a| a.contains("dangerously-bypass")));
}

#[test]
fn c5_container_invalid_planner_payload_is_blocked_without_retry() {
    let mut wrong_claim = thala_testkit::builders::ClaimFactsBuilder::development_m3()
        .build()
        .plan
        .unwrap();
    wrong_claim.claim = thala_domain::ids::ClaimId::from("other-claim");
    for (payload, reason) in [
        (
            serde_json::to_value(wrong_claim).unwrap(),
            "plan_claim_mismatch",
        ),
        (serde_json::Value::Null, "payload_missing"),
        (
            serde_json::json!(["private-payload-content"]),
            "payload_not_object",
        ),
        (
            serde_json::json!({"private-payload-content": true}),
            "plan_parse_failed",
        ),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|m| m.harness == "codex")
            .unwrap()
            .clone();
        let job = Job {
            r#ref: JobRef {
                job: JobId::from("wp14c-invalid-planner"),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: StageId::from("planning"),
            persona: Persona::Planner,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"planner-contract"),
            input: InputManifest {
                skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("wp14c-planner-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            current: true,
            last_runtime_envelope: Some(RuntimeEnvelope {
                runtime_instance_id: "wp14c-r11".into(),
                pid: 10,
                process_start_time: 20,
                process_group_id: 10,
                nonce: "r11-nonce".into(),
            }),
        };
        facts.jobs.push(job.clone());
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "wp14c-r11".into(),
                resolved_agent_model: model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed { payload },
            used_skills: vec![],
            result_seq: Seq(facts.observed_seq.0 + 10),
            terminal_exit: Some(0),
        });
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        for _ in 0..2 {
            let _ = std::fs::remove_file(
                std::path::Path::new(&config.paths.state_dir).join("core-tick.json"),
            );
            let mut core = common::core_loop::spawn_core(&runtime, &config, "wp14c-r11").unwrap();
            core.wait_for_runtime_identity().unwrap();
            core.wait_for_first_tick().unwrap();
            core.request_stop().unwrap();
            assert!(core.wait().unwrap().success());
            let view = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
                .unwrap()
                .unwrap();
            let rendered = serde_json::to_string(&view.rendered).unwrap();
            assert!(
                rendered.contains("planner plan 採納失敗") && rendered.contains(reason),
                "{rendered}"
            );
            assert!(!rendered.contains("private-payload-content"));
            let output = common::cli::run(&runtime, &config, &["doctor", "--json"]).unwrap();
            assert!(output.status.success(), "{output:?}");
            let doctor: thala_domain::projection::DoctorView =
                serde_json::from_slice(&output.stdout).unwrap();
            let entry = doctor
                .entries
                .iter()
                .find(|e| e.job.as_ref() == Some(&job.r#ref))
                .expect("doctor must expose malformed planner output");
            assert_eq!(
                entry.kind,
                thala_domain::projection::DoctorKind::JobUndetermined
            );
            assert_eq!(entry.claim.as_ref(), Some(&facts.claim.id));
            assert!(entry.detail.contains(reason));
            assert!(!serde_json::to_string(&doctor)
                .unwrap()
                .contains("private-payload-content"));
            let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
            assert_eq!(
                jobs.len(),
                facts.jobs.len(),
                "invalid output must not dispatch another job"
            );
        }
    }
}
