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

#[test]
fn required_skill_digest_drift_is_not_a_plan_error_after_list_update() {
    // §13.8 wp5-dev-12／§7.5(a)：digest 漂移只在採信當下那份清單上才是錯誤；清單更新後舊 plan 不因此
    // PlanInvalid（舊 plan／舊 job 綁定不變，新 job 依 §6.6 取聯集）；名稱解析失敗則一律錯誤。
    let wf = workflow();
    let empty_spec = spec(Vec::new());
    let old_digest = Digest::of(&"lint-v1");
    let new_digest = Digest::of(&"lint-v2");
    let mut stages = workflow_stages();
    let first = stages.first_mut().expect("workflow has a stage");
    first.required_skill_names = BTreeSet::from(["lint".to_owned()]);
    first.required_skill_digests = BTreeSet::from([old_digest]);
    let stage_id = first.id.clone();
    let mut plan = plan(&wf, Vec::new(), stages);
    let adopted_list = skills(vec![skill("lint", old_digest, SkillValidation::Valid)]);
    plan.skill_list_digest = adopted_list.list_digest();
    let updated_list = skills(vec![skill("lint", new_digest, SkillValidation::Valid)]);
    let unresolved = |result: Result<(), Vec<PlanValidationError>>| {
        result
            .err()
            .unwrap_or_default()
            .into_iter()
            .filter(|error| matches!(error, PlanValidationError::RequiredSkillUnresolved { .. }))
            .collect::<Vec<_>>()
    };

    // 採信當下的清單且 planner 填的 digest 一致 → 無 RequiredSkillUnresolved。
    assert!(unresolved(validate_plan_against_gates(
        &plan,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &adopted_list,
        &empty_spec,
        &wf
    ))
    .is_empty());
    // 清單更新（同名 skill 新 digest）→ 漂移不是錯誤。
    assert!(unresolved(validate_plan_against_gates(
        &plan,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &updated_list,
        &empty_spec,
        &wf
    ))
    .is_empty());
    // 採信當下那份清單解析出的 digest 不在 stage.required_skill_digests → 仍是錯誤（planner 填錯）。
    let mut inconsistent = plan.clone();
    inconsistent.skill_list_digest = updated_list.list_digest();
    assert!(unresolved(validate_plan_against_gates(
        &inconsistent,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &updated_list,
        &empty_spec,
        &wf
    ))
    .iter()
    .any(|error| matches!(error, PlanValidationError::RequiredSkillUnresolved { stage, name } if stage == &stage_id && name == "lint")));
    // 名稱解析失敗（Invalid／缺名）不看清單 digest，一律錯誤。
    let invalid = skills(vec![skill(
        "lint",
        new_digest,
        SkillValidation::Invalid {
            reason: "bad".into(),
        },
    )]);
    assert!(unresolved(validate_plan_against_gates(
        &plan,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &invalid,
        &empty_spec,
        &wf
    ))
    .iter()
    .any(|error| matches!(error, PlanValidationError::RequiredSkillUnresolved { name, .. } if name == "lint")));
    assert!(unresolved(validate_plan_against_gates(
        &plan,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &skills(Vec::new()),
        &empty_spec,
        &wf
    ))
    .iter()
    .any(|error| matches!(error, PlanValidationError::RequiredSkillUnresolved { name, .. } if name == "lint")));
}

#[test]
fn plan_reports_first_digest_name_in_order_for_each_stage() {
    let wf = workflow();
    let mut plan = plan(&wf, Vec::new(), workflow_stages());
    let mut entries = vec![skill("alias", Digest([23; 32]), SkillValidation::Valid)];
    for i in (0..40).rev() {
        entries.push(skill(
            &format!("k{i}"),
            Digest([i; 32]),
            SkillValidation::Valid,
        ));
    }
    entries.push(skill(
        "k23",
        Digest([42; 32]),
        SkillValidation::Invalid {
            reason: "late".into(),
        },
    ));
    let list = skills(entries);
    plan.skill_list_digest = list.list_digest();
    let mut expected = Vec::new();
    for stage in &mut plan.stages {
        stage.required_skill_names = (0..40).map(|i| format!("k{i}")).collect();
        stage.required_skill_digests.clear();
        for i in 0..40 {
            expected.push(PlanValidationError::RequiredSkillUnresolved {
                stage: stage.id.clone(),
                name: if i == 23 {
                    "alias".into()
                } else {
                    format!("k{i}")
                },
            });
        }
    }
    let errors = validate_plan_against_gates(
        &plan,
        None,
        &[],
        &BTreeMap::new(),
        &|_| true,
        &list,
        &spec(vec![]),
        &wf,
    )
    .unwrap_err()
    .into_iter()
    .filter(|error| matches!(error, PlanValidationError::RequiredSkillUnresolved { .. }))
    .collect::<Vec<_>>();
    assert_eq!(errors, expected);
}

#[test]
fn gate_checks_keep_pin_order_and_first_equal_revision() {
    let wf = workflow();
    let first = gate("build", 1, &[Surface::Spec]);
    let other = gate("test", 1, &[Surface::Spec]);
    let mut same = first.clone();
    same.ship_required = true;
    let missing = gate("none", 2, &[Surface::Spec]);
    let mut newer = gate("test", 2, &[Surface::Spec]);
    newer.ship_required = true;
    let gates = [first.clone(), same.clone(), other.clone(), newer];
    let pins = vec![pin(&other), pin(&missing), pin(&first), pin(&other)];
    let current = plan(&wf, pins, workflow_stages());
    let mut previous = current.clone();
    previous.gate_pins = vec![pin(&first), pin(&gate("build", 2, &[Surface::Spec]))];
    let calls = std::cell::RefCell::new(Vec::new());
    let sources = BTreeMap::from([
        (first.identity(), CommitId::from("one")),
        (other.identity(), CommitId::from("two")),
    ]);
    let errors = validate_plan_against_gates(
        &current,
        Some(&previous),
        &gates,
        &sources,
        &|source| {
            calls.borrow_mut().push(source.clone());
            source.as_ref() == "one"
        },
        &skills(vec![]),
        &spec(vec![]),
        &wf,
    )
    .unwrap_err();
    assert_eq!(
        calls.into_inner(),
        ["two", "one", "two"].map(CommitId::from)
    );
    use PlanValidationError::*;
    assert_eq!(
        errors,
        vec![
            GateSourceNotOnTarget(pin(&other)),
            GatePinUnresolved(pin(&missing)),
            GateSourceNotOnTarget(pin(&other)),
            ShipGateWithoutCriterion(other.id.clone()),
            GatePinDowngradeUnflagged(pin(&other)),
            GatePinDowngradeUnflagged(pin(&other)),
        ]
    );
    let criteria = spec(vec![criterion("a", "test"), criterion("b", "build")]);
    assert_eq!(
        bootstrap_gate_pins(&gates, &criteria).unwrap(),
        vec![pin(&first), pin(&gates[3])]
    );
    assert_eq!(
        bootstrap_gate_pins(&[same, first.clone()], &spec(vec![])),
        Err(vec![ShipGateWithoutCriterion(first.id)])
    );
}
