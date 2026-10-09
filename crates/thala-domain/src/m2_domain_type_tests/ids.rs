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
fn m2_build_id_uses_candidate_and_integration_tree_contracts() {
    let tree = TreeId::from("tree");
    assert_eq!(
        BuildId::of_integration_tree(&tree),
        BuildId(Digest::of(&("git-tree", &tree)))
    );
    let git = CandidateIdentity::Git {
        tree: tree.clone(),
        base: CommitId::from("base"),
        work_diff: WorkDiffId::from("diff"),
    };
    assert_eq!(
        BuildId::of_candidate(&git),
        BuildId(Digest::of(&("git-tree", &tree)))
    );
    let blob = CandidateIdentity::Blob {
        content_hash: Digest([4; 32]),
        artifact_type: "binary".into(),
    };
    assert_eq!(
        BuildId::of_candidate(&blob),
        BuildId(Digest::of(&("blob", Digest([4; 32]), "binary")))
    );
}

#[test]
fn m2_child_name_default_and_child_authorization_m1_json_load() {
    assert_eq!(ChildName::default(), ChildName(String::new()));
    let old_json = serde_json::json!({"child_claim_authorized":{"child":"child"}});
    assert_eq!(
        serde_json::from_value::<DecisionKind>(old_json).unwrap(),
        DecisionKind::ChildClaimAuthorized {
            child: ClaimId("child".into()),
            name: ChildName::default()
        }
    );
}
