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
fn m2_validate_plan_against_gates_reports_each_additive_error() {
    let wf = workflow();
    let unit = gate("unit", 1, &[Surface::Spec]);
    let unit_identity = unit.identity();
    let skills = skills(Vec::new());
    let empty_spec = spec(Vec::new());

    let unresolved = plan(
        &wf,
        vec![GatePin {
            gate: GateId("missing".into()),
            revision: GateRevision(1),
        }],
        workflow_stages(),
    );
    assert!(validate_plan_against_gates(
        &unresolved,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .iter()
    .any(|error| matches!(error, PlanValidationError::GatePinUnresolved(_))));

    let pinned = plan(&wf, vec![pin(&unit)], workflow_stages());
    assert!(validate_plan_against_gates(
        &pinned,
        None,
        std::slice::from_ref(&unit),
        &BTreeMap::new(),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::GateSourceUnknown(pin(&unit))));
    let sources = BTreeMap::from([(unit_identity, CommitId::from("candidate-only"))]);
    assert!(validate_plan_against_gates(
        &pinned,
        None,
        std::slice::from_ref(&unit),
        &sources,
        &|_| false,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::GateSourceNotOnTarget(pin(&unit))));

    let mut ship_gate = gate("ship", 1, &[Surface::Spec]);
    ship_gate.ship_required = true;
    ship_gate.implementation_paths.insert("ci/".into());
    assert!(validate_plan_against_gates(
        &plan(&wf, Vec::new(), workflow_stages()),
        None,
        &[ship_gate.clone()],
        &BTreeMap::new(),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::ShipGateNotPinned(
        ship_gate.id.clone()
    )));
    assert!(validate_plan_against_gates(
        &plan(&wf, vec![pin(&ship_gate)], workflow_stages()),
        None,
        &[ship_gate.clone()],
        &BTreeMap::from([(ship_gate.identity(), CommitId::from("base"))]),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::ShipGateWithoutCriterion(
        ship_gate.id.clone()
    )));

    let mut current = plan(
        &wf,
        vec![GatePin {
            gate: unit.id.clone(),
            revision: GateRevision(1),
        }],
        workflow_stages(),
    );
    let mut previous = current.clone();
    previous.gate_pins = vec![GatePin {
        gate: unit.id.clone(),
        revision: GateRevision(2),
    }];
    assert!(validate_plan_against_gates(
        &current,
        Some(&previous),
        std::slice::from_ref(&unit),
        &BTreeMap::from([(unit.identity(), CommitId::from("base"))]),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::GatePinDowngradeUnflagged(pin(&unit))));

    current.stages[0]
        .required_skill_names
        .insert("missing-skill".into());
    assert!(validate_plan_against_gates(
        &current,
        None,
        std::slice::from_ref(&unit),
        &BTreeMap::from([(unit.identity(), CommitId::from("base"))]),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::RequiredSkillUnresolved {
        stage: StageId("build".into()),
        name: "missing-skill".into()
    }));

    assert!(validate_plan_against_gates(
        &plan(&wf, Vec::new(), vec![]),
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &skills,
        &empty_spec,
        &wf
    )
    .unwrap_err()
    .iter()
    .any(|error| matches!(error, PlanValidationError::ProducerWithoutStage(_))));

    let valid_plan = plan(&wf, vec![pin(&unit)], workflow_stages());
    assert_eq!(
        validate_plan_against_gates(
            &valid_plan,
            None,
            std::slice::from_ref(&unit),
            &BTreeMap::from([(unit.identity(), CommitId::from("base"))]),
            &|_| true,
            &skills,
            &spec(vec![criterion("AC-unit", "unit")]),
            &wf
        ),
        Ok(())
    );

    let mut ship_old = gate("ship", 2, &[Surface::Spec]);
    ship_old.ship_required = true;
    ship_old.implementation_paths.insert("ci/".into());
    let old_pin = GatePin {
        gate: ship_old.id.clone(),
        revision: GateRevision(1),
    };
    let old_revision_gate = gate("ship", 1, &[Surface::Spec]);
    let mut downgrade = plan(&wf, vec![old_pin.clone()], workflow_stages());
    let ship_spec = spec(vec![criterion("AC-ship", "ship")]);
    assert!(validate_plan_against_gates(
        &downgrade,
        None,
        &[old_revision_gate.clone(), ship_old.clone()],
        &BTreeMap::from([
            (old_pin.identity(), CommitId::from("base")),
            (ship_old.identity(), CommitId::from("base")),
        ]),
        &|_| true,
        &skills,
        &ship_spec,
        &wf
    )
    .unwrap_err()
    .contains(&PlanValidationError::GatePinDowngradeUnflagged(
        old_pin.clone()
    )));
    downgrade.planning_risk.modifies_gate_infrastructure = true;
    assert_eq!(
        validate_plan_against_gates(
            &downgrade,
            None,
            &[old_revision_gate, ship_old.clone()],
            &BTreeMap::from([
                (old_pin.identity(), CommitId::from("base")),
                (ship_old.identity(), CommitId::from("base")),
            ]),
            &|_| true,
            &skills,
            &ship_spec,
            &wf
        ),
        Ok(())
    );
}

#[test]
fn m2_validate_plan_review_requires_accepted_plan_review_only_when_flagged() {
    let wf = workflow();
    let mut value = plan(&wf, Vec::new(), workflow_stages());
    assert!(validate_plan_review(&value, &authorization(true), None).is_ok());
    value.planning_risk.planner_uncertainty = true;
    assert_eq!(
        validate_plan_review(&value, &authorization(false), None),
        Ok(())
    );
    assert_eq!(
        validate_plan_review(&value, &authorization(true), None),
        Err(PlanValidationError::PlanReviewMissing)
    );
    let wrong_subject = evidence(
        EvidenceSubject::Spec(SpecVersionRef {
            spec_id: SpecId("spec".into()),
            version: 1,
        }),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    let mut wrong_subject = wrong_subject;
    wrong_subject.accepted = true;
    assert_eq!(
        validate_plan_review(&value, &authorization(true), Some(&wrong_subject)),
        Err(PlanValidationError::PlanReviewMissing)
    );
    let mut valid_review = evidence(
        EvidenceSubject::Plan {
            plan: value.id.clone(),
            revision: value.revision,
        },
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    valid_review.accepted = true;
    assert_eq!(
        validate_plan_review(&value, &authorization(true), Some(&valid_review)),
        Ok(())
    );
}

#[test]
fn m2_required_skills_resolve_only_valid_named_entries() {
    let digest = Digest([9; 32]);
    let valid = skills(vec![skill("required", digest, SkillValidation::Valid)]);
    assert_eq!(
        resolve_required_skills(&BTreeSet::from(["required".into()]), &valid),
        Ok(BTreeSet::from([digest]))
    );
    assert!(
        matches!(resolve_required_skills(&BTreeSet::from(["missing".into()]), &valid), Err(DomainError::RequiredSkillUnresolved { name }) if name == "missing")
    );
    let invalid = skills(vec![skill(
        "required",
        digest,
        SkillValidation::Invalid {
            reason: "bad".into(),
        },
    )]);
    assert!(
        matches!(resolve_required_skills(&BTreeSet::from(["required".into()]), &invalid), Err(DomainError::RequiredSkillUnresolved { name }) if name == "required")
    );
}
