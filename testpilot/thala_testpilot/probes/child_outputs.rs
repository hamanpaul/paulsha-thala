use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;
use thala_domain::{
    candidate::{Candidate, CandidateOrigin},
    facts::{ChildClaimFact, ClaimFacts},
    ids::{CandidateId, ChildName, ClaimId, CommitId, JobId, ShipCandidateId},
    job::{Job, JobRef},
};
use thala_testkit::builders::ClaimFactsBuilder;
pub fn original(parent: &ClaimFacts, from: &CandidateId, output: &CandidateId) -> bool {
    let mut pending = vec![from.clone()];
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if &id == output {
            return true;
        }
        if !visited.insert(id.clone()) {
            continue;
        }
        let Some(candidate) = parent
            .candidates
            .iter()
            .find(|candidate| candidate.id == id)
        else {
            continue;
        };
        match &candidate.lineage.origin {
            CandidateOrigin::JobOutput(job) => {
                if let Some(job) = parent.jobs.iter().find(|record| &record.r#ref == job) {
                    pending.extend(job.input.candidate_input.iter().cloned());
                    pending.extend(job.input.child_inputs.values().cloned());
                }
            }
            CandidateOrigin::Resync { from, .. }
            | CandidateOrigin::ConflictResolution { from, .. }
            | CandidateOrigin::Archive { from } => pending.push(from.clone()),
            CandidateOrigin::ChildOutput(child) => pending.extend(
                parent
                    .children
                    .iter()
                    .filter(|fact| &fact.id == child)
                    .filter_map(|fact| fact.terminal_candidate.clone()),
            ),
            CandidateOrigin::Imported => {}
        }
    }
    false
}
fn main() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let seed = facts.candidates[0].clone();
    let initial = facts.jobs[0].clone();
    let mut state = 85291u64;
    let mut pick = |n: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 25) as usize % n
    };
    let id = |k: usize| CandidateId::from(format!("candidate-{k:06}"));
    let child = |k: usize| ClaimId::from(format!("child-{k}"));
    let job = |k: usize| JobRef {
        job: JobId::from(format!("job-{}", k / 2)),
        attempt: (k % 2) as u32,
    };
    for turn in 0..4096 {
        facts.candidates = (0..pick(44))
            .map(|_| {
                let mut c = seed.clone();
                c.id = id(pick(30));
                let p = id(pick(33));
                c.lineage.parent = Some(id(pick(29)));
                c.lineage.origin = match pick(8) {
                    0 => CandidateOrigin::Imported,
                    1 => CandidateOrigin::Resync {
                        from: p,
                        new_base: CommitId::from("base"),
                    },
                    2 => CandidateOrigin::Archive { from: p },
                    3 => CandidateOrigin::ChildOutput(child(pick(7))),
                    4 => CandidateOrigin::ConflictResolution {
                        from: p,
                        ship_candidate: ShipCandidateId::from("ship"),
                    },
                    _ => CandidateOrigin::JobOutput(job(pick(15))),
                };
                c
            })
            .collect();
        facts.jobs = (0..pick(34))
            .map(|_| {
                let mut j = initial.clone();
                j.r#ref = job(pick(15));
                j.input.candidate_input = Some(id(pick(32)));
                for i in 0..pick(4) {
                    j.input
                        .child_inputs
                        .insert(ChildName::from(format!("in-{i}")), id(pick(32)));
                }
                j
            })
            .collect();
        facts.children = (0..pick(12))
            .map(|_| ChildClaimFact {
                id: child(pick(6)),
                name: ChildName::from("child"),
                closure: None,
                terminal_candidate: if pick(5) == 0 {
                    None
                } else {
                    Some(id(pick(32)))
                },
            })
            .collect();
        let from = id(pick(30));
        let mut lookup = child_output_lookup(&facts, &from);
        for _ in 0..32 {
            let output = id(pick(34));
            let expected = original(&facts, &from, &output);
            assert_eq!(lookup(&output), expected, "turn {turn}");
            assert_eq!(child_output_integrated(&facts, &from, &output), expected);
        }
    }
    println!("131072");
    for &(n, k, runs) in &[
        (1, 1, 20000),
        (8, 1, 1200),
        (8, 8, 200),
        (16, 1, 500),
        (16, 16, 100),
        (32, 1, 300),
        (32, 16, 60),
        (48, 1, 200),
        (64, 1, 100),
        (128, 1, 70),
        (128, 8, 10),
        (512, 16, 1),
        (2048, 8, 1),
        (8192, 1, 1),
        (8192, 8, 1),
    ] {
        facts.candidates = (0..n)
            .map(|i| {
                let mut c = seed.clone();
                c.id = id(i);
                c.lineage.origin = CandidateOrigin::JobOutput(job(i));
                c
            })
            .collect();
        facts.jobs = (0..n)
            .map(|i| {
                let mut j = initial.clone();
                j.r#ref = job(i);
                j.input.candidate_input = Some(id(i + 1));
                j.input.child_inputs.clear();
                j
            })
            .collect();
        let from = id(0);
        let outputs = (0..k).map(|i| id(n - i)).collect::<Vec<_>>();
        let mut times = [vec![], vec![]];
        for round in 0..6 {
            for i in 0..2 {
                let trial = (i + round) % 2;
                let start = cpu();
                for _ in 0..runs {
                    let facts = black_box(&facts);
                    let from = black_box(&from);
                    let all = if trial == 0 {
                        outputs.iter().all(|id| original(facts, from, id))
                    } else {
                        outputs.iter().all(child_output_lookup(facts, from))
                    };
                    assert!(all);
                }
                if round > 0 {
                    times[trial].push((cpu() - start) / runs);
                }
            }
        }
        let [a, b] = times.map(|mut t| {
            t.sort_unstable();
            t[2]
        });
        println!("{n}/{k} {a} {b}");
    }
}
