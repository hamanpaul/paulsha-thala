use std::collections::BTreeSet;
use std::hint::black_box;
use std::io::{self, Write};
use thala_domain::candidate::Surface;
use thala_domain::gate::{gate_self_modification, Gate};
use thala_domain::ids::GateRevision;

fn gate(implementation_paths: BTreeSet<String>) -> Gate {
    Gate {
        id: "gate".into(),
        revision: GateRevision(1),
        how_to_execute: "true".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::WorkDiff]),
        ship_required: false,
        implementation_paths,
    }
}

fn compare() {
    let mut output = io::BufWriter::new(io::stdout().lock());
    // 一個位元組記錄命中原始清單的哪個位置，另外保留「未知」和「未命中」。
    for paths in [
        [
            "", "a", "a/", "a//", "a/b", "a/b/", "a/b/c", "a/c", "a0", "b/",
        ],
        [
            "/", "/b", "b", "b/c", "b/c/d", "b/c/d/", "b/c//", "b/", "b/\0", "b/c/d//",
        ],
        [
            "文/",
            "文/章",
            "文/章/",
            "文/章/節",
            "e\u{301}/",
            "é/",
            "é/z",
            "é/za",
            "./..",
            "..",
        ],
    ] {
        let all: Vec<BTreeSet<String>> = (0..1 << paths.len())
            .map(|bits: u32| {
                paths
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| bits >> i & 1 == 1)
                    .map(|(_, p)| p.to_string())
                    .collect()
            })
            .collect();
        for list in &all {
            let gate = gate(list.clone());
            for touched in std::iter::once(None).chain(all.iter().map(Some)) {
                let code = match gate_self_modification(&gate, touched) {
                    Ok(()) => 0,
                    Err(p) if p == "<unknown>" => 1,
                    Err(p) => 2 + paths.iter().position(|s| *s == p).unwrap() as u8,
                };
                output.write_all(&[code]).unwrap();
            }
        }
    }

    let mut sample = gate(BTreeSet::new());
    for len in 0..=9 {
        for mut index in 0..4_usize.pow(len) {
            let mut path = String::new();
            for _ in 0..len {
                path.push(['/', 'a', '.', '文'][index % 4]);
                index /= 4;
            }
            sample.implementation_paths = BTreeSet::from([path]);
            output
                .write_all(&[u8::from(sample.validate().is_ok())])
                .unwrap();
        }
    }
    output.flush().unwrap();
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return compare();
    }
    let count = args[0].parse::<usize>().unwrap();
    let files = args[1].parse::<usize>().unwrap();
    let loops = args[2].parse::<usize>().unwrap();
    let hit = args[3] == "hit";
    let gate = gate(
        (0..count)
            .map(|i| format!("test/{:05}{}", 2 * i, if i % 2 == 0 { "/" } else { "" }))
            .collect(),
    );
    let mut touched = (0..files)
        .map(|i| format!("test/{:05}/data", 2 * i + 1))
        .collect::<BTreeSet<_>>();
    if hit {
        touched.insert("test/00000/entry".into());
    }
    let start = cpu();
    for _ in 0..loops {
        let result = gate_self_modification(black_box(&gate), Some(black_box(&touched)));
        assert_eq!(
            black_box(result.as_ref().err().map(String::as_str)),
            hit.then_some("test/00000/")
        );
    }
    println!("{}", cpu() - start);
}
