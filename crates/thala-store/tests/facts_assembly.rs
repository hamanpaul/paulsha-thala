use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::git_operation::{GitOperation, GitOperationKind};
use thala_domain::ids::{BudgetId, LedgerEntryId, OperationId, ReservationId, Seq};
use thala_domain::next_step::derive_next_step;
use thala_domain::ports::DeterministicFallback;
use thala_domain::snapshot::SnapshotKind;
use thala_store::connection::{open_in_memory, StoreError};
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{
    assert_both_paths, facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder,
};

fn assert_materialized_facts(facts: thala_domain::facts::ClaimFacts) {
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.observed_seq, facts.observed_seq);
    assert_eq!(loaded.spec_latest_version, facts.spec_latest_version);
    assert_eq!(
        loaded.authorization_latest_version,
        facts.authorization_latest_version
    );
    assert_eq!(loaded.latest_authorization, facts.latest_authorization);
    assert_eq!(loaded.children, facts.children);
    assert_eq!(loaded.merge_queue, facts.merge_queue);
    assert_eq!(
        loaded.resources.subscriptions,
        facts.resources.subscriptions
    );
    assert_eq!(
        loaded.resources.api_budget_remaining,
        facts.resources.api_budget_remaining
    );
    assert_eq!(
        loaded.resources.running_jobs_global,
        facts.resources.running_jobs_global
    );
    assert_eq!(
        loaded.resources.running_jobs_per_subscription,
        facts.resources.running_jobs_per_subscription
    );
    assert_eq!(
        loaded.resources.workspace_capacity,
        loaded
            .authorization
            .max_concurrent_jobs_global
            .saturating_sub(loaded.resources.running_jobs_global)
    );
    assert_eq!(loaded.jobs, facts.jobs);
    assert_eq!(loaded.evidence, facts.evidence);
    assert_eq!(loaded.ledger, facts.ledger);
    assert_eq!(loaded.git_operations, facts.git_operations);

    let git = facts_git_for_test(&loaded);
    let store_derivation = derive_next_step(&loaded, &git, &DeterministicFallback);
    let testkit_derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert_eq!(store_derivation, testkit_derivation);
}

#[test]
fn store_assembles_claim_facts_for_scenarios_a_b_and_c() {
    let a = ClaimFactsBuilder::scenario_a();
    let b = ClaimFactsBuilder::scenario_b();
    let mut c = ClaimFactsBuilder::scenario_c();
    c.budgets.push(
        Budget::new(
            BudgetId::from("facts-assembly-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(c.claim.id.clone()),
            Units(40),
        )
        .unwrap(),
    );
    c.ledger.push(LedgerEntry {
        id: LedgerEntryId::from("facts-assembly-estimate"),
        budget: BudgetId::from("facts-assembly-budget"),
        reservation: ReservationId::from("facts-assembly-reservation"),
        kind: LedgerKind::Estimate,
        amount: Units(12),
        job: None,
        settlement_key: None,
        seq: Seq(98),
    });
    c.git_operations.push(GitOperation {
        id: OperationId::from("facts-assembly-git-operation"),
        claim: c.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(99),
        result: None,
    });
    for facts in [a, b, c] {
        assert_materialized_facts(facts);
    }
}

#[test]
fn store_loads_latest_authorization_content_and_version() {
    let mut facts = ClaimFactsBuilder::t0();
    let mut latest = facts.authorization.clone();
    latest.version = 2;
    latest.max_concurrent_jobs_global = 3;
    facts.authorization_latest_version = 2;
    facts.latest_authorization = Some(latest.clone());
    let connection = open_in_memory().unwrap();
    let expected = write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.authorization_latest_version, 2);
    assert_eq!(loaded.latest_authorization, Some(latest));
    assert_eq!(loaded.observed_seq, expected.observed_seq);
}

#[test]
fn missing_target_tip_snapshot_is_an_explicit_store_error() {
    let mut facts = ClaimFactsBuilder::t0();
    facts.snapshots.remove(&SnapshotKind::GitTargetTip);
    let connection = open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let error = load_claim_facts(&connection, &facts.claim.id).unwrap_err();
    assert!(matches!(
        error,
        StoreError::InvalidData(message) if message.contains("GitTargetTip")
    ));
}
