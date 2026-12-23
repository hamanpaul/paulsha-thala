#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::Fixture;
use thala_domain::projection::{MonitorQuery, MonitorReply};

#[test]
fn tables_and_rows_are_available() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let MonitorReply::Tables(tables) = fixture.request(MonitorQuery::Tables) else {
        panic!("tables reply");
    };
    assert!(tables.iter().any(|table| table.name == "jobs"));
    let MonitorReply::TableRows(page) = fixture.request(MonitorQuery::TableRows {
        table: "jobs".into(), filter: Default::default(), before: None, limit: 10,
    }) else { panic!("rows reply"); };
    assert_eq!(page.table, "jobs");
}
