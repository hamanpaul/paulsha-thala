mod common;

use common::{assert_paths, fixture};
use thala_domain::evidence::Evidence;
use thala_domain::ids::{AcceptanceCriterionId, GateId};
use thala_domain::plan::{validate_plan, PlanValidation, PlanValidationError};
use thala_domain::spec::VerificationKind;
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
