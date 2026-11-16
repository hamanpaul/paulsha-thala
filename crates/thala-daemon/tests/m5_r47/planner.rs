use super::*;
use thala_testkit::builders::{adopt_plan_revision_and_reload, ClaimFactsBuilder};

fn coverage(kind: &str) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.workflow = serde_json::from_str(match kind {
        "cross_validation" => {
            include_str!("../../../thala-domain/tests/fixtures/workflow/cross_validation.json")
        }
        "generate_select" => {
            include_str!("../../../thala-domain/tests/fixtures/workflow/generate_select.json")
        }
        _ => unreachable!(),
    })
    .unwrap();
    facts
        .spec
        .acceptance_criteria
        .retain(|ac| matches!(ac.verification, VerificationKind::Review { .. }));
    facts.spec.acceptance_criteria[0].id = "AC-1".into();
    facts.latest_spec = None;
    facts.claim.workflow = facts.workflow.identity();
    facts.budgets.push(
        thala_domain::budget::Budget::new(
            "r47-budget".into(),
            thala_domain::budget::BudgetScope::Claim,
            thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            thala_domain::budget::Units(1000),
        )
        .unwrap(),
    );
    facts.authorization.allowed_git_operations = BTreeSet::from([
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::DeleteBranch,
    ]);
    let gate = facts
        .gates
        .iter_mut()
        .find(|gate| gate.id.as_ref() == "integration")
        .unwrap();
    gate.ship_required = true;
    gate.implementation_paths
        .insert(".thala/gates/integration.json".into());
    let mut prior = planner_skeleton(&facts);
    prior.revision = 1;
    facts.plan = Some(prior);
    facts
}

#[test]
fn m5_r47_cross_plan_has_two_reviews_without_ship_gate_and_adopts() {
    let facts = coverage("cross_validation");
    let plan = planner_skeleton(&facts);
    assert_eq!(
        plan.stages
            .iter()
            .filter(|s| s.outputs.contains(&StageOutput::Review))
            .count(),
        2
    );
    assert!(!plan
        .gate_pins
        .iter()
        .any(|pin| pin.gate.as_ref() == "integration"));
    assert!(!plan
        .stages
        .iter()
        .any(|s| s.inputs.contains(&StageInput::ShipCandidate)));
    adopt_plan_revision_and_reload(&facts, &plan)
        .expect("authorization-aware real SQLite adoption");
}

#[test]
fn m5_r47_generate_plan_has_three_generators_and_selector_and_adopts() {
    let facts = coverage("generate_select");
    let plan = planner_skeleton(&facts);
    assert_eq!(
        plan.stages
            .iter()
            .filter(|s| s.outputs.contains(&StageOutput::Candidate))
            .count(),
        3
    );
    assert_eq!(
        plan.stages
            .iter()
            .filter(|s| s.id.as_ref() == "select" && s.outputs.contains(&StageOutput::Review))
            .count(),
        1
    );
    assert!(!plan
        .gate_pins
        .iter()
        .any(|pin| pin.gate.as_ref() == "integration"));
    adopt_plan_revision_and_reload(&facts, &plan)
        .expect("authorization-aware real SQLite adoption");
}

#[path = "workflow.rs"]
mod workflow;

#[test]
fn m5_r47_no_ship_does_not_pin_historical_ship_gate_revision() {
    let mut facts = coverage("cross_validation");
    let mut historical = facts
        .gates
        .iter()
        .find(|g| g.id.as_ref() == "integration")
        .unwrap()
        .clone();
    historical.revision = thala_domain::ids::GateRevision(0);
    historical.ship_required = false;
    facts.gates.push(historical);
    assert!(!planner_skeleton(&facts)
        .gate_pins
        .iter()
        .any(|p| p.gate.as_ref() == "integration"));
}

#[test]
fn m5_r47_ship_authority_and_explicit_machine_criterion_keep_ship_gate_rules() {
    let mut facts = coverage("cross_validation");
    let no_ship_plan = planner_skeleton(&facts);
    for operation in [GitOperationKind::Merge, GitOperationKind::FormShipCandidate] {
        facts.authorization.allowed_git_operations.insert(operation);
        let SnapshotBody::SkillList(skills) = &facts.snapshots[&SnapshotKind::SkillList].body
        else {
            unreachable!()
        };
        let errors = thala_domain::plan::validate_plan_for_authorization(
            &no_ship_plan,
            None,
            &facts.gates,
            &facts.gate_sources,
            &|_| true,
            skills,
            &facts.spec,
            &facts.workflow,
            &facts.authorization,
        )
        .unwrap_err();
        assert!(
            errors.contains(&thala_domain::plan::PlanValidationError::ShipGateNotPinned(
                "integration".into()
            ))
        );
        assert!(errors.contains(
            &thala_domain::plan::PlanValidationError::ShipGateWithoutCriterion(
                "integration".into()
            )
        ));
        facts
            .authorization
            .allowed_git_operations
            .remove(&operation);
    }
    facts.spec.acceptance_criteria[0].verification = VerificationKind::MachineGate {
        gate: "integration".into(),
    };
    let plan = planner_skeleton(&facts);
    assert!(plan
        .gate_pins
        .iter()
        .any(|p| p.gate.as_ref() == "integration"));
    assert!(plan
        .stages
        .iter()
        .any(|s| s.inputs.contains(&StageInput::ShipCandidate)));
}
