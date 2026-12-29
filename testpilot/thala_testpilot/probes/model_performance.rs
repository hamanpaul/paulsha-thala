use rusqlite::params;
use std::time::Instant;
use thala_store::connection::Connection;
type Row = (String, String, u64, u64, u64, u64);
fn query(c: &Connection) -> Result<Vec<Row>, String> {
    let mut stmt = c.prepare(QUERY).unwrap();
    let it = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap();
    let rows: rusqlite::Result<Vec<_>> = it.collect();
    rows.map_err(|e| e.to_string())
}
fn seed(c: &Connection, n: usize) {
    c.execute_batch(r#"CREATE TABLE jobs(job_id TEXT,attempt INTEGER,agent_harness TEXT,agent_model TEXT,stage_id TEXT,state TEXT,persona TEXT,PRIMARY KEY(job_id,attempt));
CREATE TABLE candidates(candidate_id TEXT PRIMARY KEY,accepted_job_id TEXT,accepted_attempt INTEGER,accepted_seq INTEGER);
CREATE TABLE ship_candidates(ship_candidate_id TEXT PRIMARY KEY,source_candidate_id TEXT);
CREATE TABLE evidence(evidence_id TEXT PRIMARY KEY,claim_id TEXT,subject_kind TEXT,subject_id TEXT,producer_kind TEXT,gate_identity TEXT,review_round INTEGER,origin_job_id TEXT,origin_attempt INTEGER,accepted INTEGER,accepted_seq INTEGER,verdict TEXT,findings_json TEXT);
CREATE INDEX evidence_subject ON evidence(subject_kind, subject_id);
CREATE INDEX evidence_claim_round ON evidence(claim_id, producer_kind, review_round);"#).unwrap();
    for i in 0..n {
        let id = i.to_string();
        c.execute(
            "INSERT INTO jobs VALUES(?1,1,'fake',?1,?2,'launched','builder')",
            params![id, format!("S{}", i % 4)],
        )
        .unwrap();
        c.execute("INSERT INTO candidates VALUES(?1,?1,1,2)", [&id])
            .unwrap();
        c.execute(
            "INSERT INTO ship_candidates VALUES(?1,?2)",
            params![id, ((i + 1) % n).to_string()],
        )
        .unwrap();
    }
}
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() == 1 {
        let c = Connection::open_in_memory().unwrap();
        seed(&c, 10);
        let mut rng: u64 = 184131;
        let mut next = |n: u64| {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (rng >> 32) % n
        };

        for tid in 0..4096 {
            c.execute_batch("DELETE FROM evidence;").unwrap();
            let mut ins = c
                .prepare_cached(
                    "INSERT INTO evidence VALUES(?1,'claim',?2,?3,?4,?5,1,?6,1,?7,?8,?9,?10)",
                )
                .unwrap();
            for eid in 0..next(72) {
                let kind =
                    ["candidate", "ship_candidate", "plan", "spec", "candidate"][next(5) as usize];
                let json = if tid % 4 == 1 && next(4) == 0 {
                    "["
                } else {
                    ["[1,2,3,4]", "[]", "{}", "null", "[{}]", "[null]"][next(6) as usize]
                };
                let tag = if next(16) == 0 {
                    None
                } else {
                    Some(format!("E{}", eid))
                };
                ins.execute(params![
                    tag,
                    kind,
                    next(11).to_string(),
                    if next(2) == 1 { "gate" } else { "reviewer" },
                    next(3).to_string(),
                    next(11).to_string(),
                    next(5) != 0,
                    next(6) as i64,
                    if next(2) == 0 { "pass" } else { "fail" },
                    json
                ])
                .unwrap();
            }
            println!("{}", serde_json::to_string(&query(&c)).unwrap());
        }
    } else if args[1] == "seed" {
        let c = Connection::open(&args[2]).unwrap();
        let n = args[3].parse::<usize>().unwrap();
        let size = args[4].parse::<usize>().unwrap();
        let cases = args[5].parse::<usize>().unwrap();
        c.execute_batch("BEGIN").unwrap();
        seed(&c, cases);
        let s = format!("[\"{}\"]", "x".repeat(size));
        let mut stmt = c
            .prepare(
                "INSERT INTO evidence VALUES(?1,'claim',?2,?3,?4,'gate',1,?5,1,1,?6,'pass',?7)",
            )
            .unwrap();
        for i in 0..n {
            stmt.execute(params![
                format!("e{i}"),
                if i % 3 == 1 {
                    "ship_candidate"
                } else {
                    "candidate"
                },
                (i % cases).to_string(),
                if i % 4 == 2 { "gate" } else { "reviewer" },
                (i % cases).to_string(),
                i as i64,
                &s
            ])
            .unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
    } else {
        let c = Connection::open_with_flags(&args[2], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
        assert_eq!(args[1], "measure");
        let start = Instant::now();
        let rows = query(&c).unwrap();
        eprintln!("{}", start.elapsed().as_nanos());
        println!("{}", serde_json::to_string(&rows).unwrap());
    }
}
