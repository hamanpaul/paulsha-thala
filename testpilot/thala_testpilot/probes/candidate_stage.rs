use thala_domain::{
    candidate::{Candidate, CandidateOrigin},
    ids::{JobId, StageId},
    job::{Job, JobRef},
};
use thala_testkit::builders::ClaimFactsBuilder;

use std::hint::black_box;
fn original<'a>(jobs: &'a [Job], candidates: &'a [Candidate]) -> impl Fn(&StageId) -> bool + 'a {
    move |id| {
        candidates.iter().any(|candidate| {
            let CandidateOrigin::JobOutput(origin) = &candidate.lineage.origin else {
                return false;
            };
            jobs.iter()
                .any(|job| &job.r#ref == origin && &job.stage == id)
        })
    }
}
fn main() {
    let init = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let mut state = 81931u64;
    let mut pick = |n: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 24) as usize % n
    };
    let seed = &init.jobs[0];
    let candidate = &init.candidates[0];
    let key = |i: usize| JobRef {
        job: JobId::from(format!("job-{}", i / 2)),
        attempt: (i % 2) as u32,
    };
    let stage = |i: usize| StageId::from(format!("build-{i}"));
    for _ in 0..4096 {
        let jobs: Vec<_> = (0..pick(52))
            .map(|_| {
                let mut job = seed.clone();
                job.r#ref = key(pick(19));
                job.stage = stage(pick(10));
                job
            })
            .collect();
        let outputs: Vec<_> = (0..pick(33))
            .map(|_| {
                let mut c = candidate.clone();
                c.lineage.origin = if pick(5) == 0 {
                    CandidateOrigin::Imported
                } else {
                    CandidateOrigin::JobOutput(key(pick(23)))
                };
                c
            })
            .collect();
        let expected = original(&jobs, &outputs);
        let mut actual = candidate_stage_lookup(&jobs, outputs.iter());

        for _ in 0..32 {
            let id = stage(pick(12));
            let ans = expected(&id);
            assert_eq!(ans, actual(&id));
        }
    }
    println!("131072");
    for &(n, r, runs) in &[
        (1, 1, 30000),
        (8, 1, 8000),
        (8, 8, 5000),
        (128, 16, 30),
        (256, 64, 3),
        (512, 32, 1),
    ] {
        let jobs: Vec<_> = (0..n)
            .map(|i| {
                let mut job = seed.clone();
                job.r#ref = key(i);
                job.stage = stage(i % r);
                job
            })
            .collect();
        let mut outputs: Vec<_> = (0..n)
            .map(|i| {
                let mut c = candidate.clone();
                c.lineage.origin = CandidateOrigin::JobOutput(key(i));
                c
            })
            .collect();
        for i in 1..n {
            let j = pick(i + 1);
            outputs.swap(i, j)
        }
        let ids: Vec<_> = (0..r).map(stage).collect();
        let mut times = [vec![], vec![]];
        for round in 0..6 {
            for i in 0..2 {
                let trial = (i + round) % 2;
                let start = cpu();
                for _ in 0..runs {
                    let jobs = black_box(&jobs);
                    let outputs = black_box(&outputs);
                    match trial {
                        0 => {
                            let check = original(jobs, outputs);
                            black_box(ids.iter().find(|s| !check(s)));
                        }
                        _ => {
                            let mut check = candidate_stage_lookup(jobs, outputs.iter());
                            black_box(ids.iter().find(|s| !check(s)));
                        }
                    }
                }
                if round > 0 {
                    times[trial].push((cpu() - start) / runs);
                }
            }
        }
        let [a, b] = times.map(|mut v| {
            v.sort_unstable();
            v[2]
        });
        println!("jobs-{n}-stages-{r} {a} {b}");
    }
}
