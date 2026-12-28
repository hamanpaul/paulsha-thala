use std::hint::black_box;
use thala_domain::{
    candidate::{candidate_ref_required, Candidate, CandidateIdentity, CandidateRefRecord},
    facts::ClaimFacts,
    git_operation::{GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult},
    ids::{CandidateId, CommitId, OperationId, Seq, TreeId},
    next_step::{GitOperationIntent, Producer},
    ports::GitHistoryPort,
};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};
fn setup(
    f: &mut ClaimFacts,
    base: &Candidate,
    n: usize,
    m: usize,
    seed: usize,
    kind: usize,
) -> Vec<Producer> {
    let mut x = seed as u64 + 7919;
    let mut rand = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 32) as usize
    };
    let id = |i: usize| CandidateId::from(format!("c-{i:08}"));
    let mut pending = vec![];
    f.candidates.clear();
    f.git_operations.clear();
    f.candidate_refs.clear();
    for i in 0..n {
        let mut c = base.clone();
        c.id = id(if kind == 0 {
            rand() % (n + 7)
        } else {
            n - 1 - i
        });
        if kind == 0 {
            if rand() % 5 == 0 {
                c.accepted = None;
            }
            if rand() % 5 == 0 {
                if let CandidateIdentity::Git { tree, .. } = &mut c.identity {
                    *tree = TreeId::from("x")
                }
            }
        }
        f.candidates.push(c);
    }
    for i in 0..m {
        let k = if kind == 0 {
            rand() % (n + 5)
        } else if kind == 4 {
            n + i
        } else {
            i
        };
        let oid = OperationId::from(format!("op-{i}"));
        match if kind == 0 { rand() % 3 + 1 } else { kind } {
            1 | 4 => f.candidate_refs.push(CandidateRefRecord {
                claim: f.claim.id.clone(),
                candidate: id(k),
                ref_name: format!("ref-{k}"),
                created_by: oid,
                recycled_by: if kind == 0 && rand() % 3 == 0 {
                    Some(OperationId::from("recycled"))
                } else {
                    None
                },
                retain_until_unix: None,
            }),
            2 => f.git_operations.push(GitOperation {
                id: oid,
                claim: f.claim.id.clone(),
                kind: if kind == 0 && rand() % 3 == 0 {
                    GitOperationKind::Resync
                } else {
                    GitOperationKind::CreateCandidateRef
                },
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: if kind == 0 && rand() % 5 == 0 {
                    None
                } else {
                    Some(id(k))
                },
                child_candidate: None,
                requested_seq: Seq(9),
                result: match rand() % 3 {
                    0 => None,
                    1 => Some(GitOperationResult::Failed {
                        failure: GitOperationFailure::Conflict,
                        completed_seq: Seq(10),
                    }),
                    _ => Some(GitOperationResult::Succeeded {
                        receipt: None,
                        ship_candidate: None,
                        pr_number: None,
                        resync: None,
                        archive: None,
                        completed_seq: Seq(10),
                    }),
                },
            }),
            3 => pending.push(Producer::Git(if kind == 0 && rand() % 6 == 0 {
                GitOperationIntent::Archive
            } else {
                GitOperationIntent::CreateCandidateRef {
                    candidate: id(k),
                    source_commit: CommitId::from("T1"),
                }
            })),
            _ => unreachable!(),
        }
    }
    pending
}
fn timed(
    f: &ClaimFacts,
    g: &dyn GitHistoryPort,
    p: &[Producer],
    new: bool,
    k: usize,
) -> (u128, u128) {
    let func = if new {
        new::candidate_ref_producers
    } else {
        old::candidate_ref_producers
    };
    let missing = if new { new::missing } else { old::missing };
    let start = cpu();
    for _ in 0..k {
        black_box(func(black_box(f), g, black_box(p)));
    }
    let a = u128::from(cpu() - start) / (k as u128);
    let start = cpu();
    for _ in 0..k {
        black_box(missing(black_box(f)));
    }
    (a, u128::from(cpu() - start) / (k as u128))
}
fn main() {
    let mut f = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let g = facts_git_for_test(&f);
    let base = f.candidates[0].clone();
    let op = GitOperationKind::CreateCandidateRef;
    f.plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(op);
    f.authorization.allowed_git_operations.insert(op);
    let x = setup(&mut f, &base, 1, 0, 0, 1);
    assert_eq!(old::candidate_ref_producers(&f, &g, &x).len(), 1);
    for i in 0..4096 {
        let p = setup(&mut f, &base, i % 65, (i * 31) % 89, i, 0);
        assert_eq!(
            old::candidate_ref_producers(&f, &g, &p),
            new::candidate_ref_producers(&f, &g, &p),
            "seed {i}"
        );
        assert_eq!(old::missing(&f), new::missing(&f));
    }
    println!("4096");
    for (n, m, kind, k) in [
        (0, 0, 1, 8192),
        (1, 0, 1, 4096),
        (1, 1, 1, 4096),
        (1, 4096, 2, 100),
        (4, 4, 1, 2048),
        (2, 2048, 4, 80),
        (8, 16, 1, 1024),
        (9, 12, 1, 1024),
        (16, 128, 2, 256),
        (32, 128, 0, 128),
        (4096, 0, 1, 2),
        (4096, 1, 1, 2),
        (4096, 1, 2, 2),
        (128, 128, 1, 128),
        (1024, 1024, 1, 3),
        (4096, 4096, 1, 1),
        (4096, 4096, 2, 1),
        (4096, 4096, 3, 1),
        (4096, 4096, 4, 1),
    ] {
        let p = setup(&mut f, &base, n, m, 73, kind);
        assert_eq!(
            old::candidate_ref_producers(&f, &g, &p),
            new::candidate_ref_producers(&f, &g, &p)
        );
        assert_eq!(old::missing(&f), new::missing(&f));
        let mut v = [vec![], vec![], vec![], vec![]];
        for i in 0..8 {
            for t in [i % 2, 1 - i % 2] {
                let (a, b) = timed(&f, &g, &p, t == 1, k);
                if i > 0 {
                    v[t].push(a);
                    v[t + 2].push(b);
                }
            }
        }
        for w in &mut v {
            w.sort_unstable();
        }
        println!("pending-{n}-{m}-{kind} {} {}", v[0][3], v[1][3]);
        println!("missing-{n}-{m}-{kind} {} {}", v[2][3], v[3][3]);
    }
}
