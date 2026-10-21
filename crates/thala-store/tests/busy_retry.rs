use std::thread;
use std::time::Duration;
use thala_domain::job::RuntimeInstanceSource;
use thala_store::connection::open_path;
use thala_store::write::{insert_notification, record_runtime_instance};

#[test]
fn busy_writer_retries_until_another_connection_releases_lock() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("busy-retry.db");
    drop(open_path(&path).expect("create state database"));

    let holder = open_path(&path).expect("open lock holder");
    let writer = open_path(&path).expect("open writer");
    writer
        .busy_timeout(Duration::from_millis(20))
        .expect("set short SQLite busy timeout");
    holder
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold the SQLite write lock");

    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        holder
            .execute_batch("COMMIT")
            .expect("release the SQLite write lock");
    });

    insert_notification(&writer, None, "next_step_changed")
        .expect("writer retries after lock is released");
    releaser.join().expect("lock releaser thread");

    let verification = open_path(&path).expect("reopen state database");
    let count: i64 = verification
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .expect("read persisted notification count");
    assert_eq!(count, 1);
}

#[test]
fn daemon_runtime_write_retries_under_injected_lock_contention() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("busy-runtime-retry.db");
    drop(open_path(&path).expect("create state database"));

    let holder = open_path(&path).expect("open lock holder");
    let daemon = open_path(&path).expect("open daemon connection");
    // 關閉 SQLite 內建的 busy 等待，讓 BEGIN IMMEDIATE 的失敗完全由 helper 的重試迴圈處理。
    daemon
        .busy_timeout(Duration::ZERO)
        .expect("disable SQLite's internal busy wait");
    holder
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold the SQLite write lock");

    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        holder
            .execute_batch("COMMIT")
            .expect("release the SQLite write lock");
    });

    record_runtime_instance(
        &daemon,
        RuntimeInstanceSource::Injected,
        "busy-runtime-retry",
        1_800_000_000,
    )
    .expect("daemon runtime write retries after the lock is released");
    releaser.join().expect("lock releaser thread");

    let verification = open_path(&path).expect("reopen state database");
    let count: i64 = verification
        .query_row("SELECT count(*) FROM runtime_instances", [], |row| {
            row.get(0)
        })
        .expect("read persisted runtime instance count");
    assert_eq!(count, 1);
}
