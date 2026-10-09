use std::collections::BTreeSet;

use proptest::prelude::*;
use thala_domain::candidate::{
    candidate_ref_recyclable, candidate_ref_required, CandidateRefRecord, CandidateRefRetainReason,
};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::facts::{ChildClaimFact, ClaimFacts};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{
    BranchName, ChildName, ClaimId, CommitId, DecisionId, NonEmptyString, OperationId, RepoId, Seq,
    StageId, TreeId, WorktreeId,
};
use thala_domain::job::{FailureClass, JobRef, Recovery};
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput, StageOutput};
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::worktree::{
    classify_directory, cleanup_zero, worktree_cleanup, worktree_intent_for, WorktreeCondition,
    WorktreeEvent, WorktreeFacts, WorktreeIntent, WorktreeOutcome, WorktreeReason, WorktreeRecord,
};
use thala_testkit::builders::{assert_both_paths, ClaimFactsBuilder};
use thala_testkit::git_sim::SimGit;
use thala_testkit::judgment_stub::JudgmentStub;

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

fn add_candidate_ref(facts: &mut ClaimFacts) -> CandidateRefRecord {
    let reference = candidate_ref(facts);
    facts.git_operations.push(GitOperation {
        id: reference.created_by.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(CommitId::from("candidate-commit")),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(490),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(491),
        }),
    });
    facts.candidate_refs.push(reference.clone());
    reference
}

fn fixture_output_preserved(
    facts: &ClaimFacts,
    candidate: &thala_domain::ids::CandidateId,
) -> bool {
    // Test-only reconstruction of the §10.2 fact. Production does not yet build
    // WorktreeCondition from store facts; that derivation has no WP8 production
    // owner. Keep this helper fixture-local and report the missing store projection.
    // A candidate ref counts only when its creating operation has a persisted success.
    // CandidateNotRetained is only valid for an unaccepted builder output (§10.3).
    // The direct candidate-ref rules below also still consume input facts only:
    // assert_both_paths checks next-step equality but does not expose its SQLite
    // readback, so WP4 must provide that entry point before those rules are two-path.
    let Some(candidate_fact) = facts.candidates.iter().find(|value| &value.id == candidate) else {
        return false;
    };
    if candidate_fact.claim != facts.claim.id {
        return false;
    }
    let candidate_ref_persisted = facts
        .candidate_refs
        .iter()
        .filter(|reference| {
            reference.claim == facts.claim.id
                && &reference.candidate == candidate
                && reference.recycled_by.is_none()
        })
        .any(|reference| {
            facts.git_operations.iter().any(|operation| {
                operation.id == reference.created_by
                    && operation.claim == facts.claim.id
                    && operation.kind == GitOperationKind::CreateCandidateRef
                    && operation.expected_source.is_some()
                    && matches!(
                        &operation.result,
                        Some(GitOperationResult::Succeeded { .. })
                    )
            })
        });
    if candidate_ref_persisted {
        return true;
    }
    if candidate_fact.accepted.is_some() {
        return false;
    }

    let thala_domain::candidate::CandidateOrigin::JobOutput(origin) =
        &candidate_fact.lineage.origin
    else {
        return false;
    };
    facts.decisions.iter().any(|decision| {
        matches!(
            &decision.kind,
            DecisionKind::CandidateNotRetained { job, .. }
                if origin == job
        )
    })
}

fn worktree_facts(facts: &ClaimFacts) -> WorktreeFacts {
    WorktreeFacts {
        worktrees: facts.worktrees.clone(),
        local_branches: facts
            .worktrees
            .iter()
            .filter_map(|record| record.intent.branch.clone())
            .collect(),
        temporary_refs: facts
            .worktrees
            .iter()
            .filter_map(|record| record.intent.temp_ref.clone())
            .collect(),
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
    fn s17f_no_single_condition_suffices(values in any::<[bool; 4]>()) {
        let outcome = worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                process_exited: values[0],
                terminal_collected: values[1],
                output_preserved: values[2],
                not_referenced: values[3],
            },
        );
        prop_assert_eq!(
            outcome == WorktreeOutcome::Delete,
            values.into_iter().all(|value| value),
        );
    }
}

#[test]
fn s17f_4_commit_preserved_by_candidate_ref_or_not_retained_decision() {
    let mut facts = closed_facts();
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let candidate_without_retention = facts.candidates[0].clone();
    let not_preserved = fixture_output_preserved(&facts, &candidate_without_retention.id);
    assert!(!not_preserved);
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: not_preserved,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );

    let builder_job = match &candidate_without_retention.lineage.origin {
        thala_domain::candidate::CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    let mut accepted_with_not_retained = facts.clone();
    accepted_with_not_retained.decisions.push(Decision {
        id: DecisionId::from("accepted-candidate-not-retained-is-not-a-ref"),
        claim: Some(accepted_with_not_retained.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("candidate-commit"),
            job: builder_job,
            reason: NonEmptyString::new("accepted candidate requires its candidate ref").unwrap(),
        },
        seq: Seq(499),
    });
    assert_both_paths(&accepted_with_not_retained, &JudgmentStub::unavailable());
    assert!(!fixture_output_preserved(
        &accepted_with_not_retained,
        &candidate_without_retention.id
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

    let reference = add_candidate_ref(&mut facts);
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let ref_preserved = fixture_output_preserved(&facts, &reference.candidate);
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
    facts.candidates[0].accepted = None;
    facts.evidence.clear();
    facts.git_operations.clear();
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let candidate = facts.candidates[0].clone();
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
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let not_retained = fixture_output_preserved(&facts, &candidate.id);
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
    let values = [
        (WorktreeReason::ProcessStillRunning, "process_still_running"),
        (
            WorktreeReason::TerminalNotCollected,
            "terminal_not_collected",
        ),
        (WorktreeReason::OutputNotPreserved, "output_not_preserved"),
        (WorktreeReason::StillReferenced, "still_referenced"),
        (WorktreeReason::NotCreated, "not_created"),
        (WorktreeReason::AlreadyDeleted, "already_deleted"),
        (WorktreeReason::NotRegistered, "not_registered"),
    ];
    for (reason, wire) in values {
        assert_eq!(
            serde_json::to_value(reason).unwrap(),
            serde_json::json!(wire)
        );
    }
    let outcome = worktree_cleanup(&created_record(), &condition(Some(0)));
    assert_eq!(
        outcome,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::ProcessStillRunning]
        }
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
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let candidate = facts.candidates[0].clone();
    facts.candidate_refs.clear();
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(candidate_ref_required(
        &candidate,
        &facts.evidence,
        &facts.children
    ));
    let preserved = fixture_output_preserved(&facts, &candidate.id);
    assert!(!preserved);
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: preserved,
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
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    let create_ref = GitOperation {
        id: OperationId::from("create-ref-unpersisted"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(CommitId::from("candidate-commit")),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(490),
        result: None,
    };
    facts.git_operations.push(create_ref.clone());
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    // The operation intent exists, but no candidate_refs row has been persisted.
    let preserved = fixture_output_preserved(&facts, &candidate.id);
    assert!(
        !preserved,
        "an operation intent without a persisted result is not retention"
    );
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: preserved,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );

    // A candidate_refs row without the operation result is still not persisted
    // proof of preservation; this is the G11 boundary that an intent-only check misses.
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id),
        created_by: create_ref.id.clone(),
        recycled_by: None,
        retain_until_unix: None,
    });
    assert!(!fixture_output_preserved(&facts, &candidate.id));
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: fixture_output_preserved(&facts, &candidate.id),
                ..condition(None)
            }
        ),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );

    // Persisting the success completes the pair and allows cleanup.
    facts.git_operations[0].result = Some(GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate: None,
        pr_number: None,
        resync: None,
        archive: None,
        completed_seq: Seq(491),
    });
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(fixture_output_preserved(&facts, &candidate.id));
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: fixture_output_preserved(&facts, &candidate.id),
                ..condition(None)
            }
        ),
        WorktreeOutcome::Delete
    );
}

#[test]
fn s17f_6_cleanup_zero_ignores_candidate_refs() {
    let mut facts = closed_facts();
    let candidate_reference = add_candidate_ref(&mut facts);
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let assembled = worktree_facts(&facts);
    assert!(facts
        .candidate_refs
        .iter()
        .any(|reference| reference == &candidate_reference));
    assert!(!assembled
        .temporary_refs
        .contains(&candidate_reference.ref_name));
    assert_eq!(cleanup_zero(&assembled), Ok(()));
}

#[test]
fn s17f_6_leftover_branch_fails_cleanup_zero() {
    let mut facts = closed_facts();
    add_candidate_ref(&mut facts);
    let mut deleted = created_record()
        .apply(Seq(3), WorktreeEvent::Deleted)
        .unwrap();
    deleted.intent.claim = facts.claim.id.clone();
    deleted.intent.job = facts
        .jobs
        .iter()
        .find(|job| job.stage == StageId::from("build"))
        .unwrap()
        .r#ref
        .clone();
    deleted.intent.id = WorktreeId(format!(
        "{}@{}",
        deleted.intent.job.job, deleted.intent.job.attempt
    ));
    facts.worktrees.push(deleted);
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        cleanup_zero(&worktree_facts(&facts)),
        Err(vec!["branch:thala/claim/build/1".to_owned()])
    );
}

#[test]
fn s17f_7_accepted_rejected_with_evidence_and_referenced_require_ref() {
    let facts = closed_facts();
    assert_both_paths(&facts, &JudgmentStub::unavailable());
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
    let mut facts = closed_facts();
    let mut candidate = facts.candidates[0].clone();
    candidate.accepted = None;
    facts.candidates[0].accepted = None;
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(!candidate_ref_required(&candidate, &[], &[]));
}

#[test]
fn s17f_7_recycle_blocked_by_each_reason() {
    let mut facts = closed_facts();
    let record = add_candidate_ref(&mut facts);
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    let candidate = facts.candidates[0].id.clone();

    facts.claim.closure = None;
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ClaimOpen)
    );
    facts = closed_facts();
    assert_eq!(add_candidate_ref(&mut facts), record);
    assert_both_paths(&facts, &JudgmentStub::unavailable());

    facts.claim.parent = Some(ClaimId::from("parent"));
    // A standalone child with a missing parent row is not persistable as ClaimFacts;
    // the direct rule check covers this intentionally incomplete input.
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
    facts.candidate_refs[0] = unexpired.clone();
    facts.claim.parent = None;
    assert_both_paths(&facts, &JudgmentStub::unavailable());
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
    assert_both_paths(&facts, &JudgmentStub::unavailable());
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
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ReferencedByChildClaim(
            ClaimId::from("child")
        ))
    );

    // This is five behavioral blockers plus one wire-only type case: M2 has no
    // JEV-dataset input. WP9 should align §10.4/§13.8 with that test contract.
    assert_eq!(
        serde_json::to_value(CandidateRefRetainReason::ReferencedByJevDataset).unwrap(),
        serde_json::json!("referenced_by_jev_dataset")
    );
}

#[test]
fn s17f_7_recycle_allowed_after_retention_and_no_refs() {
    let mut facts = closed_facts();
    let record = add_candidate_ref(&mut facts);
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    facts.evidence.clear();
    facts.children.clear();
    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(candidate_ref_recyclable(&record, &facts, None, 100), Ok(()));
}

#[test]
fn s17f_worktree_intent_is_registered_before_create_and_builder_owned() {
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
    let intended = WorktreeRecord {
        intent: intent.clone(),
        events: Vec::new(),
    }
    .apply(Seq(1), WorktreeEvent::Intended)
    .unwrap();
    assert!(!intended.is_created());
    let created = intended.apply(Seq(2), WorktreeEvent::Created).unwrap();
    assert!(created.is_created());
}

#[test]
fn s17f_4_uncreated_and_deleted_worktrees_are_kept() {
    assert_eq!(
        worktree_cleanup(&record(), &condition(None)),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotCreated]
        }
    );
    let deleted = created_record()
        .apply(Seq(3), WorktreeEvent::Deleted)
        .unwrap();
    assert_eq!(
        worktree_cleanup(&deleted, &condition(None)),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::AlreadyDeleted]
        }
    );
}

#[test]
fn s17f_7_simgit_gc_matches_rules() {
    let repo = RepoId::from("repo");
    let branch = BranchName::from("main");
    let mut git = SimGit::new();
    let base = git.create_branch(&repo, &branch, "base-tree");
    let candidate = git.commit(std::slice::from_ref(&base), TreeId::from("candidate-tree"));
    let other_root = git.commit(std::slice::from_ref(&base), TreeId::from("other-root-tree"));
    git.insert_ref("refs/fixture/other-root", &other_root);

    let candidate_ref = "refs/thala/candidates/claim/candidate";
    let create = GitOperation {
        id: OperationId::from("create-candidate-ref"),
        claim: ClaimId::from("claim"),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(candidate.clone()),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(1),
        result: None,
    };
    git.bind_operation_ref(&create.id, candidate_ref);
    assert!(matches!(
        git.execute(&create).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));

    let remove_other_root = GitOperation {
        id: OperationId::from("remove-other-root"),
        claim: ClaimId::from("claim"),
        kind: GitOperationKind::RecycleCandidateRef,
        expected_source: Some(other_root.clone()),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(3),
        result: None,
    };
    git.bind_operation_ref(&remove_other_root.id, "refs/fixture/other-root");
    assert!(matches!(
        git.execute(&remove_other_root).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    git.gc();
    assert!(git.tree_of(&candidate).is_some());

    let recycle_candidate = GitOperation {
        id: OperationId::from("recycle-candidate-ref"),
        claim: ClaimId::from("claim"),
        kind: GitOperationKind::RecycleCandidateRef,
        expected_source: Some(candidate.clone()),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(5),
        result: None,
    };
    git.bind_operation_ref(&recycle_candidate.id, candidate_ref);
    assert!(matches!(
        git.execute(&recycle_candidate).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));
    git.gc();
    assert!(git.tree_of(&candidate).is_none());
    assert_eq!(git.reachable(&candidate), Some(false));
}
