use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::{path::Path, time::Instant};
use thala_domain::{
    authorization::AgentModel, ids::ClaimId, intervention::JobCheckpointKind, job::JobRef, trial::*,
};
use thala_store::{
    connection::{open_read_only, StoreError},
    facts,
};
fn jobs(n: usize) -> Vec<TrialJob> {
    let mut jobs: Vec<TrialJob> = (1..=n)
        .map(|i| TrialJob {
            job: JobRef {
                job: format!("job-{i}").into(),
                attempt: 1,
            },
            agent_model: AgentModel {
                harness: "codex".to_string(),
                model: "local".to_string(),
            },
            window_ms: Some([1000, 2000]),
            root_claim: "root".into(),
        })
        .collect();
    jobs.sort_by(|a, b| a.job.cmp(&b.job));
    jobs
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args[1] == "probes" {
        let jobs = jobs(args[2].parse().unwrap());
        let mut probes = Vec::new();
        for (i, job) in jobs.iter().enumerate() {
            for checkpoint in [
                JobCheckpointKind::BeforeAgent,
                JobCheckpointKind::AgentExited,
            ] {
                let rec = IsolationProbeRecord {
                    job: job.job.clone(),
                    checkpoint,
                    uid: 100 + i as u32,
                    attempts: 4,
                    denied: 4,
                    leaked: vec![],
                    residue_found: 0,
                };
                probes.push(rec.clone());
                if i % 53 == 0 {
                    probes.push(IsolationProbeRecord { denied: 0, ..rec });
                }
            }
        }
        let now = Instant::now();
        let routes = clean_routes(&jobs, &probes);
        eprintln!(
            "{} {} {}",
            probes.len(),
            routes.len(),
            now.elapsed().as_nanos()
        );
        println!("{}", serde_json::to_string(&routes).unwrap());
        return;
    }
    let db = open_read_only(Path::new(&args[1])).unwrap();
    let jobs = jobs(20);
    let now = Instant::now();
    let values = report_history(&db, &jobs, 0, 1800000000);
    let rows = match values {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("0 0 {}", now.elapsed().as_nanos());
            println!("error: {e}");
            return;
        }
    };
    let results = findings(&rows, &jobs);
    eprintln!(
        "{} {} {}",
        rows.len(),
        results.len(),
        now.elapsed().as_nanos()
    );
    println!("{:?}", results);
}
