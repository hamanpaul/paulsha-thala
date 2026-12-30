//! 暫停的交易邊界與升級。每個案例僅使用隔離的 SQLite。
mod common;

use thala_store::{facts, migrate};

#[test]
fn upgrade_keeps_closed_claims_and_rejects_older_readers_and_writers() {
    use rusqlite::Connection;
    use thala_domain::release::SchemaRangeRecord;
    use thala_store::connection::{open_checked, StoreError};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let mut db = Connection::open(&path).unwrap();
    migrate::migrate_with(&mut db, &migrate::MIGRATIONS[..7], Some(&|tx| {
        tx.execute_batch(common::BASE_SEED)?;
        tx.execute("UPDATE claims SET closure_kind='reject', closure_json='{\"reason\":\"test\"}', closure_seq=6 WHERE claim_id='claim-2'", [])?;
        Ok(())
    })).unwrap();
    let old = SchemaRangeRecord {
        readable_min: 5,
        readable_max: 7,
        writable_min: 5,
        writable_max: 7,
        migrates_to: None,
    };
    drop(open_checked(&path, &old, true).unwrap());
    migrate::migrate(&mut db).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        8
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM pauses", [], |r| r.get::<_, u64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT closure_seq FROM claims WHERE claim_id='claim-2'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        6
    );
    assert!(facts::witness_check(&db).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&db).unwrap().is_empty());
    for write in [false, true] {
        assert!(matches!(
            open_checked(&path, &old, write),
            Err(StoreError::SchemaNewerThanBinary {
                db: 8,
                max_known: 7
            })
        ));
    }
}
