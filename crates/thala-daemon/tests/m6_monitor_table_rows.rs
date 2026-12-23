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
        table: "jobs".into(),
        filter: Default::default(),
        before: None,
        limit: 10,
    }) else {
        panic!("rows reply");
    };
    assert_eq!(page.table, "jobs");
}

#[test]
fn pages_filters_and_omitted_values() {
    use serde_json::json;
    use thala_domain::projection::MonitorError;
    let fixture = Fixture::new();
    let db = fixture.open_database();
    db.execute_batch("CREATE TABLE synthetic (category, attempt, body); INSERT INTO synthetic VALUES ('a', 1, NULL), ('a', 2, x'ff'), ('b', 2, CAST(x'ff41' AS TEXT));").unwrap();
    for _ in 0..250 {
        db.execute("INSERT INTO synthetic VALUES ('page', 1, NULL)", [])
            .unwrap();
    }
    let _server = fixture.start_server();
    let query = |filter, before, limit| {
        fixture.request(MonitorQuery::TableRows {
            table: "synthetic".into(),
            filter,
            before,
            limit,
        })
    };
    let mut before = None;
    let mut ids = Vec::new();
    for expected in [100, 100, 50] {
        let MonitorReply::TableRows(page) = query(
            [(String::from("category"), json!("page"))].into(),
            before,
            1000,
        ) else {
            panic!("page")
        };
        assert_eq!(page.rows.len(), expected);
        ids.extend(page.rows.iter().map(|row| row.rowid));
        before = page.next;
    }
    assert!(before.is_none());
    let MonitorReply::TableRows(exact) = query(
        [(String::from("category"), json!("page"))].into(),
        Some(ids[149]),
        100,
    ) else {
        panic!("exact page")
    };
    assert_eq!(exact.rows.len(), 100);
    assert!(exact.next.is_none());
    assert!(ids.windows(2).all(|pair| pair[0] == pair[1] + 1));
    let MonitorReply::TableRows(page) = query(
        [
            (String::from("category"), json!("a")),
            (String::from("attempt"), json!(2)),
        ]
        .into(),
        None,
        100,
    ) else {
        panic!("filter")
    };
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].omitted, ["body"]);
    assert!(page.rows[0].values[2].is_null());
    let MonitorReply::TableRows(page) =
        query([(String::from("category"), json!("b"))].into(), None, 100)
    else {
        panic!("utf8")
    };
    assert_eq!(page.rows[0].omitted, ["body"]);
    assert!(page.rows[0].values[2].is_null());
    let MonitorReply::TableRows(page) = query(Default::default(), None, 0) else {
        panic!("empty")
    };
    assert!(page.rows.is_empty() && page.next.is_none());
    assert!(matches!(
        query([(String::from("body"), json!(false))].into(), None, 1),
        MonitorReply::Error(MonitorError::Malformed)
    ));
    assert!(matches!(
        query([(String::from("BODY"), json!(null))].into(), None, 1),
        MonitorReply::Error(MonitorError::NotFound)
    ));
}

#[test]
fn complete_schema_and_secret_are_checked_over_monitor() {
    use common::monitor::RawMonitorClient;
    use std::time::Duration;
    use thala_domain::projection::MonitorError;
    let fixture = Fixture::new();
    let db = fixture.open_database();
    db.execute(
        "INSERT INTO volume_identity VALUES (1, 'synthetic-secret-value', 123)",
        [],
    )
    .unwrap();
    let mut statement = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap();
    let names: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let _server = fixture.start_server();
    let MonitorReply::Tables(tables) = fixture.request(MonitorQuery::Tables) else {
        panic!("tables")
    };
    assert_eq!(
        tables.iter().map(|t| &t.name).collect::<Vec<_>>(),
        names.iter().collect::<Vec<_>>()
    );
    for table in &tables {
        let quoted = table.name.replace('"', "\"\"");
        let count: i64 = db
            .query_row(&format!("SELECT count(*) FROM \"{quoted}\""), [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(table.rows as i64, count, "{}", table.name);
        let MonitorReply::TableRows(page) = fixture.request(MonitorQuery::TableRows {
            table: table.name.clone(),
            filter: Default::default(),
            before: None,
            limit: 100,
        }) else {
            panic!("{}", table.name)
        };
        assert_eq!(page.columns, table.columns);
    }
    let mut client = RawMonitorClient::connect(&fixture.runtime.paths.monitor_endpoint).unwrap();
    for query in [
        serde_json::json!({"query":"tables"}),
        serde_json::json!({"query":"table_rows","table":"volume_identity","limit":10}),
    ] {
        let request = serde_json::json!({"protocol":3,"query":query});
        client.write_all(format!("{request}\n").as_bytes()).unwrap();
        let bytes = client.read_line(Duration::from_secs(5)).unwrap();
        assert!(!bytes
            .windows(b"synthetic-secret-value".len())
            .any(|w| w == b"synthetic-secret-value"));
        if query["query"] == "table_rows" {
            let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                reply["table_rows"]["rows"][0]["omitted"],
                serde_json::json!(["volume_set_key"])
            );
        }
    }
    assert!(matches!(
        fixture.request(MonitorQuery::TableRows {
            table: "volume_identity".into(),
            filter: [(
                "volume_set_key".into(),
                serde_json::json!("synthetic-secret-value")
            )]
            .into(),
            before: None,
            limit: 1
        }),
        MonitorReply::Error(MonitorError::NotFound)
    ));
}

#[test]
fn raw_requests_reject_invalid_inputs_and_keep_connection() {
    use common::monitor::RawMonitorClient;
    use serde_json::{json, Value};
    use std::time::Duration;
    let fixture = Fixture::new();
    let db = fixture.open_database();
    db.execute_batch("CREATE TABLE sample (job, attempt, body); INSERT INTO sample VALUES ('j',1,NULL),('j',2,'x'),('j',3,NULL);").unwrap();
    let _server = fixture.start_server();
    let mut client = RawMonitorClient::connect(&fixture.runtime.paths.monitor_endpoint).unwrap();
    let mut send = |query: Value| -> Value {
        client
            .write_all(format!("{}\n", json!({"protocol":3,"query":query})).as_bytes())
            .unwrap();
        serde_json::from_slice(&client.read_line(Duration::from_secs(5)).unwrap()).unwrap()
    };
    let page = send(json!({"query":"table_rows","table":"sample","limit":10}));
    assert_eq!(
        page,
        json!({"table_rows":{"table":"sample","columns":["job","attempt","body"],"rows":[{"rowid":3,"values":["j",3,null]},{"rowid":2,"values":["j",2,"x"]},{"rowid":1,"values":["j",1,null]}]}})
    );
    let selected = send(
        json!({"query":"table_rows","table":"sample","filter":{"job":"j","attempt":2},"limit":10}),
    );
    assert_eq!(selected["table_rows"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(selected["table_rows"]["rows"][0]["rowid"], 2);
    for table in [
        "missing",
        "Sample",
        "sqlite_master",
        "sample\"; DROP TABLE sample;--",
    ] {
        assert_eq!(
            send(json!({"query":"table_rows","table":table,"limit":1})),
            json!({"error":"not_found"})
        );
    }
    for column in ["missing", "JOB", "job\"; DROP TABLE sample;--"] {
        assert_eq!(
            send(json!({"query":"table_rows","table":"sample","filter":{column:1},"limit":1})),
            json!({"error":"not_found"})
        );
    }
    for value in [
        json!(true),
        json!(1.5),
        json!([]),
        json!({}),
        json!(9223372036854775808_u64),
    ] {
        assert_eq!(
            send(json!({"query":"table_rows","table":"sample","filter":{"job":value},"limit":1})),
            json!({"error":"malformed"})
        );
    }
    assert_eq!(
        send(json!({"query":"table_rows","table":"sample","limit":1,"extra":1})),
        json!({"error":"malformed"})
    );
    let nulls =
        send(json!({"query":"table_rows","table":"sample","filter":{"body":null},"limit":1}));
    assert_eq!(nulls["table_rows"]["rows"][0]["rowid"], 3);
    assert_eq!(nulls["table_rows"]["next"], 3);
    let next = send(
        json!({"query":"table_rows","table":"sample","filter":{"body":null},"before":3,"limit":1}),
    );
    assert_eq!(next["table_rows"]["rows"][0]["rowid"], 1);
    assert!(next["table_rows"].get("next").is_none());
    assert_eq!(
        db.query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
}

#[test]
fn large_pages_and_oversized_escaped_row_make_progress() {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    let fixture = Fixture::new();
    let db = fixture.open_database();
    db.execute_batch("CREATE TABLE large_rows (body, other);")
        .unwrap();
    let medium = "m".repeat(1_500_000);
    for _ in 0..2 {
        db.execute("INSERT INTO large_rows VALUES (?1, 'ok')", [&medium])
            .unwrap();
    }
    let huge = "\n".repeat(2_200_000);
    db.execute("INSERT INTO large_rows VALUES (?1, 'ok')", [&huge])
        .unwrap();
    db.execute("INSERT INTO large_rows VALUES (?1, 'ok')", [&medium])
        .unwrap();
    let _server = fixture.start_server();
    let mut stream = UnixStream::connect(&fixture.runtime.paths.monitor_endpoint).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut before: Option<i64> = None;
    let mut ids = Vec::new();
    loop {
        let request = json!({"protocol":3,"query":{"query":"table_rows","table":"large_rows","before":before,"limit":100}});
        writeln!(stream, "{request}").unwrap();
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).unwrap();
        assert!(line.len() <= 4 * 1024 * 1024);
        let reply: Value = serde_json::from_slice(&line).unwrap();
        let page = &reply["table_rows"];
        let rows = page["rows"].as_array().unwrap();
        assert!(!rows.is_empty());
        for row in rows {
            let id = row["rowid"].as_i64().unwrap();
            ids.push(id);
            if id == 3 {
                assert_eq!(row["omitted"], json!(["body"]));
                assert!(row["values"][0].is_null());
            }
            assert_eq!(row["values"][1], "ok");
        }
        before = page.get("next").and_then(Value::as_i64);
        if before.is_none() {
            break;
        }
    }
    assert_eq!(ids, [4, 3, 2, 1]);
}
