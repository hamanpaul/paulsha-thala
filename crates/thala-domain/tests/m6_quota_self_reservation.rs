use thala_domain::authorization::AgentModel;
use thala_domain::budget::Units;
use thala_domain::ids::JobId;
use thala_domain::ids::Seq;
use thala_domain::job::{
    capacity_neutral_facts, ready_binding_eq, reconcile_pending_ready, Job, JobRef, JobState, Shell,
};
use thala_domain::next_step::{NextAction, ReadyJob};
use thala_domain::resource::SubscriptionReservationRecord;
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};
fn model() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "model".into(),
    }
}
fn derived_actions(facts: &thala_domain::facts::ClaimFacts) -> Vec<NextAction> {
    match thala_domain::next_step::derive_next_step(
        facts,
        &facts_git_for_test(facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step.actions().to_vec(),
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("claim unexpectedly closed: {closure:?}")
        }
    }
}

fn pending_ready_facts() -> (thala_domain::facts::ClaimFacts, ReadyJob) {
    use thala_domain::budget::{
        ledger_apply, Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind,
    };
    use thala_domain::ids::{BudgetId, LedgerEntryId, ReservationId, Seq};

    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = vec![model()];
    facts.resources.running_jobs_global = 0;
    facts.resources.running_jobs_per_subscription.clear();
    facts.resources.workspace_capacity = 8;
    let budget_id = BudgetId::from("pending-ready-budget");
    facts
        .budgets
        .retain(|budget| budget.scope != BudgetScope::Claim);
    let budget = Budget::new(
        budget_id.clone(),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(1),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    facts.resources.api_budget_remaining = Units(100);
    let available = thala_domain::resource::SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: model(),
        weekly_remaining_pct: Some(80),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    facts.resources.subscriptions = vec![available];

    let initial_ready = derived_actions(&facts)
        .into_iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(ready) if ready.agent_model == model() => Some(ready),
            _ => None,
        })
        .expect("development facts should derive a harness ReadyJob");
    assert_eq!(initial_ready.estimated_units, Units(1));

    let job_ref = JobRef {
        job: JobId::from("pending-ready-existing"),
        attempt: initial_ready.attempt,
    };
    let reservation = ReservationId::from("pending-ready-reservation");
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: initial_ready.stage.clone(),
        persona: initial_ready.persona,
        agent_model: initial_ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: initial_ready.stage_contract_digest,
        input: initial_ready.input.clone(),
        reservation: reservation.clone(),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    });
    for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
        let entry = LedgerEntry {
            id: LedgerEntryId::from(format!("pending-ready-ledger-{offset}")),
            budget: budget_id.clone(),
            reservation: reservation.clone(),
            kind,
            amount: initial_ready.estimated_units,
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + offset),
        };
        ledger_apply(&budget, &facts.ledger, &entry)
            .expect("Estimate -> Reserve must be a valid pending reservation chain");
        facts.ledger.push(entry);
    }
    (facts, initial_ready)
}

#[test]
fn semantic_repair_keeps_pending_ready_with_own_reservation() {
    use thala_domain::job::{
        FailureClass, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope,
    };
    use thala_domain::next_step::{Derivation, ProduceReason, Producer};

    let (mut facts, _) = pending_ready_facts();
    facts.ledger.clear();
    let failed = facts.jobs.last_mut().unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "failed".into(),
    };
    failed.state = JobState::Terminal { collected: true };
    failed.last_runtime_envelope = Some(envelope.clone());
    let failed_ref = failed.r#ref.clone();
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: failed_ref.clone(),
            stage_contract_digest: failed.stage_contract_digest,
            input_manifest_digest: failed.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: failed.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Failed(FailureClass::OutputInvalid),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: None,
    });
    let step = match thala_domain::next_step::derive_next_step(
        &facts,
        &facts_git_for_test(&facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        Derivation::Continue(step) => step,
        _ => panic!("expected semantic repair"),
    };
    assert!(step.trace.producers.iter().any(|p| matches!(p, Producer::Stage { reason: ProduceReason::SemanticRepair { failed_attempt }, .. } if failed_attempt == &failed_ref)), "{:?}", step.trace.producers);
    let ready = step
        .actions()
        .iter()
        .find_map(|a| match a {
            NextAction::ReadyJob(r) => Some(r.clone()),
            _ => None,
        })
        .expect("repair ready job");
    let mut pending = facts.jobs.last().unwrap().clone();
    pending.r#ref = JobRef {
        job: JobId::from("semantic-pending"),
        attempt: ready.attempt,
    };
    pending.state = JobState::Ready;
    pending.last_runtime_envelope = None;
    pending.input = ready.input.clone();
    pending.stage_contract_digest = ready.stage_contract_digest;
    facts.jobs.last_mut().unwrap().current = false;
    facts.jobs.push(pending.clone());
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
    facts
        .resources
        .reservation_quota_pct
        .insert(ready.persona, 3);
    facts
        .resources
        .subscription_reservations
        .push(reserve(pending.r#ref.clone(), 3));
    let derivation = thala_domain::next_step::derive_next_step(
        &facts,
        &facts_git_for_test(&facts),
        &thala_domain::ports::DeterministicFallback,
    );
    let Derivation::Continue(step) = derivation else {
        panic!("expected semantic repair")
    };
    assert!(
        step.trace
            .producers
            .iter()
            .any(|p| matches!(p, Producer::Stage {
        reason: ProduceReason::SemanticRepair { failed_attempt }, ..
    } if failed_attempt == &failed_ref)),
        "{:?}",
        step.trace.producers
    );
    let actual = step.actions().to_vec();
    assert!(
        actual
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(r) if ready_binding_eq(&pending, r))),
        "{actual:?}"
    );
    let binding = derived_actions(&capacity_neutral_facts(&facts));
    assert!(
        binding
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(r) if ready_binding_eq(&pending, r))),
        "{binding:?}"
    );
    let outcome = reconcile_pending_ready(&facts, &actual, &binding);
    assert_eq!(outcome.keep_pending, vec![pending.r#ref]);
    assert!(outcome.supersede.is_empty());
}

#[test]
fn pending_ready_does_not_count_its_own_quota_twice() {
    let (mut facts, expected) = pending_ready_facts();
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
    facts
        .resources
        .reservation_quota_pct
        .insert(expected.persona, 3);
    let job = facts.jobs.last().unwrap().clone();
    facts
        .resources
        .subscription_reservations
        .push(SubscriptionReservationRecord {
            subscription: "codex".into(),
            job: job.r#ref.clone(),
            slot: true,
            quota_pct: 3,
            reserved_seq: Seq(1),
            released_seq: None,
        });
    let actions = derived_actions(&facts);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(r) if ready_binding_eq(&job, r))),
        "{actions:?}"
    );
    let binding = derived_actions(&capacity_neutral_facts(&facts));
    let outcome = reconcile_pending_ready(&facts, &actions, &binding);
    assert_eq!(outcome.keep_pending, vec![job.r#ref]);
    assert!(outcome.supersede.is_empty());
}

fn reserve(job: JobRef, pct: u8) -> SubscriptionReservationRecord {
    SubscriptionReservationRecord {
        subscription: "codex".into(),
        job,
        slot: true,
        quota_pct: pct,
        reserved_seq: Seq(1),
        released_seq: None,
    }
}

#[test]
fn other_reservations_remain_counted_and_initial_binding_is_preserved() {
    let (mut facts, ready) = pending_ready_facts();
    facts
        .resources
        .reservation_quota_pct
        .insert(ready.persona, 3);
    let own = facts.jobs.last().unwrap().r#ref.clone();
    let other = JobRef {
        job: JobId::from("other-claim"),
        attempt: 1,
    };
    facts.resources.subscription_reservations =
        vec![reserve(own.clone(), 3), reserve(other.clone(), 3)];
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(16);
    assert!(derived_actions(&facts).iter().any(
        |a| matches!(a, NextAction::ReadyJob(r) if ready_binding_eq(facts.jobs.last().unwrap(), r))
    ));
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
    assert!(!derived_actions(&facts)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == ready.stage)));
    facts.resources.subscription_reservations = vec![reserve(other, 3)];
    assert!(!derived_actions(&facts)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == ready.stage)));
    let mut other_stage = facts.jobs.last().unwrap().clone();
    other_stage.stage = "other-stage".into();
    other_stage.r#ref = JobRef {
        job: JobId::from("other-stage"),
        attempt: 1,
    };
    facts.resources.subscription_reservations = vec![reserve(other_stage.r#ref.clone(), 3)];
    facts.jobs.push(other_stage);
    assert!(!derived_actions(&facts)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == ready.stage)));
}

#[test]
fn another_claim_job_at_same_stage_remains_counted() {
    let (mut facts, ready) = pending_ready_facts();
    facts
        .resources
        .reservation_quota_pct
        .insert(ready.persona, 3);
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
    let mut other = facts.jobs.pop().unwrap();
    other.claim = "other-claim".into();
    facts
        .resources
        .subscription_reservations
        .push(reserve(other.r#ref.clone(), 3));
    facts.jobs.push(other);
    assert!(!derived_actions(&facts)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == ready.stage)));
}

#[test]
fn launched_job_reservation_remains_counted() {
    let (mut facts, ready) = pending_ready_facts();
    facts.ledger.clear();
    facts
        .resources
        .reservation_quota_pct
        .insert(ready.persona, 3);
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
    let job = facts.jobs.last_mut().unwrap();
    job.state = JobState::Launched(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "nonce".into(),
    });
    job.stage = "other-stage".into();
    let reference = job.r#ref.clone();
    facts
        .resources
        .subscription_reservations
        .push(reserve(reference, 3));
    assert!(!derived_actions(&facts)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == ready.stage)));
    facts.resources.subscription_reservations.clear();
    assert!(derived_actions(&facts)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(r) if r.stage == ready.stage)));
}

proptest::proptest! {
    #[test]
    fn own_reservation_does_not_change_actions(r in 0u8..=100, q in 0u8..=20, other in 0u8..=30) {
        let (mut facts, ready) = pending_ready_facts();
        facts.resources.subscriptions[0].weekly_remaining_pct = Some(r);
        facts.resources.reservation_quota_pct.insert(ready.persona, q);
        let own = facts.jobs.last().unwrap().r#ref.clone();
        facts.resources.subscription_reservations.push(reserve(JobRef { job: JobId::from("other"), attempt: 1 }, other));
        let without = derived_actions(&facts);
        facts.resources.subscription_reservations.push(reserve(own, q));
        proptest::prop_assert_eq!(without, derived_actions(&facts));
    }
}

#[test]
fn builder_tier_trace_excludes_own_reservation() {
    use thala_domain::authorization::ApiFallback;
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    let (mut facts, ready) = pending_ready_facts();
    let high = model();
    let low = AgentModel {
        harness: "agy".into(),
        model: "low".into(),
    };
    let reviewer = AgentModel {
        harness: "pi".into(),
        model: "reviewer".into(),
    };
    facts.authorization.allowed_agent_models = vec![high.clone(), low.clone(), reviewer.clone()];
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "test".into(),
        entries: [
            (high.clone(), CapabilityTierKind::Tier3),
            (low, CapabilityTierKind::Tier1),
            (reviewer, CapabilityTierKind::Tier2),
        ]
        .into_iter()
        .map(|(agent_model, tier)| ModelCapabilityRecord {
            agent_model,
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "test".into(),
        })
        .collect(),
    });
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
    facts
        .resources
        .reservation_quota_pct
        .insert(ready.persona, 3);
    let trace = |facts: &thala_domain::facts::ClaimFacts| {
        let thala_domain::next_step::Derivation::Continue(step) =
            thala_domain::next_step::derive_next_step(
                facts,
                &facts_git_for_test(facts),
                &thala_domain::ports::DeterministicFallback,
            )
        else {
            panic!("expected step")
        };
        step.selection_traces
            .get(&ready.stage)
            .unwrap()
            .tier
            .clone()
            .unwrap()
    };
    let without = trace(&facts);
    assert_eq!(without.downgraded_from, Some(high));
    facts
        .resources
        .subscription_reservations
        .push(reserve(facts.jobs.last().unwrap().r#ref.clone(), 3));
    assert_eq!(trace(&facts), without);
}
