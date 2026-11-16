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
    facts.spec.acceptance_criteria.retain(|ac| {
        ac.id.as_ref() == "AC-3" || matches!(ac.verification, VerificationKind::Review { .. })
    });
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
        GitOperationKind::FormShipCandidate,
        GitOperationKind::Merge,
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::DeleteBranch,
    ]);
    // Match the managed repo: only unit and ship-required integration.
    facts
        .gates
        .retain(|g| matches!(g.id.as_ref(), "unit" | "integration"));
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
fn m5_r50_cross_plan_has_two_reviews_and_ship_gate_and_adopts() {
    let facts = coverage("cross_validation");
    let plan = planner_skeleton(&facts);
    assert_eq!(
        plan.stages
            .iter()
            .filter(|s| s.outputs.contains(&StageOutput::Review))
            .count(),
        2
    );
    assert!(plan
        .gate_pins
        .iter()
        .any(|pin| pin.gate.as_ref() == "integration"));
    assert!(plan
        .stages
        .iter()
        .any(|s| s.inputs.contains(&StageInput::ShipCandidate)));
    adopt_plan_revision_and_reload(&facts, &plan)
        .expect("real SQLite adoption with ship-required integration");
}

#[test]
fn m5_r50_generate_plan_has_three_generators_and_selector_and_adopts() {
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
    assert!(plan
        .gate_pins
        .iter()
        .any(|pin| pin.gate.as_ref() == "integration"));
    adopt_plan_revision_and_reload(&facts, &plan)
        .expect("real SQLite adoption with ship-required integration");
}

#[path = "workflow.rs"]
mod workflow;
