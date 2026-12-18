#![cfg(feature = "test-support")]

mod common;

#[test]
fn projection_errors_round_trip_and_old_views_remain_readable() {
    let fixture = common::monitor::Fixture::new();
    let mut json = serde_json::to_value(&fixture.view.rendered).unwrap();
    assert!(json.get("projection_errors").is_none());
    let old: thala_domain::projection::NextStepView = serde_json::from_value(json.clone()).unwrap();
    assert!(old.projection_errors.is_none());
    json["projection_errors"] = serde_json::json!([{ "code": "facts_unavailable", "job": null, "cause_code": null, "detail": "狀態資料無法載入，見 doctor" }]);
    let view: thala_domain::projection::NextStepView =
        serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(view).unwrap(), json);
}

#[test]
fn monitor_forwards_projection_errors() {
    use thala_domain::projection::{MonitorQuery, MonitorReply, ProjectionError};
    let fixture = common::monitor::Fixture::new();
    let mut view = fixture.view.clone();
    view.rendered.projection_errors = Some(vec![ProjectionError {
        code: "planner_adoption_failed".into(),
        job: Some(fixture.job.clone()),
        cause_code: Some("parse_failed".into()),
        detail: "planner plan 採納失敗".into(),
    }]);
    thala_store::write::persist_derived_view(&fixture.open_database(), &view).unwrap();
    let _server = fixture.start_server();
    assert!(
        matches!(fixture.request(MonitorQuery::NextStep { claim: fixture.claim.clone() }), MonitorReply::NextStep(actual) if actual.rendered.projection_errors == view.rendered.projection_errors)
    );
    assert!(
        matches!(fixture.request(MonitorQuery::Status { claim: None }), MonitorReply::Status(status) if status.claims.iter().any(|claim| claim.rendered.projection_errors == view.rendered.projection_errors))
    );
}

#[test]
fn monitor_omits_errors_for_core_derived_view() {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    use thala_domain::projection::{MonitorQuery, MonitorReply};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let fixture = common::monitor::Fixture::new();
    let mut facts = ClaimFactsBuilder::new("projection-normal").build();
    for snapshot in facts.snapshots.values_mut() {
        *snapshot = thala_domain::snapshot::Snapshot::new(
            snapshot.kind,
            thala_domain::ids::Seq(snapshot.observed_seq.0 + 100),
            snapshot.body.clone(),
        )
        .unwrap();
    }
    let connection = fixture.open_database();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let config = common::daemon_config(&fixture.runtime).unwrap();
    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &config, "projection-normal").unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if thala_store::facts::load_derived_view(&connection, &facts.claim.id)
            .unwrap()
            .is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline, "{}", core.stderr_diagnostics());
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    let _server = fixture.start_server();
    let next = fixture.request(MonitorQuery::NextStep {
        claim: facts.claim.id.clone(),
    });
    let MonitorReply::NextStep(view) = next else {
        panic!("expected next step")
    };
    assert!(serde_json::to_value(&view.rendered)
        .unwrap()
        .get("projection_errors")
        .is_none());
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status { claim: None }) else {
        panic!("expected status")
    };
    let view = status
        .claims
        .iter()
        .find(|view| view.claim == facts.claim.id)
        .unwrap();
    assert!(serde_json::to_value(&view.rendered)
        .unwrap()
        .get("projection_errors")
        .is_none());
}

#[test]
fn facts_load_failure_records_error() {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let facts = ClaimFactsBuilder::new("projection-broken-facts").build();
    let claim = facts.claim.id.clone();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    connection
        .execute_batch("DROP TRIGGER authorization_immutable;")
        .unwrap();
    connection
        .execute(
            "UPDATE authorization SET content_json = '{' WHERE claim_id = ?1 AND version = 1",
            [claim.as_ref()],
        )
        .unwrap();
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, "projection-error-test").unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let view = loop {
        if let Some(view) = thala_store::facts::load_derived_view(&connection, &claim).unwrap() {
            break view;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    let first_derived_unix = view.derived_unix;
    let view = loop {
        let view = thala_store::facts::load_derived_view(&connection, &claim)
            .unwrap()
            .unwrap();
        if view.derived_unix > first_derived_unix {
            break view;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    let errors = view.rendered.projection_errors.unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, "facts_unavailable");
    assert!(format!("{:?}", view.rendered.blocked_reasons).contains("狀態資料無法載入，見 doctor"));
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}

#[test]
fn collected_planner_failures_are_projected() {
    use std::{
        collections::{BTreeMap, BTreeSet},
        thread,
        time::{Duration, Instant},
    };
    use thala_domain::{
        digest::Digest,
        ids::{JobId, ReservationId, Seq, StageId},
        job::{
            InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
            RuntimeEnvelope, Shell,
        },
        next_step::{BlockedReason, Diagnostic},
        persona::Persona,
    };
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    for cause in ["parse_failed", "validation_failed"] {
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let mut facts = ClaimFactsBuilder::development_m3().build();
        let plan = facts.plan.as_ref().unwrap().clone();
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|m| m.harness == "codex")
            .unwrap()
            .clone();
        let job_ref = JobRef {
            job: JobId::from("projection-planner"),
            attempt: 1,
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: StageId::from("planning"),
            persona: Persona::Planner,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"projection-contract"),
            input: InputManifest {
                skill_list_digest: plan.skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("projection-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(RuntimeEnvelope {
                runtime_instance_id: "projection-runtime".into(),
                pid: 10,
                process_start_time: 20,
                process_group_id: 10,
                nonce: "projection-nonce".into(),
            }),
            current: true,
        };
        let payload = if cause == "parse_failed" {
            serde_json::json!({"secret-sentinel": "sensitive"})
        } else {
            let mut plan = plan;
            plan.claim = "another-claim".into();
            serde_json::to_value(plan).unwrap()
        };
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job_ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "projection-runtime".into(),
                resolved_agent_model: model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed { payload },
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0 + 10),
            terminal_exit: Some(0),
        });
        facts.jobs.push(job);
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let mut core = common::core_loop::spawn_core(&runtime, &config, "projection-test").unwrap();
        core.wait_for_runtime_identity().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let view = loop {
            if let Some(view) =
                thala_store::facts::load_derived_view(&connection, &facts.claim.id).unwrap()
            {
                if view.rendered.projection_errors.is_some() {
                    break view;
                }
            }
            assert!(Instant::now() < deadline, "{}", core.stderr_diagnostics());
            thread::sleep(Duration::from_millis(10));
        };
        let errors = view.rendered.projection_errors.as_ref().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, "planner_adoption_failed");
        assert_eq!(errors[0].job.as_ref(), Some(&job_ref));
        assert_eq!(errors[0].cause_code.as_deref(), Some(cause));
        assert!(!errors[0].detail.contains("secret-sentinel"));
        assert!(!errors[0].detail.contains("missing field"));
        assert_eq!(
            view.rendered.blocked_reasons,
            Some(vec![BlockedReason::NoLegalPath {
                diagnostics: vec![Diagnostic::ResourcePolicy(view.rendered.actions[0].clone())]
            }])
        );
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
    }
}
