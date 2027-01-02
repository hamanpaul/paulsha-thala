use thala_store::{connection::open_in_memory, facts, migrate::MIGRATIONS};

#[test]
fn fresh_install_has_m6_schema_and_attested_witness_baselines() {
    let conn = open_in_memory().unwrap();
    let version: u32 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 9);
    assert_eq!(version, MIGRATIONS.last().unwrap().0);
    let compat: (i64, i64, i64) = conn
        .query_row(
            "SELECT version, min_reader, min_writer FROM schema_compat WHERE version = 7",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(compat, (7, 7, 7));
    for table in ["scheduling_policy_versions", "scheduling_events", "pauses"] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        assert!(exists);
        let rows: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 0);
        let baseline: (i64, i64) = conn
            .query_row(
                "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = ?1",
                [table],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(baseline, (0, 0));
    }
    // 若逐 migration 安裝 attest 遺失，0007 的 witness INSERT 會留下 UnattestedMutation。
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}
