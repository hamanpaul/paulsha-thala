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
use crate::ship_candidate::{MergeStrategy, ShipBlocker, TargetTip};
use crate::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use crate::spec::{AcceptanceCriterion, JevTypedFields, Spec, VerificationKind};
use crate::workflow::Workflow;
use crate::worktree::m2_test_support::*;
use crate::worktree::*;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn m2_independent_review_count_deduplicates_by_the_selected_identity() {
    let make = |job_name: &str, harness: &str, model_name: &str| {
        let mut value = evidence(
            EvidenceSubject::Candidate(CandidateId("c".into())),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Pass,
            BTreeMap::new(),
            Persona::Reviewer,
            model_name,
        );
        value.origin = JobRef {
            job: JobId(job_name.into()),
            attempt: 1,
        };
        value.provenance.agent_model.harness = harness.into();
        value.accepted = true;
        value
    };
    let values = vec![
        make("j1", "a", "m1"),
        make("j2", "a", "m1"),
        make("j3", "b", "m1"),
        make("j4", "b", "m2"),
    ];
    assert_eq!(
        independent_review_count(&values, IndependenceRequirement::None),
        4
    );
    assert_eq!(
        independent_review_count(&values, IndependenceRequirement::DifferentAgentModel),
        3
    );
    assert_eq!(
        independent_review_count(&values, IndependenceRequirement::DifferentHarness),
        2
    );
    let mut ignored = values.clone();
    ignored[0].accepted = false;
    assert_eq!(
        independent_review_count(&ignored, IndependenceRequirement::None),
        3
    );
}

#[test]
fn m2_new_question_diagnostic_intent_and_blocker_labels_match_spec() {
    assert_eq!(
        super::question_label(&crate::next_step::Question::ApproveGateChange {
            gate: GateId::from("ci"),
            candidate: CandidateId::from("candidate"),
        }),
        "請主 agent 核准 gate 變更"
    );
    assert_eq!(
        super::question_label(&crate::next_step::Question::SelectCandidate {
            considered: BTreeSet::new(),
        }),
        "請主 agent 選擇 candidate"
    );
    assert_eq!(
        super::git_intent_label(&crate::next_step::GitOperationIntent::Resync {
            source: CandidateId::from("candidate"),
            source_commit: CommitId::from("source"),
            new_base: TargetTip {
                repo: crate::ids::RepoId::from("repo"),
                branch: BranchName::from("main"),
                commit: CommitId::from("target"),
            },
        }),
        "git 操作：sync candidate 到新 target"
    );
    assert_eq!(
        super::ship_blocker_label(&ShipBlocker::ShipGateNotPassed(GateId::from("ci"))),
        Some("ship gate 尚未通過")
    );
    assert_eq!(
        super::ship_blocker_label(&ShipBlocker::SelectionMissing),
        Some("尚無 candidate 選擇")
    );
    assert_eq!(
        super::ship_blocker_label(&ShipBlocker::SourceCandidateMissing),
        None
    );
    assert_eq!(
        super::diagnostic_label(&crate::next_step::Diagnostic::SelectionCriterionUnmapped {
            criterion: AcceptanceCriterionId::from("AC-1"),
        }),
        Some("selection 準則對不到 spec 驗收標準")
    );
    assert_eq!(
        super::diagnostic_label(&crate::next_step::Diagnostic::GateImplementationTouched {
            gate: GateId::from("ci"),
            candidate: CandidateId::from("candidate"),
            path: "ci/check.sh".into(),
        }),
        Some("candidate 修改了 gate 實作路徑")
    );
}
