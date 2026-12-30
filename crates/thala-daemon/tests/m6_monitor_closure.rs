#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::Fixture;
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::ids::{CommitId, DecisionId, NonEmptyString, OperationId, ShipCandidateId};
use thala_domain::projection::{ClaimStatusView, MonitorQuery, MonitorReply};

fn status(fixture: &Fixture) -> serde_json::Value {
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status {
        claim: Some(fixture.claim.clone()),
    }) else {
        panic!("status reply")
    };
    serde_json::to_value(&status.claims[0]).unwrap()
}

#[test]
fn closure_authority_and_backward_compatibility() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let open = status(&fixture);
    assert!(open.get("closure").is_none());
    assert!(open.get("closure_unix").is_none());
    let _: ClaimStatusView = serde_json::from_value(open).unwrap();
    let done = Closure::Done(DoneRecord {
        ship_candidate: ShipCandidateId::from("ship"),
        merge_operation: OperationId::from("merge"),
        merge_commit: CommitId::from("commit"),
        closing_operations: vec![OperationId::from("close")],
    });
    let db = fixture.open_database();
    thala_store::write::close_claim_with_retention(&db, &fixture.claim, &done, 1234, 60).unwrap();
    let closed = status(&fixture);
    assert_eq!(closed["closure"], serde_json::to_value(&done).unwrap());
    assert_eq!(closed["closure_unix"], 1234);
    db.execute(
        "UPDATE claims SET closure_unix = NULL WHERE claim_id = ?1",
        [fixture.claim.as_ref()],
    )
    .unwrap();
    let no_time = status(&fixture);
    assert_eq!(no_time["closure"], serde_json::to_value(done).unwrap());
    assert!(no_time.get("closure_unix").is_none());
}

#[test]
fn reject_and_cancel_are_visible_even_when_view_is_open() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let db = fixture.open_database();
    let reject = Closure::Reject {
        reason: NonEmptyString::new("declined").unwrap(),
        decided_by: DecisionId::from("decision"),
    };
    thala_store::write::close_claim(&db, &fixture.claim, &reject, 2345, 60).unwrap();
    let closed = status(&fixture);
    assert_eq!(closed["closure"], serde_json::to_value(reject).unwrap());
    assert_eq!(closed["closure_unix"], 2345);
    let (claim, _) = fixture.seed_claim("cancelled");
    thala_store::write::cancel_claim(&db, &claim, "cancelled", 3456, 60).unwrap();
    let MonitorReply::Status(reply) = fixture.request(MonitorQuery::Status { claim: Some(claim) })
    else {
        panic!("status reply")
    };
    let value = serde_json::to_value(&reply.claims[0]).unwrap();
    assert_eq!(value["closed"], true);
    assert_eq!(value["view_stale"], false);
    assert_eq!(value["closure"]["reject"]["reason"], "cancelled");
    assert!(value["closure"]["reject"]["decided_by"]
        .as_str()
        .unwrap()
        .starts_with("cancel-"));
    assert_eq!(value["closure_unix"], 3456);
}
