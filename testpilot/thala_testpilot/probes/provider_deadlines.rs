use std::collections::{BTreeMap, BTreeSet};
use thala_domain::{
    authorization::AgentModel,
    job::JobResultBinding,
    trial::{ProviderKind, ProviderThrottleRecord, TrialEnvelopeRecord},
};
use thala_store::connection::{Connection, StoreError};
struct DaemonConfig {
    api_profiles: Vec<thala_domain::agent::ApiProfileRecord>,
}
fn setup(db: Connection, n: usize, bytes: usize, seed: usize, ns: usize) -> Connection {
    db.execute_batch("PRAGMA temp_store=FILE; PRAGMA cache_size=-1024;BEGIN;
      CREATE TABLE provider_throttle_events(throttle_id TEXT PRIMARY KEY,provider TEXT,observed_unix INTEGER,retry_after_secs INTEGER,job_id TEXT,attempt INTEGER);
      CREATE TABLE measurement_freezes(content_json TEXT,installed_unix INTEGER,active INTEGER);
      CREATE TABLE job_result_clock(job_id TEXT,attempt INTEGER,terminal_unix INTEGER);
      CREATE TABLE job_results(job_id TEXT,attempt INTEGER,binding_json TEXT,outcome TEXT,acceptance TEXT);").unwrap();
    {
        let mut stmt = db
            .prepare("INSERT INTO provider_throttle_events VALUES (?1,?2,?3,?4,?5,?6)")
            .unwrap();
        let job = "j".repeat(bytes);
        for i in 0..n {
            let provider =
                ["anthropic", "github", "open_ai", "google_vertex", "copilot"][(seed + i * 7) % 5];
            let t = if seed == 0 {
                i
            } else {
                (i * 741 + seed * 17) % (n + 13)
            };
            stmt.execute(rusqlite::params![
                format!("thr-{i}"),
                provider,
                t as u64,
                (i % 3 == 1).then_some((seed + i) % 1000),
                &job,
                1
            ])
            .unwrap();
        }
    }
    let digest = "00".repeat(32);
    for i in 0..ns {
        let job = format!("job{i}");
        let wire=serde_json::json!({"job":{"job":job,"attempt":1},"stage_contract_digest":digest,"input_manifest_digest":digest,"runtime_instance_id":"id","resolved_agent_model":{"harness":"claude","model":"a"}}).to_string();
        let _: JobResultBinding = serde_json::from_str(&wire).unwrap();
        db.execute(
            "INSERT INTO job_result_clock VALUES (?1,1,?2)",
            rusqlite::params![job, (i * 353 + seed) % (n + 9)],
        )
        .unwrap();
        db.execute(
            "INSERT INTO job_results VALUES (?1,1,?2,'completed','applied')",
            rusqlite::params![job, wire],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
    db
}
fn main() {
    let cfg = DaemonConfig {
        api_profiles: Vec::new(),
    };
    let args: Vec<_> = std::env::args().collect();
    if args.len() > 1 {
        let n: usize = args[2].parse().unwrap();
        let size = args[3].parse().unwrap();
        let ns = args[4].parse().unwrap();
        let db = if args[1] == "seed" {
            setup(Connection::open(&args[5]).unwrap(), n, size, 0, ns);
            return;
        } else {
            let db =
                Connection::open_with_flags(&args[5], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            db.execute_batch("PRAGMA temp_store=FILE;PRAGMA cache_size=-1024;")
                .unwrap();
            db
        };
        let begin = std::time::Instant::now();

        let mut result = None;
        let rounds = if n < 200 { 250 } else { 2 };
        for _ in 0..rounds {
            result = Some(provider_throttle_deadlines(&db, &cfg, n as u64).unwrap());
        }
        eprintln!("{}", begin.elapsed().as_nanos() / rounds);
        println!("{:?}", result.unwrap());
        return;
    }

    for seed in 0..4096 {
        let n = seed % 59;
        let db = setup(Connection::open_in_memory().unwrap(), n, 0, seed, seed % 13);
        match seed%13 {
            0=>db.execute_batch("INSERT INTO provider_throttle_events VALUES ('bad','x',1200,1,NULL,NULL)"),
            1=>db.execute_batch("INSERT INTO provider_throttle_events VALUES ('bad','open_ai',-1,2,NULL,NULL)"),
            2=>db.execute_batch("INSERT INTO provider_throttle_events VALUES ('bad','github',500,-2,NULL,NULL)"),
            3=>db.execute_batch("INSERT INTO provider_throttle_events VALUES ('bad','github',500,52,'j',-1)"),
            4=>db.execute_batch("INSERT INTO provider_throttle_events VALUES ('bad','github',30,10,CAST(x'ff' AS TEXT),1)"),
            5=>db.execute_batch("INSERT INTO measurement_freezes VALUES ('{',1,1)"),
            6=>db.execute_batch("UPDATE job_results SET binding_json='{'"),
            7=>db.execute_batch("UPDATE provider_throttle_events SET retry_after_secs=4294967295"),
            _=>Ok(()),
        }.unwrap();
        let now = if seed % 31 == 0 {
            u64::MAX
        } else {
            (seed % 71) as u64
        };
        let result = provider_throttle_deadlines(&db, &cfg, now);
        assert!(db.is_autocommit());
        println!("{seed} {result:?}");
    }
}
