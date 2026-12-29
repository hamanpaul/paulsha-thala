#[allow(unused_imports)]
use std::collections::{BTreeMap, BTreeSet};
use std::{hint::black_box, time::Instant};
use thala_domain::{digest::Digest, job::TrackedFileBaseline};

fn file(index: usize) -> TrackedFileBaseline {
    TrackedFileBaseline {
        path: format!("src/組件-{index:06}/lib.rs"),
        mode: 0o100644,
        digest: Digest([index as u8; 32]),
    }
}

fn small(mut code: usize) -> Vec<TrackedFileBaseline> {
    let mut items = Vec::new();
    while code != 0 {
        code -= 1;
        let digit = code % 4;
        let mut item = file(usize::from(digit == 3));
        if digit == 1 {
            item.mode = 0o100755;
        } else if digit == 2 {
            item.digest = Digest([42; 32]);
        }
        items.push(item);
        code /= 4;
    }
    items
}

fn main() {
    if std::env::args().nth(1).is_none() {
        // 每側長度零至三，四種元素包含同一路徑但不同模式或內容。
        for l in 0..85 {
            for r in 0..85 {
                println!(
                    "{:?}",
                    baseline_mismatch_paths(&mut small(l), &mut small(r))
                        .into_iter()
                        .take(17)
                        .collect::<Vec<_>>()
                );
            }
        }
        return;
    }
    for (kind, count, repeats) in [
        ("same", 16, 4096),
        ("same", 16384, 2),
        ("last", 16384, 2),
        ("many", 16384, 2),
        ("reverse", 16384, 1),
        ("duplicate", 16384, 1),
    ] {
        let mut left: Vec<_> = (0..count).map(file).collect();
        let mut right = left.clone();
        match kind {
            "last" => right.last_mut().unwrap().mode = 0o100755,
            "many" => right.retain(|item| item.digest.0[0] % 2 == 0),
            "reverse" => left.reverse(),
            "duplicate" => right.extend((0..100).rev().map(|i| TrackedFileBaseline {
                mode: 0o100755,
                ..file(i)
            })),
            _ => {}
        }
        let start = Instant::now();
        for _ in 0..repeats {
            let _ = black_box(
                baseline_mismatch_paths(black_box(&mut left), black_box(&mut right))
                    .into_iter()
                    .take(17)
                    .collect::<Vec<_>>(),
            );
        }
        let ns = start.elapsed().as_nanos();
        let result = baseline_mismatch_paths(&mut left, &mut right)
            .into_iter()
            .take(17)
            .collect::<Vec<_>>();
        println!("{kind}-{count} {repeats} {ns} {result:?}");
    }
}
