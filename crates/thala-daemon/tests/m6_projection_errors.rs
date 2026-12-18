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
