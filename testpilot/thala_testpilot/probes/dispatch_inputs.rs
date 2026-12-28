use std::{fmt::Write, time::Instant};
use thala_store::{
    facts::load_claim_facts,
    write::{dispatch_job, DispatchOutcome},
};

fn run(which: &str, count: u32, mode: &str, variant: u32) -> (u128, u64) {
    let (c, facts, budget) = m3::seeded_m3(8);
    let mut job = m3::dispatch_record(&facts, &budget, "probe", 1);
    if which == "reservation" {
        if variant % 3 == 1 {
            job.job.agent_model.harness = "claude".into();
        }
        if variant % 3 == 2 {
            job.job.agent_model.harness = "agy".into();
        }
        let target = &job.job.agent_model.harness;
        c.execute_batch(&format!("PRAGMA temp_store=FILE;
 CREATE TEMP TABLE subscription_reservations(
 job_id TEXT,attempt INTEGER,subscription TEXT,slot INTEGER,quota_pct INTEGER,ledger_reservation_id TEXT,
 reserved_seq INTEGER,released_seq INTEGER,PRIMARY KEY(job_id,attempt));
 CREATE INDEX temp.active ON subscription_reservations(subscription) WHERE released_seq IS NULL;
 WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<{count})
 INSERT INTO subscription_reservations SELECT printf('fixture-%09d',i),1,CASE i%3 WHEN 0 THEN 'claude' WHEN 1 THEN 'codex' ELSE 'agy' END,
 1,i%32,'reservation-'||i,i*2,i*2+1 FROM ids WHERE i<={count};")).unwrap();
        let mut seed = String::new();
        if variant > 0 {
            for i in 0..(variant % 24) {
                let sub = if (i + variant) % 5 == 0 {
                    "extra"
                } else {
                    target
                };
                let released = if i % 7 == 0 { "21" } else { "NULL" };
                writeln!(seed,"INSERT INTO subscription_reservations VALUES ('open-{i}',{i},'{sub}',1,{},'o{i}',{i},{released});",variant.wrapping_add(i)%99).unwrap();
            }
        }
        if mode.starts_with("err") {
            let mk = |i: usize| {
                let mut item = [
                    "'err'",
                    "1",
                    "'not-the-name'",
                    "1",
                    "20",
                    "'rr'",
                    "999",
                    "1000",
                ];
                let p = [0, 1, 2, 4, 6, 7][i % 6];
                item[p] = [
                    "NULL",
                    "CAST(X'ff' AS TEXT)",
                    "'z'",
                    "512",
                    "-7",
                    "X'23'",
                    "1.15",
                    "-5",
                ][i / 6 % 8];
                let mut s = item.join(",");
                if p != 0 {
                    s = s.replacen("'err'", &format!("'err{i}'"), 1);
                }
                format!("INSERT INTO subscription_reservations VALUES ({s});")
            };
            if mode == "err2" {
                seed += "INSERT INTO subscription_reservations VALUES ('neg',1,'outside',1,20,'r',-22,0);";
            }
            if mode == "err3" {
                seed += "INSERT INTO subscription_reservations VALUES ('neg',1,'outside',1,20,'r',1,-2);";
            }
            seed += &mk(variant as usize);
        }
        c.execute_batch(&seed).unwrap();
    } else {
        assert_eq!(which, "ledger");
        let bid = &budget.id.0;
        let target = &job.job.reservation.0;
        let mut sql=format!("PRAGMA temp_store=FILE;
 CREATE TEMP TABLE budget_ledger(entry_id TEXT PRIMARY KEY,budget_id TEXT,reservation_id TEXT,kind TEXT,amount,job_id,attempt,settlement_key,seq);
 INSERT INTO budgets(budget_id,scope,provider,limit_units) VALUES('api-other','api','other',5000000);
 WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<{count})
 INSERT INTO budget_ledger SELECT printf('fixture-%09d',i),
 CASE (i-1)/4 % 7 WHEN 2 THEN 'api-other' ELSE '{bid}' END,printf('res-%08d',(i-1)/4),
 CASE (i-1)%4 WHEN 0 THEN 'estimate' WHEN 1 THEN 'reserve' WHEN 2 THEN 'bind' ELSE 'release' END,
 3,CASE (i-1)%4 WHEN 2 THEN 'fake' END,CASE (i-1)%4 WHEN 2 THEN 1 END,NULL,i FROM ids WHERE i<={count};
 UPDATE sequence SET next={count}+32 WHERE name='facts';");
        if mode == "mix" || mode == "trigger" {
            let mut seed = u64::from(variant);
            let mut rnd = || {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                seed >> 32
            };

            for i in 0..20 {
                let id = if rnd() % 11 == 2 {
                    "api-other"
                } else {
                    bid.as_str()
                };
                let res = if rnd() % 71 == 0 {
                    target.as_str()
                } else {
                    "res"
                };
                let seq = rnd() % 14;
                let kind = match rnd() % 8 {
                    0 => "settle",
                    1 | 2 => "reserve",
                    3 => "estimate",
                    _ => "release",
                };
                let amount = match rnd() % 12 {
                    0 | 1 => 9223372036854775807u64,
                    _ => rnd() % 70,
                };
                writeln!(sql,"INSERT INTO budget_ledger VALUES('rand-{i}','{id}','{res}','{kind}',{amount},NULL,NULL,NULL,{seq});").unwrap();
            }
            let amounts = [0u64, 1, 3, 10, 50, 91, 100, 101, 9999, 9223372036854775807];
            job.estimate.amount.0 = amounts[rnd() as usize % amounts.len()];
            job.reserve.amount = job.estimate.amount;
            job.estimate.seq.0 = rnd() % 16;
            job.reserve.seq.0 = rnd() % 16;

            if mode == "trigger" {
                let seq = rnd() % 21;
                let kind = match rnd() % 5 {
                    0 => "estimate",
                    1 => "reserve",
                    2 => "release",
                    3 => "bad",
                    _ => "usage",
                };
                let amount = if rnd() % 2 == 0 { 90 } else { 101 };
                let res = if rnd() % 3 == 0 {
                    target.as_str()
                } else {
                    "after"
                };
                writeln!(sql,"CREATE TEMP TRIGGER later AFTER INSERT ON jobs BEGIN INSERT INTO budget_ledger VALUES('later','{bid}','{res}','{kind}',{amount},NULL,NULL,NULL,{seq}); END;").unwrap();
            }
        }
        if mode.starts_with("err") {
            let mut parts = [
                "'bad'",
                "'wp4-budget'",
                "'other'",
                "'reserve'",
                "2",
                "NULL",
                "NULL",
                "NULL",
                "66",
            ];
            parts[variant as usize % 9] = [
                "NULL",
                "x'83'",
                "CAST(X'FF' AS TEXT)",
                "'wrong'",
                "-3",
                "0.125",
                "1",
                "4294967296",
            ][variant as usize / 9 % 8];
            writeln!(
                sql,
                "INSERT INTO budget_ledger VALUES({});",
                parts.join(",")
            )
            .unwrap();
            if mode == "err2" {
                job.reserve.amount.0 = 4;
            }
            if mode == "err3" {
                sql += "INSERT INTO budget_ledger VALUES('other-error','wp4-budget','other','invalid',3,NULL,NULL,NULL,32);";
            }
        }
        c.execute_batch(&sql).unwrap();
    }
    let start = Instant::now();
    let before = cpu();
    if mode == "read" {
        let r = load_claim_facts(&c, &job.job.claim).unwrap();
        let taken = cpu() - before;
        let elapsed = start.elapsed().as_nanos();
        let reservations = &r.resources.subscription_reservations;
        println!(
            "{} {} {} {}",
            r.ledger.len(),
            reservations.len(),
            thala_domain::digest::Digest::of(&r.ledger),
            thala_domain::digest::Digest::of(reservations)
        );
        return (elapsed, taken);
    }
    let out = dispatch_job(&c, &job, 8, 1700000000);
    let taken = cpu() - before;
    let elapsed = start.elapsed().as_nanos();
    if variant == 0 && mode == "valid" {
        assert_eq!(out.as_ref().unwrap(), &DispatchOutcome::Dispatched);
    }
    let mut state = Vec::new();
    for sql in [
        "SELECT count(*) FROM jobs",
        "SELECT next FROM sequence WHERE name='facts'",
        "SELECT count(*) FROM budget_ledger",
        "SELECT count(*) FROM subscription_reservations WHERE job_id='probe'",
    ] {
        state.push(c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap());
    }
    let rows: String = c.query_row("SELECT ifnull(group_concat(entry_id||':'||seq||':'||amount,','),'') FROM (SELECT * FROM budget_ledger WHERE reservation_id=?1 ORDER BY seq,entry_id)",[&job.job.reservation.0],|r|r.get(0)).unwrap();
    println!("{out:?} {state:?} {rows}");
    (elapsed, taken)
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        // 兩種來源分別核對壞欄位、第二個錯誤、隨機餘額與交易中的觸發器。
        for mode in ["err", "err2", "err3"] {
            for variant in 0..48 {
                run("reservation", 4, mode, variant);
            }
            for variant in 0..72 {
                run("ledger", 4, mode, variant);
            }
        }
        for variant in 0..72 {
            run("reservation", 12, "valid", variant);
        }
        for mode in ["mix", "trigger"] {
            for variant in 0..128 {
                run("ledger", 4, mode, variant);
            }
        }
        return;
    }
    let (elapsed, taken) = run(&args[0], args[1].parse().unwrap(), &args[2], 0);
    eprintln!("{elapsed} {taken}");
}
