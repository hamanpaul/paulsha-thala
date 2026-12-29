use thala_domain::trial::EgressHostEventRecord as Event;

use std::hint::black_box;
type EgressHostEventRecord = Event;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
fn event(i: usize, k: usize, t: u64, name: Option<usize>) -> Event {
    Event {
        observed_unix_ms: t,
        container_addr: format!("10.0.3.7:{}", 3000 + k % 31),
        remote_addr: format!("203.0.{}.190:443", k / 31),
        proto: ["tcp", "udp", "UDP", "tcp6", "tcp"][k % 5].into(),
        sni: name
            .filter(|n| n % 4 != 2)
            .map(|n| format!("host{n}.example.org")),
        dns_qname: name
            .filter(|n| n % 2 == 0)
            .map(|n| format!("n{n}.example.org")),
        session: format!("session-{}", i % 2),
    }
}
fn verify() {
    let mut r = 0x857e58931fc7a866u64;
    let mut rand = || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    for seq in 0..16384 {
        let n = rand() as usize % 123;
        let keys = rand() % 5 + 1;
        let max_names = 1 + rand() % 8;
        let mut v = Vec::new();
        for i in 0..n {
            let k = (rand() % keys) as usize;
            let t = match rand() % 5 {
                0 => rand() % 500000,
                1 => (rand() % 13) * 60000 + (rand() % 3),
                2 => {
                    u64::MAX
                        - [0, 1, 59999, 60000, 60001, 119999, 120000, 120001][rand() as usize % 8]
                }
                _ => [
                    0, 1, 59999, 60000, 60001, 119999, 120000, 120001, 180001, 240001, 300001,
                ][rand() as usize % 11],
            };
            let name = (rand() % 3 != 1).then(|| (rand() % max_names) as usize);
            v.push(event(i, k, t, name))
        }
        let want = original::join_connection_names(&v);
        let got = candidate::join_connection_names((&v[..]).into());
        assert_eq!(want, got, "seq={seq} ref");
        assert_eq!(
            want,
            candidate::join_connection_names(v.into()),
            "seq={seq} owned"
        );
    }
    println!("16384")
}
fn main() {
    verify();
    for &(name, n, keys, names, step, runs) in &[
        ("one", 8, 1, 1, 4u64, 2000),
        ("different", 1024, 1024, 1, 3, 32),
        ("distinct", 4096, 4, 4096, 65000, 4),
        ("ties", 1024, 1, 3, 2, 1),
        ("repeat", 2048, 1, 1, 2, 1),
        ("distant", 8192, 4, 1, 250000, 3),
        ("matched", 8192, 4, 1, 115, 2),
        ("many", 16000, 1, 1, 1, 1),
        ("alternate", 4096, 1, 4, 1, 1),
        ("unordered", 4096, 1, 3, 1, 1),
        ("supply", 2048, 1, 64, 1, 1),
    ] {
        let v: Vec<_> = (0..n)
            .map(|i| {
                event(
                    i,
                    (i / 2) % keys,
                    if name == "unordered" {
                        ((i * 127) % 120001) as u64
                    } else {
                        i as u64 * step
                    },
                    (i % 2 == 0).then_some(i / 2 % names),
                )
            })
            .collect();
        assert_eq!(
            original::join_connection_names(&v),
            candidate::join_connection_names(v.clone().into()),
            "{name}"
        );
        let mut data = [Vec::new(), Vec::new()];
        for round in 0..6 {
            for j in 0..2 {
                let idx = (round + j) % 2;
                let mut total = 0;
                for _ in 0..runs {
                    let src = black_box(v.clone());
                    let t = cpu();
                    let got = if idx == 0 {
                        original::join_connection_names(&src)
                    } else {
                        candidate::join_connection_names(src.into())
                    };
                    black_box(got);
                    total += cpu() - t;
                }
                if round > 0 {
                    data[idx].push(total / runs);
                }
            }
        }
        let [a, b] = data.map(|mut t| {
            t.sort_unstable();
            t[2]
        });
        println!("{name}-{n} {a} {b}");
    }
}
