mod common;

use common::{assert_paths, fixture};
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::candidate::Surface;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::evidence::Evidence;
use thala_domain::evidence::{EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance};
use thala_domain::gate::{bootstrap_gate_pins, Gate};
use thala_domain::ids::{
    AcceptanceCriterionId, DecisionId, EvidenceId, GateId, GateRevision, JobId, SpecVersionRef,
    StageId,
};
use thala_domain::job::JobRef;
use thala_domain::persona::Persona;
use thala_domain::plan::{
    validate_plan, validate_plan_against_gates, validate_plan_review, GatePin, PlanValidation,
    PlanValidationError,
};
use thala_domain::skill::SkillListSnapshot;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_domain::spec::VerificationKind;
use thala_testkit::builders::reviewer_model;
use thala_testkit::judgment_stub::JudgmentStub;

#[test]
fn s8_plan_bootstrap() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(matches!(
        derivation,
        thala_domain::next_step::Derivation::Continue(_)
    ));
    let plan = fixture.facts.plan.as_ref().unwrap();

    assert_eq!(
        validate_plan(plan, &fixture.facts.spec, &fixture.facts.workflow),
        PlanValidation::Valid
    );

    let mut unmapped = plan.clone();
    unmapped
        .acceptance_mapping
        .remove(&AcceptanceCriterionId::from("AC-1"));
    assert!(matches!(
        validate_plan(&unmapped, &fixture.facts.spec, &fixture.facts.workflow),
        PlanValidation::Invalid(errors)
            if errors.contains(&PlanValidationError::CriterionUnmapped(
                AcceptanceCriterionId::from("AC-1")
            ))
    ));

    let mut unpinned = plan.clone();
    unpinned
        .gate_pins
        .retain(|pin| pin.gate != GateId::from("unit"));
    assert!(matches!(
        validate_plan(&unpinned, &fixture.facts.spec, &fixture.facts.workflow),
        PlanValidation::Invalid(errors)
            if errors.contains(&PlanValidationError::AutomatedCriterionNotPinned(
                AcceptanceCriterionId::from("AC-1")
            ))
    ));

    let mut no_independence = fixture.facts.spec.clone();
    let review = no_independence
        .acceptance_criteria
        .iter_mut()
        .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
        .unwrap();
    review.verification = VerificationKind::Review {
        independence: thala_domain::authorization::IndependenceRequirement::None,
    };
    assert!(matches!(
        validate_plan(plan, &no_independence, &fixture.facts.workflow),
        PlanValidation::Invalid(errors)
            if errors.contains(&PlanValidationError::ReviewCriterionWithoutIndependence(
                AcceptanceCriterionId::from("AC-2")
            ))
    ));

    let mut mismatch = plan.clone();
    mismatch.spec_version += 1;
    assert!(matches!(
        validate_plan(&mismatch, &fixture.facts.spec, &fixture.facts.workflow),
        PlanValidation::Invalid(errors)
            if errors.contains(&PlanValidationError::SpecVersionMismatch)
    ));

    let builder_evidence = fixture.facts.evidence[0].clone();
    assert!(matches!(
        Evidence::new(builder_evidence, thala_domain::persona::Persona::Builder),
        Err(thala_domain::ids::DomainError::EvidenceBuilderOrigin)
    ));

    let old_unit_pin = plan
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap()
        .identity();
    let mut external_update = fixture;
    let gate = external_update
        .facts
        .gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap();
    gate.revision.0 += 1;
    let revised_gate_identity = gate.identity();
    let pinned_unit_identity = external_update
        .facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap()
        .identity();
    assert_eq!(
        pinned_unit_identity, old_unit_pin,
        "the plan keeps the original unit-gate identity"
    );
    assert_ne!(
        revised_gate_identity, pinned_unit_identity,
        "external gate revision does not rewrite the pinned identity"
    );
    let derivation = assert_paths(
        &external_update.facts,
        &external_update.git,
        &JudgmentStub::unavailable(),
    );
    assert!(!common::continue_step(&derivation).trace.definitions.ok);
}

#[test]
fn s8_producer_without_stage_rejected() {
    let fixture = fixture();
    let mut plan = fixture.facts.plan.clone().unwrap();
    plan.stages
        .retain(|stage| stage.id != StageId::from("build"));
    let skills = fixture_skill_list(&fixture.facts);

    let errors = validate_plan_against_gates(
        &plan,
        None,
        &fixture.facts.gates,
        &fixture.facts.gate_sources,
        &|_| true,
        &skills,
        &fixture.facts.spec,
        &fixture.facts.workflow,
    )
    .unwrap_err();
    assert!(errors.contains(&PlanValidationError::ProducerWithoutStage("build".into())));

    let mut facts = fixture.facts.clone();
    facts.plan = Some(plan);
    let derivation = assert_paths(&facts, &fixture.git, &JudgmentStub::unavailable());
    let step = common::continue_step(&derivation);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            input: thala_domain::plan::StageInput::Spec,
            ..
        } if stage == &StageId::from(StageId::PLANNING)
    )));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::ReadyJob(job)
            if job.stage == StageId::from(StageId::PLANNING)
    )));
}

#[test]
fn s8_required_skill_name_unresolved_rejected() {
    let fixture = fixture();
    let mut plan = fixture.facts.plan.clone().unwrap();
    plan.stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .required_skill_names
        .insert("not-in-the-snapshot".into());
    let skills = fixture_skill_list(&fixture.facts);

    let errors = validate_plan_against_gates(
        &plan,
        None,
        &fixture.facts.gates,
        &fixture.facts.gate_sources,
        &|_| true,
        &skills,
        &fixture.facts.spec,
        &fixture.facts.workflow,
    )
    .unwrap_err();
    assert!(
        errors.contains(&PlanValidationError::RequiredSkillUnresolved {
            stage: StageId::from("review"),
            name: "not-in-the-snapshot".into(),
        })
    );

    let mut facts = fixture.facts.clone();
    facts.plan = Some(plan);
    let derivation = assert_paths(&facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(common::continue_step(&derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
}

#[test]
fn s8_plan_review_required_on_high_risk() {
    let fixture = fixture();
    let mut plan = fixture.facts.plan.clone().unwrap();
    plan.planning_risk.modifies_gate_infrastructure = true;
    let mut auth = fixture.facts.authorization.clone();
    auth.require_plan_review_on_risk = true;

    assert_eq!(
        validate_plan_review(&plan, &auth, None),
        Err(PlanValidationError::PlanReviewMissing)
    );

    let mut facts = fixture.facts.clone();
    facts.plan = Some(plan.clone());
    facts.authorization = auth;
    facts.decisions.push(Decision {
        id: DecisionId::from("s8-high-risk-plan-adopted-without-review"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: facts.observed_seq,
    });
    let derivation = assert_paths(&facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(common::continue_step(&derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
}

#[test]
fn s8_plan_review_with_spec_subject_is_rejected() {
    let fixture = fixture();
    let mut plan = fixture.facts.plan.clone().unwrap();
    plan.planning_risk.modifies_gate_infrastructure = true;
    let mut auth = fixture.facts.authorization.clone();
    auth.require_plan_review_on_risk = true;
    let evidence = plan_review_evidence(
        &fixture.facts,
        EvidenceSubject::Spec(SpecVersionRef {
            spec_id: fixture.facts.spec.id.clone(),
            version: fixture.facts.spec.version,
        }),
    );

    assert_eq!(
        validate_plan_review(&plan, &auth, Some(&evidence)),
        Err(PlanValidationError::PlanReviewMissing)
    );

    let plan_subject_evidence = plan_review_evidence(
        &fixture.facts,
        EvidenceSubject::Plan {
            plan: plan.id.clone(),
            revision: plan.revision,
        },
    );
    assert_eq!(
        validate_plan_review(&plan, &auth, Some(&plan_subject_evidence)),
        Ok(())
    );
    let mut valid_facts = fixture.facts.clone();
    valid_facts.plan = Some(plan.clone());
    valid_facts.authorization = auth.clone();
    valid_facts.evidence.push(plan_subject_evidence.clone());
    valid_facts.decisions.push(Decision {
        id: DecisionId::from("s8-high-risk-plan-adopted-with-plan-review"),
        claim: Some(valid_facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: Some(plan_subject_evidence.id.clone()),
        },
        seq: valid_facts.observed_seq,
    });
    let valid_derivation = assert_paths(&valid_facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(!common::continue_step(&valid_derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));

    let mut facts = fixture.facts.clone();
    facts.plan = Some(plan.clone());
    facts.authorization = auth;
    facts.evidence.push(evidence.clone());
    facts.decisions.push(Decision {
        id: DecisionId::from("s8-high-risk-plan-adopted-with-spec-review"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: Some(evidence.id.clone()),
        },
        seq: facts.observed_seq,
    });
    let derivation = thala_domain::next_step::derive_next_step(
        &facts,
        &fixture.git,
        &JudgmentStub::unavailable(),
    );
    assert!(common::continue_step(&derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
}

#[test]
fn s8_gate_pin_downgrade_unflagged_rejected() {
    let fixture = fixture();
    let mut current = fixture.facts.plan.clone().unwrap();
    let mut previous = current.clone();
    let unit = fixture
        .facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .clone();
    let mut newer = unit.clone();
    newer.revision = GateRevision(unit.revision.0 + 1);
    let old_pin = GatePin {
        gate: unit.id.clone(),
        revision: unit.revision,
    };
    previous
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == unit.id)
        .unwrap()
        .revision = newer.revision;
    current
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == unit.id)
        .unwrap()
        .revision = old_pin.revision;
    let mut gates = fixture.facts.gates.clone();
    gates.push(newer.clone());
    let mut sources = fixture.facts.gate_sources.clone();
    sources.insert(
        newer.identity(),
        fixture.facts.merge_queue.current_tip.clone(),
    );

    let errors = validate_plan_against_gates(
        &current,
        Some(&previous),
        &gates,
        &sources,
        &|_| true,
        &fixture_skill_list(&fixture.facts),
        &fixture.facts.spec,
        &fixture.facts.workflow,
    )
    .unwrap_err();
    assert!(errors.contains(&PlanValidationError::GatePinDowngradeUnflagged(old_pin)));
}

#[test]
fn s8_gate_pin_downgrade_flagged_requires_plan_review() {
    let fixture = fixture();
    let mut current = fixture.facts.plan.clone().unwrap();
    let mut previous = current.clone();
    let unit = fixture
        .facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .clone();
    let mut newer = unit.clone();
    newer.revision = GateRevision(unit.revision.0 + 1);
    previous
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == unit.id)
        .unwrap()
        .revision = newer.revision;
    current.planning_risk.modifies_gate_infrastructure = true;
    let mut gates = fixture.facts.gates.clone();
    gates.push(newer.clone());
    let mut sources = fixture.facts.gate_sources.clone();
    sources.insert(
        newer.identity(),
        fixture.facts.merge_queue.current_tip.clone(),
    );
    let skills = fixture_skill_list(&fixture.facts);

    assert_eq!(
        validate_plan_against_gates(
            &current,
            Some(&previous),
            &gates,
            &sources,
            &|_| true,
            &skills,
            &fixture.facts.spec,
            &fixture.facts.workflow,
        ),
        Ok(())
    );
    let mut auth = fixture.facts.authorization.clone();
    auth.require_plan_review_on_risk = true;
    assert_eq!(
        validate_plan_review(&current, &auth, None),
        Err(PlanValidationError::PlanReviewMissing)
    );
    let review = plan_review_evidence(
        &fixture.facts,
        EvidenceSubject::Plan {
            plan: current.id.clone(),
            revision: current.revision,
        },
    );
    assert_eq!(validate_plan_review(&current, &auth, Some(&review)), Ok(()));

    let mut facts = fixture.facts.clone();
    facts.plan = Some(current.clone());
    facts.authorization = auth;
    facts.evidence.push(review.clone());
    facts.decisions.push(Decision {
        id: DecisionId::from("s8-flagged-plan-adopted-with-review"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: current.id.clone(),
            revision: current.revision,
            plan_review: Some(review.id),
        },
        seq: facts.observed_seq,
    });
    let derivation = assert_paths(&facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(common::continue_step(&derivation).trace.definitions.ok);
}

#[test]
fn s8_m2_bootstrap_gate_pins_is_deterministic() {
    let fixture = fixture();
    let mut gates = fixture.facts.gates.clone();
    let mut newer_unit = gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .clone();
    newer_unit.revision = GateRevision(newer_unit.revision.0 + 1);
    gates.push(newer_unit.clone());
    let first = bootstrap_gate_pins(&gates, &fixture.facts.spec).unwrap();
    gates.reverse();
    let second = bootstrap_gate_pins(&gates, &fixture.facts.spec).unwrap();

    assert_eq!(first, second);
    assert!(first.contains(&GatePin {
        gate: newer_unit.id,
        revision: newer_unit.revision,
    }));
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(second).unwrap()
    );
}

#[test]
fn s8_m2_gate_classification_uses_pinned_revision_only() {
    let fixture = fixture();
    let baseline = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let mut reordered = fixture.facts.clone();
    let mut unpinned_revision = reordered
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .clone();
    unpinned_revision.revision = GateRevision(unpinned_revision.revision.0 + 1);
    unpinned_revision.evidence_surfaces = BTreeSet::from([Surface::IntegrationTree]);
    reordered.gates.push(unpinned_revision);
    reordered.gates.push(Gate {
        id: GateId::from("unpinned-integration"),
        revision: GateRevision(1),
        how_to_execute: "run integration gate".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    });
    reordered.gates.reverse();
    let shuffled = assert_paths(&reordered, &fixture.git, &JudgmentStub::unavailable());

    let criterion = |derivation: &thala_domain::next_step::Derivation| {
        common::continue_step(derivation)
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .unwrap()
            .verdict
            .clone()
    };
    assert_eq!(criterion(&baseline), criterion(&shuffled));
    assert!(matches!(
        criterion(&shuffled),
        thala_domain::next_step::CriterionVerdict::Satisfied { .. }
    ));
}

#[test]
fn s8_gate_source_not_on_target_rejected() {
    use thala_domain::ports::GitHistoryPort;

    let mut fixture = fixture();
    let plan = fixture.facts.plan.as_ref().unwrap();
    let unit = fixture
        .facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap();
    let foreign_source = fixture
        .git
        .commit(&[], thala_domain::ids::TreeId::from("candidate-gate-tree"));
    assert!(fixture.git.tree_of(&foreign_source).is_some());
    assert!(!fixture.git.contains(
        &fixture.facts.claim.repo,
        &fixture.facts.claim.target_branch,
        &foreign_source,
    ));
    let mut sources = fixture.facts.gate_sources.clone();
    sources.insert(unit.identity(), foreign_source.clone());
    let errors = validate_plan_against_gates(
        plan,
        None,
        &fixture.facts.gates,
        &sources,
        &|source| {
            fixture.git.contains(
                &fixture.facts.claim.repo,
                &fixture.facts.claim.target_branch,
                source,
            )
        },
        &fixture_skill_list(&fixture.facts),
        &fixture.facts.spec,
        &fixture.facts.workflow,
    )
    .unwrap_err();
    assert!(
        errors.contains(&PlanValidationError::GateSourceNotOnTarget(GatePin {
            gate: unit.id.clone(),
            revision: unit.revision,
        }))
    );

    let mut facts = fixture.facts.clone();
    facts.gate_sources.insert(unit.identity(), foreign_source);
    let derivation = assert_paths(&facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(common::continue_step(&derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
}

#[test]
fn s8_ship_required_gate_without_criterion_rejected() {
    let facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
    let mut spec = facts.spec.clone();
    spec.acceptance_criteria.retain(|criterion| {
        !matches!(
            &criterion.verification,
            VerificationKind::MachineGate { .. }
        )
    });

    let errors = bootstrap_gate_pins(&facts.gates, &spec).unwrap_err();
    assert!(
        errors.contains(&PlanValidationError::ShipGateWithoutCriterion(
            GateId::from("conventions")
        ))
    );
    assert!(
        errors.contains(&PlanValidationError::ShipGateWithoutCriterion(
            GateId::from("preflight-ci")
        ))
    );
}

fn fixture_skill_list(facts: &thala_domain::facts::ClaimFacts) -> SkillListSnapshot {
    match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => panic!("fixture skill-list snapshot has the matching body"),
    }
}

fn plan_review_evidence(
    facts: &thala_domain::facts::ClaimFacts,
    subject: EvidenceSubject,
) -> Evidence {
    Evidence::new(
        Evidence {
            id: EvidenceId::from("plan-review-evidence"),
            claim: facts.claim.id.clone(),
            subject,
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::new(),
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from("plan-review-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        },
        Persona::Reviewer,
    )
    .expect("reviewer plan evidence is structurally valid")
}
