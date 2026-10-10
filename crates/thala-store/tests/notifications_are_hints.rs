use thala_domain::next_step::derive_next_step;
use thala_domain::ports::DeterministicFallback;
use thala_store::connection::open_in_memory;
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

#[test]
fn deleting_notifications_does_not_change_derived_next_step() {
    let facts = ClaimFactsBuilder::scenario_b();
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    thala_store::write::insert_notification(&connection, Some(&facts.claim.id), "snapshot_changed")
        .unwrap();

    let before_facts = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let before = derive_next_step(
        &before_facts,
        &facts_git_for_test(&before_facts),
        &DeterministicFallback,
    );
    connection.execute("DELETE FROM notifications", []).unwrap();
    let after_facts = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let after = derive_next_step(
        &after_facts,
        &facts_git_for_test(&after_facts),
        &DeterministicFallback,
    );

    assert_eq!(before_facts, after_facts);
    assert_eq!(before, after);
}
