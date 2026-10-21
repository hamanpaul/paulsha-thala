use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};

use proptest::prelude::*;
use thala_domain::candidate::{
    candidate_ref_recyclable, candidate_ref_required, CandidateOrigin, CandidateRefRecord,
    CandidateRefRetainReason,
};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::facts::{ChildClaimFact, ClaimFacts};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    BranchName, ChildName, ClaimId, CommitId, DecisionId, NonEmptyString, OperationId, RepoId, Seq,
    StageId, TreeId, WorktreeId,
};
use thala_domain::job::{FailureClass, JobRef, Recovery};
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput, StageOutput};
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::worktree::{
    classify_directory, cleanup_zero, worktree_cleanup, worktree_condition, worktree_intent_for,
    WorktreeCondition, WorktreeEvent, WorktreeFacts, WorktreeIntent, WorktreeOutcome,
    WorktreeReason, WorktreeRecord,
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
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tree-candidate"))),
        ship_candidate: None,
        candidate: Some(reference.candidate.clone()),
        child_candidate: None,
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

fn deleted_worktree_for(facts: &ClaimFacts) -> WorktreeRecord {
    let candidate = facts
        .candidates
        .first()
        .expect("fixture contains a candidate");
    let thala_domain::candidate::CandidateOrigin::JobOutput(job) = &candidate.lineage.origin else {
        panic!("fixture candidate comes from a builder job")
    };
    let record = WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId(format!("{}@{}", job.job, job.attempt)),
            job: job.clone(),
            claim: facts.claim.id.clone(),
            path: format!("/tmp/thala/{}/{}", facts.claim.id, job.job),
            branch: None,
            temp_ref: None,
        },
        events: Vec::new(),
    };
    record
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Created)
        .unwrap()
        .apply(Seq(3), WorktreeEvent::Deleted)
        .unwrap()
}

fn assert_deleted_worktree_rejected(facts: &ClaimFacts, expected: &str) {
    let mut with_delete = facts.clone();
    with_delete.worktrees.push(deleted_worktree_for(facts));
    let panic = catch_unwind(AssertUnwindSafe(|| {
        assert_both_paths(&with_delete, &JudgmentStub::unavailable())
    }))
    .expect_err("the production store path must reject an unsafe Deleted event");
    let message = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| {
            panic
                .downcast_ref::<&str>()
                .map(|message| (*message).to_owned())
        })
        .unwrap_or_else(|| "non-string panic payload".to_owned());
    assert!(
        message.contains(expected),
        "unexpected rejection: {message}"
    );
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
fn m2_adv_16_worktree_condition_derives_process_collection_and_candidate_retention() {
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate comes from a builder job")
    };
    let job = facts
        .jobs
        .iter_mut()
        .find(|job| &job.r#ref == job_ref)
        .expect("candidate origin job exists");
    job.state = thala_domain::job::JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "nonce".into(),
    });
    facts.current_runtime_instance_id = "current-runtime".into();
    let mut record = created_record();
    record.intent.job = job_ref.clone();
    record.intent.id = WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt));

    let condition = worktree_condition(&facts, &record);
    assert!(condition.process_exited);
    assert!(condition.terminal_collected);
    assert!(!condition.output_preserved);
    assert!(condition.not_referenced);
    assert_eq!(
        worktree_cleanup(&record, &condition),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );

    let reference = candidate_ref(&facts);
    facts.candidate_refs.push(reference);
    assert!(worktree_condition(&facts, &record).output_preserved);

    facts.candidate_refs[0].recycled_by = Some(OperationId::from("recycle-ref"));
    assert!(!worktree_condition(&facts, &record).output_preserved);
    facts.candidate_refs[0].recycled_by = None;

    facts
        .jobs
        .iter_mut()
        .find(|row| row.r#ref == *job_ref)
        .unwrap()
        .state = thala_domain::job::JobState::Terminal { collected: false };
    assert!(!worktree_condition(&facts, &record).terminal_collected);

    facts.current_runtime_instance_id.clear();
    assert!(!worktree_condition(&facts, &record).process_exited);
    facts.current_runtime_instance_id = "old-runtime".into();
    assert!(!worktree_condition(&facts, &record).process_exited);
}

#[test]
fn m2_adv_16_unaccepted_output_needs_candidate_not_retained_decision() {
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate comes from a builder job")
    };
    let mut record = created_record();
    record.intent.job = job_ref.clone();
    record.intent.id = WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt));
    facts.decisions.push(Decision {
        id: DecisionId::from("not-retained-cannot-preserve-accepted-output"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("candidate-commit"),
            job: job_ref.clone(),
            reason: NonEmptyString::new("accepted output still needs a live ref").unwrap(),
        },
        seq: Seq(498),
    });
    assert!(!worktree_condition(&facts, &record).output_preserved);
    facts.decisions.retain(|decision| {
        decision.id != DecisionId::from("not-retained-cannot-preserve-accepted-output")
    });

    facts
        .candidates
        .iter_mut()
        .find(|row| row.id == candidate.id)
        .unwrap()
        .accepted = None;
    facts.evidence.clear();
    let output = worktree_condition(&facts, &record);
    assert!(!output.output_preserved);

    facts.decisions.push(Decision {
        id: DecisionId::from("not-retained-for-unaccepted-output"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("candidate-commit"),
            job: job_ref.clone(),
            reason: NonEmptyString::new("output was rejected").unwrap(),
        },
        seq: Seq(499),
    });
    assert!(worktree_condition(&facts, &record).output_preserved);

    facts.candidates.clear();
    assert!(worktree_condition(&facts, &record).output_preserved);
}

#[test]
fn m2_adv_16_non_builder_and_no_output_need_no_candidate_retention() {
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate comes from a builder job")
    };
    let mut record = created_record();
    record.intent.job = job_ref.clone();
    record.intent.id = WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt));

    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .persona = Persona::Reviewer;
    assert!(worktree_condition(&facts, &record).output_preserved);

    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .persona = Persona::Builder;
    facts.candidates.clear();
    facts.decisions.push(Decision {
        id: DecisionId::from("not-retained-for-empty-builder-output"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("candidate-commit"),
            job: job_ref.clone(),
            reason: NonEmptyString::new("builder produced no retained candidate").unwrap(),
        },
        seq: Seq(500),
    });
    assert!(worktree_condition(&facts, &record).output_preserved);
}

#[test]
fn m2_adv_29_conflict_resolution_output_uses_accepted_by_job_identity() {
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    let producer = candidate
        .accepted
        .as_ref()
        .and_then(|accepted| accepted.by_job.clone())
        .expect("accepted fixture output records its producer job");
    facts.candidates[0].lineage.origin = CandidateOrigin::ConflictResolution {
        from: candidate.id.clone(),
        ship_candidate: thala_domain::ids::ShipCandidateId::from("conflict-ship"),
    };
    let producer_job = facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == producer)
        .unwrap();
    producer_job.state = thala_domain::job::JobState::Terminal { collected: true };
    producer_job.last_runtime_envelope = Some(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 10,
        process_start_time: 20,
        process_group_id: 30,
        nonce: "m2-adv-29-nonce".into(),
    });
    facts.current_runtime_instance_id = "current-runtime".into();
    let mut worktree = created_record();
    worktree.intent.job = producer.clone();
    worktree.intent.id = WorktreeId(format!("{}@{}", producer.job, producer.attempt));

    let observed = worktree_condition(&facts, &worktree);
    assert!(!observed.output_preserved);
    assert_eq!(
        worktree_cleanup(
            &worktree,
            &WorktreeCondition {
                output_preserved: observed.output_preserved,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );

    add_candidate_ref(&mut facts);
    let mut current = facts.jobs[0].clone();
    current.r#ref = JobRef {
        job: "m2-adv-29-current-reviewer".into(),
        attempt: 1,
    };
    current.persona = Persona::Reviewer;
    current.current = true;
    // WP12b r9 (a)：已收取（Terminal collected）的 job 不再參照候選；此處須為未收取的 current job。
    current.state = thala_domain::job::JobState::Ready;
    current.input.candidate_input = Some(candidate.id.clone());
    current.input.ship_candidate_input = None;
    facts.jobs.push(current);

    let condition = worktree_condition(&facts, &worktree);
    assert!(condition.output_preserved);
    assert_eq!(
        worktree_cleanup(&worktree, &condition),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced]
        }
    );
}

#[test]
fn m2_adv_30_builder_without_candidate_or_decision_keeps_worktree() {
    let mut facts = closed_facts();
    let producer = match &facts.candidates[0].lineage.origin {
        CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    let producer_job = facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == producer)
        .expect("builder output producer exists");
    producer_job.state = thala_domain::job::JobState::Terminal { collected: true };
    producer_job.last_runtime_envelope = Some(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "m2-adv-30-nonce".into(),
    });
    facts.current_runtime_instance_id = "current-runtime".into();
    facts.candidates.clear();
    facts.evidence.clear();
    let mut worktree = created_record();
    worktree.intent.job = producer.clone();
    worktree.intent.id = WorktreeId(format!("{}@{}", producer.job, producer.attempt));

    let observed = worktree_condition(&facts, &worktree);
    assert!(!observed.output_preserved);
    assert_eq!(
        worktree_cleanup(&worktree, &observed),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );

    facts.decisions.push(Decision {
        id: DecisionId::from("m2-adv-30-no-output-not-retained"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("m2-adv-30-no-output-commit"),
            job: producer,
            reason: NonEmptyString::new("builder worktree has no candidate output").unwrap(),
        },
        seq: Seq(500),
    });
    let preserved = worktree_condition(&facts, &worktree);
    assert!(preserved.output_preserved);
    assert_eq!(
        worktree_cleanup(&worktree, &preserved),
        WorktreeOutcome::Delete,
        "CandidateNotRetained permits cleanup when no candidate row exists"
    );
}

#[test]
fn m2_adv_16_current_candidate_ship_and_child_inputs_keep_worktree() {
    let mut facts = closed_facts();
    let candidate = facts.candidates[0].clone();
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate comes from a builder job")
    };
    // WP12b r9 (a)：builder fixture 為 Terminal collected；此測試驗證未收取 job 的參照，故設為 Ready。
    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .state = thala_domain::job::JobState::Ready;
    let mut record = created_record();
    record.intent.job = job_ref.clone();
    record.intent.id = WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt));

    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .input
        .candidate_input = Some(candidate.id.clone());
    assert!(!worktree_condition(&facts, &record).not_referenced);
    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .current = false;
    assert!(worktree_condition(&facts, &record).not_referenced);
    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .current = true;

    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .input
        .candidate_input = None;
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        candidate.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("ship-input-tip"),
        },
        MergeStrategy::Squash,
        TreeId::from("ship-input-tree"),
        None,
        Seq(1),
    );
    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .input
        .ship_candidate_input = Some(ship.id.clone());
    facts.ship_candidates.push(ship);
    assert!(!worktree_condition(&facts, &record).not_referenced);

    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .input
        .ship_candidate_input = None;
    facts.children.push(ChildClaimFact {
        id: ClaimId::from("child-output-reference"),
        name: ChildName::from("child-output-reference"),
        closure: None,
        terminal_candidate: Some(candidate.id),
    });
    assert!(!worktree_condition(&facts, &record).not_referenced);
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
    let candidate_without_retention = facts.candidates[0].clone();
    assert!(candidate_ref_required(
        &candidate_without_retention,
        &facts.evidence,
        &facts.children
    ));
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
    assert_deleted_worktree_rejected(&facts, "candidate ref 保留再刪 worktree");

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
    assert!(candidate_ref_required(
        &candidate_without_retention,
        &accepted_with_not_retained.evidence,
        &accepted_with_not_retained.children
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
    // SQLite rejects this malformed combination at CandidateNotRetained insertion.

    let reference = add_candidate_ref(&mut facts);
    assert_eq!(reference.candidate, candidate_without_retention.id);
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: true,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Delete
    );
    let mut with_deleted_event = facts.clone();
    with_deleted_event
        .worktrees
        .push(deleted_worktree_for(&facts));
    assert_both_paths(&with_deleted_event, &JudgmentStub::unavailable());

    facts.candidate_refs.clear();
    facts.candidates[0].accepted = None;
    facts.evidence.clear();
    facts.git_operations.clear();
    let candidate = facts.candidates[0].clone();
    let builder_job = match &candidate.lineage.origin {
        thala_domain::candidate::CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    facts.decisions.push(Decision {
        id: DecisionId::from("not-retained"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("candidate-commit"),
            job: builder_job.clone(),
            reason: NonEmptyString::new("candidate was rejected").unwrap(),
        },
        seq: Seq(500),
    });
    assert!(matches!(
        &candidate.lineage.origin,
        thala_domain::candidate::CandidateOrigin::JobOutput(job) if job == &builder_job
    ));
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: true,
                ..condition(None)
            }
        ),
        WorktreeOutcome::Delete
    );
    let mut with_deleted_event = facts.clone();
    with_deleted_event
        .worktrees
        .push(deleted_worktree_for(&facts));
    assert_both_paths(&with_deleted_event, &JudgmentStub::unavailable());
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
    let candidate = facts.candidates[0].clone();
    facts.candidate_refs.clear();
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
    assert_deleted_worktree_rejected(&facts, "candidate ref 保留再刪 worktree");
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
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tree-candidate"))),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(490),
        result: None,
    };
    facts.git_operations.push(create_ref.clone());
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
    assert_deleted_worktree_rejected(&facts, "candidate ref 保留再刪 worktree");

    // The production fixture writer refuses to persist a candidate_refs row before
    // its CreateCandidateRef operation has a successful result.
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id),
        created_by: create_ref.id.clone(),
        recycled_by: None,
        retain_until_unix: None,
    });
    assert_deleted_worktree_rejected(&facts, "未成功完成 create_candidate_ref");

    // Persisting the success and canonical ref lets the SQLite Deleted trigger pass.
    facts.git_operations[0].result = Some(GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate: None,
        pr_number: None,
        resync: None,
        archive: None,
        completed_seq: Seq(491),
    });
    let mut with_deleted_event = facts.clone();
    with_deleted_event
        .worktrees
        .push(deleted_worktree_for(&facts));
    assert_both_paths(&with_deleted_event, &JudgmentStub::unavailable());
    assert_eq!(
        worktree_cleanup(
            &created_record(),
            &WorktreeCondition {
                output_preserved: true,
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
    // WorktreeFacts intentionally has no candidate_refs field. This tests the pure
    // cleanup_zero contract; WP4 still needs production ClaimFacts assembly that
    // excludes candidate refs from the observed temporary-ref set.
    let assembled = WorktreeFacts {
        worktrees: facts.worktrees.clone(),
        local_branches: BTreeSet::new(),
        temporary_refs: BTreeSet::new(),
    };
    assert!(facts
        .candidate_refs
        .iter()
        .any(|reference| reference == &candidate_reference));
    assert!(!assembled
        .temporary_refs
        .contains(&candidate_reference.ref_name));
    assert_eq!(cleanup_zero(&assembled), Ok(()));
    let mut incorrect_assembly = assembled.clone();
    incorrect_assembly
        .temporary_refs
        .insert(candidate_reference.ref_name.clone());
    assert_eq!(
        cleanup_zero(&incorrect_assembly),
        Err(vec![format!("ref:{}", candidate_reference.ref_name)]),
        "cleanup_zero consumes only the explicit temporary-ref set"
    );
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
    // JEV-dataset input. WP9 must align §10.4/§13.8 with that test contract.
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
    // m3-wp7-r8-rulings (a): the intent path is joined per component, so the expected value
    // uses the platform separator (identical to the old string on Unix).
    let expected_path = std::path::Path::new("/tmp/worktrees")
        .join("claim")
        .join("builder")
        .join("2");
    assert_eq!(intent.path, expected_path.to_string_lossy());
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

fn m3_wp7_r8_builder_stage() -> Stage {
    Stage {
        id: StageId::from("build"),
        persona: Persona::Builder,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Candidate],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    }
}

// domain 純函式的 purity lint 禁止 src 內出現平台 cfg，因此平台相關的路徑測試放在 integration test。
#[cfg(unix)]
#[test]
fn m3_wp7_r8_worktree_intent_path_keeps_linux_string_layout() {
    let job = JobRef {
        job: "builder".into(),
        attempt: 2,
    };
    for (root, expected) in [
        ("/tmp/worktrees", "/tmp/worktrees/claim/builder/2"),
        ("/tmp/worktrees/", "/tmp/worktrees/claim/builder/2"),
        ("/", "/claim/builder/2"),
    ] {
        let intent = worktree_intent_for(
            &job,
            &m3_wp7_r8_builder_stage(),
            &ClaimId::from("claim"),
            None,
            root,
        );
        assert_eq!(intent.path, expected, "worktree root {root:?}");
    }
}

#[cfg(windows)]
#[test]
fn m3_wp7_r8_worktree_intent_path_uses_only_backslashes_on_windows() {
    let job = JobRef {
        job: "builder".into(),
        attempt: 2,
    };
    for root in ["C:\\thala\\worktrees", "C:\\thala\\worktrees\\"] {
        let intent = worktree_intent_for(
            &job,
            &m3_wp7_r8_builder_stage(),
            &ClaimId::from("claim"),
            None,
            root,
        );
        assert_eq!(
            intent.path, "C:\\thala\\worktrees\\claim\\builder\\2",
            "worktree root {root:?}"
        );
        assert!(!intent.path.contains('/'), "{}", intent.path);
    }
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
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("candidate-tree"))),
        ship_candidate: None,
        candidate: Some(thala_domain::ids::CandidateId::from("candidate")),
        child_candidate: None,
        requested_seq: Seq(1),
        result: None,
    };
    git.bind_operation_ref(&create.id, candidate_ref);
    assert!(matches!(
        git.execute(&create).unwrap(),
        GitOperationResult::Succeeded { .. }
    ));

    let create_other_root = GitOperation {
        id: OperationId::from("create-other-root-ref"),
        claim: ClaimId::from("claim"),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(other_root.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("other-root-tree"))),
        ship_candidate: None,
        candidate: Some(thala_domain::ids::CandidateId::from("other-root")),
        child_candidate: None,
        requested_seq: Seq(2),
        result: None,
    };
    git.bind_operation_ref(
        &create_other_root.id,
        "refs/thala/candidates/claim/other-root",
    );
    assert!(matches!(
        git.execute(&create_other_root).unwrap(),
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
        candidate: Some(thala_domain::ids::CandidateId::from("other-root")),
        child_candidate: None,
        requested_seq: Seq(3),
        result: None,
    };
    git.bind_operation_ref(
        &remove_other_root.id,
        "refs/thala/candidates/claim/other-root",
    );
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
        candidate: Some(thala_domain::ids::CandidateId::from("candidate")),
        child_candidate: None,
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
