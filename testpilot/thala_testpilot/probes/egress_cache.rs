use rusqlite::{ffi, Connection};
use std::path::PathBuf;
use thala_store::connection::{
    open_checked, open_path, try_lock_maintenance_exclusive, StoreError,
};

fn main() {
    let path = PathBuf::from(std::env::args_os().nth(1).unwrap());
    drop(open_path(&path).unwrap());
    let range = current_schema_range();
    let reader = open_checked(&path, &range, false).unwrap();
    let read = |db: &Connection| {
        db.query_row("SELECT next FROM sequence WHERE name='facts'", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    let tx = reader.unchecked_transaction().unwrap();
    let before = read(&tx);
    tx.commit().unwrap();
    let schema_before = used(&reader, ffi::SQLITE_DBSTATUS_SCHEMA_USED);
    release_read_cache(&reader);
    let schema_after = used(&reader, ffi::SQLITE_DBSTATUS_SCHEMA_USED);
    let maintenance_held = matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceInProgress)
    );
    let flag = |name| {
        reader
            .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let query_only = flag("query_only");
    let writable_schema = flag("writable_schema");
    assert!(reader.is_readonly(rusqlite::MAIN_DB).unwrap());
    let writer = open_checked(&path, &range, true).unwrap();
    assert_eq!(read(&writer), before);
    drop(writer);
    assert!(matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceInProgress)
    ));
    assert_eq!(read(&reader), before);
    drop(reader);
    drop(try_lock_maintenance_exclusive(&path).unwrap());
    println!(
        "{}",
        serde_json::json!({
            "schema_before":schema_before, "schema_after":schema_after,
            "reclaimed_bytes":schema_before-schema_after, "maintenance_held":maintenance_held,
            "query_only":query_only,"writable_schema":writable_schema
        })
    );
}
