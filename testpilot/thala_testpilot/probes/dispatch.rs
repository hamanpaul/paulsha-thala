use std::{hint::black_box, time::Instant};
use thala_store::{
    facts::load_claim_facts,
    write::{dispatch_job, supersede_ready_job, DispatchOutcome},
};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let count = args[1].parse::<u32>().unwrap();
    let reps = args[2].parse::<usize>().unwrap();
    let (db, facts, budget) = m3::seeded_m3(8);
    if args[3] != "default" {
        db.set_prepared_statement_cache_capacity(args[3].parse().unwrap());
    }
    let mut attempt = 0;
    let mut dispatch = || {
        attempt += 1;
        let record = m3::dispatch_record(&facts, &budget, "probe", attempt);
        let start = Instant::now();
        let outcome = dispatch_job(&db, &record, 8, 1_700_000_000);
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(outcome.unwrap(), DispatchOutcome::Dispatched);
        supersede_ready_job(&db, &record.job.r#ref, 1_700_000_000).unwrap();
        elapsed
    };
    for _ in 0..count {
        dispatch();
    }
    let mut measured = Vec::with_capacity(reps);
    for i in 0..=reps {
        let elapsed = match args[4].as_str() {
            "read" => {
                let start = Instant::now();
                let loaded = load_claim_facts(&db, &facts.claim.id).unwrap();
                let ns = start.elapsed().as_nanos();
                assert_eq!(loaded.jobs.len(), count as usize);
                black_box(loaded);
                ns
            }
            "dispatch" => dispatch(),
            _ => panic!("未指定讀取或派工"),
        };
        if i > 0 {
            measured.push(elapsed);
        }
    }
    measured.sort_unstable();
    eprintln!(
        "{} {} {}",
        measured.iter().sum::<u128>(),
        measured[reps / 2],
        measured[reps * 99 / 100]
    );
    let data = load_claim_facts(&db, &facts.claim.id).unwrap();
    assert_eq!(data.jobs.len(), attempt as usize);
    println!(
        "{} {} {} {}",
        data.jobs.len(),
        data.ledger.len(),
        data.observed_seq.0,
        thala_domain::digest::Digest::of(&data)
    );
}
