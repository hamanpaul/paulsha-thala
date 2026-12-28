use std::{
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
};
use thala_domain::{
    candidate::{Candidate, SubjectSurfaces},
    evidence::{
        evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    },
    facts::ClaimFacts,
    ids::{AcceptanceCriterionId, CandidateId, StageId},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn original(
    facts: &ClaimFacts,
    stage: &StageId,
    candidates: &[&Candidate],
    mapped: &BTreeSet<AcceptanceCriterionId>,
) -> bool {
    candidates.iter().any(|candidate| {
        let subject = EvidenceSubject::Candidate(candidate.id.clone());
        let surfaces = SubjectSurfaces::new(
            candidate
                .surfaces(
                    facts
                        .latest_spec
                        .as_ref()
                        .unwrap_or(&facts.spec)
                        .content_digest(),
                )
                .surfaces,
            facts.observed_seq,
        );
        facts.evidence.iter().any(|evidence| {
            evidence.accepted
                && evidence.subject == subject
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && facts
                    .jobs
                    .iter()
                    .any(|job| job.r#ref == evidence.origin && &job.stage == stage)
                && (mapped.is_empty() || mapped.is_subset(&evidence.criteria))
                && evidence_applicability(evidence, &subject, &surfaces, &[])
                    == Applicability::Applicable
        })
    })
}
fn main() {
    let f: ClaimFacts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let mut e = f.evidence[1].clone();
    let mut job = f.jobs[0].clone();
    let source = f.candidates[0].clone();
    let stage = StageId::from("review");
    let other = StageId::from("x");
    job.r#ref = e.origin.clone();
    job.stage = stage.clone();
    let mapped = e.criteria.clone();
    e.accepted = true;
    e.freshness = None;
    e.required_surfaces = source.surfaces(f.spec.content_digest()).surfaces;
    let mut r = 0x1013de1869fe212bu64;
    let mut rand = || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    let mut a = f.clone();
    for i in 0..8192 {
        a.evidence.clear();
        a.candidates.clear();
        a.jobs.clear();
        for _ in 0..rand() % 10 {
            let mut x = source.clone();
            x.id = CandidateId::from(format!("id{}", rand() % 7));
            a.candidates.push(x);
        }
        for _ in 0..rand() % 20 {
            let mut x = job.clone();
            x.r#ref.attempt = (rand() % 6) as _;
            x.stage = if rand() % 3 == 0 {
                stage.clone()
            } else {
                other.clone()
            };
            a.jobs.push(x);
        }
        for _ in 0..rand() % 19 {
            let mut x = e.clone();
            x.origin.attempt = (rand() % 6) as _;
            x.accepted = rand() % 3 > 0;
            if rand() % 5 != 0 {
                x.subject =
                    EvidenceSubject::Candidate(CandidateId::from(format!("id{}", rand() % 9)))
            }
            if rand() % 3 == 0 {
                x.criteria.clear();
            }
            if rand() % 4 == 0 {
                x.required_surfaces.insert(
                    thala_domain::candidate::Surface::Spec,
                    thala_domain::digest::Digest([42; 32]),
                );
            }
            if rand() % 3 == 0 {
                x.producer = f.evidence[0].producer;
            }
            a.evidence.push(x)
        }
        let mut m = mapped.clone();
        if i % 7 == 0 {
            m.clear();
        }
        let v = a.candidates.iter().collect::<Vec<_>>();
        assert_eq!(
            original(&a, &stage, &v, &m),
            has_selector_review(&a, &stage, &v, &m),
            "{i}"
        );
    }
    println!("8192");
    for (n, m) in [(1, 1), (1, 8192), (3, 512), (96, 512), (512, 8192)] {
        a.jobs = vec![job.clone()];
        a.candidates.clear();
        for i in 0..n {
            let mut x = source.clone();
            x.id = CandidateId::from(format!("c{i}"));
            a.candidates.push(x)
        }
        let v = a.candidates.iter().collect::<Vec<_>>();
        for mode in [
            "absent",
            "first",
            "last",
            "all",
            "unaccepted",
            "repeated",
            "stale",
            "different",
        ] {
            a.evidence.clear();
            for i in 0..m {
                let mut x = e.clone();
                let k = match mode {
                    "first" if i == 0 => 0,
                    "last" if i + 1 == m => n - 1,
                    "all" | "different" => i % n,
                    "repeated" => 0,
                    "stale" => n - 1,
                    "unaccepted" => {
                        x.accepted = false;
                        i % n
                    }
                    _ => i + n,
                };
                x.subject = EvidenceSubject::Candidate(CandidateId::from(format!("c{k}")));
                if matches!(mode, "repeated" | "stale" | "different") {
                    x.required_surfaces.insert(
                        thala_domain::candidate::Surface::Spec,
                        thala_domain::digest::Digest([77; 32]),
                    );
                }
                a.evidence.push(x)
            }
            let prior = original(&a, &stage, &v, &mapped);
            assert_eq!(prior, has_selector_review(&a, &stage, &v, &mapped));
            assert_eq!(prior, matches!(mode, "first" | "last" | "all"));
            let runs = if m < 4 {
                1000
            } else if m < 1024 {
                5
            } else {
                1
            };
            let mut ds = [Vec::new(), Vec::new()];
            for i in 0..7 {
                for j in [i % 2, 1 - i % 2] {
                    let t = cpu();
                    for _ in 0..runs {
                        black_box(if j == 0 {
                            original(&a, &stage, &v, &mapped)
                        } else {
                            has_selector_review(&a, &stage, &v, &mapped)
                        });
                    }
                    ds[j].push((cpu() - t) / runs);
                }
            }
            for d in &mut ds {
                d.sort_unstable()
            }
            println!("{n}/{m}/{mode} {} {}", ds[0][3], ds[1][3]);
        }
    }
}
