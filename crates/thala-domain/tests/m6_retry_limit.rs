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
        FailureClass::Capacity,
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
        let git = facts_git_for_test(&facts);
        let Derivation::Continue(step) =
            derive_next_step(&facts, &git, &thala_domain::ports::DeterministicFallback)
        else {
            panic!("claim closed")
        };
        assert!(step.actions().iter().any(|action| match failure {
            FailureClass::RateLimited => matches!(action, NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. })),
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

mod blocked_resume {
    use super::*;
    use thala_domain::facts::{ClaimFacts, IsolationIncidentRecord};
    use thala_domain::next_step::{BlockedReason, NextAction, NextStep};

    fn step(facts: &ClaimFacts) -> NextStep {
        let Derivation::Continue(step) = derive_next_step(
            facts,
            &facts_git_for_test(facts),
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("claim 已結案")
        };
        step
    }

    fn revise(facts: &mut ClaimFacts, seq: Seq) {
        let mut next = thala_domain::child_claim::effective_authorization(facts).clone();
        next.version += 1;
        facts.authorization_latest_version = next.version;
        facts.latest_authorization = Some(next);
        facts.authorization_latest_seq = Some(seq);
        facts.observed_seq = facts.observed_seq.max(seq);
    }

    fn assert_blocked(facts: &ClaimFacts, expected: BlockedReason) {
        let result = step(facts);
        assert!(
            result.actions().iter().any(|a| matches!(
                a, NextAction::Blocked { reason } if *reason == expected
            )),
            "{expected:?}，得到 {:?}",
            result.actions()
        );
        assert!(!result
            .actions()
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(_))));
    }

    fn assert_ready(facts: &ClaimFacts) {
        let result = step(facts);
        assert!(
            result.actions().iter().any(|a| matches!(
                a, NextAction::ReadyJob(job) if job.stage == StageId::from("review")
            )),
            "{:?}",
            result.actions()
        );
    }

    fn guidance(facts: &ClaimFacts) -> String {
        let step = step(facts);
        let view = thala_domain::projection::derived_view_for(&step, facts, &facts.workflow, 10);
        // 只有重試用完會等主 agent 決定。
        assert!(
            view.questions.iter().all(|question| matches!(
                question,
                thala_domain::next_step::Question::ResolveBlocked(BlockedReason::RetryExhausted(_))
            )),
            "{:?}",
            view.questions
        );
        view.rendered.actions.join(" ")
    }

    #[test]
    fn a_revision_with_the_same_limit_keeps_the_count_and_reports_the_minimum() {
        use thala_domain::evidence::{
            EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition,
        };

        let mut retry = m2_failed_review(m2_review_case(), FailureClass::Timeout);
        retry.authorization.retry_limit = 1;
        let mut review = m2_review_case();
        let mut evidence = ClaimFactsBuilder::scenario_a()
            .evidence
            .into_iter()
            .find(|e| matches!(e.producer, EvidenceProducer::Reviewer { .. }))
            .unwrap();
        evidence.verdict = EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: "review".into(),
                disposition: FindingDisposition::ReReview,
            }],
        };
        review.evidence.push(evidence);
        review.authorization.adversarial_review_limit = 1;

        for (mut facts, reason, field, unit) in [
            (
                retry,
                BlockedReason::RetryExhausted(StageId::from("review")),
                "retry_limit",
                "次",
            ),
            (
                review,
                BlockedReason::AdversarialReviewExhausted { rounds: 1 },
                "adversarial_review_limit",
                "輪",
            ),
        ] {
            let upper_bound = |value: u32| match reason {
                BlockedReason::RetryExhausted(_) => format!("上限 {value} 次"),
                _ => format!("{value} 輪上限"),
            };
            assert_blocked(&facts, reason.clone());
            revise(&mut facts, Seq(1001));
            assert_blocked(&facts, reason.clone());
            for deadline in [false, true] {
                facts.blocked_deadline_passed = deadline;
                let hint = guidance(&facts);
                for expected in [
                    format!("已用 1 {unit}"),
                    upper_bound(1),
                    format!("{field} 至少調到 2"),
                    format!(
                        "thala submit --revise-authorization {} --file",
                        facts.claim.id
                    ),
                ] {
                    assert!(hint.contains(&expected), "缺 {expected}，得到 {hint}");
                }
            }
            // 上限降低時，仍按實際已用次數提示最小值。
            for cap in [0, 2] {
                revise(&mut facts, Seq(1002 + u64::from(cap)));
                let latest = facts.latest_authorization.as_mut().unwrap();
                if matches!(reason, BlockedReason::RetryExhausted(_)) {
                    latest.retry_limit = cap;
                } else {
                    latest.adversarial_review_limit = cap;
                }
                if cap == 0 {
                    assert_blocked(&facts, reason.clone());
                    let hint = guidance(&facts);
                    assert!(hint.contains(&upper_bound(0)), "{hint}");
                    assert!(hint.contains(&format!("{field} 至少調到 2")), "{hint}");
                } else {
                    assert_ready(&facts);
                }
            }
        }
    }

    #[test]
    fn login_failure_names_the_fix_and_revision_command_even_before_the_question() {
        let mut facts = m2_failed_review(m2_review_case(), FailureClass::Auth);
        facts.blocked_deadline_passed = false;
        let hint = guidance(&facts);
        assert!(hint.contains("登入"), "{hint}");
        assert!(
            hint.contains(&format!(
                "thala submit --revise-authorization {} --file",
                facts.claim.id
            )),
            "{hint}"
        );
    }

    #[test]
    fn only_a_revision_after_the_latest_environment_failure_allows_dispatch() {
        for class in [
            FailureClass::Auth,
            FailureClass::ExecutorConfig,
            FailureClass::Sandbox,
        ] {
            let mut facts = m2_failed_review(m2_review_case(), class);
            let failure = facts.pending_results[0].result_seq;
            let blocked = BlockedReason::JobRecoveryBlocked(class);
            assert_blocked(&facts, blocked.clone());
            revise(&mut facts, failure);
            assert_blocked(&facts, blocked.clone());
            revise(&mut facts, Seq(failure.0 + 1));
            let mut incomplete = facts.clone();
            incomplete.latest_authorization = None;
            assert_blocked(&incomplete, blocked.clone());
            let mut automatic = facts.clone();
            automatic.authorization_latest_automatic = true;
            assert_blocked(&automatic, blocked.clone());
            assert_ready(&facts);
            assert!(!step(&facts)
                .trace
                .reconciled
                .retry_counts
                .contains_key(&StageId::from("review")));

            // 新 job 再失敗就停，上一版授權不能重複放行。
            let previous = facts.jobs.last_mut().unwrap();
            previous.current = false;
            let mut job = previous.clone();
            job.r#ref.job = JobId::from("second-review");
            job.r#ref.attempt += 1;
            job.current = true;
            let mut result = facts.pending_results[0].clone();
            result.binding.job = job.r#ref.clone();
            result.result_seq = Seq(failure.0 + 2);
            facts.observed_seq = result.result_seq;
            facts.jobs.push(job);
            facts.pending_results.push(result);
            assert_blocked(&facts, blocked);
        }
    }

    #[test]
    fn authorization_cannot_resolve_an_isolation_incident() {
        let mut facts = m2_failed_review(m2_review_case(), FailureClass::Sandbox);
        let job = facts.pending_results[0].binding.job.clone();
        let kind = "residue".to_owned();
        facts
            .unresolved_isolation_incidents
            .push(IsolationIncidentRecord {
                incident_id: "unresolved".into(),
                job: job.job.clone(),
                attempt: job.attempt,
                kind: kind.clone(),
            });
        let seq = Seq(facts.pending_results[0].result_seq.0 + 1);
        revise(&mut facts, seq);
        assert_blocked(&facts, BlockedReason::IsolationIncident { job, kind });
    }
}
