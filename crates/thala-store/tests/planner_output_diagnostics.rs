use rusqlite::params;
use thala_store::connection;

#[test]
fn diagnostic_paths_are_checked_by_database() {
    let conn = connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    for (index, path) in ["", "/tasks/3/done", "/a~0b/~1"].iter().enumerate() {
        conn.execute("INSERT INTO planner_output_diagnostics(job_id,attempt,path,recorded_seq) VALUES (?1,1,?2,?3)", params![format!("job-{index}"), path, index as i64]).unwrap();
    }
    for path in [
        "tasks",
        "/bad space",
        "/bad\0hidden",
        "/bad\\name",
        "/bad~2",
        "/bad~",
        "/é",
        &format!("/{}", "a".repeat(256)),
    ] {
        assert!(conn.execute("INSERT INTO planner_output_diagnostics(job_id,attempt,path,recorded_seq) VALUES ('invalid',1,?1,100)", [path]).is_err(), "accepted {path:?}");
    }
}

#[test]
fn diagnostic_is_read_by_job_and_attempt() {
    let conn = connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    conn.execute(
        "INSERT INTO planner_output_diagnostics VALUES ('job-1', 1, '/tasks/3/done', 7)",
        [],
    )
    .unwrap();
    let job = thala_domain::job::JobRef {
        job: "job-1".into(),
        attempt: 1,
    };
    assert_eq!(
        thala_store::facts::planner_output_diagnostic(&conn, &job)
            .unwrap()
            .as_deref(),
        Some("/tasks/3/done")
    );
}

#[test]
fn version_six_upgrades_with_empty_diagnostics() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    thala_store::migrate::migrate_with(&mut conn, &thala_store::migrate::MIGRATIONS[..6], None)
        .unwrap();
    let facts = thala_testkit::builders::ClaimFactsBuilder::new("migration-claim")
        .accepted_candidate("tree", "base")
        .build();
    thala_testkit::builders::write_claim_facts_fixture(&conn, &facts).unwrap();
    fn results(conn: &rusqlite::Connection) -> Vec<(String, i64, i64, String)> {
        conn.prepare("SELECT job_id, attempt, result_seq, outcome FROM job_results ORDER BY job_id, attempt, result_seq")
            .unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap().collect::<Result<_, _>>().unwrap()
    }
    let before = results(&conn);
    assert!(!before.is_empty());
    thala_store::migrate::migrate(&mut conn).unwrap();
    assert_eq!(results(&conn), before);
    let count: i64 = conn
        .query_row("SELECT count(*) FROM planner_output_diagnostics", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(
        conn.pragma_query_value::<u32, _>(None, "user_version", |r| r.get(0))
            .unwrap(),
        thala_store::migrate::MIGRATIONS.last().unwrap().0
    );
}
