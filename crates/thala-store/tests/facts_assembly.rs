use thala_domain::next_step::derive_next_step;
use thala_domain::ports::DeterministicFallback;
use thala_store::connection::open_in_memory;
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{assert_both_paths, ClaimFactsBuilder};

#[test]
fn facts_assembly_matches_testkit_derivation() {
    let facts = ClaimFactsBuilder::t0();
    let connection = open_in_memory().unwrap();
    thala_store::write::insert_claim_facts(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let git = thala_testkit::builders::facts_git_for_test(&loaded);
    let store_derivation = derive_next_step(&loaded, &git, &DeterministicFallback);
    let testkit_derivation = assert_both_paths(&facts, &DeterministicFallback);

    assert_eq!(store_derivation, testkit_derivation);
}
