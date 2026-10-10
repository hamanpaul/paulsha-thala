use thala_domain::agent::harvest_acceptance;
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BuildId, Seq};
use thala_domain::job::{
    BindingMismatch, JobOutcome, JobResult, JobResultBinding, JobState, ResultAcceptance,
    RuntimeEnvelope,
};
use thala_domain::next_step::{derive_next_step, Derivation, NextAction, ProduceReason, Producer};
use thala_domain::ports::DeterministicFallback;
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn cancelled_crash(facts: &mut ClaimFacts) -> (thala_domain::job::Job, JobResult) {
    let mut job = facts.jobs[0].clone();
    job.current = false;
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "cancelled-runtime".into(),
        pid: 15,
        process_start_time: 10,
        process_group_id: 15,
        nonce: "cancelled-nonce".into(),
    };
    job.state = JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(envelope.clone());
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome: JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: None,
    };
    (job, result)
}

#[test]
fn wp9_gap_05_cancelled_job_result_never_triggers_retry() {
    let mut facts = ClaimFactsBuilder::t0();
    let (job, result) = cancelled_crash(&mut facts);
    facts.jobs[0] = job.clone();
    facts.pending_results.push(result.clone());
    assert_eq!(
        harvest_acceptance(&job, &result),
        ResultAcceptance::HistoryOnly(Vec::<BindingMismatch>::new())
    );

    let derivation = derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("non-current failure must not close the claim");
    };
    assert!(!step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            reason: ProduceReason::Retry,
            ..
        } if stage == &job.stage
    )));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(ready) if ready.stage == job.stage && ready.attempt == job.r#ref.attempt + 1
    )));

    let mut mismatched = result.clone();
    mismatched.binding.actual_build = Some(BuildId(Digest([8; 32])));
    let mut pinned_job = job.clone();
    pinned_job.input.expected_build = Some(BuildId(Digest([9; 32])));
    mismatched.binding.input_manifest_digest = pinned_job.input.digest();
    assert_eq!(
        harvest_acceptance(&pinned_job, &mismatched),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );

    let mut current = job;
    current.current = true;
    assert_eq!(
        harvest_acceptance(&current, &result),
        ResultAcceptance::Applied
    );
}
