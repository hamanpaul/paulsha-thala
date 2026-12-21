#![allow(unused_imports)]
use crate::authorization::{AgentModel, ApiFallback, Authorization, IndependenceRequirement};
use crate::candidate::{
    candidate_ref_recyclable, candidate_ref_required, AcceptanceRecord, Candidate, CandidateChecks,
    CandidateIdentity, CandidateOrigin, CandidateRefRecord, CandidateRefRetainReason,
    ContentManifest, Lineage, Surface,
};
use crate::closure::Closure;
use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::evidence::{
    evidence_admissible, evidence_surfaces_complete, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, Provenance,
};
use crate::gate::{bootstrap_gate_pins, gate_self_modification, ship_required_gate_ids, Gate};
use crate::ids::{
    AcceptanceCriterionId, BranchName, BuildId, CandidateId, ChildName, ClaimId, CommitId,
    DecisionId, DomainError, EvidenceId, GateId, GateRevision, JobId, OperationId, PlanId,
    ReservationId, Seq, ShipCandidateId, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId,
    WorktreeId,
};
use crate::job::{
    accept_job_result, input_manifest_covers_stage, BindingMismatch, InputManifest, Job,
    JobOutcome, JobRef, JobResult, JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope,
    Shell,
};
use crate::persona::Persona;
use crate::plan::{
    resolve_required_skills, validate_plan_against_gates, validate_plan_review, GatePin, Plan,
    PlanTask, PlanValidationError, PlanningRisk, Stage, StageInput, StageOutput,
};
use crate::projection::independent_review_count;
use crate::ship_candidate::MergeStrategy;
use crate::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use crate::spec::{AcceptanceCriterion, JevTypedFields, Spec, VerificationKind};
use crate::workflow::Workflow;
use crate::worktree::m2_test_support::*;
use crate::worktree::*;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn m2_worktree_apply_accepts_recovery_and_normal_lifecycle_events() {
    let intended = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap();
    let created = intended.apply(Seq(2), WorktreeEvent::Created).unwrap();
    assert!(created.is_created());
    let failed = created
        .apply(
            Seq(3),
            WorktreeEvent::CleanupFailed {
                reason: "busy".into(),
            },
        )
        .unwrap();
    let failed = failed
        .apply(
            Seq(4),
            WorktreeEvent::CleanupFailed {
                reason: "busy".into(),
            },
        )
        .unwrap();
    let deleted = failed.apply(Seq(5), WorktreeEvent::Deleted).unwrap();
    assert!(deleted.is_deleted());
    assert!(!deleted.is_created());
    assert!(worktree_record()
        .apply(Seq(1), WorktreeEvent::Created)
        .is_err());
    assert!(intended.apply(Seq(3), WorktreeEvent::Intended).is_err());
    let directly_recycled = intended.apply(Seq(3), WorktreeEvent::Deleted).unwrap();
    assert!(directly_recycled.is_deleted());
    assert!(intended
        .apply(
            Seq(3),
            WorktreeEvent::CleanupFailed {
                reason: "early".into()
            }
        )
        .is_err());
    assert!(deleted
        .apply(
            Seq(6),
            WorktreeEvent::CleanupFailed {
                reason: "late".into()
            }
        )
        .is_err());
}

#[test]
fn m2_worktree_cleanup_requires_created_record_and_all_four_conditions() {
    let created = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Created)
        .unwrap();
    let all = WorktreeCondition {
        process_exited: true,
        terminal_collected: true,
        output_preserved: true,
        not_referenced: true,
    };
    assert_eq!(worktree_cleanup(&created, &all), WorktreeOutcome::Delete);
    let expected_reasons = [
        WorktreeReason::ProcessStillRunning,
        WorktreeReason::TerminalNotCollected,
        WorktreeReason::OutputNotPreserved,
        WorktreeReason::StillReferenced,
    ];
    for (missing, expected_reason) in expected_reasons.iter().enumerate() {
        let condition = WorktreeCondition {
            process_exited: missing != 0,
            terminal_collected: missing != 1,
            output_preserved: missing != 2,
            not_referenced: missing != 3,
        };
        assert_eq!(
            worktree_cleanup(&created, &condition),
            WorktreeOutcome::Keep {
                reasons: vec![*expected_reason]
            }
        );
    }
    assert_eq!(
        worktree_cleanup(&worktree_record(), &all),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotCreated]
        }
    );
    let deleted = created.apply(Seq(3), WorktreeEvent::Deleted).unwrap();
    assert_eq!(
        worktree_cleanup(&deleted, &all),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::AlreadyDeleted]
        }
    );
    for mask in 0u8..16 {
        let condition = WorktreeCondition {
            process_exited: mask & 1 != 0,
            terminal_collected: mask & 2 != 0,
            output_preserved: mask & 4 != 0,
            not_referenced: mask & 8 != 0,
        };
        assert_eq!(
            worktree_cleanup(&created, &condition) == WorktreeOutcome::Delete,
            mask == 15
        );
    }
}

#[test]
fn s17f_2_intent_without_created_is_completed_or_recycled() {
    let intended = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap();
    assert_eq!(
        classify_directory(&intended.intent.path, true, std::slice::from_ref(&intended)),
        Ok(WorktreeEvent::Created)
    );
    let intended_path = intended.intent.path.clone();
    assert_eq!(
        classify_directory(&intended_path, false, &[intended]),
        Ok(WorktreeEvent::Deleted)
    );
    let intended = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap();
    let event = classify_directory(
        &intended.intent.path,
        false,
        std::slice::from_ref(&intended),
    )
    .unwrap();
    assert!(worktree_apply(&intended, Seq(2), event)
        .unwrap()
        .is_deleted());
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
fn s17f_2_path_reuse_uses_latest_live_intent() {
    let older = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Deleted)
        .unwrap();
    let newer = worktree_record()
        .apply(Seq(3), WorktreeEvent::Intended)
        .unwrap();
    let reused_path = newer.intent.path.clone();
    assert_eq!(
        classify_directory(&reused_path, true, &[older, newer]),
        Ok(WorktreeEvent::Created)
    );
}

#[test]
fn m2_classify_directory_does_not_report_created_worktree_as_not_created() {
    let created = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Created)
        .unwrap();
    let created_path = created.intent.path.clone();
    assert_eq!(
        classify_directory(&created_path, true, &[created]),
        Err(WorktreeOutcome::Keep {
            reasons: Vec::new()
        })
    );
}

#[test]
fn m2_cleanup_zero_reports_remaining_worktrees_branches_and_temporary_refs() {
    assert!(cleanup_zero(&WorktreeFacts {
        worktrees: Vec::new(),
        local_branches: BTreeSet::new(),
        temporary_refs: BTreeSet::new()
    })
    .is_ok());
    let created = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Created)
        .unwrap();
    assert!(cleanup_zero(&WorktreeFacts {
        worktrees: vec![created],
        local_branches: BTreeSet::new(),
        temporary_refs: BTreeSet::new()
    })
    .is_err());
    assert!(cleanup_zero(&WorktreeFacts {
        worktrees: Vec::new(),
        local_branches: BTreeSet::from([BranchName("branch".into())]),
        temporary_refs: BTreeSet::new()
    })
    .is_err());
    assert!(cleanup_zero(&WorktreeFacts {
        worktrees: Vec::new(),
        local_branches: BTreeSet::new(),
        temporary_refs: BTreeSet::from(["refs/tmp".into()])
    })
    .is_err());
    assert!(cleanup_zero(&WorktreeFacts {
        worktrees: Vec::new(),
        local_branches: BTreeSet::from([BranchName("branch".into())]),
        temporary_refs: BTreeSet::from(["refs/tmp".into()])
    })
    .is_err());
}

#[test]
fn m2_worktree_intent_binds_builder_branch_read_only_and_ship_ref() {
    let builder = job_ref();
    let builder_stage = workflow_stages().remove(0);
    let intent = worktree_intent_for(
        &builder,
        &builder_stage,
        &ClaimId("claim".into()),
        None,
        "/tmp/root",
    );
    assert_eq!(
        intent.branch,
        Some(BranchName("thala/claim/build/1".into()))
    );
    assert_eq!(intent.id, WorktreeId("job@1".into()));
    let reviewer = workflow_stages().remove(1);
    assert_eq!(
        worktree_intent_for(
            &builder,
            &reviewer,
            &ClaimId("claim".into()),
            None,
            "/tmp/root"
        )
        .branch,
        None
    );
    let mut integration = reviewer;
    integration.inputs = vec![StageInput::ShipCandidate];
    let sc = ShipCandidateId("ship".into());
    assert_eq!(
        worktree_intent_for(
            &builder,
            &integration,
            &ClaimId("claim".into()),
            Some(&sc),
            "/tmp/root"
        )
        .temp_ref,
        Some("refs/thala/ship/claim/ship".into())
    );
}

#[test]
fn superseded_unlaunched_builder_worktree_can_be_recycled() {
    let record = worktree_record()
        .apply(Seq(1), WorktreeEvent::Intended)
        .unwrap()
        .apply(Seq(2), WorktreeEvent::Created)
        .unwrap();
    let mut facts = crate::facts::tests::test_claim_facts();
    let mut builder = job(Persona::Builder, None);
    let envelope = builder.last_runtime_envelope.take().unwrap();
    builder.current = false;
    builder.state = JobState::Ready;
    facts.jobs = vec![builder];
    facts.candidates.clear();
    facts.decisions.clear();
    assert_eq!(
        worktree_cleanup(&record, &worktree_condition(&facts, &record)),
        WorktreeOutcome::Delete
    );
    facts.jobs[0].current = true;
    assert!(matches!(
        worktree_cleanup(&record, &worktree_condition(&facts, &record)),
        WorktreeOutcome::Keep { .. }
    ));
    facts.jobs[0].current = false;
    facts.launch_pending_jobs.insert(record.intent.job.clone());
    assert!(matches!(
        worktree_cleanup(&record, &worktree_condition(&facts, &record)),
        WorktreeOutcome::Keep { .. }
    ));
    facts.launch_pending_jobs.clear();
    facts.jobs[0].last_runtime_envelope = Some(envelope);
    assert!(matches!(
        worktree_cleanup(&record, &worktree_condition(&facts, &record)),
        WorktreeOutcome::Keep { .. }
    ));
    facts.jobs[0].last_runtime_envelope = None;
    facts.jobs[0].state = JobState::Terminal { collected: false };
    assert!(matches!(
        worktree_cleanup(&record, &worktree_condition(&facts, &record)),
        WorktreeOutcome::Keep { .. }
    ));
}
