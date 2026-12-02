//! A live Core projection must be compared with runtime-aware facts from the same snapshot.
mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::job::JobIsolation;
use thala_domain::next_step::{derive_next_step, Derivation};
use thala_domain::ports::DeterministicFallback;
use thala_domain::projection::{derived_view_for, next_step_view};
use thala_testkit::builders::facts_git_for_test;

#[test]
fn m5_live_projection_snapshot_keeps_pending_launch_capacity() {
    let (connection, facts, budget) = seeded_m3(1);
    let dispatch = dispatch_record(&facts, &budget, "m5-projection-pending", 1);
    thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    assert!(thala_store::write::begin_launch(
        &connection,
        &dispatch.job.r#ref,
        JobIsolation::SameUidOptIn,
    )
    .unwrap());
    // Another claim's pending launch occupies the only slot. Plain facts count
    // only launched current jobs; the runtime loader also counts pending Ready.
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("m5-projection-target").build();
    facts.authorization.max_concurrent_jobs_global = 1;
    facts.authorization.max_concurrent_jobs_per_subscription = 1;
    for (offset, snapshot) in facts.snapshots.values_mut().enumerate() {
        *snapshot = thala_domain::snapshot::Snapshot::new(
            snapshot.kind,
            thala_domain::ids::Seq(10_000 + offset as u64),
            snapshot.body.clone(),
        )
        .unwrap();
    }
    facts.budgets.push(
        thala_domain::budget::Budget::new(
            "m5-projection-target-budget".into(),
            thala_domain::budget::BudgetScope::Claim,
            thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            thala_domain::budget::Units(100),
        )
        .unwrap(),
    );
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    let core_facts = thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
        &connection,
        &facts.claim.id,
        "m5-projection-runtime",
        10,
        21_600,
    )
    .unwrap();
    let derive = |facts: &thala_domain::facts::ClaimFacts| {
        let Derivation::Continue(step) =
            derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback)
        else {
            panic!("fixture must remain open");
        };
        let reconciled =
            thala_domain::job::reconcile_pending_ready(facts, step.actions(), step.actions());
        thala_domain::next_step::NextStep::new(
            reconciled.effective_actions[0].clone(),
            reconciled.effective_actions[1..].to_vec(),
            step.diagnostics,
            step.trace,
        )
    };
    let plain_facts = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(
        next_step_view(&derive(&plain_facts)).action_attempts,
        vec![Some(1)]
    );
    let core_step = derive(&core_facts);
    let view = derived_view_for(&core_step, &core_facts, &core_facts.workflow, 10);
    thala_store::write::persist_derived_view(&connection, &view).unwrap();
    let (_, Some(view), sampled) =
        thala_store::facts::load_claim_facts_with_derived_view_for_fixture(
            &connection,
            &facts.claim.id,
            Some(("m5-projection-runtime", 21_600)),
        )
        .unwrap()
    else {
        panic!("persisted view");
    };
    assert_eq!(core_step.actions().len(), 1);
    assert_eq!(view.rendered.action_attempts, vec![None]);
    assert_eq!(view.rendered, next_step_view(&derive(&sampled)));
    assert_eq!(sampled.resources.running_jobs_global, 1);
}
