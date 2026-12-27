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
fn m2_gate_validate_rejects_all_four_invalid_definitions() {
    assert_eq!(gate("unit", 1, &[Surface::Spec]).validate(), Ok(()));
    let mut value = gate("unit", 1, &[Surface::Spec]);
    value.how_to_execute.clear();
    assert_eq!(value.validate(), Err(DomainError::EmptyString));
    let mut value = gate("unit", 1, &[Surface::Spec]);
    value.evidence_surfaces.clear();
    assert_eq!(value.validate(), Err(DomainError::EmptyString));
    let mut value = gate("unit", 1, &[Surface::Spec]);
    value.ship_required = true;
    assert_eq!(value.validate(), Err(DomainError::EmptyString));
    let mut value = gate("unit", 1, &[Surface::Spec]);
    value.implementation_paths.insert("src/../gate.sh".into());
    assert_eq!(value.validate(), Err(DomainError::EmptyString));
}

#[test]
fn m2_adv_05_gate_validate_rejects_noncanonical_implementation_paths() {
    for path in [
        "./scripts/gates.sh",
        "scripts//gates.sh",
        "scripts/./gates.sh",
        "scripts/../x",
        "scripts/cafe\u{301}.sh",
    ] {
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.implementation_paths.insert(path.to_owned());
        assert!(
            value.validate().is_err(),
            "accepted non-canonical path {path:?}"
        );
    }

    for path in ["scripts/gates.sh", "scripts/", "scripts/caf\u{e9}.sh"] {
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.implementation_paths.insert(path.to_owned());
        assert_eq!(value.validate(), Ok(()), "rejected canonical path {path:?}");
    }
}

#[test]
fn m2_adv_05_gate_self_modification_rejects_touched_canonical_path() {
    let mut value = gate("unit", 1, &[Surface::Spec]);
    let gate_path = "scripts/caf\u{e9}.sh";
    value.implementation_paths.insert(gate_path.to_owned());
    assert_eq!(value.validate(), Ok(()));

    let touched = BTreeSet::from([gate_path.to_owned()]);
    assert_eq!(
        gate_self_modification(&value, Some(&touched)),
        Err(gate_path.to_owned())
    );
}

#[test]
fn m2_gate_self_modification_matches_files_and_directory_prefixes() {
    let mut value = gate("unit", 1, &[Surface::Spec]);
    value.implementation_paths = BTreeSet::from(["scripts/gate.sh".into(), "ci/".into()]);
    let untouched = BTreeSet::from(["src/lib.rs".into()]);
    assert_eq!(gate_self_modification(&value, Some(&untouched)), Ok(()));
    let exact = BTreeSet::from(["scripts/gate.sh".into()]);
    assert_eq!(
        gate_self_modification(&value, Some(&exact)),
        Err("scripts/gate.sh".into())
    );
    let directory = BTreeSet::from(["ci/check.sh".into()]);
    assert_eq!(
        gate_self_modification(&value, Some(&directory)),
        Err("ci/".into())
    );
    let file_prefix_only = BTreeSet::from(["scripts/gate.sh/child".into()]);
    assert_eq!(
        gate_self_modification(&value, Some(&file_prefix_only)),
        Ok(())
    );
    assert_eq!(
        gate_self_modification(&value, None),
        Err("<unknown>".into())
    );
    value.implementation_paths.clear();
    assert_eq!(gate_self_modification(&value, None), Ok(()));
}

#[test]
fn m2_ship_required_gate_ids_use_only_the_latest_revision() {
    let mut first = gate("conventions", 1, &[Surface::Spec]);
    first.ship_required = true;
    let mut latest_off = gate("conventions", 2, &[Surface::Spec]);
    latest_off.ship_required = false;
    assert!(ship_required_gate_ids(&[first.clone()]).contains(&first.id));
    assert!(!ship_required_gate_ids(&[first.clone(), latest_off]).contains(&first.id));
    let mut latest_on = gate("conventions", 2, &[Surface::Spec]);
    latest_on.ship_required = true;
    assert!(ship_required_gate_ids(&[first, latest_on.clone()]).contains(&latest_on.id));
}

#[test]
fn s8_m2_bootstrap_gate_pins_is_deterministic() {
    let mut old = gate("unit", 1, &[Surface::Spec]);
    let latest = gate("unit", 2, &[Surface::Spec]);
    let criteria = vec![criterion("AC-unit", "unit")];
    let result =
        bootstrap_gate_pins(&[old.clone(), latest.clone()], &spec(criteria.clone())).unwrap();
    assert_eq!(result, vec![pin(&latest)]);
    assert!(matches!(
        bootstrap_gate_pins(&[], &spec(criteria)),
        Err(errors) if errors.iter().any(|error| matches!(error, PlanValidationError::GatePinUnresolved(_)))
    ));
    old.ship_required = true;
    assert!(matches!(
        bootstrap_gate_pins(&[old], &spec(Vec::new())),
        Err(errors) if errors.contains(&PlanValidationError::ShipGateWithoutCriterion(GateId("unit".into())))
    ));
    assert_eq!(
        serde_json::to_value(
            bootstrap_gate_pins(
                std::slice::from_ref(&latest),
                &spec(vec![criterion("AC-unit", "unit")])
            )
            .unwrap()
        )
        .unwrap(),
        serde_json::to_value(vec![pin(&latest)]).unwrap()
    );
}

#[test]
fn gate_changes_report_first_matching_directory_or_file_in_either_order() {
    let mut value = gate("unit", 1, &[Surface::Spec]);
    value.implementation_paths = ["ci/", "ci/test/", "ci/test/套件", "rules", "scripts/"]
        .map(str::to_owned)
        .into();
    let mut touched = BTreeSet::from(["ci/test/套件".to_owned(), "rules".to_owned()]);
    assert_eq!(
        gate_self_modification(&value, Some(&touched)),
        Err("ci/".into())
    );
    touched.extend(["a", "b", "ci", "rules/old", "scripts/x"].map(str::to_owned));
    assert_eq!(
        gate_self_modification(&value, Some(&touched)),
        Err("ci/".into())
    );
    touched.remove("ci/test/套件");
    assert_eq!(
        gate_self_modification(&value, Some(&touched)),
        Err("rules".into())
    );
    touched.remove("rules");
    assert_eq!(
        gate_self_modification(&value, Some(&touched)),
        Err("scripts/".into())
    );
    touched.remove("scripts/x");
    assert_eq!(gate_self_modification(&value, Some(&touched)), Ok(()));
    value.implementation_paths = ["ci//".to_owned()].into();
    assert!(value.validate().is_err());
}
