use rusqlite::Connection;
use std::{hint::black_box, time::Instant};
use thala_domain::{digest::Digest, ids::JobId, job::JobRef};
use thala_store::facts::{load_job_usage, trial_job_usage_since_freeze};
fn seed(count: usize) -> (Connection, Digest) {
    let db = Connection::open_in_memory().unwrap();
    let d = Digest::of("freeze");
    db.execute_batch("CREATE TABLE jobs(job_id TEXT NOT NULL, attempt INTEGER NOT NULL, created_seq INTEGER, PRIMARY KEY(job_id,attempt));
 CREATE TABLE job_usage(job_id TEXT NOT NULL,attempt INTEGER NOT NULL,agent_harness TEXT,agent_model TEXT,source TEXT,input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_write_tokens INTEGER,cost_micros INTEGER, PRIMARY KEY(job_id,attempt));
 CREATE TABLE job_api_reservations(job_id TEXT NOT NULL, attempt INTEGER NOT NULL, profile TEXT,PRIMARY KEY(job_id,attempt));
 CREATE TABLE measurement_freezes(freeze_digest TEXT PRIMARY KEY, installed_seq INTEGER);").unwrap();
    db.execute(
        "INSERT INTO measurement_freezes VALUES(?1,0)",
        [d.to_string()],
    )
    .unwrap();
    if count > 0 {
        db.execute_batch(&format!("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<{count}) INSERT INTO jobs SELECT printf('job-%08d',i),1,i FROM t;
 INSERT INTO job_usage SELECT job_id,attempt,CASE created_seq%3 WHEN 1 THEN 'pi' WHEN 2 THEN 'claude' ELSE 'codex' END,printf('model-%04d',created_seq%32),CASE created_seq%3 WHEN 0 THEN 'unobservable' WHEN 1 THEN 'harness_events' ELSE 'api_response' END,created_seq,created_seq*3,111,0,CASE WHEN created_seq%4=0 THEN created_seq END FROM jobs;
 INSERT INTO job_api_reservations SELECT job_id,attempt,printf('profile-%d',created_seq%4) FROM jobs WHERE created_seq%3=1;")).unwrap();
    }
    (db, d)
}
fn validate() {
    let (db, d) = seed(37);

    for k in 0..2000u32 {
        db.execute_batch("SAVEPOINT seed").unwrap();
        let n = (k * 487 + 9) % 37 + 1;
        let id = format!("job-{n:08}");
        let row = JobRef {
            job: JobId::from(id.clone()),
            attempt: 1,
        };
        let cmd=match k%24 {
   0=>"agent_harness=NULL",1=>"input_tokens=NULL",2=>"input_tokens=-1",3=>"cache_read_tokens=-1",4=>"cache_write_tokens=-1",
   5=>"output_tokens=-1",6=>"cost_micros=-1",7=>"output_tokens='unknown'",8=>"source='bad',cost_micros=-1",9=>"source='bad',output_tokens='no'",
   10=>"source='harness_\\u0065vents'",11=>"source='\\u0000'",12=>"source='\\\\'",13=>"source='not_a_valid_name_not_a_valid_name_not_a_valid_name_not_a_valid_name_not_a_valid_name'",
   14=>"source='api_response',input_tokens=9223372036854775807",15=>"cost_micros=9223372036854775807",
   16=>"agent_harness='未知',source='unobservable'",17=>"agent_model=X'FF'",18=>"agent_model=NULL",19=>"source=NULL",
   20=>"cost_micros=0",21=>"cache_read_tokens=1.3",22=>"cache_write_tokens=NULL",_=>"input_tokens=0"
  };
        db.execute(&format!("UPDATE job_usage SET {cmd} WHERE job_id=?1"), [id])
            .unwrap();
        db.execute("UPDATE measurement_freezes SET installed_seq=?1", [k % 41])
            .unwrap();

        println!("{:?}", load_job_usage(&db, &row));
        println!("{:?}", trial_job_usage_since_freeze(&db, &d));
        db.execute_batch("ROLLBACK TO seed; RELEASE seed").unwrap();
    }
}
fn main() {
    let args: Vec<usize> = std::env::args()
        .skip(1)
        .map(|s| s.parse().unwrap())
        .collect();
    if args.is_empty() {
        validate();
        return;
    }
    let (size, reps) = (args[0], args[1]);
    let (db, d) = seed(size);
    let mut elapsed = 0;
    let mut used = 0;
    for i in 0..reps {
        let start = Instant::now();
        let tick = cpu();
        let values = trial_job_usage_since_freeze(black_box(&db), black_box(&d)).unwrap();
        used += cpu() - tick;
        elapsed += start.elapsed().as_nanos();
        assert_eq!(values.values().map(Vec::len).sum::<usize>(), size);
        if i == 0 {
            println!("{values:?}");
        }
    }
    eprintln!("{elapsed} {used}");
}
