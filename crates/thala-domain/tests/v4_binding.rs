mod common;

use common::{assert_paths, continue_step, fixture};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{JobId, Seq};
use thala_domain::job::{
    accept_job_result, BindingMismatch, JobOutcome, JobResult, JobResultBinding, ResultAcceptance,
    RuntimeEnvelope,
};
use thala_domain::next_step::Diagnostic;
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
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"result": "no payload hash required"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(101),
    }
}

#[test]
fn v4_binding() {
    let mut fixture = fixture();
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

    fixture.facts.pending_results.push(model_mismatch);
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
    assert!(step.trace.reconciled.current_source.is_none());
}
