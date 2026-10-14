use std::collections::BTreeSet;

use thala_domain::decision::{
    decision_for_answer, AnswerError, AnswerRecord, DecisionKind, FinalApproval,
};
use thala_domain::evidence::{EvidenceSubject, EvidenceVerdict, FindingDisposition};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    CandidateId, ChildName, EvidenceId, GateId, NonEmptyString, Seq, ShipCandidateId, TreeId,
};
use thala_domain::next_step::{BlockedReason, Question};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn s7_decide_supported_mapping_rows() {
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
    assert_eq!(
        decision_for_answer(
            &Question::FinalApproval(ship.id.clone()),
            &AnswerRecord::Approve,
            &facts,
        ),
        Ok(DecisionKind::FinalApproval(FinalApproval {
            work_diff: work_diff.clone(),
            spec_version: facts.spec.version,
            source_candidate: candidate.id.clone(),
            ship_candidate_id: None,
        }))
    );
    assert_eq!(
        decision_for_answer(
            &Question::ConflictScopeNeedsApproval {
                ship_candidate_id: ship.id.clone(),
                resolution_candidate: candidate.id.clone(),
            },
            &AnswerRecord::Approve,
            &facts,
        ),
        Err(AnswerError::AnswerNotApplicable),
        "conflict-scope approval requires a conflicted ship with an accepted resolution candidate"
    );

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
fn s7_decide_candidate_selection_checks_scope_acceptance_and_evidence_source() {
    let mut facts = ClaimFactsBuilder::t0();
    let selected = facts.candidates[0].id.clone();
    let other = CandidateId::from("candidate-other");
    let outside = CandidateId::from("candidate-outside");
    let considered = BTreeSet::from([selected.clone(), other.clone()]);
    let question = Question::SelectCandidate {
        considered: considered.clone(),
    };

    assert_eq!(
        decision_for_answer(
            &Question::SelectCandidate {
                considered: BTreeSet::from([other.clone()]),
            },
            &AnswerRecord::Select {
                candidate: selected.clone(),
            },
            &facts,
        ),
        Err(AnswerError::AnswerNotApplicable),
        "a selected candidate must be in the question's considered set"
    );

    let mut unaccepted = facts.clone();
    unaccepted.candidates[0].accepted = None;
    assert_eq!(
        decision_for_answer(
            &question,
            &AnswerRecord::Select {
                candidate: selected.clone(),
            },
            &unaccepted,
        ),
        Err(AnswerError::AnswerNotApplicable),
        "a candidate without accepted evidence cannot be selected"
    );

    let mut in_scope = facts.evidence[0].clone();
    in_scope.id = EvidenceId::from("selection-in-scope");
    in_scope.subject = EvidenceSubject::candidate_pair(selected.clone(), other.clone()).unwrap();
    in_scope.verdict = EvidenceVerdict::Preferred {
        winner: selected.clone(),
    };
    let mut out_of_scope = in_scope.clone();
    out_of_scope.id = EvidenceId::from("selection-out-of-scope");
    out_of_scope.subject = EvidenceSubject::candidate_pair(selected.clone(), outside).unwrap();
    let mut unaccepted_evidence = in_scope.clone();
    unaccepted_evidence.id = EvidenceId::from("selection-unaccepted");
    unaccepted_evidence.accepted = false;
    facts
        .evidence
        .extend([in_scope, out_of_scope, unaccepted_evidence]);

    assert_eq!(
        decision_for_answer(
            &question,
            &AnswerRecord::Select {
                candidate: selected.clone(),
            },
            &facts,
        ),
        Ok(DecisionKind::CandidateSelected {
            selected,
            considered,
            selection_evidence: BTreeSet::from([EvidenceId::from("selection-in-scope")]),
            spec_version: facts.spec.version,
        })
    );
}

#[test]
fn s7_decide_final_approval_requires_source_candidate_lookup() {
    let mut facts = ClaimFactsBuilder::t0();
    let source = facts.candidates[0].id.clone();
    let mut ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source,
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("approval-source-lookup-tree"),
        None,
        Seq(120),
    );
    ship.source = CandidateId::from("missing-source-candidate");
    let ship_id = ship.id.clone();
    facts.ship_candidates.push(ship);

    assert_eq!(
        decision_for_answer(
            &Question::FinalApproval(ship_id),
            &AnswerRecord::Approve,
            &facts,
        ),
        Err(AnswerError::AnswerNotApplicable)
    );
}

#[test]
fn s7_decide_mapping_table() {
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
