use rusqlite::Connection;
use std::collections::BTreeSet;
use std::time::Instant;
use thala_domain::resource::AvailabilityDecision;
use thala_domain::{
    ids::ClaimId,
    job::{FailureClass, JobOutcome, JobRef},
};
use thala_store::facts;

fn data(n: usize, k: usize, count: usize, width: usize) -> Connection {
    let c = thala_store::connection::open_in_memory().unwrap();
    seed(&c, n, k, Some(n));
    // 將有錯誤的欄位限制在這條連線的暫存表。不同 claim 混用 local gate 與一般 job。
    c.execute_batch(&format!(r#"
        CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs;
        CREATE INDEX temp.test_claim ON jobs(claim_id,stage_id,attempt);
        CREATE UNIQUE INDEX temp.test_job ON jobs(job_id,attempt);
        UPDATE jobs SET agent_harness='local',agent_model='gate' WHERE created_seq%4!=0;
        CREATE TEMP TABLE job_results AS SELECT * FROM main.job_results;
        CREATE UNIQUE INDEX temp.test_result ON job_results(job_id,attempt,result_seq);
        WITH RECURSIVE series(i) AS (VALUES (1) UNION ALL SELECT i+1 FROM series WHERE i<{count})
        INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,payload_json,
                    failure_class,used_skills_json,acceptance,terminal_exit)
        SELECT job_id,attempt,i,
        json_object('job',json_object('job',job_id,'attempt',CASE WHEN i%31=0 THEN 2 ELSE attempt END),
                    'stage_contract_digest',stage_contract_digest,
                    'input_manifest_digest',input_manifest_digest,'runtime_instance_id',runtime_instance_id,
                    'resolved_agent_model',json_object('harness',agent_harness,'model',agent_model)),
        CASE WHEN i%7=0 THEN 'failed' ELSE 'completed' END,
        CASE WHEN i%7=0 THEN NULL WHEN i%17=0 THEN '{{}}' ELSE
            json_object('gate_scope',json_object('id',i,'value',i%13),'other',hex(zeroblob({width}))) END,
        CASE WHEN i%7=0 THEN 'auth' ELSE NULL END,'[]','history_only',0
        FROM series JOIN jobs ON jobs.created_seq=1+((i-1)%{n});"#)).unwrap();
    let trace = serde_json::json!({
        "entered_api":false,
        "skipped":[{"agent_model":{"harness":"local","model":"gate"},"subscription":"s","decision":"skip_to_next"}]
    });
    c.execute("INSERT INTO job_selection_traces(job_id,attempt,trace_json) SELECT job_id,attempt,?1 FROM jobs WHERE created_seq%3=0",[trace.to_string()]).unwrap();
    c
}

fn read(
    c: &Connection,
    k: usize,
    all: bool,
) -> (
    Option<Vec<JobRef>>,
    Option<u32>,
    Vec<serde_json::Value>,
    Option<u32>,
    Option<u32>,
) {
    let ids = (1..=k)
        .map(|id| ClaimId::from(format!("c{id}")))
        .collect::<Vec<_>>();
    let claims = ids.iter().collect();
    let (jobs, auth, scopes) = metrics(c, &claims);
    let (skips, grants) = if all {
        (
            jobs.as_deref().and_then(|v| quota_skips(c, v)),
            jobs.as_deref().and_then(|v| refreshed_grants(c, v)),
        )
    } else {
        (None, None)
    };
    (jobs, auth, scopes, skips, grants)
}

fn check_columns() {
    let c = data(20, 5, 42, 3);
    let (jobs, auth, scopes, skips, grants) = read(&c, 5, true);
    assert_eq!(skips, Some(6));
    assert_eq!(grants, Some(0));
    assert_eq!(jobs.unwrap().len(), 20);
    assert_eq!(auth, Some(6));
    assert!(!scopes.is_empty());
    for row in 1..=42 {
        for statement in [
            "job_results SET binding_json='bad'",
            "job_results SET payload_json=']'",
            "job_results SET outcome='invalid'",
            "job_results SET used_skills_json='broken'",
            "job_results SET terminal_exit=NULL",
            "job_results SET failure_class='invalid'",
            "job_results SET result_seq=-1",
            "job_results SET payload_json='{}'",
            "job_results SET used_skills_json='[]'",
            "jobs SET agent_harness='other'",
            "jobs SET state='invalid'",
            "jobs SET input_manifest_json='bad'",
        ] {
            let id = if statement.starts_with("jobs ") {
                1 + (row - 1) % 20
            } else {
                row
            };
            c.execute_batch("SAVEPOINT change").unwrap();
            assert_eq!(
                c.execute(&format!("UPDATE {statement} WHERE rowid=?1"), [id])
                    .unwrap(),
                1
            );
            let got = read(&c, 5, true);
            println!("{}", serde_json::to_string(&got).unwrap());
            c.execute_batch("ROLLBACK TO change; RELEASE change;")
                .unwrap();
        }
    }
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return check_columns();
    }
    let arg = |i: usize| args[i].parse::<usize>().unwrap();
    let c = data(arg(0), arg(1), arg(2), arg(3));
    let start = Instant::now();
    let before = cpu();
    let got = read(&c, arg(1), args[4] == "all");
    let duration = cpu() - before;
    eprintln!("{} {duration}", start.elapsed().as_nanos());
    assert!(!got.2.is_empty());
    if args[4] == "all" {
        assert_eq!(got.3, Some((arg(0) / 3) as u32));
        assert_eq!(got.4, Some(0));
        assert_eq!(got.0.as_ref().unwrap().len(), arg(0));
        assert_eq!(got.1, Some((arg(2) / 7) as u32));
    }
    println!("{}", serde_json::to_string(&got).unwrap());
}
