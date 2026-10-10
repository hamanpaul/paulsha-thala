mod common;

use common::{assert_paths, continue_step, ensure_claim_budget};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::ids::{
    AcceptanceCriterionId, EvidenceId, GateId, JobId, ReservationId, Seq, StageId,
};
use thala_domain::job::{
    accept_job_result, BindingMismatch, InputManifest, Job, JobOutcome, JobRef, JobResult,
    JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{Diagnostic, ProduceReason, Producer};
use thala_domain::persona::Persona;
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::{assert_both_paths_with_git, builder_model, reviewer_model};
use thala_testkit::judgment_stub::JudgmentStub;

fn matched_result(job: &thala_domain::job::Job) -> JobResult {
    let runtime = job
        .last_runtime_envelope
        .as_ref()
        .expect("fixture job has a runtime envelope");
    JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id.clone(),
            resolved_agent_model: job.agent_model.clone(),

            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"result": "no payload hash required"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(101),

        terminal_exit: None,
    }
}

#[test]
fn v4_binding() {
    let mut fixture = common::fixture();
    let job = &mut fixture.facts.jobs[0];
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-v4".into(),
        pid: 12,
        process_start_time: 34,
        process_group_id: 56,
        nonce: "nonce-v4".into(),
    };
    job.last_runtime_envelope = Some(runtime.clone());
    let job = fixture.facts.jobs[0].clone();
    let baseline = matched_result(&job);

    assert_eq!(
        accept_job_result(&job, &baseline),
        ResultAcceptance::Applied
    );
    assert!(matches!(
        &baseline.outcome,
        JobOutcome::Completed { payload } if payload.get("hash").is_none()
    ));

    let mut mismatch = baseline.clone();
    mismatch.binding.job.job = JobId::from("wrong-job");
    assert_eq!(
        accept_job_result(&job, &mismatch),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::JobId])
    );
    let mut mismatch = baseline.clone();
    mismatch.binding.job.attempt += 1;
    assert_eq!(
        accept_job_result(&job, &mismatch),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::Attempt])
    );
    let mut mismatch = baseline.clone();
    mismatch.binding.stage_contract_digest = Digest::of("wrong-stage-contract");
    assert_eq!(
        accept_job_result(&job, &mismatch),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::StageContract])
    );
    let mut mismatch = baseline.clone();
    mismatch.binding.input_manifest_digest = Digest::of("wrong-input-manifest");
    assert_eq!(
        accept_job_result(&job, &mismatch),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::InputManifest])
    );
    let mut mismatch = baseline.clone();
    mismatch.binding.runtime_instance_id = "wrong-runtime".into();
    assert_eq!(
        accept_job_result(&job, &mismatch),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::RuntimeInstance])
    );

    let mut model_mismatch = baseline.clone();
    model_mismatch.binding.resolved_agent_model = AgentModel {
        harness: "claude".into(),
        model: "different-model".into(),
    };
    assert_eq!(
        accept_job_result(&job, &model_mismatch),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::AgentModel])
    );

    let mut fixture = common::fixture();
    ensure_claim_budget(&mut fixture.facts);
    let source = fixture.facts.candidates[0].clone();
    let stage = fixture
        .facts
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap();
    stage.outputs.push(thala_domain::plan::StageOutput::Review);
    let stage = stage.clone();
    let job_ref = JobRef {
        job: JobId::from("v4-model-mismatch-unit-evidence"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "v4-model-mismatch-runtime".into(),
        pid: 31,
        process_start_time: 32,
        process_group_id: 33,
        nonce: "v4-model-mismatch-nonce".into(),
    };
    let input = fixture.facts.jobs[0].input.clone();
    let mismatch_job = Job {
        r#ref: job_ref.clone(),
        claim: fixture.facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("v4-model-mismatch-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    let unit_pin = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap()
        .identity();
    fixture.facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let mismatch_evidence = EvidenceId::from("v4-agent-model-mismatch-evidence");
    assert_eq!(stage.id, StageId::from("unit-gate"));
    fixture.facts.evidence.push(Evidence {
        id: mismatch_evidence.clone(),
        claim: fixture.facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(source.id.clone()),
        producer: EvidenceProducer::Gate { identity: unit_pin },
        criteria: std::collections::BTreeSet::from([AcceptanceCriterionId::from("AC-1")]),
        required_surfaces: source
            .surfaces(fixture.facts.spec.content_digest())
            .surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: job_ref.clone(),
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: WorkflowKind::SatisfyUntilDone,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    });
    assert!(fixture.facts.evidence.iter().any(|evidence| {
        evidence.id == mismatch_evidence
            && evidence.origin == job_ref
            && evidence.subject == EvidenceSubject::Candidate(source.id.clone())
            && evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
    }));
    fixture.facts.jobs.push(mismatch_job.clone());
    let mismatch_result = JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: mismatch_job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: builder_model(),

            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"unit": "pass"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(fixture.facts.observed_seq.0 + 1),

        terminal_exit: None,
    };
    assert_eq!(mismatch_result.binding.job, job_ref);
    fixture.facts.pending_results.push(mismatch_result);
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert!(step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(_, mismatches)| { mismatches.contains(&BindingMismatch::AgentModel) }));
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        Diagnostic::HistoryOnlyResult(_, mismatches)
            if mismatches.contains(&BindingMismatch::AgentModel)
    )));
    assert!(step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(reference, mismatches)| {
            reference == &job_ref && mismatches == &[BindingMismatch::AgentModel]
        }));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            reason: ProduceReason::SemanticRepair { failed_attempt },
            ..
        } if stage == &StageId::from("unit-gate") && failed_attempt == &job_ref
    )));
    assert!(step.trace.authorized.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::AuthorizedProducer::Stage {
            agent_model,
            reason: ProduceReason::SemanticRepair { failed_attempt },
            ..
        } if agent_model == &reviewer_model() && failed_attempt == &job_ref
    )));
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && criterion.verdict == thala_domain::next_step::CriterionVerdict::Missing
    }));
    assert!(step.diagnostics.iter().all(|diagnostic| !matches!(
        diagnostic,
        Diagnostic::NonApplicableEvidence { evidence, .. } if evidence == &mismatch_evidence
    )));
}

#[test]
fn v4_seventh_field_build_id_mismatch_history_only() {
    let matching_fixture = v4_build_id_fixture(true);
    let matching_job = matching_fixture.facts.jobs.last().unwrap().r#ref.clone();
    let matching_result = matching_fixture
        .facts
        .pending_results
        .iter()
        .find(|result| result.binding.job == matching_job)
        .expect("matching result is pending");
    let matching_derivation = assert_both_paths_with_git(
        &matching_fixture.facts,
        &matching_fixture.git,
        &JudgmentStub::unavailable(),
    );
    let matching_step = continue_step(&matching_derivation);
    assert!(matching_step
        .trace
        .reconciled
        .applied_results
        .iter()
        .any(|result| result.binding.job == matching_job));
    assert!(!matching_step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(job, _)| job == &matching_job));

    let mismatch_fixture = v4_build_id_fixture(false);
    let mismatch_job = mismatch_fixture.facts.jobs.last().unwrap().r#ref.clone();
    assert_eq!(matching_job, mismatch_job);
    let mismatch_result = mismatch_fixture
        .facts
        .pending_results
        .iter()
        .find(|result| result.binding.job == mismatch_job)
        .expect("mismatching result is pending");
    let mut expected_mismatch_result = matching_result.clone();
    expected_mismatch_result.binding.actual_build = mismatch_result.binding.actual_build;
    assert_eq!(expected_mismatch_result, *mismatch_result);
    let mismatch_derivation = assert_both_paths_with_git(
        &mismatch_fixture.facts,
        &mismatch_fixture.git,
        &JudgmentStub::unavailable(),
    );
    let mismatch_step = continue_step(&mismatch_derivation);
    let mismatch_history = mismatch_step
        .trace
        .reconciled
        .history_only
        .iter()
        .filter(|(job, _)| job == &mismatch_job)
        .collect::<Vec<_>>();
    assert_eq!(mismatch_history.len(), 1);
    assert_eq!(
        mismatch_history[0].1.as_slice(),
        &[BindingMismatch::BuildId]
    );
    assert!(!mismatch_step
        .trace
        .reconciled
        .applied_results
        .iter()
        .any(|result| result.binding.job == mismatch_job));
}

fn v4_build_id_fixture(actual_matches: bool) -> common::Fixture {
    let mut fixture = common::fixture();
    let source = fixture.facts.candidates[0].clone();
    let expected = thala_domain::ids::BuildId::of_candidate(&source.identity);
    let actual = if actual_matches {
        expected
    } else {
        thala_domain::ids::BuildId::of_candidate(&thala_domain::candidate::CandidateIdentity::Git {
            tree: thala_domain::ids::TreeId::from("runtime-pin-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: thala_domain::ids::WorkDiffId::from("runtime-pin-diff"),
        })
    };
    let plan = fixture.facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let job_ref = JobRef {
        job: JobId::from("v4-build-id-result"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "v4-build-id-runtime".into(),
        pid: 41,
        process_start_time: 42,
        process_group_id: 43,
        nonce: "v4-build-id-nonce".into(),
    };
    let input = InputManifest {
        skill_list_digest: plan.skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: Default::default(),
        candidate_input: Some(source.id),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected),
    };
    let stage_contract_digest = stage.contract_digest();
    let job = Job {
        r#ref: job_ref.clone(),
        claim: fixture.facts.claim.id.clone(),
        stage: stage.id,
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest,
        input: input.clone(),
        reservation: ReservationId::from(format!("reservation-{}", job_ref.job)),
        generation: 1,
        state: JobState::Launched(runtime.clone()),
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: Some(actual),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"unit":"pass"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(fixture.facts.observed_seq.0 + 50),
        terminal_exit: Some(0),
    };
    fixture.facts.jobs.push(job);
    fixture.facts.pending_results.push(result);
    fixture
}

#[test]
fn v4_unpinned_build_does_not_claim_runtime_identity() {
    let mut fixture = common::fixture();
    let job = &mut fixture.facts.jobs[0];
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-v4-unpinned-build".into(),
        pid: 51,
        process_start_time: 52,
        process_group_id: 53,
        nonce: "nonce-v4-unpinned-build".into(),
    };
    job.input.expected_build = None;
    job.last_runtime_envelope = Some(runtime);
    let job = fixture.facts.jobs[0].clone();
    let mut result = matched_result(&job);
    result.binding.actual_build = Some(thala_domain::ids::BuildId::of_candidate(
        &thala_domain::candidate::CandidateIdentity::Git {
            tree: thala_domain::ids::TreeId::from("unrequested-runtime-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: thala_domain::ids::WorkDiffId::from("unrequested-runtime-diff"),
        },
    ));

    assert_eq!(job.input.expected_build, None);
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);
}
