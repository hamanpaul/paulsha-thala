use std::{cell::RefCell, collections::BTreeSet, hint::black_box, time::Instant};
use thala_domain::{
    ids, job,
    trial::{container_egress_verdict_with, EgressHostEventRecord},
};
type Job = (job::JobRef, u64, u64);
fn job(n: usize, s: u64, t: u64) -> Job {
    (
        job::JobRef {
            job: ids::JobId(format!("j{}", n / 4)),
            attempt: n as u32 % 4 + 1,
        },
        s,
        t,
    )
}
// 判定值之外，包含判斷是否屬於 daemon 或服務的回呼順序。
fn evaluate(
    input: &[Job],
    times: &[u64],
    range: (u64, u64),
    trace: bool,
    reps: usize,
) -> (u128, String) {
    let host: Vec<_> = times
        .iter()
        .copied()
        .map(|at: u64| EgressHostEventRecord {
            observed_unix_ms: at,
            container_addr: "local".into(),
            remote_addr: if trace {
                format!("addr-{}", at % 49)
            } else {
                "r".to_owned()
            },
            proto: "tcp".into(),
            sni: trace.then(|| format!("s{}", at % 17)),
            dns_qname: None,
            session: "s1".into(),
        })
        .collect();

    let calls = RefCell::new(Vec::<(u64, bool)>::new());
    let run = || {
        container_egress_verdict_with(
            black_box(range),
            black_box(&host),
            &[],
            &[],
            &BTreeSet::new(),
            53,
            black_box(input),
            |e| {
                if trace {
                    calls.borrow_mut().push((e.observed_unix_ms, true));
                    e.observed_unix_ms % 7 == 0
                } else {
                    false
                }
            },
            |e| {
                if trace {
                    calls.borrow_mut().push((e.observed_unix_ms, false));
                    e.observed_unix_ms % 11 == 0
                } else {
                    false
                }
            },
        )
    };
    let start = Instant::now();
    for _ in 1..reps {
        let _ = black_box(run());
    }
    let v = run();
    let ns = start.elapsed().as_nanos();
    let encoded = serde_json::to_string(&(v, calls.into_inner())).unwrap();
    (ns, encoded)
}
fn main() {
    let measure = std::env::args().nth(1).as_deref() == Some("measure");
    let mut seed = 783082571u64;
    let mut draw = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for test in 0..8192 {
        let n = [0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 63, 64, 128, 256, 512][test % 16];
        let mut windows = Vec::new();
        for i in 0..n {
            let t = draw(4000);
            let (s, e) = match draw(11) {
                0 => (0, 0),
                1 => (u64::MAX, u64::MAX),
                2 => (4100, t),
                3 => (t, t),
                4 if test % 31 == 0 => (0, u64::MAX),
                _ => (t, t + draw(76)),
            };
            windows.push(job(i, s, e));
        }
        let mut times = vec![0, 3999, u64::MAX - 1, u64::MAX, 4001];
        for &(_, s, t) in windows.iter().take(5) {
            times.extend([s, s.saturating_sub(1), t, t.saturating_add(1)]);
        }
        for _ in 0..draw(132) {
            times.push(draw(8192));
        }
        if test % 11 == 0 {
            times.truncate(test % 17);
        }
        let range = match test % 16 {
            0 => (4000, 2000),
            1 => (0, 0),
            2 => (500, 1300),
            _ => (0, u64::MAX),
        };
        if !measure {
            println!("{}", evaluate(&windows, &times, range, true, 1).1);
        }
    }
    if !measure {
        return;
    }
    for (n, m, rep) in [
        (8usize, 128usize, 600),
        (128, 256, 128),
        (512, 16384, 3),
        (4096, 4096, 1),
        (16384, 512, 1),
        (16384, 1, 4),
    ] {
        for (mode, kind) in ["miss", "first", "last", "disordered", "overlap"]
            .iter()
            .enumerate()
        {
            let windows: Vec<Job> = (0..n)
                .map(|i| {
                    let t = if mode == 3 { draw(n as u64) } else { i as u64 };
                    job(i, t * 4, t * 4 + if mode == 4 { n as u64 * 2 } else { 2 })
                })
                .collect();
            let times: Vec<u64> = (0..m)
                .map(|i| match mode {
                    0 => n as u64 * 5,
                    1 => 0,
                    2 => n as u64 * 4 - 2,
                    _ => i as u64 * 59 % (n as u64 * 5),
                })
                .collect();
            let (ns, verdicts) = evaluate(&windows, &times, (0, u64::MAX), false, rep);
            println!("{n}-{m}-{kind} {rep} {ns} {verdicts}");
        }
    }
}
