use rusqlite::Connection;
use thala_domain::ids::ClaimId;
use thala_store::facts;
fn compare(c: &Connection, claim: &ClaimId) {
    let result = facts::load_job_result_acceptances(c, claim);
    {
        let mut buffer = Vec::new();
        let second = visit(c, claim, &mut |job, seq, applied, mismatch| {
            buffer.push((job, seq, applied, mismatch.map(str::to_owned)));
        })
        .map(|_| buffer);
        assert_eq!(format!("{result:?}"), format!("{second:?}"));
    }
    println!("{result:?}");
}
fn main() {
    let claim = ClaimId::from("x");
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 1 {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE jobs(job_id,attempt,claim_id);
      INSERT INTO jobs VALUES ('job',1,'x');
      CREATE TABLE job_results(job_id,attempt,result_seq,acceptance,mismatch_json);
      INSERT INTO job_results VALUES ('job',1,2,'applied',NULL);",
        )
        .unwrap();
        let invalid = [
            "NULL",
            "0",
            "-1",
            "1.1",
            "-2.7",
            "4294967297",
            "'error'",
            "'11'",
            "'applied'",
            "'history_only'",
            "X'66'",
            "X'ff'",
            "cast(X'80' AS TEXT)",
            "'quoted\"build_id\"junk'",
            "''",
            "'文書 ≛ 👍'",
        ];
        for bad in [
            "'applied'",
            "'history_only'",
            "'invalid'",
            "NULL",
            "X'00'",
            "cast(X'80' AS TEXT)",
        ] {
            for seq in ["3", "-1", "NULL", "1.5", "X'FF'"] {
                for key in [
                    "job_id",
                    "attempt",
                    "result_seq",
                    "acceptance",
                    "mismatch_json",
                ] {
                    for val in invalid {
                        c.execute_batch(&format!(
                            "SAVEPOINT sample;
                INSERT INTO job_results VALUES ('job',1,{seq},{bad},'broken');
                UPDATE job_results SET {key}={val} WHERE rowid=2;"
                        ))
                        .unwrap();
                        if key == "job_id" || key == "attempt" {
                            c.execute_batch(&format!("INSERT INTO jobs SELECT job_id,attempt,'x' FROM job_results WHERE rowid=2;")).unwrap();
                        }
                        compare(&c, &claim);
                        c.execute_batch("ROLLBACK TO sample;RELEASE sample;")
                            .unwrap();
                    }
                }
            }
        }
        return;
    }

    let c =
        Connection::open_with_flags(&args[1], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut total = 0_u32;
    let start = std::time::Instant::now();
    visit(&c, &claim, &mut |_, _, applied, mismatch| {
        if applied && mismatch.is_some_and(|v| v.contains("\"build_id\"")) {
            total = total.saturating_add(1)
        }
    })
    .unwrap();
    println!("{} {}", total, start.elapsed().as_nanos());
}
