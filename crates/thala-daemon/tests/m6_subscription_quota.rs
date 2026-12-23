#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::Fixture;
use thala_domain::projection::{MonitorQuery, MonitorReply, RuntimeStatusView};

#[test]
fn monitor_quota_views_and_old_client_compatibility() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let MonitorReply::RuntimeStatus(runtime) = fixture.request(MonitorQuery::RuntimeStatus) else {
        panic!("runtime")
    };
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status { claim: None }) else {
        panic!("status")
    };
    assert_eq!(
        runtime.subscription_quotas,
        status.runtime.subscription_quotas
    );
    assert_eq!(runtime.subscription_quotas.len(), 4);
    let mut json = serde_json::to_value(&runtime).unwrap();
    for quota in json["subscription_quotas"].as_array().unwrap() {
        assert_eq!(quota.as_object().unwrap().len(), 6);
        assert!(quota["weekly_remaining_pct"].is_null());
    }
    json.as_object_mut().unwrap().remove("subscription_quotas");
    let old: RuntimeStatusView = serde_json::from_value(json).unwrap();
    assert!(serde_json::to_value(old)
        .unwrap()
        .get("subscription_quotas")
        .is_none());
}
