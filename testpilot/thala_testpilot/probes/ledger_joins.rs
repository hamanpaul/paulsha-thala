use rusqlite::{types::Value, Connection};
use std::{hint::black_box, time::Instant};

fn sample(k: usize, n: usize, api: usize, claim: &str, holds: usize, name: &str) {
    let c = thala_store::connection::open_in_memory().unwrap();
    seed(&c, 1, k, Some(0));
    c.execute_batch(&format!(r#"
        BEGIN;
        INSERT INTO budgets(budget_id,scope,claim_id,limit_units)
            SELECT 'b'||claim_id,'claim',claim_id,9000000 FROM claims;
        WITH RECURSIVE a(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM a WHERE i<{api})
        INSERT INTO budgets(budget_id,scope,provider,limit_units)
            SELECT 'api'||i,'api','provider'||i,9000000 FROM a WHERE i<={api};
        WITH RECURSIVE a(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM a WHERE i<{n})
        INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq)
            SELECT 'e'||i,CASE WHEN i%17=0 AND {api}>0 THEN 'api'||(1+(i%{api})) ELSE 'bc'||(1+(i%{k})) END,
                'r'||i,'reserve',11,i/2 FROM a WHERE i<={n};
        WITH RECURSIVE a(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM a WHERE i<{holds})
        INSERT INTO claims(claim_id,root_claim_id,parent_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
            SELECT 'kid'||i,'c1','c1','org/repo','m5-trial','spec',1,'wf',1,{k}+i FROM a WHERE i<={holds};
        INSERT INTO budget_holds(entry_id,budget_id,reservation_id,child_claim_id,kind,amount,seq)
            SELECT 'h'||claim_id,'bc1','hold:'||claim_id,claim_id,'hold',1,created_seq/2
            FROM claims WHERE parent_claim_id='c1';
        COMMIT;
    "#)).unwrap();
    // 逐列、逐欄核對實際順序與儲存型別。計時只量測原本的讀取迴圈。
    let mut expected = None;
    for (index, sql) in SQL.iter().enumerate() {
        let mut stmt = c.prepare_cached(sql).unwrap();
        let rows = stmt
            .query_map([claim], |r| {
                (0..9)
                    .map(|i| r.get::<_, Value>(i))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        if let Some(old) = &expected {
            assert_eq!(old, &rows, "{name} {index}");
        } else {
            expected = Some(rows);
        }
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([claim], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        eprintln!(
            "{}",
            serde_json::json!({"workload":name,"variant":index,"plan":plan})
        );
    }
    let target = expected.unwrap();
    if holds > 0 {
        assert_eq!(
            target
                .iter()
                .filter(|r| r[3] == Value::Text("hold".to_owned()))
                .count(),
            holds
        );
    }
    let total = target.len();
    drop(target);
    let reps = if n < 100 && k < 100 {
        300
    } else if n < 20000 && k < 20000 {
        8
    } else {
        1
    };
    for pass in 0..8 {
        for offset in 0..SQL.len() {
            let index = (offset + pass) % SQL.len();
            let mut stmt = c.prepare_cached(SQL[index]).unwrap();
            let mut count = 0;
            let start = Instant::now();
            let before = cpu();
            for _ in 0..reps {
                let mut rows = stmt.query([claim]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    black_box(row.get_ref(7).unwrap());
                    count += 1;
                }
            }
            let cpu_ns = cpu() - before;
            let ns = start.elapsed().as_nanos();
            assert_eq!(count, total * reps);
            println!(
                "{}",
                serde_json::json!({"workload":name,"variant":index,"reps":reps,
               "count":total,"round":pass+1,"cpu_ns":cpu_ns,"ns":ns})
            );
        }
    }
}

fn main() {
    for (k, n, api, claim, holds, name) in [
        (1, 0, 0, "c1", 0, "empty"),
        (1, 3, 0, "c1", 0, "three"),
        (3, 37, 1, "c2", 0, "small"),
        (15, 1000, 1, "c1", 0, "mixed"),
        (1, 20000, 0, "c1", 0, "all"),
        (1, 25000, 0, "other", 0, "none"),
        (300, 60000, 0, "c25", 0, "history"),
        (300, 60000, 3, "c25", 0, "api"),
        (30000, 0, 0, "c1", 0, "opened"),
        (30000, 20, 0, "c1", 0, "minimal"),
        (30000, 64, 0, "c1", 0, "sparse"),
        (1000, 1000, 0, "c1", 0, "equal"),
        (30000, 70000, 0, "c77", 0, "busy"),
        (5000, 30000, 500, "c77", 0, "many-api"),
        (10, 12000, 5, "c1", 600, "holds"),
    ] {
        sample(k, n, api, claim, holds, name)
    }
}
