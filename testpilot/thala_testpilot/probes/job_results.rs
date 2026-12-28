use rusqlite::{params, Connection};
use thala_domain::{ids::ClaimId, job::JobOutcome};
use thala_store::facts;

fn binding() -> String {
    serde_json::json!({
        "job":{"job":"job","attempt":1},
        "stage_contract_digest":"0".repeat(64),
        "input_manifest_digest":"1".repeat(64),
        "runtime_instance_id":"rt",
        "resolved_agent_model":{"harness":"h","model":"m"}
    })
    .to_string()
}

fn schema(c: &Connection) {
    c.execute_batch("CREATE TABLE jobs(job_id,attempt,claim_id);
      INSERT INTO jobs VALUES ('job',1,'test'), ('unrelated',1,'other');
      CREATE TABLE job_results(job_id,attempt,binding_json,outcome,payload_json,failure_class,used_skills_json,result_seq,terminal_exit);").unwrap();
}

fn validate(claim: &ClaimId) {
    let c = Connection::open_in_memory().unwrap();
    schema(&c);
    let names = [
        "binding_json",
        "outcome",
        "payload_json",
        "failure_class",
        "used_skills_json",
        "result_seq",
        "terminal_exit",
    ];
    let invalid = [
        "null",
        "X'0102'",
        "3.14159",
        "0",
        "-1",
        "2147483648",
        "-2147483649",
        "9223372036854775807",
        "'0'",
        "''",
        "'null'",
        "'unknown'",
        "'['",
        "'{}'",
        "'[]'",
        "'auth'",
        "'failed'",
        "'completed'",
        "cast(X'ffe45d' AS TEXT)",
        "cast(X'c3' AS TEXT)",
        "'a'||char(0)||'é'",
    ];
    for outcome in ["completed", "failed"] {
        let complete = outcome == "completed";
        c.execute(
            "INSERT INTO job_results VALUES('job',1,?1,?2,?3,?4,'[]',1,0)",
            params![
                binding(),
                outcome,
                complete.then_some("{}"),
                (!complete).then_some("auth")
            ],
        )
        .unwrap();
        assert_eq!(facts::load_job_results(&c, claim).unwrap().len(), 1);
        for key in names {
            for val in invalid {
                for bad in [
                    "",
                    "binding_json='null',",
                    "outcome='invalid',",
                    "used_skills_json='not-json',",
                    "result_seq=-3,",
                ] {
                    c.execute_batch(&format!("SAVEPOINT sample; INSERT INTO job_results SELECT job_id,attempt,binding_json,outcome,payload_json,failure_class,used_skills_json,2,terminal_exit FROM job_results; UPDATE job_results SET {bad} {key}={val} WHERE rowid=2")).unwrap();
                    let result = facts::load_job_results(&c, claim);
                    let mut rows = Vec::new();
                    let other = visit(&c, claim, &mut |row| rows.push(row)).map(|_| rows);
                    assert_eq!(format!("{result:?}"), format!("{other:?}"));
                    println!("{result:?}");
                    c.execute_batch("ROLLBACK TO sample; RELEASE sample")
                        .unwrap();
                }
            }
        }
        c.execute_batch("DELETE FROM job_results").unwrap();
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let claim = ClaimId::from("test");
    if args.is_empty() {
        return validate(&claim);
    }
    if args.len() == 3 {
        let n: usize = args[1].parse().unwrap();
        let width: usize = args[2].parse().unwrap();
        assert!(!std::path::Path::new(&args[0]).exists());
        let c = Connection::open(&args[0]).unwrap();
        schema(&c);
        c.execute_batch(
            "INSERT INTO job_results VALUES('unrelated',1,'invalid','invalid',NULL,NULL,'bad',1,0)",
        )
        .unwrap();
        c.execute(
            "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<?1)
         INSERT INTO job_results SELECT 'job',1,?2,
         CASE WHEN i%7=0 THEN 'failed' ELSE 'completed' END,
         CASE WHEN i%7=0 THEN NULL ELSE ?3 END,
         CASE WHEN i%7=0 THEN 'auth' ELSE NULL END,
         '[]',?1+1-i,0 FROM ids",
            params![
                n,
                binding(),
                serde_json::json!({"data":"a".repeat(width)}).to_string()
            ],
        )
        .unwrap();
        return;
    }
    let db =
        Connection::open_with_flags(&args[0], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut count = 0u64;
    let mut total = 0usize;
    let start = std::time::Instant::now();
    visit(&db, &claim, &mut |row| {
        count += 1;
        assert_eq!(count, row.result_seq.0);
        total += row.binding.job.job.as_ref().len();
        if let JobOutcome::Completed { ref payload } = row.outcome {
            total += payload["data"].as_str().unwrap().len();
        }
        std::hint::black_box(row);
    })
    .unwrap();
    println!("{} {}", total, start.elapsed().as_nanos());
}
