use rusqlite::Connection;
use std::collections::BTreeSet;
use std::time::Instant;
use thala_domain::ids::ClaimId;
use thala_store::connection::{open_in_memory, open_read_only, StoreError};

fn verify() {
    for claims in [1, 4, 9] {
        let conn = open_in_memory().unwrap();
        seed(&conn, 36, claims, None);
        conn.execute_batch("CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs")
            .unwrap();
        for sql in [
            "SELECT 1",
            "DELETE FROM jobs",
            "DELETE FROM jobs WHERE state='launched'",
            "UPDATE jobs SET is_current=0",
            "UPDATE jobs SET terminal_collected=1",
            "UPDATE jobs SET created_seq=10",
            "INSERT INTO jobs SELECT * FROM main.jobs",
            "UPDATE jobs SET job_id=x'ff' WHERE created_seq=1",
            "UPDATE jobs SET attempt=-1 WHERE created_seq=4",
            "UPDATE jobs SET claim_id=NULL WHERE created_seq=7",
            "UPDATE jobs SET persona='unknown' WHERE created_seq=1",
            "UPDATE jobs SET nonce=x'ff', input_manifest_json='{' WHERE created_seq=2",
            "UPDATE jobs SET input_manifest_json='{' WHERE created_seq=3",
            "UPDATE jobs SET is_current=x'ff' WHERE created_seq=36",
            "UPDATE jobs SET runtime_instance_id=NULL WHERE created_seq=34",
            "UPDATE jobs SET stage_contract_digest='bad' WHERE created_seq=35;
             UPDATE jobs SET stage_id=x'ff' WHERE created_seq=13",
        ] {
            conn.execute_batch("SAVEPOINT test").unwrap();
            conn.execute_batch(sql).unwrap();
            let result = load(&conn);
            let expected = thala_store::facts::load_uncollected_launched_jobs(&conn).map(|rows| {
                rows.into_iter()
                    .map(|job| job.claim)
                    .collect::<BTreeSet<_>>()
            });
            assert_eq!(
                format!("{result:?}"),
                format!("{expected:?}"),
                "{claims} {sql}"
            );
            println!("{result:?}");
            conn.execute_batch("ROLLBACK TO test; RELEASE test")
                .unwrap();
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return verify();
    }
    if args[0] == "seed" {
        let n = args[2].parse::<usize>().unwrap();
        let k = args[3].parse::<usize>().unwrap();
        let conn = open_in_memory().unwrap();
        if n > 0 {
            seed(&conn, n, k, None);
        }
        conn.execute("VACUUM INTO ?1", [&args[1]]).unwrap();
        return;
    }
    let conn = open_read_only(std::path::Path::new(&args[1])).unwrap();
    let repeat = args[2].parse::<usize>().unwrap();
    let start = Instant::now();
    let stamp = cpu();
    let mut result = BTreeSet::new();
    for _ in 0..repeat {
        result = std::hint::black_box(load(&conn).unwrap());
    }
    eprintln!("{} {}", start.elapsed().as_nanos(), cpu() - stamp);
    println!("{result:?}");
}
