//! An older refresh completion must not clear a newer manual request.

use thala_domain::release::RefreshKind;
use thala_store::connection::open_in_memory;
use thala_store::write::record_refresh_freshness;

#[test]
fn completion_without_a_start_stamp_keeps_a_new_manual_request() {
    let connection = open_in_memory().unwrap();
    record_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        200,
        Some("manual agent refresh requested"),
    )
    .unwrap();
    for error in [None, Some("agent discovery running")] {
        thala_store::write::complete_refresh_freshness_without_start(
            &connection,
            RefreshKind::AgentDiscovery,
            250,
            error,
        )
        .unwrap();
        let (started, error): (i64, String) = connection.query_row(
            "SELECT last_started_unix,last_error FROM refresh_freshness WHERE kind='agent_discovery'", [],
            |row| Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert_eq!(started, 200);
        assert_eq!(error, "manual agent refresh requested");
    }
}

#[test]
fn older_refresh_completion_keeps_a_newer_request() {
    let connection = open_in_memory().unwrap();
    record_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        200,
        Some("manual agent refresh requested"),
    )
    .unwrap();
    record_refresh_freshness(&connection, RefreshKind::AgentDiscovery, 100, None).unwrap();
    let (started, error): (i64, Option<String>) = connection
        .query_row(
            "SELECT last_started_unix, last_error FROM refresh_freshness WHERE kind = 'agent_discovery'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(started, 200);
    assert_eq!(error.as_deref(), Some("manual agent refresh requested"));
    record_refresh_freshness(&connection, RefreshKind::AgentDiscovery, 200, None).unwrap();
    let error: Option<String> = connection
        .query_row(
            "SELECT last_error FROM refresh_freshness WHERE kind = 'agent_discovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(error.is_none());
}

#[test]
fn older_completion_keeps_a_newer_manual_request_in_the_same_statement() {
    let connection = open_in_memory().unwrap();
    record_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        100,
        Some("agent discovery running"),
    )
    .unwrap();
    record_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        200,
        Some("manual agent refresh requested"),
    )
    .unwrap();
    thala_store::write::complete_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        100,
        250,
        Some("agent discovery running"),
    )
    .unwrap();
    thala_store::write::complete_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        100,
        260,
        None,
    )
    .unwrap();
    let (started, error): (i64, Option<String>) = connection
        .query_row(
            "SELECT last_started_unix, last_error FROM refresh_freshness WHERE kind = 'agent_discovery'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(started, 200);
    assert_eq!(error.as_deref(), Some("manual agent refresh requested"));
    record_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        200,
        Some("agent discovery running"),
    )
    .unwrap();
    thala_store::write::complete_refresh_freshness(
        &connection,
        RefreshKind::AgentDiscovery,
        200,
        260,
        None,
    )
    .unwrap();
    let error: Option<String> = connection
        .query_row(
            "SELECT last_error FROM refresh_freshness WHERE kind = 'agent_discovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(error.is_none());
}
