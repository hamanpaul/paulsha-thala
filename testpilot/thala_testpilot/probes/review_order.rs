// 以同一批 evidence 的位址核對每個位置，重複 ID 的兩筆資料也必須能區分。

use std::{
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
};
use thala_domain::{
    evidence::Evidence,
    facts::ClaimFacts,
    ids::{EvidenceId, Seq},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn run(f: &ClaimFacts, mask: &[bool], new: bool) -> (Vec<usize>, Vec<usize>) {
    let seen = f.evidence.iter().collect::<Vec<_>>();
    let chosen = seen
        .iter()
        .copied()
        .zip(mask)
        .filter_map(|(e, ok)| ok.then_some(e))
        .collect::<Vec<_>>();
    let id = |e: &Evidence| e.origin.attempt;
    let addr = |e: &&Evidence| std::ptr::from_ref(*e) as usize;
    let rejected = if new {
        candidate::diagnostics(f, seen, &chosen)
    } else {
        original::diagnostics(f, seen, &chosen)
    };
    let last = if new {
        candidate::latest_evidence_by_identity(f, &chosen, id)
    } else {
        original::latest_evidence_by_identity(f, &chosen, id)
    };
    (
        rejected.iter().map(addr).collect(),
        last.iter().map(addr).collect(),
    )
}
fn main() {
    let mut f: ClaimFacts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let e = f.evidence[1].clone();
    let mut r = 0x1013de1869fe212bu64;
    let mut rand = || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    for i in 0..8192 {
        f.evidence.clear();
        f.evidence_seq.clear();
        let mut mask = Vec::new();
        for _ in 0..rand() % 33 {
            let mut a = e.clone();
            a.id = EvidenceId::from(format!("id{}", rand() % 15));
            a.origin.attempt = (rand() % 4 + 1) as _;
            if i % 2 == 0 || rand() % 3 > 0 {
                f.evidence_seq.insert(a.id.clone(), Seq(rand() % 12));
            }
            f.evidence.push(a);
            mask.push(if i % 8 == 0 { true } else { rand() % 4 == 0 });
        }
        assert_eq!(run(&f, &mask, false), run(&f, &mask, true));
    }
    println!("8192");
    for n in [0, 1, 32, 8192] {
        f.evidence.clear();
        f.evidence_seq.clear();
        for x in 0..n {
            let mut a = e.clone();
            a.id = EvidenceId::from(format!("e{x}"));
            f.evidence_seq.insert(a.id.clone(), Seq(rand() % 1051));
            f.evidence.push(a);
        }
        for divisor in [0, 1, 2, 16] {
            let mask = (0..n)
                .map(|x| divisor > 0 && x % divisor == 0)
                .collect::<Vec<_>>();
            assert_eq!(run(&f, &mask, false), run(&f, &mask, true));
            let runs = if n < 2 {
                30000
            } else if n < 64 {
                1500
            } else {
                2
            };
            let mut ds = [Vec::new(), Vec::new()];
            for i in 0..9 {
                for j in [i % 2, 1 - i % 2] {
                    let t = cpu();
                    for _ in 0..runs {
                        let _ = black_box(run(&f, &mask, j == 1));
                    }
                    ds[j].push((cpu() - t) / runs);
                }
            }
            for d in &mut ds {
                d.sort_unstable()
            }
            println!("rows-{n}-divisor-{divisor} {} {}", ds[0][4], ds[1][4]);
        }
    }
}
