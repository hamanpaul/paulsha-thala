use std::collections::BTreeMap;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{AcceptanceCriterionId, BudgetId, JobId, ReservationId, Seq, StageId};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{derive_next_step, Derivation};
use thala_testkit::builders::{facts_git_for_test, reviewer_model, ClaimFactsBuilder};
fn m2_review_case() -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::scenario_a();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    facts.budgets.push(
        Budget::new(
            BudgetId::from("m2-selection-golden-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts
}

fn m2_failed_review(
    mut facts: thala_domain::facts::ClaimFacts,
    failure: FailureClass,
) -> thala_domain::facts::ClaimFacts {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let agent_model = reviewer_model();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(facts.candidates[0].id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let job_ref = JobRef {
        job: JobId::from("m2-selection-golden-failed-review"),
        attempt: 1,
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "m2-selection-golden".into(),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("m2-selection-golden-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: false },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    };
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: agent_model,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(1),
    });
    facts.jobs.push(job);
    facts
}

#[test]
fn reassign_failures_count_toward_stage_limit() {
    for failure in [
        FailureClass::ModelUnavailable,
        FailureClass::WeeklyQuotaLow,
        FailureClass::WeeklyQuotaExhausted,
        FailureClass::ModelMismatch,
    ] {
        let facts = m2_failed_review(m2_review_case(), failure);
        let git = facts_git_for_test(&facts);
        let Derivation::Continue(step) =
            derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
        else {
            panic!("claim closed")
        };
        assert_eq!(
            step.trace
                .reconciled
                .retry_counts
                .get(&StageId::from("review")),
            Some(&1),
            "{failure:?}"
        );
    }
}

#[test]
fn repeated_result_for_same_job_counts_once() {
    let mut facts = m2_failed_review(m2_review_case(), FailureClass::ModelUnavailable);
    facts.pending_results.push(facts.pending_results[0].clone());
    let git = facts_git_for_test(&facts);
    let Derivation::Continue(step) =
        derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
    else {
        panic!("claim closed")
    };
    assert_eq!(
        step.trace
            .reconciled
            .retry_counts
            .get(&StageId::from("review")),
        Some(&1)
    );
}

#[test]
fn wait_and_blocked_failures_do_not_count() {
    for failure in [
        FailureClass::RateLimited,
        FailureClass::Capacity,
        FailureClass::Auth,
        FailureClass::Sandbox,
        FailureClass::ExecutorConfig,
    ] {
        use thala_domain::next_step::{BlockedReason, NextAction, WaitingCondition};
        use thala_domain::resource::SubscriptionAvailability;
        let mut facts = m2_failed_review(m2_review_case(), failure);
        if failure == FailureClass::RateLimited {
            facts
                .resources
                .subscriptions
                .push(SubscriptionAvailability {
                    subscription: "test".into(),
                    agent_model: reviewer_model(),
                    weekly_remaining_pct: Some(80),
                    five_hour_exhausted: false,
                    rate_limited_retry_after_secs: Some(30),
                    credential_ok: true,
                    cli_present: true,
                    weekly_reset_unix: None,
                    five_hour_reset_unix: None,
                    observed_unix: None,
                    valid_until_unix: None,
                    weekly_observed_unix: None,
                    five_hour_observed_unix: None,
                });
        }
        if failure == FailureClass::Capacity {
            facts.resources.running_jobs_global = facts.authorization.max_concurrent_jobs_global;
        }
        let git = facts_git_for_test(&facts);
        let Derivation::Continue(step) =
            derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
        else {
            panic!("claim closed")
        };
        assert!(step.actions().iter().any(|action| match failure {
            FailureClass::RateLimited => matches!(action, NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. })),
            FailureClass::Capacity => matches!(action, NextAction::Waiting(WaitingCondition::AgentCapacity)),
            _ => matches!(action, NextAction::Blocked { reason: BlockedReason::JobRecoveryBlocked(class) } if *class == failure),
        }), "{failure:?}: {:?}", step.actions());
        assert!(!step.actions().iter().any(|action| matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))));
        assert_eq!(
            step.trace
                .reconciled
                .retry_counts
                .get(&StageId::from("review")),
            None,
            "{failure:?}"
        );
    }
}

#[test]
fn alternating_models_stop_at_retry_limit() {
    use thala_domain::authorization::AgentModel;
    use thala_domain::next_step::{BlockedReason, NextAction};

    let mut facts = m2_failed_review(m2_review_case(), FailureClass::ModelUnavailable);
    facts.authorization.retry_limit = 2;
    let model_a = reviewer_model();
    let model_b = AgentModel {
        harness: "claude".into(),
        model: "sonnet".into(),
    };
    facts.authorization.allowed_agent_models = vec![model_a.clone(), model_b.clone()];
    let git = facts_git_for_test(&facts);
    let Derivation::Continue(step) =
        derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
    else {
        panic!("claim closed")
    };
    assert!(step.actions().iter().any(|action| matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review") && job.agent_model == model_b)), "{:?}", step.actions());

    let last = facts.jobs.len() - 1;
    facts.jobs[last].current = false;
    let mut job = facts.jobs[last].clone();
    job.r#ref.job = JobId::from("second-review");
    job.r#ref.attempt = 2;
    job.agent_model = model_b.clone();
    job.current = true;
    let mut result = facts.pending_results[0].clone();
    result.binding.job = job.r#ref.clone();
    result.binding.resolved_agent_model = model_b;
    result.result_seq = Seq(result.result_seq.0 + 1);
    facts.jobs.push(job);
    facts.pending_results.push(result);
    let git = facts_git_for_test(&facts);
    let Derivation::Continue(step) =
        derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
    else {
        panic!("claim closed")
    };
    assert!(step.actions().iter().any(|action| matches!(action, NextAction::Blocked { reason: BlockedReason::RetryExhausted(stage) } if *stage == StageId::from("review"))), "{:?}", step.actions());
    assert!(!step.actions().iter().any(
        |action| matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))
    ));
}

#[test]
fn mixed_failures_and_unstarted_ready_are_counted_per_stage() {
    let mut facts = m2_failed_review(m2_review_case(), FailureClass::ModelUnavailable);
    let mut job = facts.jobs.last().unwrap().clone();
    job.r#ref.job = JobId::from("retry-review");
    job.current = false;
    let mut result = facts.pending_results[0].clone();
    result.binding.job = job.r#ref.clone();
    result.outcome = JobOutcome::Failed(FailureClass::Timeout);
    facts.jobs.push(job.clone());
    facts.pending_results.push(result);
    job.r#ref.job = JobId::from("replaced-ready");
    job.state = JobState::Ready;
    job.last_runtime_envelope = None;
    facts.jobs.push(job);
    let git = facts_git_for_test(&facts);
    let Derivation::Continue(step) =
        derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
    else {
        panic!("claim closed")
    };
    assert_eq!(
        step.trace
            .reconciled
            .retry_counts
            .get(&StageId::from("review")),
        Some(&2)
    );
    assert_eq!(
        step.trace
            .reconciled
            .retry_counts
            .get(&StageId::from("build")),
        None
    );
}
