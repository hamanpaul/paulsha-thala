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
fn m2_evidence_candidate_pair_sorts_and_rejects_degenerate_pairs() {
    let pair =
        EvidenceSubject::candidate_pair(CandidateId("z".into()), CandidateId("a".into())).unwrap();
    assert_eq!(
        pair,
        EvidenceSubject::CandidatePair {
            left: CandidateId("a".into()),
            right: CandidateId("z".into())
        }
    );
    assert_eq!(
        EvidenceSubject::candidate_pair(CandidateId("same".into()), CandidateId("same".into())),
        Err(DomainError::CandidatePairDegenerate)
    );
}

#[test]
fn m2_evidence_wire_rejects_unsorted_pair_and_preferred_shape_mismatch() {
    let unsorted = serde_json::json!({"candidate_pair":{"left":"z","right":"a"}});
    assert!(serde_json::from_value::<EvidenceSubject>(unsorted).is_err());
    let subject =
        EvidenceSubject::candidate_pair(CandidateId("a".into()), CandidateId("b".into())).unwrap();
    let value = evidence(
        subject,
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Preferred {
            winner: CandidateId("a".into()),
        },
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert!(serde_json::from_value::<Evidence>(serde_json::to_value(value).unwrap()).is_ok());
    let non_pair = evidence(
        EvidenceSubject::Candidate(CandidateId("c".into())),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Preferred {
            winner: CandidateId("c".into()),
        },
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert!(serde_json::from_value::<Evidence>(serde_json::to_value(non_pair).unwrap()).is_err());
    let pair_pass = evidence(
        EvidenceSubject::candidate_pair(CandidateId("a".into()), CandidateId("b".into())).unwrap(),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert!(serde_json::from_value::<Evidence>(serde_json::to_value(pair_pass).unwrap()).is_ok());
    let mut wrong_winner = evidence(
        EvidenceSubject::candidate_pair(CandidateId("a".into()), CandidateId("b".into())).unwrap(),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Preferred {
            winner: CandidateId("other".into()),
        },
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert!(Evidence::new(wrong_winner.clone(), Persona::Reviewer).is_ok());
    let reviewer = job(Persona::Reviewer, None);
    assert_eq!(
        evidence_admissible(
            &wrong_winner,
            &reviewer,
            &[(result(&reviewer, None, Some(0)), ResultAcceptance::Applied)],
            &[]
        ),
        Err(DomainError::EvidenceVerdictSubjectMismatch)
    );
    wrong_winner.verdict = EvidenceVerdict::Preferred {
        winner: CandidateId("a".into()),
    };
    assert!(Evidence::new(wrong_winner, Persona::Reviewer).is_ok());
    let plan_subject = EvidenceSubject::Plan {
        plan: PlanId("plan".into()),
        revision: 2,
    };
    assert_eq!(
        serde_json::from_value::<EvidenceSubject>(serde_json::to_value(&plan_subject).unwrap())
            .unwrap(),
        plan_subject,
    );
}

#[test]
fn m2_evidence_admissible_requires_non_builder_completed_origin() {
    let gate = gate("unit", 1, &[Surface::Spec]);
    let ev = evidence(
        EvidenceSubject::Candidate(CandidateId("candidate".into())),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    let origin = job(Persona::Reviewer, None);
    let completed = result(&origin, None, Some(0));
    assert_eq!(
        evidence_admissible(
            &ev,
            &origin,
            &[(completed.clone(), ResultAcceptance::Applied)],
            std::slice::from_ref(&gate)
        ),
        Ok(())
    );
    assert_eq!(
        evidence_admissible(
            &ev,
            &origin,
            &[(completed.clone(), ResultAcceptance::HistoryOnly(vec![]))],
            std::slice::from_ref(&gate)
        ),
        Err(DomainError::EvidenceOriginNotCompleted)
    );
    let pair_pass = evidence(
        EvidenceSubject::candidate_pair(CandidateId("a".into()), CandidateId("b".into())).unwrap(),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert_eq!(
        evidence_admissible(
            &pair_pass,
            &origin,
            &[(completed.clone(), ResultAcceptance::Applied)],
            std::slice::from_ref(&gate)
        ),
        Err(DomainError::EvidenceVerdictSubjectMismatch)
    );
    let non_pair_preferred = evidence(
        EvidenceSubject::Candidate(CandidateId("candidate".into())),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Preferred {
            winner: CandidateId("candidate".into()),
        },
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert_eq!(
        evidence_admissible(
            &non_pair_preferred,
            &origin,
            &[(completed.clone(), ResultAcceptance::Applied)],
            std::slice::from_ref(&gate)
        ),
        Err(DomainError::EvidenceVerdictSubjectMismatch)
    );
    let builder = job(Persona::Builder, None);
    assert_eq!(
        evidence_admissible(
            &pair_pass,
            &builder,
            &[(result(&builder, None, Some(0)), ResultAcceptance::Applied)],
            std::slice::from_ref(&gate)
        ),
        Err(DomainError::EvidenceBuilderOrigin)
    );
    let mut failed = completed.clone();
    failed.outcome = JobOutcome::Failed(crate::job::FailureClass::OutputInvalid);
    assert_eq!(
        evidence_admissible(
            &ev,
            &origin,
            &[(failed, ResultAcceptance::Applied)],
            std::slice::from_ref(&gate)
        ),
        Err(DomainError::EvidenceOriginNotCompleted)
    );
    let builder = job(Persona::Builder, None);
    assert_eq!(
        evidence_admissible(
            &ev,
            &builder,
            &[(result(&builder, None, Some(0)), ResultAcceptance::Applied)],
            &[gate]
        ),
        Err(DomainError::EvidenceBuilderOrigin)
    );
}

#[test]
fn m2_gate_pass_evidence_requires_zero_terminal_exit_and_known_gate() {
    let mut unit_gate = gate("unit", 1, &[Surface::Spec]);
    let identity = unit_gate.identity();
    let ev = evidence(
        EvidenceSubject::Candidate(CandidateId("candidate".into())),
        EvidenceProducer::Gate { identity },
        EvidenceVerdict::Pass,
        BTreeMap::from([(Surface::Spec, Digest([8; 32]))]),
        Persona::Reviewer,
        "gate",
    );
    let empty_surfaces = evidence(
        EvidenceSubject::Candidate(CandidateId("candidate".into())),
        EvidenceProducer::Gate { identity },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "gate",
    );
    assert_eq!(
        evidence_surfaces_complete(&empty_surfaces, &unit_gate),
        Err(DomainError::EvidenceSurfacesIncomplete(Surface::Spec))
    );
    let origin = job(Persona::Reviewer, None);
    assert_eq!(
        evidence_admissible(
            &empty_surfaces,
            &origin,
            &[(result(&origin, None, Some(0)), ResultAcceptance::Applied)],
            std::slice::from_ref(&unit_gate)
        ),
        Err(DomainError::EvidenceSurfacesIncomplete(Surface::Spec))
    );
    assert_eq!(
        evidence_admissible(
            &ev,
            &origin,
            &[(result(&origin, None, None), ResultAcceptance::Applied)],
            &[unit_gate.clone()]
        ),
        Err(DomainError::EvidenceOriginNotCompleted)
    );
    assert_eq!(
        evidence_admissible(
            &ev,
            &origin,
            &[(result(&origin, None, Some(2)), ResultAcceptance::Applied)],
            &[unit_gate.clone()]
        ),
        Err(DomainError::EvidenceOriginNotCompleted)
    );
    let mut unknown = unit_gate.clone();
    unknown.revision = GateRevision(2);
    assert!(matches!(
        evidence_admissible(
            &ev,
            &origin,
            &[(result(&origin, None, Some(0)), ResultAcceptance::Applied)],
            &[unknown]
        ),
        Err(DomainError::EvidenceGateUnknown(_))
    ));
    unit_gate.evidence_surfaces.insert(Surface::Base);
    assert_eq!(
        evidence_surfaces_complete(&ev, &unit_gate),
        Err(DomainError::EvidenceSurfacesIncomplete(Surface::Base))
    );
    assert_eq!(
        evidence_surfaces_complete(&ev, &gate("unit", 1, &[Surface::Spec])),
        Ok(())
    );
    let no_required_surfaces = gate("empty", 1, &[]);
    assert_eq!(
        evidence_surfaces_complete(&ev, &no_required_surfaces),
        Ok(())
    );
}
