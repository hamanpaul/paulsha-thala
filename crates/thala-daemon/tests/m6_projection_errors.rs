#![cfg(feature = "test-support")]

mod common;

#[test]
fn projection_errors_round_trip_and_old_views_remain_readable() {
    let fixture = common::monitor::Fixture::new();
    let mut json = serde_json::to_value(&fixture.view.rendered).unwrap();
    assert!(json.get("projection_errors").is_none());
    let old: thala_domain::projection::NextStepView = serde_json::from_value(json.clone()).unwrap();
    assert!(old.projection_errors.is_none());
    json["projection_errors"] = serde_json::json!([{ "code": "facts_unavailable", "job": null, "cause_code": null, "detail": "狀態資料無法載入，見 doctor" }]);
    let view: thala_domain::projection::NextStepView =
        serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(view).unwrap(), json);
}

#[test]
fn monitor_forwards_projection_errors() {
    use thala_domain::projection::{MonitorQuery, MonitorReply, ProjectionError};
    let fixture = common::monitor::Fixture::new();
    let mut view = fixture.view.clone();
    view.rendered.projection_errors = Some(vec![ProjectionError {
        code: "planner_adoption_failed".into(),
        job: Some(fixture.job.clone()),
        cause_code: Some("parse_failed".into()),
        detail: "planner plan 採納失敗".into(),
    }]);
    thala_store::write::persist_derived_view(&fixture.open_database(), &view).unwrap();
    let _server = fixture.start_server();
    assert!(
        matches!(fixture.request(MonitorQuery::NextStep { claim: fixture.claim.clone() }), MonitorReply::NextStep(actual) if actual.rendered.projection_errors == view.rendered.projection_errors)
    );
    assert!(
        matches!(fixture.request(MonitorQuery::Status { claim: None }), MonitorReply::Status(status) if status.claims.iter().any(|claim| claim.rendered.projection_errors == view.rendered.projection_errors))
    );
}

#[test]
fn facts_load_failure_records_error() {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let facts = ClaimFactsBuilder::new("projection-broken-facts").build();
    let claim = facts.claim.id.clone();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    connection
        .execute_batch("DROP TRIGGER authorization_immutable;")
        .unwrap();
    connection
        .execute(
            "UPDATE authorization SET content_json = '{' WHERE claim_id = ?1 AND version = 1",
            [claim.as_ref()],
        )
        .unwrap();
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, "projection-error-test").unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let view = loop {
        if let Some(view) = thala_store::facts::load_derived_view(&connection, &claim).unwrap() {
            break view;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    let errors = view.rendered.projection_errors.unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, "facts_unavailable");
    assert!(format!("{:?}", view.rendered.blocked_reasons).contains("狀態資料無法載入，見 doctor"));
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}
