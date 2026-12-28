use rusqlite::Connection;

fn seed(c: &Connection) {
    let hex = "e3".repeat(32);
    c.execute_batch(&format!(r#"
 BEGIN;
 INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES ('spec',1,'{{}}','s',1);
 INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES ('wf','classify_children',1,'{{}}');
 INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
 VALUES ('c1','c1','org/repo','m5-trial','spec',1,'wf',1,1);
 INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq,runtime_instance_id,pid,process_start_time,process_group_id,nonce)

 VALUES ('j1',1,'c1','planning','reviewer','claude','haiku','bash','{hex}','{hex}',
 '{{"skill_list_digest":"{hex}","required_skill_digests":[],"seed_inputs":{{}},"candidate_input":null,"ship_candidate_input":null,"memory_bundle":null}}',
 '{hex}','r1',1,'ready',1,0,1,NULL,NULL,NULL,NULL,NULL);
 COMMIT;"#)).unwrap();
}

use std::path::Path;
use thala_domain::{
    ids::ClaimId,
    job::{JobRef, RuntimeEnvelope},
};
use thala_store::{connection, facts, write};
fn main() {
    let mut args = std::env::args().skip(1);
    let db = args.next().unwrap();
    let mode = args.next().unwrap();
    let path = Path::new(&db);
    let target = JobRef {
        job: "j1".into(),
        attempt: 1,
    };
    if mode == "new" {
        assert!(!path.exists());
        let count = args.next().unwrap().parse::<usize>().unwrap();
        let how = args.next().unwrap();
        let c = connection::open_in_memory().unwrap();
        seed(&c);
        c.execute_batch(&format!(
            r#"
    BEGIN;
    INSERT INTO budgets(budget_id,scope,claim_id,limit_units) VALUES('b1','claim','c1',60000000);
    INSERT INTO budgets(budget_id,scope,provider,limit_units) VALUES('bpi','api','coder',60000000);
    WITH RECURSIVE n(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{count})
    INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq)
    SELECT 'entry-'||i,CASE WHEN i%7=6 THEN 'bpi' ELSE 'b1' END,'reservation-'||(1+((i-1)/2)),
           CASE i%2 WHEN 1 THEN 'estimate' ELSE 'reserve' END,3,i+1 FROM n WHERE i<={count};
    UPDATE sequence SET next={count}+20 WHERE name='facts';
    COMMIT;"#
        ))
        .unwrap();
        if how != "missing" {
            c.execute_batch("INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('y-estimate','b1','r1','estimate',8,2),('z-reserve','b1','r1','reserve',8,2)").unwrap();
        }
        let err=match how.as_str(){
       "negative"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('back','b1','other','estimate',1,-1)",
       "type"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('late','b1','else','estimate','txt',999999)",
       "broken"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,attempt,seq) VALUES('late','b1','other','reserve',1,1,999999)",
       "invalid"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('late','b1',CAST(X'AA' AS TEXT),'estimate',1,999999)",
       "utf8key"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES(CAST(X'FE' AS TEXT),'b1','other','estimate',1,999999)",
       "duplicate"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,job_id,attempt,settlement_key,seq) VALUES('late','b1','other','settle',1,'j1',1,'j1:1:superseded',999999)",
       "low"=>"UPDATE budgets SET limit_units=1 WHERE budget_id='b1'",
       "forward"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('late','b1','other','reserve',1,999999)",
       "wrong"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('late','bpi','r1','reserve',8,999999)",
       "released"=>"INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES('late','b1','r1','release',8,999999)",
       "trigger"=>"CREATE TRIGGER later_test AFTER INSERT ON budget_ledger WHEN NEW.reservation_id='r1' AND NEW.kind='bind' BEGIN INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,attempt,seq) VALUES('malformed','b1','not-one','reserve',1,1,999999); END;",
       "ok"|"missing"=>"",
       _=>panic!()
   };
        if !err.is_empty() {
            c.execute_batch(err).unwrap();
        }
        c.execute("VACUUM INTO ?1", [&db]).unwrap();
        return;
    }
    let max = thala_store::migrate::MIGRATIONS.last().unwrap().0;
    let range = thala_domain::release::SchemaRangeRecord {
        readable_min: 6,
        readable_max: max,
        writable_min: 6,
        writable_max: max,
        migrates_to: None,
    };
    let c = connection::open_checked(path, &range, true).unwrap();
    match mode.as_str() {
        "all" => {
            let rows = facts::load_ledger(&c, &ClaimId::from("c1"));
            println!(
                "{:?}",
                rows.as_ref()
                    .map(|data| (data.len(), data.first(), data.last()))
            );
        }
        "supersede" => println!("{:?}", write::supersede_ready_job(&c, &target, 123)),
        "launch" => println!(
            "{:?}",
            write::launch_job(
                &c,
                &target,
                &RuntimeEnvelope {
                    runtime_instance_id: "real".into(),
                    pid: 420,
                    process_start_time: 43210,
                    process_group_id: 420,
                    nonce: "new".into()
                },
                220
            )
        ),
        _ => panic!(),
    }
    println!(
        "{:?}",
        c.query_row(
            "SELECT state,is_current FROM jobs WHERE job_id='j1'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        )
        .unwrap()
    );
    let mut stmt=c.prepare("SELECT entry_id,kind,seq FROM budget_ledger WHERE reservation_id='r1' ORDER BY seq,entry_id").unwrap();
    println!(
        "{:?}",
        stmt.query_map([], |row| Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?
        )))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
    );
}
