//! 審查收斂規則（#26）。
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{CandidateId, Seq};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, Question,
};
use thala_domain::persona::Persona;
use thala_domain::ports::DeterministicFallback;
use thala_domain::review::{
    blocking_findings, failed_reviews, previous_failure, repair_chain, FindingSeverityKind,
    ReviewFindingRecord,
};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

/// 三次建置，後一次都是修復前一次。前兩個 candidate 審查失敗，第三個由 `last` 決定。
fn repaired_twice(last: EvidenceVerdict) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("converge")
        .accepted_candidate("tree-1", "T0")
        .accepted_candidate("tree-2", "T0")
        .accepted_candidate("tree-3", "T0")
        .build();
    let ids = facts
        .candidates
        .iter()
        .map(|value| value.id.clone())
        .collect::<Vec<_>>();
    for (index, id) in ids.iter().enumerate() {
        let thala_domain::candidate::CandidateOrigin::JobOutput(origin) =
            facts.candidates[index].lineage.origin.clone()
        else {
            panic!("fixture candidate 由 builder 產出");
        };
        facts.candidates[index].accepted.as_mut().unwrap().seq = Seq(index as u64 + 1);
        let job = facts.jobs.iter_mut().find(|job| job.r#ref == origin);
        job.unwrap().input.candidate_input = index.checked_sub(1).map(|index| ids[index].clone());
        let verdict = if index == 2 {
            last.clone()
        } else {
            fail(&format!("第 {} 輪", index + 1))
        };
        let review = facts.evidence.iter_mut().find(|value| {
            on(value, id) && matches!(value.producer, EvidenceProducer::Reviewer { .. })
        });
        review.unwrap().verdict = verdict;
    }
    facts
}

fn on(evidence: &Evidence, id: &CandidateId) -> bool {
    evidence.subject == EvidenceSubject::Candidate(id.clone())
}

fn fail(id: &str) -> EvidenceVerdict {
    EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: id.into(),
            disposition: FindingDisposition::Repair,
        }],
    }
}

fn derive(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("{closure:?}"),
    }
}

#[test]
fn severity_and_earlier_failures_decide_what_blocks() {
    use FindingSeverityKind::{High, Low, Medium};
    let findings = || {
        [None, Some(High), Some(Medium), Some(Low)]
            .map(|severity| ReviewFindingRecord {
                id: format!("{severity:?}"),
                disposition: FindingDisposition::Repair,
                severity,
            })
            .to_vec()
    };
    let blocking = |failed| {
        blocking_findings(findings(), failed)
            .into_iter()
            .map(|finding| finding.id)
            .collect::<Vec<_>>()
    };
    let all = ["None", "Some(High)", "Some(Medium)"];
    assert_eq!(blocking(0), all);
    assert_eq!(blocking(1), all);
    // 沒有標示嚴重度的舊格式一律阻擋。
    assert_eq!(blocking(2), all[..2]);
}

#[test]
fn repairs_accumulate_failed_reviews_across_candidates() {
    let facts = repaired_twice(EvidenceVerdict::Pass);
    let ids = facts
        .candidates
        .iter()
        .map(|value| value.id.clone())
        .collect::<Vec<_>>();
    let chain = repair_chain(&facts, &ids[2]);
    let chain = chain.iter().map(|value| &value.id).collect::<Vec<_>>();
    assert_eq!(chain, [&ids[2], &ids[1], &ids[0]]);
    assert_eq!(
        ids.iter()
            .map(|id| failed_reviews(&facts, id))
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let (previous, findings) = previous_failure(&facts, &ids[2]).unwrap();
    assert_eq!(
        (&previous.id, findings[0].id.as_str()),
        (&ids[1], "第 2 輪")
    );
    assert!(previous_failure(&facts, &ids[0]).is_none());

    // 輸入互相指向時不能無限追溯。
    let mut looped = facts.clone();
    for job in &mut looped.jobs {
        if job.persona == Persona::Builder {
            job.input.candidate_input = Some(ids[2].clone());
        }
    }
    assert_eq!(repair_chain(&looped, &ids[2]).len(), 1);
}

/// 修復產出的 candidate 沒有 lineage parent。以前輪數在每次修復後歸零，授權的上限等於沒有作用。
#[test]
fn review_limit_counts_rounds_before_each_repair() {
    let mut facts = repaired_twice(fail("第 3 輪"));
    facts.evidence_seq.extend(
        facts
            .evidence
            .iter()
            .map(|value| (value.id.clone(), Seq(1))),
    );
    facts.authorization.adversarial_review_limit = 3;
    let step = derive(&facts);
    assert_eq!(
        step.trace.reconciled.current_source.as_ref(),
        Some(&facts.candidates[2].id)
    );
    assert_eq!(step.trace.reconciled.adversarial_rounds, 3);

    let exhausted = |step: &NextStep, wanted: u32| {
        step.actions().iter().any(|action| {
            let (NextAction::Blocked { reason }
            | NextAction::AskMainAgent(Question::ResolveBlocked(reason))) = action
            else {
                return false;
            };
            *reason == BlockedReason::AdversarialReviewExhausted { rounds: wanted }
        })
    };

    // 第三個 candidate 剛修好、還沒審查。前兩次失敗已達上限時要停下來，未達上限則照常審查。
    let latest = facts.candidates[2].id.clone();
    facts.evidence.retain(|value| {
        !(on(value, &latest) && matches!(value.producer, EvidenceProducer::Reviewer { .. }))
    });
    facts.authorization.adversarial_review_limit = 2;
    assert!(
        exhausted(&derive(&facts), 2),
        "{:?}",
        derive(&facts).actions()
    );
    facts.authorization.adversarial_review_limit = 3;
    assert!(!exhausted(&derive(&facts), 2));
}

/// 規格問題與要求再審不能因為標成中低嚴重度而放過。
#[test]
fn spec_issues_and_re_reviews_always_block() {
    for disposition in [FindingDisposition::SpecIssue, FindingDisposition::ReReview] {
        let finding = ReviewFindingRecord {
            id: "規則互相衝突".into(),
            disposition: disposition.clone(),
            severity: Some(FindingSeverityKind::Low),
        };
        let blocking = blocking_findings(vec![finding], 5);
        assert_eq!(blocking[0].disposition, disposition);
    }
}

/// 修訂 spec 之前的失敗不計入新版。
#[test]
fn failures_before_a_spec_revision_do_not_count() {
    let mut facts = repaired_twice(EvidenceVerdict::Pass);
    let latest = facts.candidates[2].id.clone();
    facts.spec.version += 1;
    facts.candidates[2].spec_version += 1;
    assert_eq!(repair_chain(&facts, &latest).len(), 1);
    assert_eq!(failed_reviews(&facts, &latest), 0);
    assert!(previous_failure(&facts, &latest).is_none());
}
