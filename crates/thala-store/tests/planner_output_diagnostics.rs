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
