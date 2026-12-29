use std::sync::Barrier;
use std::time::Instant;

fn exercise() -> bool {
    let c = open_fixture().unwrap();
    let changes: i64 = c
        .query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap();
    let foreign_keys: i64 = c
        .pragma_query_value(None, "foreign_keys", |r| r.get(0))
        .unwrap();
    assert_eq!(foreign_keys, 1);
    // 相同主鍵要能在每個副本各自寫入。兩個稽核紀錄都要存在。
    c.execute(
        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
         VALUES ('fixture', 'intake_closed', 'installer', 'x', 1)",
        [],
    )
    .unwrap();
    let count: i64 = c
        .query_row(
            "SELECT count(*) FROM mutation_audit WHERE table_name='dispatch_gates'
         AND row_id=(SELECT rowid FROM dispatch_gates WHERE gate_id='fixture')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
    changes != 0
}

fn main() {
    let threads: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let iterations: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    let ready = Barrier::new(threads);
    let start = Instant::now();
    let migrated: usize = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    ready.wait();
                    (0..iterations).filter(|_| exercise()).count()
                })
            })
            .collect();
        workers.into_iter().map(|t| t.join().unwrap()).sum()
    });
    println!(
        "{} {migrated} {}",
        threads * iterations,
        start.elapsed().as_nanos()
    );
}
