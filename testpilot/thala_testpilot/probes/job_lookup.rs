use std::hint::black_box;
use thala_domain::{
    ids::{JobId, StageId},
    job::{Job, JobRef},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn original<'a>(jobs: impl IntoIterator<Item = &'a Job>) -> impl Fn(&JobRef) -> Option<&'a Job> {
    let mut jobs = jobs.into_iter().collect::<Vec<_>>();
    jobs.sort_by(|left, right| left.r#ref.cmp(&right.r#ref));
    // 穩定排序後取同一 job 與 attempt 的第一筆，與原輸入順序一致。
    move |id: &JobRef| {
        let i = jobs.partition_point(|job| &job.r#ref < id);
        jobs.get(i).copied().filter(|job| &job.r#ref == id)
    }
}
fn main() {
    let init = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let seed = &init.jobs[0];
    let stage = StageId::from("pick");
    let other = StageId::from("else");
    let mut state = 71u64;
    let mut pick = |n: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 26) as usize % n
    };
    for cycle in 0..8192 {
        let n = pick(80);
        let mut jobs: Vec<_> = (0..n)
            .map(|_| {
                let mut job = seed.clone();
                job.stage = if pick(2) == 0 {
                    stage.clone()
                } else {
                    other.clone()
                };
                job.r#ref.job = JobId::from(format!("j{}", pick(12)));
                job.r#ref.attempt = pick(3) as u32;
                job
            })
            .collect();
        if cycle % 3 == 0 {
            jobs.sort_by(|a, b| a.r#ref.cmp(&b.r#ref))
        }
        let filter = if cycle % 2 == 0 { Some(&stage) } else { None };
        let a = original(
            jobs.iter()
                .filter(|job| filter.map_or(true, |stage| &job.stage == stage)),
        );
        let matches = jobs
            .iter()
            .filter(|job| filter.map_or(true, |stage| &job.stage == stage));
        let b = jobs_by_reference(matches.clone(), 1);
        let c = jobs_by_reference(matches.clone(), 2);
        let d = jobs_by_reference(matches, 40);
        let mut direct = job_lookup(&jobs, 40);
        for _ in 0..40 {
            let r = JobRef {
                job: JobId::from(format!("j{}", pick(13))),
                attempt: pick(4) as u32,
            };
            let want = a(&r).map(std::ptr::from_ref);
            if filter.is_none() {
                assert_eq!(want, direct(&r).map(std::ptr::from_ref))
            }
            for f in [b(&r), c(&r), d(&r)] {
                assert_eq!(want, f.map(std::ptr::from_ref))
            }
        }
    }
    println!("327680");
    for &(n, q, count) in &[
        (8, 1, 30000),
        (8, 8, 8000),
        (128, 1, 1600),
        (128, 8, 1200),
        (8192, 1, 16),
        (8192, 2, 16),
        (8192, 3, 16),
        (8192, 32, 16),
        (8192, 8192, 6),
    ] {
        for mode in 0..3 {
            let mut jobs: Vec<_> = (0..n)
                .map(|i| {
                    let mut job = seed.clone();
                    job.stage = if i % 4 == 0 {
                        stage.clone()
                    } else {
                        other.clone()
                    };
                    job.r#ref.job = JobId::from(format!("job-{i:06}"));
                    job.r#ref.attempt = i % 4;
                    job
                })
                .collect();
            if mode > 0 {
                for i in 1..jobs.len() {
                    let j = pick(i + 1);
                    jobs.swap(i, j);
                }
            }
            let queries: Vec<_> = (0..q)
                .map(|i| jobs[jobs.len() - 1 - (i * 347 % jobs.len())].r#ref.clone())
                .collect();
            let filter = (mode == 2).then_some(&stage);
            let mut times = [vec![], vec![]];
            for round in 0..8 {
                for i in 0..times.len() {
                    let v = (i + round) % times.len();
                    let start = cpu();
                    for _ in 0..count {
                        let all = black_box(&jobs);

                        match v {
                            0 => {
                                let find = original(
                                    all.iter()
                                        .filter(|job| filter.map_or(true, |s| &job.stage == s)),
                                );
                                for r in &queries {
                                    black_box(find(black_box(r)));
                                }
                            }
                            1 if filter.is_none() => {
                                let mut find = job_lookup(all, q);
                                for r in &queries {
                                    black_box(find(black_box(r)));
                                }
                            }
                            _ => {
                                let find = jobs_by_reference(
                                    all.iter()
                                        .filter(|job| filter.map_or(true, |s| &job.stage == s)),
                                    q,
                                );
                                for r in &queries {
                                    black_box(find(black_box(r)));
                                }
                            }
                        }
                    }
                    if round > 0 {
                        times[v].push((cpu() - start) / count)
                    }
                }
            }
            let [a, b] = times.map(|mut v| {
                v.sort_unstable();
                v[3]
            });
            println!("jobs-{n}-queries-{q}-mode-{mode} {a} {b}");
        }
    }
}
