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
