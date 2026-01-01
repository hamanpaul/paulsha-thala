#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::{monitor_request, runtime_db, Fixture};
use thala_domain::digest::Digest;
use thala_domain::projection::{
    MonitorError, MonitorProtocolVersion, MonitorQuery, MonitorReply, RuntimeStatusView,
};
use thala_domain::release::VolumeSetKey;

fn identity(fixture: &Fixture, key: &str) -> String {
    let connection = thala_store::connection::open_path(runtime_db(&fixture.runtime)).unwrap();
    thala_store::write::record_volume_identity(&connection, &VolumeSetKey(key.to_owned()), 42)
        .unwrap();
    Digest::of(&("thala-db-identity-v1", key, 42_u64)).to_string()[..32].to_owned()
}

#[test]
fn monitor_identity_and_protocol_contract() {
    let fixture = Fixture::new();
    let key = "0123456789abcdef0123456789abcdef";
    let expected = identity(&fixture, key);
    let _server = fixture.start_server();
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status { claim: None }) else {
        panic!("status")
    };
    let MonitorReply::RuntimeStatus(runtime) = fixture.request(MonitorQuery::RuntimeStatus) else {
        panic!("runtime status")
    };
    assert_eq!(runtime.db_identity.as_deref(), Some(expected.as_str()));
    assert_eq!(status.runtime.db_identity, runtime.db_identity);
    assert!(!serde_json::to_string(&runtime).unwrap().contains(key));
    let ready = std::path::Path::new(&fixture.runtime.paths.state_dir).join("daemon-ready.json");
    std::fs::write(ready, r#"{"runtime_instance_id":"another-runtime"}"#).unwrap();
    let MonitorReply::RuntimeStatus(changed) = fixture.request(MonitorQuery::RuntimeStatus) else {
        panic!("runtime status")
    };
    assert_eq!(
        changed.runtime_instance_id.as_deref(),
        Some("another-runtime")
    );
    assert_eq!(changed.db_identity, runtime.db_identity);
    let reply = thala_daemon::monitor::client::request(
        &fixture.runtime.paths.monitor_endpoint,
        &monitor_request(MonitorQuery::RuntimeStatus, 2),
    )
    .unwrap();
    assert_eq!(
        reply,
        MonitorReply::Error(MonitorError::ProtocolMismatch {
            supported: MonitorProtocolVersion(3)
        })
    );
    let other = Fixture::new();
    assert_ne!(
        expected,
        identity(&other, "abcdef0123456789abcdef0123456789")
    );
}

#[test]
fn absent_identity_is_omitted_and_old_json_is_accepted() {
    let fixture = Fixture::new();
    let connection = thala_store::connection::open_path(runtime_db(&fixture.runtime)).unwrap();
    let status = thala_store::facts::load_runtime_status(&connection, 42).unwrap();
    let json = serde_json::to_value(&status).unwrap();
    assert!(json.get("db_identity").is_none());
    let decoded: RuntimeStatusView = serde_json::from_value(json).unwrap();
    assert_eq!(decoded.db_identity, None);
}
