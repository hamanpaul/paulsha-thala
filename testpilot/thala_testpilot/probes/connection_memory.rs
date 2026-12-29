//! 比較同一資料庫的獨立訂閱連線，分開記錄 SQLite schema、分頁與陳述式。
use rusqlite::{ffi, Connection};
use thala_domain::projection::MonitorCursor;

fn used(db: &Connection, code: i32) -> i32 {
    let mut current = 0;
    let mut peak = 0;
    // SAFETY: db 由此執行緒持有，呼叫期間連線有效，兩個輸出皆為可寫入的 i32。
    let rc = unsafe { ffi::sqlite3_db_status(db.handle(), code, &mut current, &mut peak, 0) };
    assert_eq!(rc, ffi::SQLITE_OK);
    current
}

fn open_probe(path: &std::path::Path) {
    use rusqlite::ErrorCode;
    use std::time::Instant;
    use thala_store::connection::open_read_only;

    assert!(open_read_only(path).is_err());
    assert!(!path.exists());
    let writer = Connection::open(path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=DELETE;
         CREATE TABLE sample(x INTEGER);
         INSERT INTO sample VALUES (7);
         BEGIN EXCLUSIVE;",
        )
        .unwrap();
    let read = |db: &Connection| db.query_row("SELECT x FROM sample", [], |r| r.get::<_, i64>(0));
    let start = Instant::now();
    let locked = open_read_only(path).unwrap();
    let elapsed = start.elapsed().as_nanos();
    locked.busy_timeout(std::time::Duration::ZERO).unwrap();
    assert_eq!(
        read(&locked).unwrap_err().sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy)
    );
    writer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(read(&locked).unwrap(), 7);
    drop(locked);

    let db = open_read_only(path).unwrap();
    let before = used(&db, ffi::SQLITE_DBSTATUS_SCHEMA_USED);
    assert_eq!(read(&db).unwrap(), 7);
    let after = used(&db, ffi::SQLITE_DBSTATUS_SCHEMA_USED);
    assert!(after > 0);
    assert_eq!(
        db.execute("UPDATE sample SET x=8", [])
            .unwrap_err()
            .sqlite_error_code(),
        Some(ErrorCode::ReadOnly)
    );
    assert_eq!(read(&writer).unwrap(), 7);

    let bad = path.with_extension("invalid");
    std::fs::write(&bad, [0xff; 4096]).unwrap();
    let corrupt = open_read_only(&bad).unwrap();
    assert_eq!(
        read(&corrupt).unwrap_err().sqlite_error_code(),
        Some(ErrorCode::NotADatabase)
    );
    println!(
        "{}",
        serde_json::json!({"checked":4,"locked_open_ns":elapsed,
        "schema_before":before,"schema_after":after})
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap();
    let mode = args.next().unwrap();
    if mode == "open" {
        return open_probe(std::path::Path::new(&path));
    }
    let mut clients = Vec::new();
    for _ in 0..32 {
        let db = thala_store::connection::open_read_only(std::path::Path::new(&path)).unwrap();
        match mode.as_str() {
            "default" | "shrink" => (),
            "small" => db.pragma_update(None, "cache_size", -64).unwrap(),
            _ => unreachable!(),
        }
        let mut cursor = MonitorCursor(0);
        for _ in 0..3 {
            let tx = db.unchecked_transaction().unwrap();
            let (events, next) =
                thala_store::facts::events_after_while(&tx, cursor, 1000, |_| Ok(true)).unwrap();
            tx.commit().unwrap();
            assert_eq!(events.len(), usize::from(cursor.0 == 0));
            assert_eq!(next.0, 1);
            cursor = next;
        }
        if mode == "shrink" {
            db.execute_batch("PRAGMA shrink_memory").unwrap();
        }
        println!(
            "{} {} {}",
            used(&db, ffi::SQLITE_DBSTATUS_SCHEMA_USED),
            used(&db, ffi::SQLITE_DBSTATUS_CACHE_USED),
            used(&db, ffi::SQLITE_DBSTATUS_STMT_USED)
        );
        clients.push(db);
    }
    assert_eq!(clients.len(), 32);
}
