//! release fixture 的 schema 版本契約。
use thala_store::migrate::{
    fixture_schema_version, migrate_with, registered_migrations, MIGRATIONS,
};

#[test]
fn fixture_tracks_last_migration_and_writes_compatibility() {
    let version = MIGRATIONS.last().unwrap().0 + 1;
    assert_eq!(fixture_schema_version(), version);
    let migrations = registered_migrations();
    assert_eq!(migrations.last().unwrap().0, version);
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &migrations, None).unwrap();
    let values: (u32, u32, u32) = conn
        .query_row(
            "SELECT version, min_reader, min_writer FROM schema_compat WHERE version = ?1",
            [version],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(values, (version, version, version));
}
