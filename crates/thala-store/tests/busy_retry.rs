use std::thread;
use std::time::Duration;
use thala_store::connection::open_path;
use thala_store::write::insert_notification;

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
