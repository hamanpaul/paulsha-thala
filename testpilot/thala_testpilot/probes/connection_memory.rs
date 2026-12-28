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

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap();
    let mode = args.next().unwrap();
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
