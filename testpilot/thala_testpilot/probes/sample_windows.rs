// 原版與候選版本的取樣順序都須符合逐筆比對，並排除 Docker 探針。
use std::{collections::BTreeMap, hint::black_box};
use thala_domain::trial::{
    docker_probe_sample, EgressHostEventRecord as Event, EgressSampleRecord as Sample,
};
type EgressSampleRecord = Sample;
type EgressHostEventRecord = Event;
fn event(t: u64) -> Event {
    Event {
        observed_unix_ms: t,
        container_addr: "10.4.1.20:45938".into(),
        remote_addr: "203.0.113.1:443".into(),
        proto: "tcp".into(),
        sni: None,
        dns_qname: None,
        session: "a".into(),
    }
}
fn sample(t: u64, i: usize) -> Sample {
    let e = event(t);
    Sample {
        observed_unix_ms: t,
        job: None,
        proto: "tcp".into(),
        socket_state: "ESTABLISHED".into(),
        local_addr: Some(e.container_addr),
        remote_addr: e.remote_addr,
        uid: Some(30000 + i as u32),
    }
}
fn main() {
    let mut r = 34578u64;
    let mut next = || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    for n in 0..8192 {
        let edge = if n % 2 == 0 { 0 } else { u64::MAX - 10000 };
        let mut v = (0..n % 71)
            .map(|i| {
                let mut s = sample(edge + next() % 10001, i);
                match next() % 9 {
                    1 => s.proto = "udp6".into(),
                    2 => s.proto = "tcp6".into(),
                    3 => s.local_addr = None,
                    4 => s.local_addr = Some("other".into()),
                    5 => s.socket_state = "docker-probe".into(),
                    6 => s.remote_addr = "remote".into(),
                    _ => {}
                };
                s
            })
            .collect::<Vec<_>>();
        if n % 3 != 0 {
            v.sort_by_key(|s| s.observed_unix_ms);
            if n % 3 == 2 {
                v.reverse();
            }
        }
        let a = original::SampleIndex::new(&v);
        let b = candidate::SampleIndex::new(&v);
        for i in 0..32 {
            let mut e = event(edge + next() % 10001);
            if i % 3 == 0 {
                e.proto = "udp".into();
            }
            let w = match i % 4 {
                0 => (0, u64::MAX),
                1 => (e.observed_unix_ms, e.observed_unix_ms),
                _ => (edge + next() % 10001, edge + next() % 10001),
            };
            let x = a
                .matching(&e, w)
                .map(std::ptr::from_ref)
                .collect::<Vec<_>>();
            let y = b
                .matching(&e, w)
                .map(std::ptr::from_ref)
                .collect::<Vec<_>>();
            let z = v
                .iter()
                .filter(|s| !docker_probe_sample(s) && original::sample_matches(s, &e, w))
                .map(std::ptr::from_ref)
                .collect::<Vec<_>>();
            assert_eq!(x, y);
            assert_eq!(y, z);
        }
    }
    println!("262144");
    for &(name, n, q, spacing, span) in &[
        ("small", 8usize, 2048usize, 2u64, 4000u64),
        ("ordered", 8192, 512, 100, 4000),
        ("reverse", 8192, 512, 100, 4000),
        ("narrow", 8192, 512, 1, 2),
        ("equal", 4096, 256, 0, 4000),
        ("mixed", 8192, 128, 100, 4000),
        ("many", 8192, 512, 100, 4000),
        ("rollback", 8192, 128, 100, 4000),
    ] {
        let mut v = (0..n)
            .map(|i| sample(i as u64 * spacing, i))
            .collect::<Vec<_>>();
        match name {
            "reverse" => v.reverse(),
            "mixed" => {
                for i in 1..n {
                    let j = next() as usize % (i + 1);
                    v.swap(i, j);
                }
            }
            "many" => {
                for (i, s) in v.iter_mut().enumerate() {
                    if i % 2 == 0 {
                        s.remote_addr = i.to_string();
                    }
                }
            }
            "rollback" => v.rotate_left(n / 4),
            _ => {}
        }
        let queries = (0..q)
            .map(|i| {
                let t = (i * 349 % n) as u64 * spacing;
                (event(t), (t.saturating_sub(span), t + span))
            })
            .collect::<Vec<_>>();
        let mut timing = [vec![], vec![]];
        let mut build = [vec![], vec![]];
        let mut expected = None;
        for round in 0..6 {
            for j in 0..2 {
                let i = (round + j) % 2;
                let t = cpu();
                macro_rules! go {
                    ($ty:path) => {{
                        let index = <$ty>::new(black_box(&v));
                        let u = cpu();
                        let count = black_box(&queries)
                            .iter()
                            .map(|(e, w)| {
                                index
                                    .matching(e, *w)
                                    .map(|s| s.uid.unwrap() as usize)
                                    .sum::<usize>()
                            })
                            .sum::<usize>();
                        let end = cpu();
                        if round > 0 {
                            timing[i].push(end - t);
                            build[i].push(u - t);
                        }
                        assert_eq!(*expected.get_or_insert(count), count);
                    }};
                }
                if i == 0 {
                    go!(original::SampleIndex);
                } else {
                    go!(candidate::SampleIndex);
                }
            }
        }
        for (part, pair) in [("all", timing), ("build", build)] {
            let [before, after] = pair.map(|mut v| {
                v.sort_unstable();
                v[2]
            });
            println!("{name}-{part}-{n}-{q} {before} {after}");
        }
    }
}
