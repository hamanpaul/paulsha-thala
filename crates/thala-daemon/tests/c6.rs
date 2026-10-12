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

#[test]
fn c6_one_claim_facts_error_does_not_stop_tick() {
    use std::path::Path;
    use std::thread;
    use std::time::Duration;
    use thala_domain::ids::Seq;
    use thala_domain::snapshot::Snapshot;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let broken = ClaimFactsBuilder::new("c6-broken-facts").build();
    let mut healthy = ClaimFactsBuilder::new("c6-healthy-facts").build();
    healthy.snapshots = healthy
        .snapshots
        .iter()
        .map(|(kind, snapshot)| {
            (
                *kind,
                Snapshot::new(
                    *kind,
                    Seq(snapshot.observed_seq.0 + 100),
                    snapshot.body.clone(),
                )
                .expect("unique healthy-claim snapshot"),
            )
        })
        .collect();
    healthy.observed_seq = Seq(healthy.observed_seq.0 + 100);
    let broken_id = broken.claim.id.clone();
    let healthy_id = healthy.claim.id.clone();
    write_claim_facts_fixture(&connection, &broken).expect("persist broken-claim fixture");
    write_claim_facts_fixture(&connection, &healthy).expect("persist healthy-claim fixture");
    connection
        .execute_batch("DROP TRIGGER authorization_immutable;")
        .expect("allow controlled on-disk corruption in the fixture database");
    connection
        .execute(
            "UPDATE authorization SET content_json = '{' WHERE claim_id = ?1 AND version = 1",
            [broken_id.as_ref()],
        )
        .expect("inject one malformed authorization row");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-c6-facts-isolation")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before its first tick");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    while !tick_path.exists() {
        thread::sleep(Duration::from_millis(10));
    }

    let broken_view = thala_store::facts::load_derived_view(&connection, &broken_id)
        .expect("read blocked projection")
        .expect("bad claim still gets a projection");
    let healthy_view = thala_store::facts::load_derived_view(&connection, &healthy_id)
        .expect("read healthy projection")
        .expect("healthy claim continues in the same tick");
    assert_eq!(broken_view.rendered.actions.len(), 1);
    assert!(broken_view.rendered.actions[0].starts_with("目前受阻："));
    assert!(!healthy_view.rendered.actions.is_empty());

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}
