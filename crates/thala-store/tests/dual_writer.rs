use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use thala_domain::job::RuntimeInstanceSource;
use thala_domain::projection::{events_page_is_gapless, MonitorCursor};
use thala_store::connection::{open_path, Connection};
use thala_store::facts::events_after;
use thala_store::write::{insert_notification, record_runtime_instance};

#[test]
fn s5_dual_writer_stress_no_busy_error() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("dual-writer.db");
    drop(open_path(&path).expect("create state database"));
    let core = open_path(&path).expect("open Core connection");
    let daemon = open_path(&path).expect("open daemon connection");

    let core_writer = thread::spawn(move || write_core_hints(core));
    let daemon_writer = thread::spawn(move || write_daemon_instances(daemon));
    core_writer.join().expect("Core writer thread");
    daemon_writer.join().expect("daemon writer thread");

    let verification = open_path(&path).expect("reopen state database");
    let counts: (i64, i64, i64) = verification
        .query_row(
            "SELECT (SELECT count(*) FROM notifications),
                    (SELECT count(*) FROM runtime_instances),
                    (SELECT count(*) FROM sequence WHERE name = 'facts')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read persisted counts");
    assert_eq!(counts.0, 2_000);
    assert_eq!(counts.1, 1_000);
    assert!(counts.2 > 0);
}

#[test]
fn s15_2_cursor_replay_has_no_gap_under_concurrent_writes() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("concurrent-replay.db");
    drop(open_path(&path).expect("create state database"));
    let core = open_path(&path).expect("open Core connection");
    let daemon = open_path(&path).expect("open daemon connection");
    let consumer_connection = open_path(&path).expect("open consumer connection");
    let finished = Arc::new(AtomicBool::new(false));
    let reader_finished = Arc::clone(&finished);
    let reader = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut cursor = MonitorCursor(0);
        let mut events = Vec::with_capacity(2_000);
        while events.len() < 2_000 {
            let (page, next) =
                events_after(&consumer_connection, cursor, 73).expect("replay event page");
            assert!(events_page_is_gapless(cursor, &page));
            if !page.is_empty() {
                cursor = next;
                events.extend(page);
                continue;
            }
            assert!(
                Instant::now() < deadline,
                "consumer timed out before replaying all committed notifications"
            );
            if reader_finished.load(Ordering::Acquire) {
                thread::yield_now();
            }
        }
        assert_eq!(cursor, MonitorCursor(2_000));
        events
    });

    let core_writer = thread::spawn(move || write_core_hints(core));
    let daemon_writer = thread::spawn(move || write_daemon_instances(daemon));
    core_writer.join().expect("Core writer thread");
    daemon_writer.join().expect("daemon writer thread");
    finished.store(true, Ordering::Release);
    let events = reader.join().expect("consumer thread");
    assert_eq!(events.len(), 2_000);
    assert_eq!(events.first().unwrap().cursor, MonitorCursor(1));
    assert_eq!(events.last().unwrap().cursor, MonitorCursor(2_000));
}

fn write_core_hints(connection: Connection) {
    for _ in 0..1_000 {
        insert_notification(&connection, None, "next_step_changed").expect("Core hint transaction");
    }
}

fn write_daemon_instances(connection: Connection) {
    for index in 0..1_000_u64 {
        record_runtime_instance(
            &connection,
            RuntimeInstanceSource::Injected,
            &format!("dual-writer-{index}"),
            index,
        )
        .expect("daemon runtime transaction");
    }
}
