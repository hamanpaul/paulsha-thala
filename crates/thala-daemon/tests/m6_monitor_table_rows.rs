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

#[test]
fn pages_filters_and_omitted_values() {
    use serde_json::json;
    use thala_domain::projection::MonitorError;
    let fixture = Fixture::new();
    let db = fixture.open_database();
    db.execute_batch("CREATE TABLE synthetic (category, attempt, body); INSERT INTO synthetic VALUES ('a', 1, NULL), ('a', 2, x'ff'), ('b', 2, CAST(x'ff41' AS TEXT));").unwrap();
    for _ in 0..250 { db.execute("INSERT INTO synthetic VALUES ('page', 1, NULL)", []).unwrap(); }
    let _server = fixture.start_server();
    let query = |filter, before, limit| fixture.request(MonitorQuery::TableRows { table: "synthetic".into(), filter, before, limit });
    let mut before = None;
    let mut ids = Vec::new();
    for expected in [100, 100, 50] {
        let MonitorReply::TableRows(page) = query([(String::from("category"), json!("page"))].into(), before, 1000) else { panic!("page") };
        assert_eq!(page.rows.len(), expected);
        ids.extend(page.rows.iter().map(|row| row.rowid));
        before = page.next;
    }
    assert!(before.is_none());
    assert!(ids.windows(2).all(|pair| pair[0] == pair[1] + 1));
    let MonitorReply::TableRows(page) = query([(String::from("category"), json!("a")), (String::from("attempt"), json!(2))].into(), None, 100) else { panic!("filter") };
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].omitted, ["body"]);
    let MonitorReply::TableRows(page) = query([(String::from("category"), json!("b"))].into(), None, 100) else { panic!("utf8") };
    assert_eq!(page.rows[0].omitted, ["body"]);
    let MonitorReply::TableRows(page) = query(Default::default(), None, 0) else { panic!("empty") };
    assert!(page.rows.is_empty() && page.next.is_none());
    assert!(matches!(query([(String::from("body"), json!(false))].into(), None, 1), MonitorReply::Error(MonitorError::Malformed)));
    assert!(matches!(query([(String::from("BODY"), json!(null))].into(), None, 1), MonitorReply::Error(MonitorError::NotFound)));
}
