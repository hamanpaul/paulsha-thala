use std::{hint::black_box, path::Path, time::Instant};
use thala_domain::{digest::Digest, plan::PlanTask};
use thala_store::{connection::open_path, facts::load_claim_facts};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn seed(path: &Path, mode: &str, len: usize) {
    assert!(!path.exists());
    let mut facts = ClaimFactsBuilder::development_m3().build();
    let pattern = "Plan alpha 文 ";
    let text = pattern.repeat(len / pattern.len()) + &"a".repeat(len % pattern.len());
    match mode {
        "plan" => facts
            .plan
            .as_mut()
            .unwrap()
            .tasks
            .push(PlanTask { text, done: false }),
        "spec" => facts.spec.goal = text,
        "tiny" => {}
        _ => unreachable!(),
    }
    let db = open_path(path).unwrap();
    write_claim_facts_fixture(&db, &facts).unwrap();
}

fn check() {
    let id = ClaimFactsBuilder::development_m3().build().claim.id;
    for mode in ["plan", "spec"] {
        for len in [
            1, 14, 15, 16, 63, 64, 127, 255, 1023, 1024, 1025, 8191, 8192, 8193, 65536, 131072,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("facts.sqlite");
            seed(&path, mode, len);
            let db = open_path(&path).unwrap();
            let first = load_claim_facts(&db, &id).unwrap();
            let second = load_claim_facts(&db, &id).unwrap();
            assert_eq!(first, second);
            assert_eq!(
                match mode {
                    "plan" => first
                        .plan
                        .as_ref()
                        .unwrap()
                        .tasks
                        .last()
                        .unwrap()
                        .text
                        .len(),
                    _ => first.spec.goal.len(),
                },
                len
            );
            println!("{mode} {len} {}", Digest::of(&(first.plan, first.spec)));
        }
    }
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return check();
    }
    let path = Path::new(&args[1]);
    if args[0] == "seed" {
        return seed(path, &args[2], args[3].parse().unwrap());
    }
    let id = ClaimFactsBuilder::development_m3().build().claim.id;
    let db = open_path(path).unwrap();
    let count = args[2].parse::<usize>().unwrap();
    let (mut elapsed, mut elapsed_cpu, mut size) = (0, 0, 0);
    for _ in 0..count {
        let t = Instant::now();
        let before = cpu();
        let data = load_claim_facts(&db, &id).unwrap();
        elapsed_cpu += cpu() - before;
        elapsed += t.elapsed().as_nanos();
        size += data
            .plan
            .as_ref()
            .unwrap()
            .tasks
            .iter()
            .map(|task| task.text.len())
            .sum::<usize>()
            + data.spec.goal.len();
        black_box(data);
    }
    eprintln!("{elapsed} {elapsed_cpu}");
    println!("{count} {size}");
}
