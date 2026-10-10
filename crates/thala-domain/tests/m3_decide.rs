use std::collections::BTreeSet;

use thala_domain::decision::{
    decision_for_answer, AnswerError, AnswerRecord, DecisionKind, FinalApproval,
};
use thala_domain::evidence::FindingDisposition;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    CandidateId, ChildName, EvidenceId, GateId, NonEmptyString, Seq, ShipCandidateId, TreeId,
};
use thala_domain::next_step::{BlockedReason, Question};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn m3_decide_supported_answer_table() {
    let mut facts = ClaimFactsBuilder::t0();
    let candidate = facts.candidates[0].clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        candidate.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("decide-integration-tree"),
        None,
        Seq(120),
    );
    facts.ship_candidates.push(ship.clone());

    let work_diff = match &candidate.identity {
        thala_domain::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        _ => panic!("fixture candidate is a git candidate"),
    };
    for question in [
        Question::FinalApproval(ship.id.clone()),
        Question::ConflictScopeNeedsApproval(ship.id.clone()),
    ] {
        assert_eq!(
            decision_for_answer(&question, &AnswerRecord::Approve, &facts),
            Ok(DecisionKind::FinalApproval(FinalApproval {
                work_diff: work_diff.clone(),
                spec_version: facts.spec.version,
                source_candidate: candidate.id.clone(),
            }))
        );
    }

    let considered = BTreeSet::from([candidate.id.clone()]);
    assert_eq!(
        decision_for_answer(
            &Question::SelectCandidate {
                considered: considered.clone(),
            },
            &AnswerRecord::Select {
                candidate: candidate.id.clone(),
            },
            &facts,
        ),
        Ok(DecisionKind::CandidateSelected {
            selected: candidate.id.clone(),
            considered,
            selection_evidence: BTreeSet::new(),
            spec_version: facts.spec.version,
        })
    );

    let child_name = ChildName::from("child-a");
    assert_eq!(
        decision_for_answer(
            &Question::ApproveChildClaim(child_name.clone()),
            &AnswerRecord::Approve,
            &facts,
        ),
        Ok(DecisionKind::ChildClaimAuthorized {
            child: child_name.as_ref().into(),
            name: child_name,
        })
    );
    assert!(matches!(
        decision_for_answer(
            &Question::ResolveBlocked(BlockedReason::NoEligibleAgentModel),
            &AnswerRecord::Approve,
            &facts,
        ),
        Ok(DecisionKind::BlockedResolved { .. })
    ));
    assert_eq!(
        decision_for_answer(
            &Question::FindingDisposition {
                evidence: EvidenceId::from("ev"),
                finding: "finding".into(),
            },
            &AnswerRecord::Disposition {
                disposition: FindingDisposition::Repair,
            },
            &facts,
        ),
        Ok(DecisionKind::FindingDispositionOverride {
            evidence: EvidenceId::from("ev"),
            finding: "finding".into(),
            disposition: FindingDisposition::Repair,
        })
    );
}

#[test]
fn m3_decide_reject_and_unsupported_answer_table() {
    let facts = ClaimFactsBuilder::t0();
    let question = Question::ApproveSpecChange {
        evidence: EvidenceId::from("ev"),
    };
    let reason = NonEmptyString::new("reject this change").unwrap();
    assert_eq!(
        decision_for_answer(
            &question,
            &AnswerRecord::Reject {
                reason: reason.clone(),
            },
            &facts,
        ),
        Ok(DecisionKind::Reject { reason })
    );

    let unsupported = [
        question,
        Question::RejectOrAdjustAuthorization(GitOperationKind::Archive),
        Question::ApproveGateChange {
            gate: GateId::from("gate"),
            candidate: CandidateId::from("candidate"),
        },
        Question::JudgmentFallback(thala_domain::judgment::JudgmentPoint::AgentModelSelection),
    ];
    for question in unsupported {
        assert_eq!(
            decision_for_answer(&question, &AnswerRecord::Approve, &facts),
            Err(AnswerError::Unsupported)
        );
    }

    assert_eq!(
        decision_for_answer(
            &Question::SelectCandidate {
                considered: BTreeSet::from([CandidateId::from("candidate")]),
            },
            &AnswerRecord::Approve,
            &facts,
        ),
        Err(AnswerError::AnswerNotApplicable)
    );
    assert_eq!(
        decision_for_answer(
            &Question::FinalApproval(ShipCandidateId::from("missing")),
            &AnswerRecord::Approve,
            &facts,
        ),
        Err(AnswerError::AnswerNotApplicable)
    );
}
