use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{env, hint::black_box, time::Instant};
use thala_domain::{ids::JobId, job::JobRef};
use thala_store::facts::{load_credential_grants, load_uid_leases};

fn measure<T: serde::Serialize>(load: impl Fn() -> Vec<T>, count: usize, repeats: usize) {
    let mut ns = 0;
    for round in 0..repeats {
        let start = Instant::now();
        let records = load();
        ns += start.elapsed().as_nanos();
        assert_eq!(records.len(), count);
        if round + 1 == repeats {
            let mut hash = Sha256::new();
            serde_json::to_writer(&mut hash, &records).unwrap();
            println!("{count} {:x}", hash.finalize());
        }
        black_box(records);
    }
    eprintln!("{ns}");
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let db = Connection::open_with_flags(&args[1], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let job = JobRef {
        job: JobId::from("job-32768"),
        attempt: 1,
    };
    match args[2].as_str() {
        "leases" => measure(|| load_uid_leases(&db, true).unwrap(), 32768, 1),
        "active" => measure(|| load_uid_leases(&db, false).unwrap(), 8, 500),
        "grants" => measure(|| load_credential_grants(&db, None).unwrap(), 32768, 1),
        "attempt" => measure(|| load_credential_grants(&db, Some(&job)).unwrap(), 1, 5),
        _ => panic!("未知的讀取方式"),
    }
}
