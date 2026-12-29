use rusqlite::Connection;
use std::path::Path;
use std::time::Instant;
use thala_domain::ids::ClaimId;
use thala_store::facts::load_launchable_jobs;
use thala_store::facts::{load_jobs, load_ledger};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mode = &args[0];
    let n = args[1].parse::<usize>().unwrap();
    if mode == "job" || mode == "ledger" {
        let rounds = args[2].parse::<usize>().unwrap();
        let conn = thala_store::connection::open_in_memory().unwrap();
        seed(&conn, n, 1, None);
        let claim = ClaimId::from("c1");
        let samples = || {
            if mode == "job" {
                std::hint::black_box(load_jobs(&conn, &claim).unwrap()).len()
            } else {
                std::hint::black_box(load_ledger(&conn, &claim).unwrap()).len()
            }
        };
        assert_eq!(samples(), n);
        if rounds == 0 {
            if mode == "job" {
                for j in load_jobs(&conn, &claim).unwrap() {
                    println!("{j:?}")
                }
            } else {
                for e in load_ledger(&conn, &claim).unwrap() {
                    println!("{e:?}")
                }
            }
            return;
        }
        let t = Instant::now();
        for _ in 0..rounds {
            assert_eq!(samples(), n)
        }
        println!("{}", t.elapsed().as_nanos());
        return;
    }
    let mut args = args.iter().skip(2);
    let k: usize = args.next().unwrap().parse().unwrap();
    let per: usize = args.next().unwrap().parse().unwrap();
    let filename = format!("c{k}-n{n}-p{per}.db");
    let path = Path::new(&filename);
    if mode == "seed" {
        assert!(!path.exists());
        let conn = thala_store::connection::open_in_memory().unwrap();
        seed(&conn, n, k, Some(per));
        conn.execute("VACUUM INTO ?1", [&filename]).unwrap();
        return;
    }
    let conn = thala_store::connection::open_read_only(path).unwrap();
    let count: usize = mode.parse().unwrap();
    if count == 0 {
        for job in load_launchable_jobs(&conn).unwrap() {
            println!("{job:?}")
        }
        return;
    }
    let t = Instant::now();
    for _ in 0..count {
        let jobs = load_launchable_jobs(&conn).unwrap();
        assert_eq!(jobs.len(), k * per);
        for (index, job) in jobs.iter().enumerate() {
            assert_eq!(job.r#ref.job.as_ref(), format!("j{}", index + 1));
        }
        std::hint::black_box(jobs);
    }
    println!("{}", t.elapsed().as_nanos());
}
fn seed(c: &Connection, n: usize, k: usize, per: Option<usize>) {
    let flags = match per {
        None => "CASE i%3 WHEN 0 THEN 'ready' WHEN 1 THEN 'launched' ELSE 'terminal' END,1,i%3=2"
            .to_string(),
        Some(per) => format!(
            "CASE WHEN i<={k}*{per} THEN 'ready' ELSE 'terminal' END,i<={k}*{per},i>{k}*{per}"
        ),
    };
    let hex = "e3".repeat(32);
    c.execute_batch(&format!(r#"
 BEGIN;
 INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES ('spec',1,'{{}}','s',1);
 INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES ('wf','classify_children',1,'{{}}');
 WITH RECURSIVE cs(j) AS (VALUES(1) UNION ALL SELECT j+1 FROM cs WHERE j<{k})
 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity,authorization_version,created_seq)
 SELECT 'c'||j, 'c'||j, NULL,NULL,'org/repo','m5-trial','spec',1,'wf',1,j FROM cs;
 WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<{n})
 INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq,runtime_instance_id,pid,process_start_time,process_group_id,nonce)
 SELECT 'j'||i,1,'c'||(1+(i-1)%{k}),'planning',
 CASE i%3 WHEN 0 THEN 'builder' WHEN 1 THEN 'reviewer' ELSE 'planner' END,'claude','haiku',
 CASE i%2 WHEN 0 THEN 'powershell' ELSE 'bash' END,
 '{hex}','{hex}', '{{"skill_list_digest":"{hex}","required_skill_digests":[],"seed_inputs":{{}},"candidate_input":null,"ship_candidate_input":null,"memory_bundle":null}}','{hex}','r'||i,i,
 {flags},i,i||'-runtime',100+i,12000+i,100+i,'nonce'||i FROM ids;
 COMMIT;"#)).unwrap();

    if per.is_none() {
        c.execute_batch("BEGIN;
        INSERT INTO budgets(budget_id,scope,claim_id,limit_units) VALUES('b','claim','c1',200000);
        INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,job_id,attempt,seq)
        SELECT 'e'||created_seq,'b',reservation_id,CASE created_seq%3 WHEN 0 THEN 'estimate' WHEN 1 THEN 'reserve' ELSE 'usage' END,20,job_id,1,created_seq FROM jobs;
        COMMIT;").unwrap();
    }
}
