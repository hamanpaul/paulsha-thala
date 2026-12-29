use rusqlite::{
    backup::{Backup, StepResult},
    Connection, DatabaseName,
};
use thala_store::{
    connection::{open_fixture_in_memory, open_in_memory, StoreError, BUSY_TIMEOUT_MS},
    immutability,
};

fn fixture(db: &Connection, method: usize) -> Result<Connection, StoreError> {
    let mut c = Connection::open_in_memory()?;
    configure(&c, false)?;
    assert!(matches!(
        Backup::new(db, &mut c)?.step(-1)?,
        StepResult::Done
    ));
    match method {
        0 => install_mutation_attest(&c, true)?,
        1 => {
            let tx = c.transaction()?;
            install_mutation_attest(&tx, true)?;
            tx.commit()?;
        }
        2 => {
            c.query_row("SELECT count(*) FROM sqlite_temp_master", [], |_| Ok(()))?;
            assert!(matches!(
                Backup::new_with_names(db, DatabaseName::Temp, &mut c, DatabaseName::Temp)?
                    .step(-1)?,
                StepResult::Done
            ));
            install_mutation_attest(&c, true)?;
        }
        _ => unreachable!(),
    }
    assert_foreign_keys_enabled(&c)?;
    Ok(c)
}

fn triggers(c: &Connection) -> Vec<(i64, String, String)> {
    c.prepare("SELECT rowid,name,sql FROM sqlite_temp_master WHERE type='trigger' ORDER BY rowid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn main() {
    let base = open_in_memory().unwrap();
    let expected = open_fixture_in_memory().unwrap();
    let original = triggers(&expected);
    assert_eq!(
        original.len(),
        immutability::MUTATION_ATTEST_TABLES.len() * 3
    );
    assert!(!original.is_empty());
    for method in 0..3 {
        let c = fixture(&base, method).unwrap();
        let ver: i64 = c
            .query_row("PRAGMA temp.schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(triggers(&c), original);
        let count = |db: &Connection| {
            db.query_row("SELECT count(*) FROM mutation_audit WHERE table_name='dispatch_gates' AND kind='attested'",[], |r|r.get::<_,i64>(0)).unwrap()
        };
        assert_eq!(count(&c), count(&expected));
        // 每個副本都必須確實觸發同樣的稽核。交易結束後不得污染樣板或下個副本。
        c.execute_batch(
            "BEGIN; INSERT INTO dispatch_gates VALUES ('sample','drain','fixture','probe',1,NULL);",
        )
        .unwrap();
        assert_eq!(count(&c), count(&base) + 1);
        c.execute_batch("ROLLBACK").unwrap();
        assert_eq!(count(&c), count(&base));
        println!("fixture {method} {ver} {}", original.len());
    }
    for round in 0..10 {
        for index in 0..3 {
            let method = (index + round) % 3;
            let start = cpu();
            for _ in 0..14 {
                drop(fixture(&base, method).unwrap());
            }
            if round > 0 {
                println!("sample {method} {round} {}", (cpu() - start) / 14);
            }
        }
    }
}
