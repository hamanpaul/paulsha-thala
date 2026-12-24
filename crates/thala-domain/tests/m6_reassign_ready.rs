use std::collections::BTreeSet;
use thala_domain::authorization::AgentModel;
use thala_domain::ids::{NonEmptyString, Seq, StageId};
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord, SchedulingSelectionFacts,
};
use thala_testkit::builders::ClaimFactsBuilder;
fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}
fn setup() -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("selection-order").build();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let supported = policy
        .models
        .iter()
        .map(|m| m.agent_model.clone())
        .collect();
    let activation = SchedulingActivationRecord {
        version: SchedulingPolicyVersionRecord {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            schema_version: policy.schema_version,
            policy,
            recorded_unix: 1,
            recorded_seq: Seq(1),
        },
        profile: ProfileNameKind::Balanced,
        activated_seq: Seq(2),
        previous_activated_seq: None,
        reason: NonEmptyString::new("測試").unwrap(),
    };
    facts.scheduling = Some(SchedulingSelectionFacts::new(activation, supported, vec![]));
    facts
}
fn failed_review_facts(
    stage_name: &str,
    previous: AgentModel,
    failure: thala_domain::job::FailureClass,
) -> thala_domain::facts::ClaimFacts {
    use std::collections::BTreeMap;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, JobId, ReservationId};
    use thala_domain::job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope, Shell,
    };
    let builder = ClaimFactsBuilder::new("policy-repair");
    let mut facts = if stage_name == "review" {
        builder.accepted_candidate("tree-repair", "T0").build()
    } else {
        builder.build()
    };
    facts.scheduling = setup().scheduling;
    facts.evidence.retain(|e| {
        !e.criteria
            .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-2"))
    });
    facts.authorization.independence = thala_domain::authorization::IndependenceRequirement::None;
    facts.authorization.allowed_agent_models =
        vec![model("codex", "gpt-6.1-terra"), previous.clone()];
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let plan_review_stage = if stage_name == "plan-review" {
        use thala_domain::digest::Digest;
        use thala_domain::persona::Persona;
        use thala_domain::plan::{StageInput, StageOutput};
        let mut plan = facts.plan.take().unwrap();
        plan.planning_risk.crosses_repo_or_domain = true;
        facts.authorization.require_plan_review_on_risk = true;
        facts.decisions.clear();
        let planner_model = model("codex", "gpt-6.1-sol");
        facts
            .authorization
            .allowed_agent_models
            .push(planner_model.clone());
        let mut planner = plan.stages[0].clone();
        planner.id = StageId::from("planner");
        planner.persona = Persona::Planner;
        planner.inputs = vec![StageInput::Spec];
        planner.outputs = vec![StageOutput::Plan];
        let input = InputManifest {
            skill_list_digest: plan.skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        };
        let envelope = RuntimeEnvelope {
            runtime_instance_id: facts.current_runtime_instance_id.clone(),
            pid: 99,
            process_start_time: 9,
            process_group_id: 99,
            nonce: "planner".into(),
        };
        let job_ref = JobRef {
            job: JobId::from("planner"),
            attempt: 1,
        };
        facts.jobs.push(Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: planner.id.clone(),
            persona: planner.persona,
            agent_model: planner_model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: planner.contract_digest(),
            input: input.clone(),
            reservation: ReservationId::from("planner-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(envelope.clone()),
            current: true,
        });
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job_ref,
                stage_contract_digest: planner.contract_digest(),
                input_manifest_digest: input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: planner_model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::to_value(&plan).unwrap(),
            },
            used_skills: vec![],
            result_seq: Seq(facts.observed_seq.0 + 1),
            terminal_exit: Some(0),
        });
        let stage = thala_domain::next_step::plan_review::review_stage(&plan);
        Some((
            stage,
            plan.skill_list_digest,
            BTreeMap::from([(
                format!("plan:{}@{}", plan.id, plan.revision),
                Digest::of(&plan),
            )]),
        ))
    } else {
        None
    };
    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages
                .iter()
                .find(|s| s.id == StageId::from(stage_name))
        })
        .cloned()
        .or_else(|| plan_review_stage.as_ref().map(|v| v.0.clone()))
        .unwrap();
    let input = InputManifest {
        skill_list_digest: facts
            .plan
            .as_ref()
            .map(|p| p.skill_list_digest)
            .unwrap_or_else(|| plan_review_stage.as_ref().unwrap().1),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: plan_review_stage
            .as_ref()
            .map(|v| v.2.clone())
            .unwrap_or_default(),
        candidate_input: facts.candidates.first().map(|c| c.id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 100,
        process_start_time: 10,
        process_group_id: 100,
        nonce: "failed".into(),
    };
    let job_ref = JobRef {
        job: JobId::from("failed-review"),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: previous.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("failed-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    });
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: previous,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: None,
    });
    facts
}

#[test]
fn review_reassign_keeps_model_after_reservation() {
    use thala_domain::job::FailureClass;
    for failure in [
        FailureClass::ModelUnavailable,
        FailureClass::ModelMismatch,
        FailureClass::WeeklyQuotaLow,
        FailureClass::WeeklyQuotaExhausted,
        FailureClass::Capacity,
    ] {
        for policy in [false, true] {
            for quota in [0, 80] {
                for stage in ["build", "review", "plan-review"] {
                    check_review(stage, failure, policy, quota, false);
                }
            }
        }
    }
}

fn check_review(
    stage_name: &str,
    failure: thala_domain::job::FailureClass,
    policy: bool,
    quota: u8,
    pi: bool,
) {
    use thala_domain::budget::{LedgerEntry, LedgerKind};
    use thala_domain::ids::{JobId, LedgerEntryId, ReservationId};
    use thala_domain::job::{
        capacity_neutral_facts, reconcile_pending_ready, Job, JobRef, JobState, Shell,
    };
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_testkit::builders::facts_git_for_test;
    let previous = model("claude", "claude-sonnet-5-5");
    let mut facts = failed_review_facts(stage_name, previous.clone(), failure);
    let stage_id = facts.jobs.last().unwrap().stage.clone();
    if !policy {
        facts.scheduling = None;
    }
    if pi {
        let api = model("pi", "claude-sonnet-5-5");
        facts.authorization.allowed_agent_models = vec![previous.clone(), api.clone()];
        facts.authorization.api_fallback =
            thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
        facts.resources.api_budget_remaining = thala_domain::budget::Units(100);
        facts.resources.provider_of_model.insert(
            api,
            thala_domain::measurement::ProviderClassKind::Unclassified,
        );
    }
    for agent_model in facts.authorization.allowed_agent_models.clone() {
        if agent_model.harness == "pi" {
            continue;
        }
        let remaining = if agent_model == previous { quota } else { 80 };
        facts
            .resources
            .subscriptions
            .push(thala_domain::resource::SubscriptionAvailability {
                subscription: agent_model.harness.clone(),
                agent_model,
                weekly_remaining_pct: Some(remaining),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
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
    // 結果的 build 必須符合該 job 的輸入，才能視為模型失敗。
    let initial = match derive_next_step(
        &facts,
        &facts_git_for_test(&facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        Derivation::Continue(step) => {
            let trace = step.selection_traces.get(&stage_id).unwrap();
            assert_eq!(
                trace.reason,
                Some(thala_domain::next_step::ProduceReason::Reassign)
            );
            let excluded: Vec<_> = trace
                .excluded
                .iter()
                .filter(|(_, reason)| reason == "Reassign：排除前次模型")
                .map(|(agent, _)| agent)
                .collect();
            assert_eq!(excluded, vec![&previous]);
            if policy {
                let reasons: Vec<_> = trace.scheduling.as_ref().unwrap().reasons.iter().filter(|r| r.kind == thala_domain::scheduling::SelectionReasonKind::ReassignExcludesPrevious).map(|r| r.agent_model.as_ref().unwrap()).collect();
                assert_eq!(reasons, vec![&previous]);
            }
            assert_eq!(step.trace.reconciled.retry_counts.get(&stage_id), Some(&1));
            step.actions()
                .iter()
                .find_map(|a| match a {
                    NextAction::ReadyJob(r) if r.stage == stage_id => Some(r.clone()),
                    _ => None,
                })
                .expect("review ready")
        }
        _ => panic!("claim closed"),
    };
    assert_eq!(initial.attempt, 2);
    assert_ne!(initial.agent_model, previous);
    if pi {
        assert_eq!(initial.agent_model, model("pi", "claude-sonnet-5-5"));
    }
    let job_ref = JobRef {
        job: JobId::from("reserved"),
        attempt: initial.attempt,
    };
    let reservation = ReservationId::from("reserved-budget");
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: initial.stage.clone(),
        persona: initial.persona,
        agent_model: initial.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: initial.stage_contract_digest,
        input: initial.input.clone(),
        reservation: reservation.clone(),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    });
    for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
        facts.ledger.push(LedgerEntry {
            id: LedgerEntryId::from(format!("entry-{offset}")),
            budget: facts.budgets.last().unwrap().id.clone(),
            reservation: reservation.clone(),
            kind,
            amount: initial.estimated_units,
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + offset),
        });
    }
    let actions = |f: &thala_domain::facts::ClaimFacts| match derive_next_step(
        f,
        &facts_git_for_test(f),
        &thala_domain::ports::DeterministicFallback,
    ) {
        Derivation::Continue(step) => step.actions().to_vec(),
        _ => panic!("claim closed"),
    };
    if pi {
        let outcome = reconcile_pending_ready(
            &facts,
            &actions(&facts),
            &actions(&capacity_neutral_facts(&facts)),
        );
        assert_eq!(outcome.keep_pending, vec![job_ref]);
        assert!(outcome.supersede.is_empty());
        assert!(outcome.dispatch.is_empty());
        return;
    }
    // 改派模型的語意失敗應繼續沿用該模型，並指向該次失敗。
    for semantic_failure in [
        thala_domain::job::FailureClass::Unknown,
        thala_domain::job::FailureClass::OutputInvalid,
    ] {
        use thala_domain::job::{JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
        use thala_domain::next_step::{ProduceReason, Producer};
        let mut repaired = facts.clone();
        repaired.authorization.retry_limit = 3;
        let job = repaired.jobs.last_mut().unwrap();
        let envelope = RuntimeEnvelope {
            runtime_instance_id: repaired.current_runtime_instance_id.clone(),
            pid: 101,
            process_start_time: 11,
            process_group_id: 101,
            nonce: "repair".into(),
        };
        job.state = JobState::Terminal { collected: true };
        job.last_runtime_envelope = Some(envelope.clone());
        repaired.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Failed(semantic_failure),
            used_skills: Vec::new(),
            result_seq: Seq(repaired.observed_seq.0 + 10),
            terminal_exit: None,
        });
        let Derivation::Continue(step) = derive_next_step(
            &repaired,
            &facts_git_for_test(&repaired),
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("claim closed")
        };
        assert_eq!(
            step.trace.reconciled.retry_counts.get(&initial.stage),
            Some(&2)
        );
        assert!(step.trace.producers.iter().any(|producer| matches!(producer, Producer::Stage { stage, reason: ProduceReason::SemanticRepair { failed_attempt }, .. } if stage == &initial.stage && failed_attempt == &job_ref)));
        let ready = step
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(ready) if ready.stage == initial.stage => Some(ready),
                _ => None,
            })
            .unwrap_or_else(|| panic!("語意修復 ready: {:?}", step.actions()));
        assert_eq!(ready.attempt, 3);
        assert_eq!(ready.agent_model, initial.agent_model);
        let ready = ready.clone();
        let repair_ref = JobRef {
            job: JobId::from("semantic-reserved"),
            attempt: ready.attempt,
        };
        let repair_reservation = ReservationId::from("semantic-reservation");
        repaired.jobs.push(Job {
            r#ref: repair_ref.clone(),
            claim: repaired.claim.id.clone(),
            stage: ready.stage.clone(),
            persona: ready.persona,
            agent_model: ready.agent_model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: ready.stage_contract_digest,
            input: ready.input.clone(),
            reservation: repair_reservation.clone(),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        });
        for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
            repaired.ledger.push(LedgerEntry {
                id: LedgerEntryId::from(format!("semantic-entry-{offset}")),
                budget: repaired.budgets.last().unwrap().id.clone(),
                reservation: repair_reservation.clone(),
                kind,
                amount: ready.estimated_units,
                job: None,
                settlement_key: None,
                seq: Seq(repaired.observed_seq.0 + 20 + offset),
            });
        }
        let outcome = reconcile_pending_ready(
            &repaired,
            &actions(&repaired),
            &actions(&capacity_neutral_facts(&repaired)),
        );
        assert_eq!(outcome.keep_pending, vec![repair_ref]);
        assert!(outcome.supersede.is_empty());
        assert!(outcome.dispatch.is_empty());
    }
    // 預留後啟用新的策略應取代舊綁定，但不能改回失敗模型。
    let mut changed_policy = facts.clone();
    changed_policy.scheduling = setup().scheduling;
    changed_policy.scheduling.as_mut().unwrap().activated_seq = Seq(facts.observed_seq.0 + 100);
    let outcome = reconcile_pending_ready(
        &changed_policy,
        &actions(&changed_policy),
        &actions(&capacity_neutral_facts(&changed_policy)),
    );
    assert_eq!(outcome.supersede, vec![job_ref.clone()]);
    assert_eq!(outcome.dispatch.len(), 1);
    assert_eq!(outcome.dispatch[0].attempt, 3);
    assert_eq!(outcome.dispatch[0].agent_model, initial.agent_model);
    for launch_pending in [false, true] {
        if launch_pending {
            facts.launch_pending_jobs.insert(job_ref.clone());
        }
        let outcome = reconcile_pending_ready(
            &facts,
            &actions(&facts),
            &actions(&capacity_neutral_facts(&facts)),
        );
        assert_eq!(outcome.keep_pending, vec![job_ref.clone()]);
        assert!(outcome.supersede.is_empty());
        assert!(outcome.dispatch.is_empty());
    }
    // 尚未啟動的預留連續失效時，改派仍須以有結果的失敗 job 為依據。
    for attempt in 3..=4 {
        let Derivation::Continue(step) = derive_next_step(
            &facts,
            &facts_git_for_test(&facts),
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("claim closed")
        };
        assert_eq!(
            step.trace.reconciled.retry_counts.get(&initial.stage),
            Some(&1)
        );
        facts.jobs.last_mut().unwrap().current = false;
        let ready = actions(&facts)
            .into_iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(ready) if ready.stage == initial.stage => Some(ready),
                _ => None,
            })
            .expect("再次預留改派 job");
        assert_eq!(ready.attempt, attempt);
        assert_eq!(ready.agent_model, initial.agent_model);
        let next_ref = JobRef {
            job: JobId::from(format!("reserved-{attempt}")),
            attempt,
        };
        let next_reservation = ReservationId::from(format!("reserved-budget-{attempt}"));
        facts.jobs.push(Job {
            r#ref: next_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: ready.stage.clone(),
            persona: ready.persona,
            agent_model: ready.agent_model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: ready.stage_contract_digest,
            input: ready.input.clone(),
            reservation: next_reservation.clone(),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        });
        for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
            facts.ledger.push(LedgerEntry {
                id: LedgerEntryId::from(format!("entry-{attempt}-{offset}")),
                budget: facts.budgets.last().unwrap().id.clone(),
                reservation: next_reservation.clone(),
                kind,
                amount: ready.estimated_units,
                job: None,
                settlement_key: None,
                seq: Seq(facts.observed_seq.0 + u64::from(attempt) * 2 + offset),
            });
        }
        let outcome = reconcile_pending_ready(
            &facts,
            &actions(&facts),
            &actions(&capacity_neutral_facts(&facts)),
        );
        assert_eq!(outcome.keep_pending, vec![next_ref]);
        assert!(outcome.supersede.is_empty());
        assert!(outcome.dispatch.is_empty());
    }
}

#[test]
fn subscription_failure_reassigns_to_pi() {
    for policy in [false, true] {
        check_review(
            "build",
            thala_domain::job::FailureClass::ModelUnavailable,
            policy,
            80,
            true,
        );
    }
}

#[test]
fn repeated_unavailable_exhausts_retry_limit() {
    use thala_domain::budget::{LedgerEntry, LedgerKind};
    use thala_domain::ids::{JobId, LedgerEntryId, ReservationId};
    use thala_domain::job::{
        capacity_neutral_facts, reconcile_pending_ready, FailureClass, Job, JobOutcome, JobRef,
        JobResult, JobResultBinding, JobState, RuntimeEnvelope, Shell,
    };
    use thala_domain::next_step::{derive_next_step, BlockedReason, Derivation, NextAction};
    use thala_testkit::builders::facts_git_for_test;
    for stage_name in ["build", "review", "plan-review"] {
        for policy in [false, true] {
            let first = model("claude", "claude-sonnet-5-5");
            let mut facts =
                failed_review_facts(stage_name, first.clone(), FailureClass::ModelUnavailable);
            let stage_id = facts.jobs.last().unwrap().stage.clone();
            facts.authorization.retry_limit = 3;
            if !policy {
                facts.scheduling = None;
            }
            let actions = |f: &thala_domain::facts::ClaimFacts| match derive_next_step(
                f,
                &facts_git_for_test(f),
                &thala_domain::ports::DeterministicFallback,
            ) {
                Derivation::Continue(step) => step.actions().to_vec(),
                _ => panic!("claim closed"),
            };
            for attempt in 2..=3 {
                let ready = actions(&facts)
                    .into_iter()
                    .find_map(|a| match a {
                        NextAction::ReadyJob(r) if r.stage == stage_id => Some(r),
                        _ => None,
                    })
                    .expect("改派 ready");
                assert_eq!(ready.attempt, attempt);
                assert_eq!(ready.agent_model == first, attempt == 3);
                let job_ref = JobRef {
                    job: JobId::from(format!("retry-{attempt}")),
                    attempt,
                };
                let reservation = ReservationId::from(format!("retry-reservation-{attempt}"));
                facts.jobs.push(Job {
                    r#ref: job_ref.clone(),
                    claim: facts.claim.id.clone(),
                    stage: ready.stage.clone(),
                    persona: ready.persona,
                    agent_model: ready.agent_model.clone(),
                    shell: Shell::Bash,
                    stage_contract_digest: ready.stage_contract_digest,
                    input: ready.input.clone(),
                    reservation: reservation.clone(),
                    generation: 1,
                    state: JobState::Ready,
                    last_runtime_envelope: None,
                    current: true,
                });
                for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
                    facts.ledger.push(LedgerEntry {
                        id: LedgerEntryId::from(format!("retry-ledger-{attempt}-{offset}")),
                        budget: facts.budgets.last().unwrap().id.clone(),
                        reservation: reservation.clone(),
                        kind,
                        amount: ready.estimated_units,
                        job: None,
                        settlement_key: None,
                        seq: Seq(facts.observed_seq.0 + u64::from(attempt) * 10 + offset),
                    });
                }
                let outcome = reconcile_pending_ready(
                    &facts,
                    &actions(&facts),
                    &actions(&capacity_neutral_facts(&facts)),
                );
                assert_eq!(outcome.keep_pending, vec![job_ref.clone()]);
                assert!(outcome.supersede.is_empty());
                assert!(outcome.dispatch.is_empty());
                let envelope = RuntimeEnvelope {
                    runtime_instance_id: facts.current_runtime_instance_id.clone(),
                    pid: 100 + u64::from(attempt),
                    process_start_time: 10,
                    process_group_id: 100 + u64::from(attempt),
                    nonce: format!("retry-{attempt}"),
                };
                let job = facts.jobs.last_mut().unwrap();
                job.state = JobState::Terminal { collected: true };
                job.last_runtime_envelope = Some(envelope.clone());
                facts.pending_results.push(JobResult {
                    binding: JobResultBinding {
                        job: job_ref,
                        stage_contract_digest: job.stage_contract_digest,
                        input_manifest_digest: job.input.digest(),
                        runtime_instance_id: envelope.runtime_instance_id,
                        resolved_agent_model: job.agent_model.clone(),
                        actual_build: job.input.expected_build,
                    },
                    outcome: JobOutcome::Failed(FailureClass::ModelUnavailable),
                    used_skills: vec![],
                    result_seq: Seq(facts.observed_seq.0 + u64::from(attempt) * 100),
                    terminal_exit: None,
                });
            }
            let result = actions(&facts);
            assert!(result.iter().any(|a| matches!(a, NextAction::Blocked { reason: BlockedReason::RetryExhausted(stage) } if *stage == stage_id)), "{result:?}");
            assert!(!result
                .iter()
                .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == stage_id)));
        }
    }
}

// ---- 原因固定的 planner（沒有 plan／plan 過期）：選模依最新失敗，producer 的原因不變 ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PlanState {
    Missing,
    Stale,
}

fn planner_models() -> (AgentModel, AgentModel) {
    (
        model("codex", "gpt-6.1-sol"),
        model("claude", "claude-opus-5-5"),
    )
}

/// planner 已有一次以 `failure` 失敗的 attempt 1（模型為 `previous`）。
fn failed_planner_facts(
    plan_state: PlanState,
    policy: bool,
    allowed: Vec<AgentModel>,
    previous: &AgentModel,
    failure: Option<thala_domain::job::FailureClass>,
    quotas: &[(AgentModel, u8)],
) -> thala_domain::facts::ClaimFacts {
    use std::collections::BTreeMap;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, JobId, ReservationId};
    use thala_domain::job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope, Shell,
    };
    let mut facts = ClaimFactsBuilder::new("planner-fixed").build();
    let skill_list_digest = facts.plan.as_ref().unwrap().skill_list_digest;
    match plan_state {
        PlanState::Missing => {
            facts.plan = None;
            facts.decisions.clear();
        }
        PlanState::Stale => {
            facts.plan.as_mut().unwrap().spec_version += 1;
        }
    }
    facts.scheduling = if policy { setup().scheduling } else { None };
    facts.authorization.independence = thala_domain::authorization::IndependenceRequirement::None;
    facts.authorization.allowed_agent_models = allowed.clone();
    facts.authorization.retry_limit = 3;
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    for agent_model in allowed {
        let remaining = quotas
            .iter()
            .find(|(m, _)| *m == agent_model)
            .map_or(80, |(_, q)| *q);
        facts
            .resources
            .subscriptions
            .push(thala_domain::resource::SubscriptionAvailability {
                subscription: agent_model.harness.clone(),
                agent_model,
                weekly_remaining_pct: Some(remaining),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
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
    let Some(failure) = failure else {
        return facts;
    };
    let stage = thala_domain::next_step::stage_for_ready_job(&facts, &StageId::from("planning"))
        .expect("planner stage");
    let input = InputManifest {
        skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 100,
        process_start_time: 10,
        process_group_id: 100,
        nonce: "failed-planner".into(),
    };
    let job_ref = JobRef {
        job: JobId::from("failed-planner"),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: previous.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("failed-planner-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    });
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: previous.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: None,
    });
    facts
}

struct PlannerStep {
    ready: Option<thala_domain::next_step::ReadyJob>,
    actions: Vec<thala_domain::next_step::NextAction>,
    reason: thala_domain::next_step::ProduceReason,
    authorized_reason: thala_domain::next_step::ProduceReason,
}

fn planner_step(facts: &thala_domain::facts::ClaimFacts) -> PlannerStep {
    use thala_domain::next_step::{
        derive_next_step, AuthorizedProducer, Derivation, NextAction, ProduceReason, Producer,
    };
    use thala_testkit::builders::facts_git_for_test;
    let planning = StageId::from("planning");
    let Derivation::Continue(step) = derive_next_step(
        facts,
        &facts_git_for_test(facts),
        &thala_domain::ports::DeterministicFallback,
    ) else {
        panic!("claim closed")
    };
    let reason = step
        .trace
        .producers
        .iter()
        .find_map(|p| match p {
            Producer::Stage { stage, reason, .. } if *stage == planning => Some(reason.clone()),
            _ => None,
        })
        .unwrap_or(ProduceReason::Initial);
    let authorized_reason = step
        .trace
        .authorized
        .iter()
        .find_map(|p| match p {
            AuthorizedProducer::Stage { stage, reason, .. } if *stage == planning => {
                Some(reason.clone())
            }
            _ => None,
        })
        .unwrap_or(ProduceReason::Initial);
    let ready = step.actions().iter().find_map(|a| match a {
        NextAction::ReadyJob(r) if r.stage == planning => Some(r.clone()),
        _ => None,
    });
    PlannerStep {
        ready,
        actions: step.actions().to_vec(),
        reason,
        authorized_reason,
    }
}

#[test]
fn fixed_reason_planner_reassigns_after_infrastructure_failure() {
    use thala_domain::job::FailureClass;
    use thala_domain::next_step::ProduceReason;
    let (sol, opus) = planner_models();
    for plan_state in [PlanState::Missing, PlanState::Stale] {
        for policy in [false, true] {
            let allowed = vec![sol.clone(), opus.clone()];
            let baseline = planner_step(&failed_planner_facts(
                plan_state,
                policy,
                allowed.clone(),
                &sol,
                None,
                &[],
            ));
            for failure in [
                FailureClass::ModelUnavailable,
                FailureClass::WeeklyQuotaExhausted,
                FailureClass::Capacity,
            ] {
                let facts = failed_planner_facts(
                    plan_state,
                    policy,
                    allowed.clone(),
                    &sol,
                    Some(failure),
                    &[],
                );
                let step = planner_step(&facts);
                let ready = step.ready.clone().unwrap_or_else(|| {
                    panic!("{plan_state:?} {policy} {failure:?}: {:?}", step.actions)
                });
                assert_eq!(
                    ready.agent_model, opus,
                    "{plan_state:?} {policy} {failure:?}"
                );
                assert_eq!(ready.attempt, 2);
                // producer 的原因與輸入不變。
                assert_eq!(step.reason, baseline.reason);
                assert_eq!(step.authorized_reason, baseline.authorized_reason);
                assert_eq!(step.reason, ProduceReason::Initial);
            }
        }
    }
}

#[test]
fn fixed_reason_planner_keeps_model_after_semantic_failure() {
    use thala_domain::job::FailureClass;
    let (sol, opus) = planner_models();
    for plan_state in [PlanState::Missing, PlanState::Stale] {
        for policy in [false, true] {
            // 沒有失敗時第一個授權模型（沒有策略）或策略排序的第一名會被選；失敗的是另一個。
            for previous in [&sol, &opus] {
                let mut allowed = vec![sol.clone(), opus.clone()];
                let other = if previous == &sol { &opus } else { &sol };
                if previous == &opus {
                    // 原模型排在後面：沒有該失敗時選另一個。
                    let baseline = planner_step(&failed_planner_facts(
                        plan_state,
                        policy,
                        allowed.clone(),
                        previous,
                        None,
                        &[],
                    ));
                    if !policy {
                        assert_eq!(baseline.ready.unwrap().agent_model, *other);
                    }
                } else if !policy {
                    allowed.reverse();
                }
                for failure in [FailureClass::Unknown, FailureClass::OutputInvalid] {
                    let facts = failed_planner_facts(
                        plan_state,
                        policy,
                        allowed.clone(),
                        previous,
                        Some(failure),
                        &[],
                    );
                    let step = planner_step(&facts);
                    let ready = step
                        .ready
                        .unwrap_or_else(|| panic!("{plan_state:?} {policy}: {:?}", step.actions));
                    assert_eq!(
                        ready.agent_model, *previous,
                        "{plan_state:?} {policy} {failure:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn fixed_reason_planner_without_other_model_keeps_original() {
    use thala_domain::job::FailureClass;
    use thala_domain::next_step::{BlockedReason, NextAction};
    let (sol, opus) = planner_models();
    for plan_state in [PlanState::Missing, PlanState::Stale] {
        for policy in [false, true] {
            // 只授權失敗的模型：額度為 0 時沒有可用模型，恢復後仍派同一個。
            let only = vec![sol.clone()];
            let exhausted = failed_planner_facts(
                plan_state,
                policy,
                only.clone(),
                &sol,
                Some(FailureClass::WeeklyQuotaExhausted),
                &[(sol.clone(), 0)],
            );
            let step = planner_step(&exhausted);
            assert!(step.ready.is_none());
            assert!(
                step.actions.iter().any(|a| matches!(
                    a,
                    NextAction::Blocked {
                        reason: BlockedReason::NoEligibleAgentModel
                    }
                )),
                "{plan_state:?} {policy}: {:?}",
                step.actions
            );
            for failure in [
                FailureClass::WeeklyQuotaExhausted,
                FailureClass::ModelUnavailable,
                FailureClass::Capacity,
            ] {
                let facts = failed_planner_facts(
                    plan_state,
                    policy,
                    only.clone(),
                    &sol,
                    Some(failure),
                    &[],
                );
                let ready = planner_step(&facts).ready.expect("沿用原模型");
                assert_eq!(ready.agent_model, sol);
            }
            // 另一個授權模型不能接（沒有 API 預算的 pi）時仍派原模型。
            let api = model("pi", "claude-sonnet-5-5");
            let facts = failed_planner_facts(
                plan_state,
                policy,
                vec![sol.clone(), api],
                &sol,
                Some(FailureClass::ModelUnavailable),
                &[],
            );
            assert_eq!(planner_step(&facts).ready.expect("原模型").agent_model, sol);
            let _ = &opus;
        }
    }
}

#[test]
fn fixed_reason_planner_capacity_waits_when_other_subscription_is_full() {
    use thala_domain::job::FailureClass;
    use thala_domain::next_step::{NextAction, WaitingCondition};
    let (sol, opus) = planner_models();
    for policy in [false, true] {
        let mut facts = failed_planner_facts(
            PlanState::Missing,
            policy,
            vec![sol.clone(), opus.clone()],
            &sol,
            Some(FailureClass::Capacity),
            &[],
        );
        facts
            .resources
            .running_jobs_per_subscription
            .insert(opus.harness.clone(), 10);
        let step = planner_step(&facts);
        assert!(step.ready.is_none(), "{policy}: {:?}", step.actions);
        assert!(step
            .actions
            .iter()
            .any(|a| matches!(a, NextAction::Waiting(WaitingCondition::AgentCapacity))));
        facts.resources.running_jobs_per_subscription.clear();
        assert_eq!(
            step.authorized_reason,
            planner_step(&facts).authorized_reason
        );
        assert_eq!(planner_step(&facts).ready.unwrap().agent_model, opus);
    }
}
