use rusqlite::{params, Connection};
use std::time::Instant;

const SCHEMA: &str = r#"CREATE TABLE evidence(evidence_id TEXT PRIMARY KEY, claim_id TEXT NOT NULL, producer_kind TEXT NOT NULL, review_round INTEGER, accepted INTEGER, accepted_seq INTEGER, verdict TEXT);
CREATE INDEX evidence_claim_round ON evidence(claim_id,producer_kind,review_round);
CREATE TABLE review_quality(evidence_id TEXT PRIMARY KEY,claim_id TEXT NOT NULL,stage_id TEXT NOT NULL,reviewer_harness TEXT NOT NULL,reviewer_model TEXT NOT NULL,builder_harness TEXT,builder_model TEXT,capture TEXT NOT NULL,scores_json TEXT,missing_reason TEXT,prompt_revision TEXT,recorded_seq INTEGER);
CREATE INDEX review_quality_claim_stage ON review_quality(claim_id,stage_id);"#;
fn results(c: &Connection, q: &str) -> Vec<(String, String)> {
    let mut s = c.prepare(q).unwrap();
    let r = s
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    r.collect::<Result<Vec<_>, _>>().unwrap()
}
fn check_inputs() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(SCHEMA).unwrap();
    let mut x = 421_u64;
    let mut next = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 32) as usize
    };
    let mut e = c
        .prepare("INSERT INTO evidence VALUES (?1,?2,?3,?4,?5,?6,?7)")
        .unwrap();
    let mut q=c.prepare("INSERT INTO review_quality VALUES(?1,?2,?3,'foo','bar','builder', ?4,'reported','{}',NULL,'rev',?5)").unwrap();
    for round in 0..8192 {
        if round == 4096 {
            c.execute_batch("PRAGMA automatic_index=OFF;").unwrap();
        }

        c.execute_batch("DELETE FROM review_quality;DELETE FROM evidence")
            .unwrap();
        let n = next() % 64;
        for i in 0..n {
            let id = format!("e{i}");
            let c = next() % 4;
            let producer = if next() % 4 == 0 { "other" } else { "reviewer" };
            let status = next() % 3;
            let seq = if next() % 8 == 0 {
                None
            } else {
                Some(next() % 8)
            };
            e.execute(params![
                id,
                c,
                producer,
                next() % 21,
                status,
                seq,
                if next() % 2 == 0 { "pass" } else { "fail" }
            ])
            .unwrap();
            if next() % 8 != 0 {
                q.execute(params![
                    id,
                    if next() % 5 == 0 { next() % 4 } else { c },
                    next() % 3,
                    next() % 5,
                    i + 1
                ])
                .unwrap();
            }
        }
        if round % 3 == 0 {
            c.execute_batch("UPDATE evidence SET accepted_seq='123xyz' WHERE rowid%6=0;UPDATE evidence SET accepted_seq=x'AA' WHERE rowid%9=0; UPDATE evidence SET accepted_seq=6.25 WHERE rowid%7=0;UPDATE review_quality SET stage_id=x'ab' WHERE rowid%4=0;").unwrap();
        }
        println!("{}", serde_json::to_string(&results(&c, QUERY)).unwrap());
    }
}
fn seed(path: &str, n: usize, claims: usize, stages: usize, payload: usize, accepted: usize) {
    let mut conn = Connection::open(path).unwrap();
    let c = conn.transaction().unwrap();
    c.execute_batch(SCHEMA).unwrap();
    let prompt = "a".repeat(payload);
    let scores =
        r#"{"correctness":3,"scope_discipline":4,"maintainability":3,"test_change_quality":5}"#;
    for i in 0..n {
        let claim = i % claims;
        let stage = i / claims % stages;
        let id = format!("e-{i}");
        let ok = i / claims / stages % accepted == 0;
        let reported = i % 3 != 0;
        c.execute(
            "INSERT INTO evidence VALUES(?1,?2,'reviewer',?3,?4,?5,?6)",
            params![
                id,
                claim,
                1 + i % 16,
                ok,
                5 + i / 2,
                if reported { "pass" } else { "fail" }
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO review_quality VALUES(?1,?2,?3,'r','m','b',?4,?5,?6,?7,?8,?9)",
            params![
                id,
                claim,
                stage,
                (i % 7).to_string(),
                if reported { "reported" } else { "missing" },
                reported.then_some(scores),
                (!reported).then_some("absent"),
                prompt,
                i + 5
            ],
        )
        .unwrap();
    }
    c.commit().unwrap();
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 1 {
        return check_inputs();
    }
    match args[1].as_str() {
        "seed" => {
            let mut args = args[2..].iter();
            let path = args.next().unwrap();
            let mut next = || args.next().unwrap().parse().unwrap();
            seed(path, next(), next(), next(), next(), next());
        }
        "measure" => {
            let conn =
                Connection::open_with_flags(&args[2], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            let start = Instant::now();
            let rows = thala_store::facts::load_model_evidence(&conn).unwrap();
            eprintln!("{}", start.elapsed().as_nanos());
            println!("{}", serde_json::to_string(&rows).unwrap());
        }
        _ => unreachable!(),
    }
}
