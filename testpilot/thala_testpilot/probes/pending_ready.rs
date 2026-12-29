use std::hint::black_box;
use thala_domain::{
    budget::Units,
    digest::Digest,
    ids::{JobId, StageId},
    job::{Job, JobRef, JobState},
    next_step::{NextAction as A, ReadyJob, WaitingCondition as W},
};
pub use thala_domain::{facts, next_step};
use thala_testkit::builders::ClaimFactsBuilder;
fn action(seed: &Job, attempt: u32, units: u64) -> A {
    A::ReadyJob(ReadyJob {
        stage: seed.stage.clone(),
        persona: seed.persona,
        agent_model: seed.agent_model.clone(),
        attempt,
        input: seed.input.clone(),
        stage_contract_digest: seed.stage_contract_digest,
        estimated_units: Units(units),
    })
}
fn main() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let mut seed = facts.jobs[0].clone();
    seed.current = true;
    seed.state = JobState::Ready;
    seed.last_runtime_envelope = None;
    let mut x = 431_u64;
    let mut next = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 32) as usize
    };
    let stage = |n: usize| StageId(format!("s{n:04}"));
    for i in 0..8192 {
        facts.jobs.clear();
        facts.launch_pending_jobs.clear();
        let span = next() % 8 + 1;
        for _ in 0..next() % 39 {
            let mut job = seed.clone();
            job.stage = stage(next() % span);
            job.r#ref = JobRef {
                job: JobId(format!("j{}", next() % 5)),
                attempt: 1 + (next() % 3) as u32,
            };
            job.current = next() % 7 != 0;
            if next() % 6 == 0 {
                job.stage_contract_digest = Digest([13; 32]);
            }
            if next() % 8 == 0 {
                facts.launch_pending_jobs.insert(job.r#ref.clone());
            }
            facts.jobs.push(job);
        }
        let mut lists = [Vec::new(), Vec::new()];
        for list in &mut lists {
            for _ in 0..next() % 28 {
                if next() % 8 == 0 {
                    list.push(A::Waiting(W::AgentCapacity));
                    continue;
                }
                let mut job = seed.clone();
                job.stage = stage(next() % (span + 2));
                if next() % 5 == 0 {
                    job.stage_contract_digest = Digest([13; 32]);
                }
                list.push(action(&job, 1 + (next() % 5) as u32, (next() % 130) as u64));
            }
        }
        let old = original::reconcile_pending_ready(&facts, &lists[0], &lists[1]);
        let new = candidate::reconcile_pending_ready(&facts, &lists[0], &lists[1]);
        assert_eq!(old, new, "case {i}");
    }
    println!("8192");
    for (n, reps) in [
        (1, 2000),
        (8, 300),
        (64, 35),
        (256, 4),
        (1024, 1),
        (4096, 1),
    ] {
        for mode in ["keep", "held", "queue", "repeat", "neutral"] {
            facts.jobs.clear();
            facts.launch_pending_jobs.clear();
            let mut actual = Vec::new();
            let mut neutral = Vec::new();
            for i in 0..n {
                let mut job = seed.clone();
                job.stage = stage(if mode == "repeat" { i % 4 } else { i });
                job.r#ref = JobRef {
                    job: JobId(format!("j{i:06}")),
                    attempt: 1,
                };
                let ready = action(&job, 3 + i as u32, 10 + i as u64);
                if mode == "held" {
                    job.current = false;
                    facts.launch_pending_jobs.insert(job.r#ref.clone());
                }
                if mode != "queue" {
                    facts.jobs.push(job);
                }
                if mode == "neutral" {
                    neutral.push(ready)
                } else {
                    actual.push(ready)
                }
            }
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..5 {
                for k in 0..2 {
                    let order = (k + round) % 2;
                    let run = if order == 0 {
                        original::reconcile_pending_ready
                    } else {
                        candidate::reconcile_pending_ready
                    };
                    let start = cpu();
                    for _ in 0..reps {
                        black_box(run(
                            black_box(&facts),
                            black_box(&actual),
                            black_box(&neutral),
                        ));
                    }
                    times[order].push((cpu() - start) / reps);
                }
            }
            let [a, b] = times.map(|mut v| {
                v.sort_unstable();
                v[2]
            });
            println!("{mode}-{n} {a} {b}");
        }
    }
}
