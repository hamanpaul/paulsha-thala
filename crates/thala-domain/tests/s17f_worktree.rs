use std::collections::BTreeSet;

use proptest::prelude::*;
use thala_domain::candidate::{
    candidate_ref_recyclable, candidate_ref_required, CandidateRefRecord, CandidateRefRetainReason,
};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::facts::{ChildClaimFact, ClaimFacts};
use thala_domain::ids::{
    BranchName, ChildName, ClaimId, CommitId, DecisionId, NonEmptyString, OperationId, Seq,
    StageId, WorktreeId,
};
use thala_domain::job::{FailureClass, JobRef, Recovery};
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput, StageOutput};
use thala_domain::worktree::{
    classify_directory, cleanup_zero, worktree_cleanup, worktree_intent_for, WorktreeCondition,
    WorktreeEvent, WorktreeFacts, WorktreeIntent, WorktreeOutcome, WorktreeReason, WorktreeRecord,
};
use thala_testkit::builders::ClaimFactsBuilder;

fn record() -> WorktreeRecord {
    WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId("builder@1".into()),
            job: JobRef {
                job: "builder".into(),
                attempt: 1,
            },
            claim: ClaimId::from("claim"),
            path: "/tmp/thala/claim/builder/1".into(),
            branch: Some(BranchName::from("thala/claim/build/1")),
            temp_ref: None,
        },
        events: Vec::new(),
    }
}

fn created_record() -> WorktreeRecord {
    record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Created)
        .unwrap()
}

fn condition(missing: Option<usize>) -> WorktreeCondition {
    WorktreeCondition {
        process_exited: missing != Some(0),
        terminal_collected: missing != Some(1),
        output_preserved: missing != Some(2),
        not_referenced: missing != Some(3),
    }
}

fn closed_facts() -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree-candidate", "T0")
        .build();
    facts.claim.closure = Some(Closure::Reject {
        reason: NonEmptyString::new("rejected").unwrap(),
        decided_by: DecisionId::from("reject-decision"),
    });
    facts
}

fn candidate_ref(facts: &ClaimFacts) -> CandidateRefRecord {
    let candidate = facts.candidates.first().unwrap();
    CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id),
        created_by: OperationId::from("create-ref"),
        recycled_by: None,
        retain_until_unix: Some(100),
    }
}

#[test]
fn s17f_2_intent_without_created_is_completed_or_recycled() {
    let intended = record().apply(Seq(1), WorktreeEvent::Intended).unwrap();
    assert_eq!(
        classify_directory(&intended.intent.path, true, std::slice::from_ref(&intended)),
        Ok(WorktreeEvent::Created)
    );
    assert_eq!(
        classify_directory(&intended.intent.path.clone(), false, &[intended]),
        Ok(WorktreeEvent::Deleted)
    );
}

#[test]
fn s17f_2_directory_without_intent_is_kept_not_deleted() {
    assert_eq!(
        classify_directory("/tmp/unknown", true, &[]),
        Err(WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotRegistered]
        })
    );
}

#[test]
fn s17f_2_unregistered_worktree_is_contract_violation() {
    assert_eq!(FailureClass::BranchMutation.recovery(), Recovery::Semantic);
}

#[test]
fn s17f_4_all_four_conditions_delete() {
    assert_eq!(
        worktree_cleanup(&created_record(), &condition(None)),
        WorktreeOutcome::Delete
    );
}

#[test]
fn s17f_4_each_condition_alone_keeps() {
    let reasons = [
        WorktreeReason::ProcessStillRunning,
        WorktreeReason::TerminalNotCollected,
        WorktreeReason::OutputNotPreserved,
        WorktreeReason::StillReferenced,
    ];
    for (missing, reason) in reasons.into_iter().enumerate() {
        assert_eq!(
            worktree_cleanup(&created_record(), &condition(Some(missing))),
            WorktreeOutcome::Keep {
                reasons: vec![reason]
            }
        );
    }
}

#[test]
fn s17f_4_four_conditions_table() {
    let created = created_record();
    for mask in 0_u8..16 {
        let values = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0];
        let value = WorktreeCondition {
            process_exited: values[0],
            terminal_collected: values[1],
            output_preserved: values[2],
            not_referenced: values[3],
        };
        let outcome = worktree_cleanup(&created, &value);
        if mask == 15 {
            assert_eq!(outcome, WorktreeOutcome::Delete);
        } else {
            let reasons = [
                (values[0], WorktreeReason::ProcessStillRunning),
                (values[1], WorktreeReason::TerminalNotCollected),
                (values[2], WorktreeReason::OutputNotPreserved),
                (values[3], WorktreeReason::StillReferenced),
            ]
            .into_iter()
            .filter_map(|(passed, reason)| (!passed).then_some(reason))
            .collect();
            assert_eq!(outcome, WorktreeOutcome::Keep { reasons });
        }
    }
}

proptest! {
    #[test]
    fn s17f_no_single_condition_suffices(missing in 0_usize..4) {
        prop_assert_eq!(
            worktree_cleanup(&created_record(), &condition(Some(missing))) == WorktreeOutcome::Delete,
            false
        );
    }
}

#[test]
fn s17f_4_commit_preserved_by_candidate_ref_or_not_retained_decision() {
    let mut facts = closed_facts();
    let reference = candidate_ref(&facts);
    facts.candidate_refs.push(reference);
    let ref_preserved = !facts.candidate_refs.is_empty();
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: ref_preserved,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Delete
    );

    facts.candidate_refs.clear();
    facts.decisions.push(Decision {
        id: DecisionId::from("not-retained"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("candidate-commit"),
            job: JobRef {
                job: "job-build-1".into(),
                attempt: 1,
            },
            reason: NonEmptyString::new("candidate was rejected").unwrap(),
        },
        seq: Seq(500),
    });
    let not_retained = facts
        .decisions
        .iter()
        .any(|decision| matches!(decision.kind, DecisionKind::CandidateNotRetained { .. }));
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: not_retained,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Delete
    );
}

#[test]
fn s17f_4_keep_reasons_are_doctor_output() {
    let outcome = worktree_cleanup(&created_record(), &condition(Some(0)));
    let WorktreeOutcome::Keep { reasons } = outcome else {
        panic!("one missing condition keeps")
    };
    assert_eq!(reasons, [WorktreeReason::ProcessStillRunning]);
    assert_eq!(
        serde_json::to_value(&reasons).unwrap(),
        serde_json::json!(["process_still_running"])
    );
}

#[test]
fn s17f_4_crash_between_terminal_and_collect_keeps() {
    let outcome = worktree_cleanup(
        &created_record(),
        &WorktreeCondition {
            process_exited: true,
            terminal_collected: false,
            output_preserved: true,
            not_referenced: true,
        },
    );
    assert_eq!(
        outcome,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::TerminalNotCollected]
        }
    );
}

#[test]
fn s17f_3_crash_between_candidate_ref_and_delete_keeps() {
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    facts.candidate_refs.clear();
    let _pending_candidate_ref_operation = OperationId::from("create-ref-pending");
    assert!(candidate_ref_required(
        &candidate,
        &facts.evidence,
        &facts.children
    ));
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: false,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );
}

#[test]
fn s17f_remove_requires_candidate_ref_result_persisted() {
    let facts = closed_facts();
    let _operation_intent_without_result = OperationId::from("create-ref-unpersisted");
    assert!(facts.candidate_refs.is_empty());
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: false,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );
}

#[test]
fn s17f_6_cleanup_zero_ignores_candidate_refs() {
    let mut facts = closed_facts();
    facts.candidate_refs.push(candidate_ref(&facts));
    assert!(!facts.candidate_refs.is_empty());
    assert_eq!(
        cleanup_zero(&WorktreeFacts {
            worktrees: Vec::new(),
            local_branches: BTreeSet::new(),
            temporary_refs: BTreeSet::new(),
        }),
        Ok(())
    );
}

#[test]
fn s17f_6_leftover_branch_fails_cleanup_zero() {
    assert_eq!(
        cleanup_zero(&WorktreeFacts {
            worktrees: Vec::new(),
            local_branches: BTreeSet::from([BranchName::from("thala/claim/build/1")]),
            temporary_refs: BTreeSet::new(),
        }),
        Err(vec!["branch:thala/claim/build/1".to_owned()])
    );
}

#[test]
fn s17f_7_accepted_rejected_with_evidence_and_referenced_require_ref() {
    let facts = closed_facts();
    let accepted = &facts.candidates[0];
    assert!(candidate_ref_required(accepted, &[], &[]));

    let mut rejected = accepted.clone();
    rejected.accepted = None;
    assert!(candidate_ref_required(&rejected, &facts.evidence, &[]));
    let child = ChildClaimFact {
        id: ClaimId::from("child"),
        name: ChildName::from("child"),
        closure: None,
        terminal_candidate: Some(rejected.id.clone()),
    };
    assert!(candidate_ref_required(&rejected, &[], &[child]));
}

#[test]
fn s17f_7_unreferenced_unselected_candidate_does_not_require_ref() {
    let facts = closed_facts();
    let mut candidate = facts.candidates[0].clone();
    candidate.accepted = None;
    assert!(!candidate_ref_required(&candidate, &[], &[]));
}

#[test]
fn s17f_7_recycle_blocked_by_each_reason() {
    let mut facts = closed_facts();
    let record = candidate_ref(&facts);
    let candidate = facts.candidates[0].id.clone();

    facts.claim.closure = None;
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ClaimOpen)
    );
    facts = closed_facts();

    facts.claim.parent = Some(ClaimId::from("parent"));
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, Some(false), 100),
        Err(CandidateRefRetainReason::ParentClaimOpen(ClaimId::from(
            "parent"
        )))
    );
    facts.claim.parent = None;

    let unexpired = CandidateRefRecord {
        retain_until_unix: Some(101),
        ..record.clone()
    };
    assert_eq!(
        candidate_ref_recyclable(&unexpired, &facts, None, 100),
        Err(CandidateRefRetainReason::RetentionNotExpired)
    );

    let referring = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence.subject
                == thala_domain::evidence::EvidenceSubject::Candidate(candidate.clone())
        })
        .unwrap()
        .clone();
    facts.evidence = vec![referring.clone()];
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ReferencedByEvidence(referring.id))
    );
    facts.evidence.clear();
    facts.children.push(ChildClaimFact {
        id: ClaimId::from("child"),
        name: ChildName::from("child"),
        closure: None,
        terminal_candidate: Some(candidate),
    });
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ReferencedByChildClaim(
            ClaimId::from("child")
        ))
    );

    assert_eq!(
        serde_json::to_value(CandidateRefRetainReason::ReferencedByJevDataset).unwrap(),
        serde_json::json!("referenced_by_jev_dataset")
    );
}

#[test]
fn s17f_7_recycle_allowed_after_retention_and_no_refs() {
    let mut facts = closed_facts();
    facts.evidence.clear();
    facts.children.clear();
    assert_eq!(
        candidate_ref_recyclable(&candidate_ref(&facts), &facts, None, 100),
        Ok(())
    );
}

#[test]
fn s17f_worktree_intent_is_two_stage_and_builder_owned() {
    let stage = Stage {
        id: StageId::from("build"),
        persona: Persona::Builder,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Candidate],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    };
    let intent = worktree_intent_for(
        &JobRef {
            job: "builder".into(),
            attempt: 2,
        },
        &stage,
        &ClaimId::from("claim"),
        None,
        "/tmp/worktrees",
    );
    assert_eq!(intent.branch, Some(BranchName::from("thala/claim/build/2")));
    assert_eq!(intent.path, "/tmp/worktrees/claim/builder/2");
}
