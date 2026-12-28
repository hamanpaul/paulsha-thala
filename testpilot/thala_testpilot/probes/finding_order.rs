use std::{collections::BTreeMap, hint::black_box};
use thala_domain::{
    decision::{Decision, DecisionKind},
    evidence::{Evidence, EvidenceVerdict, Finding, FindingDisposition},
    facts::ClaimFacts,
    ids::{ClaimId, DecisionId, EvidenceId, NonEmptyString, Seq},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn disposition(i: usize) -> FindingDisposition {
    use FindingDisposition::*;
    match i % 4 {
        0 => Repair,
        1 => ReReview,
        2 => SpecIssue,
        _ => Dismissed {
            reason: NonEmptyString::new(&format!("理由-{i}")).unwrap(),
        },
    }
}
fn populate(f: &mut ClaimFacts, n: usize, d: usize, seed: usize, random: bool) {
    let mut x = seed as u64 + 7;
    let mut draw = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 32) as usize
    };
    let limit = (n * 2 / 3 + 1).max(1);
    f.evidence[0].verdict = EvidenceVerdict::Fail {
        findings: (0..n)
            .map(|i| Finding {
                id: format!("item-{:07}", if random { draw() % limit } else { i }),
                disposition: disposition(if random { draw() } else { i * 4 }),
            })
            .collect(),
    };
    f.decisions.clear();
    for i in 0..d {
        let key = if random { draw() % limit } else { i };
        let claim = if random {
            match draw() % 5 {
                0 => None,
                1 => Some(ClaimId::from("other")),
                _ => Some(f.claim.id.clone()),
            }
        } else {
            Some(f.claim.id.clone())
        };
        f.decisions.push(Decision {
            id: DecisionId::from(format!("dec-{i}")),
            claim,
            seq: Seq(if random {
                (draw() % 8) as u64
            } else {
                i as u64
            }),
            kind: DecisionKind::FindingDispositionOverride {
                evidence: if random && draw() % 6 == 0 {
                    EvidenceId::from("other")
                } else {
                    f.evidence[0].id.clone()
                },
                finding: format!("item-{key:07}"),
                disposition: disposition(if random {
                    draw()
                } else {
                    if i == n.saturating_sub(1) {
                        2
                    } else {
                        i * 4 + 1
                    }
                }),
            },
        });
    }
}
fn run(f: &ClaimFacts, variant: bool, k: usize) -> (u128, u128) {
    let ev = &f.evidence[0];
    let start = cpu();
    for _ in 0..k {
        black_box(if variant {
            new::evidence_dispositions(black_box(f), black_box(ev))
        } else {
            old::evidence_dispositions(black_box(f), black_box(ev))
        });
    }
    let a = u128::from(cpu() - start);
    let start = cpu();
    for _ in 0..k {
        black_box(if variant {
            new::first_spec_issue_finding(black_box(f), black_box(&ev.id))
        } else {
            old::first_spec_issue_finding(black_box(f), black_box(&ev.id))
        });
    }
    (a / k as u128, u128::from(cpu() - start) / k as u128)
}
fn check(f: &ClaimFacts) {
    let ev = &f.evidence[0];
    assert_eq!(
        old::evidence_dispositions(f, ev),
        new::evidence_dispositions(f, ev)
    );
    assert_eq!(
        old::first_spec_issue_finding(f, &ev.id),
        new::first_spec_issue_finding(f, &ev.id)
    );
}
fn main() {
    let mut f = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    check(&f);
    for seed in 0..4096 {
        populate(&mut f, seed % 75, seed * 13 % 121, seed, true);
        check(&f);
    }
    println!("4096");
    for (n, d, k) in [
        (0, 10, 20000),
        (1, 0, 20000),
        (1, 1, 20000),
        (1, 1024, 500),
        (2, 3, 10000),
        (2, 1024, 200),
        (4, 1024, 100),
        (8, 1024, 60),
        (16, 1024, 40),
        (32, 1024, 20),
        (64, 1024, 10),
        (4096, 0, 40),
        (16, 0, 7000),
        (16, 12, 4000),
        (128, 128, 120),
        (512, 2048, 3),
        (2048, 2048, 1),
        (4096, 4096, 1),
    ] {
        populate(&mut f, n, d, 0, false);
        check(&f);
        let mut v = [vec![], vec![], vec![], vec![]];
        for i in 0..8 {
            for t in [i % 2, 1 - i % 2] {
                let (a, b) = run(&f, t == 1, k);
                if i > 0 {
                    v[t].push(a);
                    v[t + 2].push(b);
                }
            }
        }
        for w in &mut v {
            w.sort_unstable();
        }
        println!("dispositions-{n}-{d} {} {}", v[0][3], v[1][3]);
        println!("issue-{n}-{d} {} {}", v[2][3], v[3][3]);
    }
}
