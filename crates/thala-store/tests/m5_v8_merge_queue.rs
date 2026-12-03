use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::ids::{ClaimId, CommitId, OperationId, ShipCandidateId};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

#[test]
fn m5_v8_cancel_removes_closed_claim_from_merge_queue() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::scenario_b()).unwrap();
    let closed = ClaimId::from("claim-a");

    let before = queued_claims(&connection);
    assert_eq!(before, ["claim-a", "claim-b"]);

    thala_store::write::cancel_claim(
        &connection,
        &closed,
        "merge queue cancel regression",
        100,
        60,
    )
    .unwrap();

    assert_eq!(queued_claims(&connection), ["claim-b"]);
    let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(persisted.merge_queue.position, Some(0));
    assert!(persisted.merge_queue.is_head);
}

#[test]
fn m5_v8_done_close_removes_closed_claim_from_merge_queue() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &ClaimFactsBuilder::scenario_b()).unwrap();

    thala_store::write::close_claim(
        &connection,
        &ClaimId::from("claim-a"),
        &Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId::from("m5-v8-ship"),
            merge_operation: OperationId::from("m5-v8-merge"),
            merge_commit: CommitId::from("m5-v8-merge-commit"),
            closing_operations: Vec::new(),
        }),
        101,
        60,
    )
    .unwrap();

    assert_eq!(queued_claims(&connection), ["claim-b"]);
}

fn queued_claims(connection: &rusqlite::Connection) -> Vec<String> {
    connection
        .prepare("SELECT claim_id FROM merge_queue ORDER BY ready_seq")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}
