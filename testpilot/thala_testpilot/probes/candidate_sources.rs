use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;
use thala_domain::{
    candidate::{Candidate, CandidateOrigin},
    decision::{Decision, DecisionKind},
    facts::ClaimFacts,
    ids::{CandidateId, ClaimId, CommitId, DecisionId, JobId, Seq},
    job::JobRef,
};
use thala_testkit::builders::ClaimFactsBuilder;
fn original_current(facts: &ClaimFacts, candidates: &[&Candidate]) -> Option<CandidateId> {
    let selected = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter_map(|decision| match &decision.kind {
            DecisionKind::CandidateSelected {
                selected,
                spec_version,
                ..
            } if *spec_version == facts.spec.version => Some((decision.seq, selected.clone())),
            _ => None,
        })
        .max_by_key(|(seq, _)| *seq)
        .map(|(_, selected)| selected)?;
    candidates
        .iter()
        .any(|candidate| candidate.id == selected)
        .then_some(selected)
}
pub(crate) fn original_selection<'a>(
    facts: &'a ClaimFacts,
    candidates: &[&Candidate],
) -> Option<&'a CandidateId> {
    facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter_map(|decision| match &decision.kind {
            DecisionKind::CandidateSelected {
                selected,
                spec_version,
                ..
            } if *spec_version == facts.spec.version
                && candidates.iter().any(|candidate| &candidate.id == selected) =>
            {
                Some((decision.seq, selected))
            }
            _ => None,
        })
        .max_by_key(|(seq, _)| *seq)
        .map(|(_, selected)| selected)
}
pub(crate) fn original_sorted<'a>(
    facts: &'a ClaimFacts,
    contract_violation_jobs: &BTreeSet<JobRef>,
) -> Vec<&'a Candidate> {
    let excluded = if contract_violation_jobs.is_empty() {
        BTreeSet::new()
    } else {
        // 同一 id 的任一筆來源 job 違規，都會影響這個 id 和它的後代。
        let roots =
            facts
                .candidates
                .iter()
                .filter_map(|candidate| match &candidate.lineage.origin {
                    CandidateOrigin::JobOutput(job) if contract_violation_jobs.contains(job) => {
                        Some(&candidate.id)
                    }
                    _ => None,
                });
        candidate_descendants(&facts.candidates, roots)
    };
    let mut candidates = facts
        .candidates
        .iter()
        .filter(|candidate| {
            candidate.claim == facts.claim.id
                && candidate.spec_version == facts.spec.version
                && candidate.accepted.is_some()
                && !excluded.contains(&candidate.id)
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        (
            left.accepted.as_ref().map_or(0, |accepted| accepted.seq.0),
            &left.id,
        )
            .cmp(&(
                right.accepted.as_ref().map_or(0, |accepted| accepted.seq.0),
                &right.id,
            ))
    });
    candidates
}
fn original(facts: &ClaimFacts, contract_violation_jobs: &BTreeSet<JobRef>) -> Option<CandidateId> {
    let candidates = original_sorted(facts, contract_violation_jobs);
    let selected = original_selection(facts, &candidates);
    let lineage_candidates = if let Some(selected) = selected {
        let descendants = candidate_descendants(&facts.candidates, [selected]);
        candidates
            .into_iter()
            .filter(|candidate| descendants.contains(&candidate.id))
            .collect::<Vec<_>>()
    } else {
        candidates
    };
    let replaced = lineage_candidates
        .iter()
        .filter_map(|candidate| {
            matches!(
                candidate.lineage.origin,
                CandidateOrigin::Resync { .. }
                    | CandidateOrigin::ConflictResolution { .. }
                    | CandidateOrigin::Archive { .. }
            )
            .then(|| candidate.lineage.parent.clone())
            .flatten()
        })
        .collect::<std::collections::BTreeSet<_>>();
    lineage_candidates
        .into_iter()
        .rev()
        .find(|candidate| !replaced.contains(&candidate.id))
        .map(|candidate| candidate.id.clone())
}
fn main() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let seed = facts.candidates[0].clone();
    let mut state = 85291u64;
    let mut pick = |n: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 25) as usize % n
    };
    let id = |k: usize| CandidateId::from(format!("candidate-{k:06}"));
    let seq = |k: usize| Seq(k as u64);
    let job = |k: usize| JobRef {
        job: JobId::from(format!("job-{}", k / 2)),
        attempt: (k % 2) as u32,
    };
    let claim = facts.claim.id.clone();
    let ver = facts.spec.version;
    let decision = |k: usize, s: usize| Decision {
        id: DecisionId::from("choice"),
        claim: Some(claim.clone()),
        seq: seq(s),
        kind: DecisionKind::CandidateSelected {
            selected: id(k),
            considered: BTreeSet::new(),
            selection_evidence: BTreeSet::new(),
            spec_version: ver,
        },
    };
    let mut invalid = BTreeSet::new();
    for turn in 0..4096 {
        let n = pick(44);
        facts.candidates = (0..n)
            .map(|_| {
                let mut c = seed.clone();
                c.id = id(pick(30));
                if pick(8) == 0 {
                    c.spec_version += 1;
                }
                if pick(8) == 0 {
                    c.claim = ClaimId::from("another");
                }
                if pick(6) == 0 {
                    c.accepted = None
                } else {
                    c.accepted.as_mut().unwrap().seq = seq(pick(6));
                }
                let p = id(pick(36));
                c.lineage.parent = if pick(3) == 0 { None } else { Some(p.clone()) };
                c.lineage.origin = match pick(6) {
                    0 => CandidateOrigin::Imported,
                    1 => CandidateOrigin::Resync {
                        from: p,
                        new_base: CommitId::from("base"),
                    },
                    2 => CandidateOrigin::Archive { from: p },
                    _ => CandidateOrigin::JobOutput(job(pick(15))),
                };
                c
            })
            .collect();
        facts.decisions = (0..pick(40))
            .map(|_| {
                let mut d = decision(pick(36), pick(6));
                if pick(6) == 0 {
                    d.claim = None;
                }
                if let DecisionKind::CandidateSelected { spec_version, .. } = &mut d.kind {
                    if pick(4) == 0 {
                        *spec_version += 1;
                    }
                }
                d
            })
            .collect();
        invalid.clear();
        for _ in 0..pick(6) {
            invalid.insert(job(pick(15)));
        }
        let expected = original(&facts, &invalid);
        let actual = current_source_for(&facts, &invalid);
        assert_eq!(expected, actual, "turn {turn}");
        let sorted = original_sorted(&facts, &invalid);
        let other = candidates_current_for_facts(&facts, &invalid);
        assert_eq!(
            sorted
                .iter()
                .map(|c| std::ptr::from_ref(*c))
                .collect::<Vec<_>>(),
            other
                .iter()
                .map(|c| std::ptr::from_ref(*c))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            original_current(&facts, &sorted),
            selected_current_candidate(&facts, &other)
        );
        assert_eq!(
            original_selection(&facts, &sorted),
            latest_current_selection(&facts, &other)
        );
    }
    println!("4096");
    invalid.clear();
    for &(n, d, runs) in &[
        (1, 0, 25000),
        (8, 0, 8000),
        (8, 2, 2000),
        (256, 0, 256),
        (256, 256, 8),
        (2048, 2048, 1),
        (8192, 0, 6),
        (8192, 1, 3),
        (8192, 32, 3),
        (8192, 8192, 1),
    ] {
        facts.candidates = (0..n)
            .map(|i| {
                let mut c = seed.clone();
                c.id = id(i);
                c.accepted.as_mut().unwrap().seq = seq(pick(n));
                c
            })
            .collect();
        facts.decisions = (0..d).map(|i| decision(pick(n), i)).collect();
        let mut times = [vec![], vec![]];
        assert_eq!(
            original(&facts, &invalid),
            current_source_for(&facts, &invalid)
        );
        for round in 0..6 {
            for i in 0..2 {
                let trial = (i + round) % 2;
                let f = [original, current_source_for][trial];
                let start = cpu();
                for _ in 0..runs {
                    black_box(f(black_box(&facts), &invalid));
                }
                if round > 0 {
                    times[trial].push((cpu() - start) / runs);
                }
            }
        }
        let [a, b] = times.map(|mut t| {
            t.sort_unstable();
            t[2]
        });
        println!("{n}/{d} {a} {b}");
    }
}
