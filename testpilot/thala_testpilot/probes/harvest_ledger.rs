#![allow(unused_imports)]
use rusqlite::Connection;
use std::{path::Path, time::Instant};

fn setup(api: bool) -> (Connection, HarvestRecord, Option<UsageRecord>) {
    let (c, facts, budget) = seeded_m3(8);
    let job = if api {
        insert_budget(&c, &api_budget("p", 1, 300)).unwrap();
        let record = pi_dispatch_record(&facts, &budget, "settle");
        assert_eq!(
            dispatch_job_with_api_budget(
                &c,
                &record,
                8,
                10,
                Some("p"),
                Some(Units(100)),
                &common::m3::pi_provider_mapping(&record.job.agent_model)
            )
            .unwrap(),
            DispatchOutcome::Dispatched
        );
        record
    } else {
        let record = dispatch_record(&facts, &budget, "settle", 1);
        assert_eq!(
            dispatch_job(&c, &record, 8, 10).unwrap(),
            DispatchOutcome::Dispatched
        );
        record
    };
    let record = launched_record(&c, &job, &budget, "runtime", 10, 0);
    let usage = api.then(|| UsageRecord {
        job: job.job.r#ref.clone(),
        agent_model: job.job.agent_model,
        source: UsageSourceKind::ApiResponse,
        input_tokens: 12_000,
        output_tokens: 8_000,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: Some(25),
    });
    (c, record, usage)
}

fn fill(c: &Connection, n: usize, api: bool, kind: &str) {
    let budget = if api { "api:pi:p:v1" } else { "wp4-budget" };
    let action = match kind {
        "pending" => "'estimate'",
        "balanced" => "CASE WHEN i%2=1 THEN 'reserve' ELSE 'release' END",
        "ties" => "CASE WHEN i%3=1 THEN 'reserve' ELSE 'release' END",
        "excess" => "'reserve'",
        _ => unreachable!(),
    };
    let seq = if kind == "ties" { "9999999" } else { "i+100" };
    c.execute_batch(&format!(
        "BEGIN;
         WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<{n})
         INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq)
         SELECT 'old-'||i,'{budget}','prior-'||((i+1)/2),{action},1,{seq} FROM ids WHERE i<={n};
         UPDATE sequence SET next=next+{n}+200 WHERE name='facts';
         COMMIT;"
    ))
    .unwrap();
}

fn run(c: &Connection, record: &HarvestRecord, usage: Option<&UsageRecord>, measure: bool) {
    let start = Instant::now();
    let stamp = cpu();
    let result = harvest_job_result_with_usage(c, record, usage, 20);
    if measure {
        eprintln!("{} {}", start.elapsed().as_nanos(), cpu() - stamp);
        assert!(
            matches!(&result, Ok(HarvestOutcome::Collected(_))),
            "{result:?}"
        );
    }
    let state = c
        .query_row(
            "SELECT state,terminal_collected,(SELECT count(*) FROM job_results),
        (SELECT next FROM sequence WHERE name='facts'), (SELECT count(*) FROM budget_ledger)
        FROM jobs WHERE job_id='settle' AND attempt=1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .unwrap();
    let mut statement=c.prepare("SELECT entry_id,budget_id,kind,amount,seq,settlement_key FROM budget_ledger
         WHERE job_id='settle' OR kind='release' AND entry_id NOT LIKE 'old-%' ORDER BY seq,entry_id").unwrap();
    let rows: Vec<_> = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    println!("{result:?} {state:?} {rows:?}");
}

fn verify() {
    for api in [false, true] {
        for variant in 0..12 {
            let (c, mut record, mut usage) = setup(api);
            fill(
                &c,
                258,
                api,
                match variant {
                    1 => "excess",
                    2 => "ties",
                    3 => "pending",
                    _ => "balanced",
                },
            );
            match variant {
                4 => {
                    record.release.as_mut().unwrap().amount = Units(999);
                }
                5 => {
                    record.release.as_mut().unwrap().settlement_key =
                        Some(SettlementKey::new("settle:1:terminal"));
                }
                6 => {
                    record.release.as_mut().unwrap().settlement_key =
                        Some(SettlementKey::new("other"));
                }
                7 => {
                    c.execute_batch("CREATE TEMP TRIGGER stop BEFORE INSERT ON main.budget_ledger WHEN NEW.kind='release' BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
                }
                8 => {
                    usage = None;
                }
                9 => {
                    record.settle.as_mut().unwrap().amount = Units(101);
                }
                10 | 11 => {
                    let key = if variant == 10 {
                        "settle:1:terminal"
                    } else {
                        "settle:1:terminal:api"
                    };
                    c.execute("INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq,job_id,attempt,settlement_key)
                        VALUES('overlap','wp4-budget','elsewhere','settle',0,1,'settle',1,?1)",[key]).unwrap();
                }
                _ => {}
            }
            run(&c, &record, usage.as_ref(), false);
        }
    }
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return verify();
    }
    let api = args[2] == "api";
    let (c, record, usage) = setup(api);
    if args[0] == "seed" {
        assert!(!Path::new(&args[1]).exists());
        fill(&c, args[3].parse().unwrap(), api, &args[4]);
        c.execute("VACUUM INTO ?1", [&args[1]]).unwrap();
        return;
    }
    drop(c);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("harvest.db");
    std::fs::copy(&args[1], &path).unwrap();
    let db = thala_store::connection::open_path(&path).unwrap();
    run(&db, &record, usage.as_ref(), true)
}
