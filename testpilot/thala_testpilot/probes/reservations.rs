use rusqlite::{params, Connection, OpenFlags};
use std::time::Instant;
fn view(db: &Connection) -> String {
    match thala_store::facts::load_reservation_audit(db, 1000) {
        Ok(v) => serde_json::to_string(&v).unwrap(),
        Err(e) => format!("error={e:?}"),
    }
}
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if let Some(f) = args.get(1) {
        let c = Connection::open_with_flags(f, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let t = Instant::now();
        let v = view(&c);
        println!("{}\n{v}", t.elapsed().as_nanos());
        return;
    }
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(include_str!("reservations.sql")).unwrap();
    c.execute_batch("INSERT INTO budgets VALUES('b','claim',NULL,100),('a','api','provider',60),('k','api',NULL,120);").unwrap();
    let mut rng = 7951031u64;
    let mut next = |n: u64| {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (rng >> 32) % n
    };
    for i in 0..4096 {
        c.execute_batch("DELETE FROM jobs;DELETE FROM budget_ledger;DELETE FROM budget_holds;DELETE FROM job_results;DELETE FROM subscription_reservations;DELETE FROM job_result_clock;").unwrap();
        c.pragma_update(None, "reverse_unordered_selects", i % 2 == 0)
            .unwrap();
        c.pragma_update(None, "automatic_index", i % 5 != 0)
            .unwrap();
        for j in 0..next(16) {
            let x = format!("job-{j}");
            c.execute(
                "INSERT INTO jobs VALUES(?1,1,?2,'c',?3)",
                params![
                    x,
                    if next(2) == 1 { "launched" } else { "terminal" },
                    next(400) as i64
                ],
            )
            .unwrap();
            if next(2) == 1 {
                c.execute("INSERT INTO job_results VALUES(?1,1)", [&x])
                    .unwrap();
            }
            if next(3) != 0 {
                c.execute(
                    "INSERT INTO job_result_clock VALUES(?1,1,?2)",
                    params![x, next(400) as i64],
                )
                .unwrap();
            }
            if next(5) != 0 {
                c.execute(
                    "INSERT INTO subscription_reservations VALUES(?1,1,?2,?3,?4)",
                    params![
                        x,
                        format!("s{}", next(7)),
                        next(13).to_string(),
                        if j % 3 == 0 { Some(5) } else { None }
                    ],
                )
                .unwrap();
            }
            if next(3) == 1 {
                c.execute(
                    "INSERT INTO budget_holds VALUES('b',?1,'hold',45,120)",
                    [format!("hold:{j}")],
                )
                .unwrap();
            }
        }
        for k in 0..next(45) {
            let amount = if i % 13 == 1 && k == 0 {
                -41
            } else {
                next(90) as i64
            };
            let job = (next(3) != 1).then(|| format!("job-{}", next(15)));
            let kind =
                ["reserve", "bind", "settle", "usage", "release", "estimate"][next(6) as usize];
            c.execute(
                "INSERT INTO budget_ledger VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    k.to_string(),
                    ["a", "b", "k"][next(3) as usize],
                    next(19).to_string(),
                    kind,
                    amount,
                    job,
                    if next(5) == 0 { None } else { Some(1) },
                    next(13) as i64
                ],
            )
            .unwrap();
        }
        match i%31{
   1=>c.execute_batch("UPDATE budget_ledger SET job_id=x'80' WHERE entry_id='4';").unwrap(),
   2=>c.execute_batch("UPDATE budget_ledger SET amount='bad' WHERE entry_id='1';").unwrap(),
   3=>c.execute_batch("UPDATE budget_ledger SET attempt=-1 WHERE entry_id='1';").unwrap(),
   4=>c.execute_batch("UPDATE subscription_reservations SET subscription=x'f0' WHERE job_id='job-1';").unwrap(),
   5=>c.execute_batch("UPDATE budget_ledger SET amount=9223372036854775807 WHERE kind IN ('reserve','settle');").unwrap(),
   6=>c.execute_batch("UPDATE budget_ledger SET reservation_id=x'81' WHERE entry_id='7';").unwrap(),
   7=>c.execute_batch("UPDATE budget_ledger SET kind=CAST(x'ff' AS TEXT) WHERE entry_id='3';").unwrap(),
   8=>c.execute_batch("UPDATE budget_ledger SET amount=-10 WHERE entry_id='0'; UPDATE budget_ledger SET attempt=-1 WHERE entry_id='9';").unwrap(),
   _=>{}
  }
        println!("{i} {}", view(&c));
    }
}
