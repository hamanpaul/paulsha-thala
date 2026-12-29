use std::{
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
};
use thala_domain::{
    authorization::AgentModel, ids::ClaimId, intervention::JobCheckpointKind, job::JobRef,
    measurement::ParallelWindowView, trial::IsolationProbeRecord,
};
fn setup(
    n: usize,
    mut seed: u64,
    kind: usize,
) -> (
    Vec<RouteIsolationEvidence>,
    BTreeSet<(String, String)>,
    CertifiedWindows,
) {
    let mut rand = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 24
    };
    let mut windows = Vec::new();
    let mut roots = BTreeMap::new();
    let mut routes = Vec::new();
    let mut required = BTreeSet::new();
    let root = |i| ClaimId::from(format!("root-{i}"));
    let arities = if kind == 0 {
        rand() % 8 + 1
    } else if kind == 6 {
        n as u64
    } else {
        8
    };
    for i in 0..n as u64 {
        let (start, end) = match kind {
            0 => (rand() % 50, rand() % 50),
            2 => (i * 2, i * 2 + 2),
            3 => (0, 10),
            5 => (5000, 6000),
            _ => (i, i + n as u64 + 3),
        };
        let name = format!(
            "m{}",
            if kind == 0 {
                rand() % arities
            } else {
                i % arities
            }
        );
        let job = format!(
            "job-{:05}",
            if kind == 0 {
                rand() % (n as u64 / 2 + 1)
            } else {
                i
            }
        );
        let uid = match kind {
            0 => (rand() % 4) as u32,
            3 => 1,
            _ => (i % 19) as u32,
        };
        let mut r = route(&name, &job, uid, [start, end]);
        if kind == 0 {
            r.job.attempt = (rand() % 2 + 1) as u32;
            if rand() % 7 == 0 {
                r.agent_model.model = "X".into();
            }
        }
        if kind != 0 || rand() % 3 != 0 {
            roots.insert(r.job.clone(), root(rand() % 4));
        }
        if kind != 0 || rand() % 2 == 0 {
            required.insert(route_key(&r.agent_model));
        }
        routes.push(r);
    }
    if kind == 0 && rand() % 3 == 0 {
        required.insert(("missing".into(), "m".into()));
    }
    let repo = "target";
    for _ in 0..if kind == 0 { rand() % 5 } else { 1 } {
        let mut claims = BTreeSet::new();
        for i in 0..4 {
            if kind != 0 || rand() % 3 != 0 {
                claims.insert(root(i));
            }
        }
        let (start_unix, end_unix) = match kind {
            0 => (rand() % 25, rand() % 65),
            5 => (0, 4000),
            _ => (0, 100000),
        };
        windows.push(ParallelWindowView {
            repo: if kind == 0 && rand() % 6 == 0 {
                "extra".into()
            } else {
                repo.into()
            },
            start_unix,
            end_unix,
            claims,
            min_concurrent_claims: 3,
            gap_tolerance_secs: 300,
            isolation_violations: 0,
            certified: if kind == 0 {
                rand() % 4 != 0
            } else {
                kind != 4
            },
        });
    }
    (
        routes,
        required,
        CertifiedWindows::new(repo, &windows, roots),
    )
}
fn main() {
    for i in 1..=8192 {
        let (r, k, c) = setup((i * 37) % 53, 123 + i as u64, 0);
        assert_eq!(
            old::latest_per_route(&r),
            new::latest_per_route(&r),
            "latest {i}"
        );
        for w in [&c, &c.without_time_limit()] {
            assert_eq!(
                old::concurrent_routes(&r, &k, w),
                new::concurrent_routes(&r, &k, w),
                "concurrent {i}"
            );

            assert_eq!(
                old::overlap_combination(&r, &k, w),
                new::overlap_combination(&r, &k, w),
                "seed {i}"
            );
        }
    }
    println!("8192");
    for (n, k, rounds, repeat) in [
        (4, 1, 7, 200),
        (16, 1, 7, 50),
        (64, 1, 7, 20),
        (256, 1, 7, 2),
        (1024, 1, 5, 1),
        (2048, 1, 3, 1),
        (2048, 2, 5, 1),
        (2048, 3, 5, 1),
        (1024, 4, 5, 1),
        (1024, 5, 5, 1),
        (512, 6, 3, 1),
    ] {
        let (r, keys, c) = setup(n, 321, k);
        let mut data = [vec![], vec![]];
        let orig = old::overlap_combination(&r, &keys, &c);
        assert_eq!(orig, new::overlap_combination(&r, &keys, &c));
        for i in 0..rounds {
            for v in [i % 2, 1 - i % 2] {
                let func = if v == 0 {
                    old::overlap_combination
                } else {
                    new::overlap_combination
                };
                let t = cpu();
                for _ in 0..repeat {
                    black_box(func(black_box(&r), black_box(&keys), black_box(&c)));
                }
                data[v].push((cpu() - t) / repeat);
            }
        }
        for x in &mut data {
            x.sort_unstable();
        }
        let (a, b) = (data[0][rounds / 2], data[1][rounds / 2]);
        println!("routes-{n}-{k} {a} {b}");
    }
}
