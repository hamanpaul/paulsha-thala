use rusqlite::{params, Connection};
use std::{path::Path, time::Instant};
use thala_domain::{evidence::*, ids::*, job::*};
use thala_store::{
    connection::open_in_memory,
    write::{accept_evidence, insert_evidence},
};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const EVIDENCE: &str = "evidence-selection";

fn seed(count: usize, width: usize) -> Connection {
    let c = open_in_memory().unwrap();
    let initial = ClaimFactsBuilder::new("choose")
        .accepted_candidate("alpha", "base")
        .accepted_candidate("beta", "base")
        .build();
    let facts = write_claim_facts_fixture(&c, &initial).unwrap();
    assert_eq!(
        (
            facts.candidates.len(),
            facts.evidence.len(),
            facts.gates.len()
        ),
        (2, 4, 2)
    );
    let mut e = facts.evidence[0].clone();
    for name in ["one", "two", "three"] {
        insert_origin_result(
            &c,
            &facts,
            &mut e,
            name,
            JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            Some(0),
        );
    }
    e.id = EvidenceId::from(EVIDENCE);
    insert_evidence(&c, &e).unwrap();
    if count != 0 {
        // 另兩份 binding 不參與驗收，但所有結果都要照常解碼。
        c.execute("WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<?1)
            INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,payload_json,failure_class,
            used_skills_json,acceptance,mismatch_json,actual_build_id,terminal_exit)
            SELECT job_id,attempt,1000+i,binding_json,outcome,?2,failure_class,used_skills_json,
            'history_only','[]',actual_build_id,terminal_exit
            FROM ids CROSS JOIN job_results WHERE job_id='evidence-origin-one' AND result_seq=800",
            params![count,format!("\"{}\"","a".repeat(width))]).unwrap();
        assert_eq!(c.changes(), count as u64);
    }
    c
}

fn verify() {
    let c = seed(1, 32);
    let id = EvidenceId::from(EVIDENCE);
    for early in [
        "acceptance='applied'",
        "acceptance='bad'",
        "acceptance='history_only',mismatch_json='{'",
        "acceptance=x'ff'",
        "mismatch_json=x'ff'",
        "acceptance='history_only',mismatch_json='[]'",
        "outcome='early'",
        "binding_json='{'",
    ] {
        for late in [
            "outcome='completed'",
            "outcome='late'",
            "used_skills_json='{'",
            "binding_json=x'ff'",
            "terminal_exit='bad'",
            "payload_json='{'",
            "acceptance='late'",
            "mismatch_json=cast(x'ff' as text)",
        ] {
            c.execute_batch(&format!(
                "CREATE TEMP TABLE evidence AS SELECT * FROM main.evidence;
             CREATE TEMP TABLE job_results AS SELECT * FROM main.job_results;
             UPDATE job_results SET {early} WHERE job_id='evidence-origin-one' AND result_seq=800;
             UPDATE job_results SET {late} WHERE result_seq=1001;"
            ))
            .unwrap();
            let result = accept_evidence(&c, &id);
            let accepted: bool = c
                .query_row(
                    "SELECT accepted FROM evidence WHERE evidence_id=?1",
                    [EVIDENCE],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(accepted, result.is_ok());
            println!("{result:?} {accepted}");
            c.execute_batch("DROP TABLE temp.job_results; DROP TABLE temp.evidence;")
                .unwrap();
        }
    }
    accept_evidence(&c, &id).unwrap();
    assert!(accept_evidence(&c, &id).is_err());
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return verify();
    }
    let path = Path::new(&args[1]);
    if args[0] == "seed" {
        assert!(!path.exists());
        let c = seed(args[2].parse().unwrap(), args[3].parse().unwrap());
        c.execute("VACUUM INTO ?1", [&args[1]]).unwrap();
        return;
    }
    // 採信會遞增序號。每個樣本從同一個種子副本開始，複製和清理均在計時外。
    let scratch = path.with_extension(format!("run-{}", std::process::id()));
    std::fs::create_dir(&scratch).unwrap();
    let copy = scratch.join("sample.sqlite");
    std::fs::copy(path, &copy).unwrap();
    let c = thala_store::connection::open_path(&copy).unwrap();
    c.execute_batch("CREATE TEMP TABLE evidence AS SELECT * FROM main.evidence")
        .unwrap();
    let id = EvidenceId::from(EVIDENCE);
    let reps = args[2].parse::<usize>().unwrap();
    let mut ns = 0;
    let mut elapsed = 0;
    for _ in 0..reps {
        let start = Instant::now();
        let stamp = cpu();
        accept_evidence(&c, &id).unwrap();
        elapsed += cpu() - stamp;
        ns += start.elapsed().as_nanos();
        assert_eq!(c.execute("UPDATE temp.evidence SET accepted=0,accepted_seq=NULL WHERE evidence_id=?1 AND accepted=1",[EVIDENCE]).unwrap(),1);
    }
    drop(c);
    std::fs::remove_dir_all(&scratch).unwrap();
    eprintln!("{ns} {elapsed}");
    println!("{reps}");
}
