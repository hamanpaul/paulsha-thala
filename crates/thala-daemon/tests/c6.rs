#![cfg(feature = "test-support")]

mod common;

use common::monitor::{Fixture, RunningServer};
use thala_domain::projection::{MonitorError, MonitorQuery, MonitorReply};

#[test]
fn c6_corrupt_derived_view_row_isolated_to_that_claim() {
    let fixture = Fixture::new();
    let (healthy_claim, healthy_view) = fixture.seed_claim("monitor-healthy-claim");
    let _server: RunningServer = fixture.start_server();
    let connection = fixture.open_database();
    connection
        .execute(
            "UPDATE derived_views SET view_json = '{' WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
        )
        .expect("corrupt only one persisted monitor view");

    for (label, sql) in [
        (
            "malformed JSON",
            "UPDATE derived_views SET view_json = '{' WHERE claim_id = ?1",
        ),
        (
            "BLOB JSON column",
            "UPDATE derived_views SET view_json = x'7b' WHERE claim_id = ?1",
        ),
        (
            "invalid facts sequence type",
            "UPDATE derived_views SET facts_seq = 'not-a-number' WHERE claim_id = ?1",
        ),
        (
            "invalid derived time type",
            "UPDATE derived_views SET derived_unix = x'01' WHERE claim_id = ?1",
        ),
    ] {
        connection
            .execute(sql, [fixture.claim.as_ref()])
            .unwrap_or_else(|error| panic!("inject {label}: {error}"));
        assert!(
            matches!(
                fixture.request(MonitorQuery::NextStep {
                    claim: fixture.claim.clone()
                }),
                MonitorReply::Error(MonitorError::ViewUnavailable { claim, .. }) if claim == fixture.claim
            ),
            "{label} must be isolated to its claim"
        );
        assert!(
            matches!(
                fixture.request(MonitorQuery::DecisionQueue),
                MonitorReply::DecisionQueue(questions)
                    if questions.len() == healthy_view.questions.len()
            ),
            "DecisionQueue must skip the {label} row"
        );
        assert!(
            matches!(
                fixture.request(MonitorQuery::Status { claim: None }),
                MonitorReply::Status(status)
                    if status.claims.len() == 1 && status.claims[0].claim == healthy_claim
            ),
            "Status must skip the {label} row"
        );
        thala_store::write::persist_derived_view(&connection, &fixture.view)
            .expect("simulate the next Core tick repairing its cached view");
    }

    let mut mismatched_identity = healthy_view.clone();
    mismatched_identity.claim = healthy_claim.clone();
    connection
        .execute(
            "UPDATE derived_views SET view_json = ?1 WHERE claim_id = ?2",
            rusqlite::params![
                serde_json::to_string(&mismatched_identity).expect("serialize mismatched view"),
                fixture.claim.as_ref()
            ],
        )
        .expect("inject a valid JSON row with a mismatched claim identity");
    assert!(matches!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::Error(MonitorError::ViewUnavailable { claim, .. }) if claim == fixture.claim
    ));
    assert!(matches!(
        fixture.request(MonitorQuery::Status { claim: None }),
        MonitorReply::Status(status)
            if status.claims.len() == 1 && status.claims[0].claim == healthy_claim
    ));
    thala_store::write::persist_derived_view(&connection, &fixture.view)
        .expect("simulate the next Core tick repairing its cached view");
    assert_eq!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::NextStep(fixture.view.clone())
    );
}
