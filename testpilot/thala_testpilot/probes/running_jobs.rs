use std::{hint::black_box, time::Instant};
use thala_domain::{
    ids::{JobId, StageId},
    job::{Job, JobRef},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn original<'a>(jobs: &[Job], running: &'a [JobRef], stage: &StageId) -> Option<&'a JobRef> {
    running
        .iter()
        .find(|r| jobs.iter().any(|j| j.r#ref == **r && j.stage == *stage))
}
type Lookup = for<'a, 'b, 'c> fn(&'b [Job], &'a [JobRef], &'c StageId) -> Option<&'a JobRef>;
fn main() {
    let init = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let mut seed = init.jobs[0].clone();
    let target = StageId::from("run");
    let other = StageId::from("alt");
    seed.stage = other.clone();
    let mut x = 71_u64;
    let mut next = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 32) as usize
    };
    let reference = |i: usize| JobRef {
        job: JobId(format!("j{:05}", i / 4)),
        attempt: 1 + (i % 4) as u32,
    };
    let variants: &[Lookup] = &[original, running_job_for_stage];
    for i in 0..8192 {
        let mut jobs = vec![seed.clone(); next() % 71];
        let mut running: Vec<_> = (0..next() % 67).map(|_| reference(next() % 120)).collect();
        for job in &mut jobs {
            job.r#ref = reference(next() % 120);
            if next() % 7 <= i % 7 {
                job.stage = target.clone();
            }
        }
        if i % 2 == 0 {
            running.sort_unstable();
        }
        let expected = original(&jobs, &running, &target);
        for fun in variants {
            assert_eq!(fun(&jobs, &running, &target), expected, "{i}");
        }
    }
    println!("8192");
    for (jobs_n, active, rep) in [
        (8, 0, 8000),
        (8, 1, 8000),
        (64, 4, 500),
        (512, 32, 25),
        (2048, 256, 2),
        (8192, 1024, 1),
    ] {
        let r: Vec<_> = (0..active).map(|n| reference(n + jobs_n)).collect();
        for mode in ["absent", "first", "second", "last", "busy", "other", "past"] {
            let mut jobs = vec![seed.clone(); jobs_n];
            for (i, j) in jobs.iter_mut().enumerate() {
                j.r#ref = reference(i);
                if mode == "busy" || mode == "past" || mode == "other" && i % 8 == 0 {
                    j.stage = target.clone();
                }
            }
            if active > 0 {
                for (i, job) in jobs.iter_mut().rev().take(active).enumerate() {
                    job.r#ref = r[active - 1 - i].clone();
                }
                if mode == "second" && active > 1 {
                    jobs[0].stage = target.clone();
                    jobs[0].r#ref = r[1].clone();
                }
                if mode == "past" {
                    for job in &mut jobs[jobs_n - active..] {
                        job.stage = other.clone();
                    }
                }
                if mode == "last" {
                    jobs.last_mut().unwrap().stage = target.clone();
                }
                if mode == "first" {
                    jobs[0].stage = target.clone();
                    jobs[0].r#ref = r[0].clone();
                }
            }
            let mut timings = vec![Vec::new(); variants.len()];
            for z in 0..5 {
                for k in 0..variants.len() {
                    let idx = (k + z) % variants.len();
                    let run = variants[idx];
                    let start = Instant::now();
                    for _ in 0..rep {
                        black_box(run(black_box(&jobs), black_box(&r), black_box(&target)));
                    }
                    timings[idx].push(start.elapsed().as_nanos() / rep);
                }
            }
            for sample in &mut timings {
                sample.sort_unstable();
            }
            println!(
                "{jobs_n}/{active}/{mode} {} {}",
                timings[0][2], timings[1][2]
            );
        }
    }
}
