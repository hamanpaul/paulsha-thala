//! 以正式建置核對 SQLite 全域統計與單一連線的頁面快取是獨立設定。
use std::path::Path;
use thala_store::connection::{open_for_migration, open_read_only};

fn main() {
    let path = Path::new("test.db");
    let writer = open_for_migration(path, None, None).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE sample(id INTEGER PRIMARY KEY, data BLOB);
            INSERT INTO sample VALUES (1, zeroblob(16384)), (2, zeroblob(16384));",
        )
        .unwrap();
    let reader = open_read_only(path).unwrap();
    {
        let mut query = reader
            .prepare("SELECT id, data FROM sample ORDER BY id")
            .unwrap();
        let mut rows = query.query([]).unwrap();
        let first = rows.next().unwrap().unwrap();
        assert_eq!(first.get::<_, i64>(0).unwrap(), 1);
        assert_eq!(first.get_ref(1).unwrap().as_blob().unwrap().len(), 16384);
        writer
            .execute_batch(
                "UPDATE sample SET data=zeroblob(8) WHERE id=2;
                INSERT INTO sample VALUES (3, NULL);",
            )
            .unwrap();
        reader.release_memory().unwrap();
        let second = rows.next().unwrap().unwrap();
        assert_eq!(second.get::<_, i64>(0).unwrap(), 2);
        assert_eq!(second.get_ref(1).unwrap().as_blob().unwrap().len(), 16384);
        assert!(rows.next().unwrap().is_none());
    }
    let (rows, updated, stats_off): (i64, i64, bool) = reader
        .query_row(
            "SELECT count(*), min(length(data)), sqlite_compileoption_used('DEFAULT_MEMSTATUS=0')
             FROM sample",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((rows, updated), (3, 8));
    let denied = reader.execute("DELETE FROM sample", []).unwrap_err();
    assert_eq!(
        denied.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ReadOnly)
    );
    assert!(stats_off, "SQLite 仍啟用全域記憶體統計");
    println!("ok");
}
