//! WP16-1：F-CHD4 的公開 next_step 推導；daemon 建立子 claim 由後續子任務接線。

use std::collections::BTreeSet;

use thala_domain::authorization::IndependenceRequirement;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::child_claim::{
    ChildAuthorizationSourceKind, ChildClaimAllowanceRecord, ChildClaimIntent,
    ChildClaimRefusalReason,
};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, ChildName, ClaimId, DecisionId, Seq, StageId,
};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, Question,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, Stage, StageInput, StageOutput};
use thala_domain::ports::DeterministicFallback;
use thala_domain::spec::VerificationKind;
use thala_domain::workflow::{BindingSource, ChildClaimDeclaration, Workflow};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn child_facts(name: &str) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("parent").build();
    let research: Workflow = serde_json::from_value(serde_json::json!({
        "kind": "multi_producer_integrate", "version": 1,
        "producers": [
            {"name": "researcher", "persona": "builder", "input": "spec", "output": "candidate"},
            {"name": "integrator", "persona": "builder", "input": "all_producers", "output": "candidate"}
        ],
        "children": [], "fan_in": {"all_of": {"of": ["producers"]}},
        "params": {"multi_producer_integrate": {"integrator": "integrator"}},
        "bindings": [{"from": {"producer": "integrator"}, "satisfies": ["AC-1"]}]
    }))
    .unwrap();
    research.validate().unwrap();
    let mut template = serde_json::to_value(&facts.spec).unwrap();
    template["id"] = "{parent_claim}~{child_name}".into();
    template["goal"] = "research {child_name} for {issue}".into();
    let mut workflow: Workflow =
        serde_json::from_str(include_str!("fixtures/workflow/classify_children.json")).unwrap();
    workflow.children[0] = ChildClaimDeclaration {
        name: ChildName::from(name),
        workflow: research.identity(),
        spec_template: serde_json::to_string(&template).unwrap(),
    };
    workflow.bindings[0].from = BindingSource::Child(ChildName::from(name));
    facts.claim.workflow = workflow.identity();
    facts.workflow = workflow;
    facts.spec.acceptance_criteria[0].verification = VerificationKind::Review {
        independence: IndependenceRequirement::DifferentAgentModel,
    };
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = facts.workflow.identity();
    plan.stages.push(Stage {
        id: StageId::from("classifier"),
        persona: Persona::Planner,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Plan],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.acceptance_mapping.insert(
        AcceptanceCriterionId::from("AC-1"),
        AcceptanceProducer::ChildClaim(ChildName::from(name)),
    );
    facts.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: BTreeSet::new(),
        budget_units_per_child: Units(30),
        total_budget_units: Units(90),
        max_children: 4,
    });
    facts.budgets.push(
        Budget::new(
            BudgetId::from("parent-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts
}

fn approve(facts: &mut ClaimFacts, child: &str) {
    facts.decisions.push(Decision {
        id: DecisionId::from("approve-research"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::ChildClaimAuthorized {
            child: ClaimId::from(child),
            name: ChildName::from("research"),
        },
        seq: Seq(500),
    });
}

fn derive(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("parent should stay open: {closure:?}"),
    }
}

fn created(step: &NextStep) -> &ChildClaimIntent {
    let intents: Vec<_> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::CreateChildClaim(intent) => Some(intent),
            _ => None,
        })
        .collect();
    assert_eq!(intents.len(), 1, "actions: {:?}", step.actions());
    let intent = intents[0];
    assert_eq!(intent.parent, ClaimId::from("parent"));
    assert_eq!(intent.root, ClaimId::from("parent"));
    assert_eq!(intent.child, ClaimId::from("parent~research"));
    assert_eq!(intent.name, ChildName::from("research"));
    assert_eq!(intent.budget_units, Units(30));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveChildClaim(_))
    )));
    intent
}

#[test]
fn m5_chd4_uncovered_child_asks_main_agent_then_core_creates() {
    let mut facts = child_facts("research");
    let before = derive(&facts);
    assert!(before.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveChildClaim(name))
            if name == &ChildName::from("research")
    )));
    assert!(!before
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::CreateChildClaim(_))));

    // 將已核准分支改回空集合，或 CreateChild 轉回 Ask，這裡必紅。
    approve(&mut facts, "research");
    let after = derive(&facts);
    let intent = created(&after);
    assert_eq!(
        intent.source,
        ChildAuthorizationSourceKind::MainAgentDecision
    );
    assert_eq!(
        intent.authorizing_decision,
        Some(DecisionId::from("approve-research"))
    );
    assert!(facts.children.is_empty(), "純推導不建立子 claim");
    assert_eq!(created(&derive(&facts)), intent, "重推的 intent 必須相同");
}

#[test]
fn m5_chd4_deterministic_child_id_approval_is_recognized() {
    let mut facts = child_facts("research");
    // 拿掉確定性 id 的授權判定，便會回 Ask 而使這裡紅。
    approve(&mut facts, "parent~research");
    let step = derive(&facts);
    let intent = created(&step);
    assert_eq!(
        intent.source,
        ChildAuthorizationSourceKind::MainAgentDecision
    );
    assert_eq!(
        intent.authorizing_decision,
        Some(DecisionId::from("approve-research"))
    );
}

#[test]
fn m5_chd4_parent_allowance_creates_without_agent_or_workspace_capacity() {
    let mut facts = child_facts("research");
    facts
        .authorization
        .child_claim_allowance
        .as_mut()
        .unwrap()
        .allowed_children
        .insert(ChildName::from("research"));
    facts.resources.workspace_capacity = 0;
    facts.resources.running_jobs_global = u32::MAX;
    facts.resources.subscriptions.clear();
    let step = derive(&facts);
    let intent = created(&step);
    assert_eq!(intent.source, ChildAuthorizationSourceKind::ParentAllowance);
    assert_eq!(intent.authorizing_decision, None);
}

#[test]
fn m5_chd4_invalid_child_name_blocks_and_only_asks_to_resolve_after_deadline() {
    let mut facts = child_facts("bad/name");
    facts
        .authorization
        .child_claim_allowance
        .as_mut()
        .unwrap()
        .allowed_children
        .insert(ChildName::from("bad/name"));
    let reason = BlockedReason::ChildClaim {
        name: ChildName::from("bad/name"),
        reason: ChildClaimRefusalReason::ChildNameInvalid,
    };
    for expired in [false, true] {
        facts.blocked_deadline_passed = expired;
        let step = derive(&facts);
        assert!(
            step.actions().contains(&NextAction::Blocked {
                reason: reason.clone()
            }),
            "actions: {:?}",
            step.actions()
        );
        assert_eq!(
            step.actions()
                .contains(&NextAction::AskMainAgent(Question::ResolveBlocked(
                    reason.clone()
                ))),
            expired
        );
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::CreateChildClaim(_)
                | NextAction::AskMainAgent(Question::ApproveChildClaim(_))
        )));
    }
}

#[test]
fn m5_chd4_approved_child_without_allowance_blocks_instead_of_asking_again() {
    let mut facts = child_facts("research");
    facts.authorization.child_claim_allowance = None;
    approve(&mut facts, "research");
    let step = derive(&facts);
    assert!(
        step.actions().contains(&NextAction::Blocked {
            reason: BlockedReason::ChildClaim {
                name: ChildName::from("research"),
                reason: ChildClaimRefusalReason::AuthorizationNotDerivable,
            },
        }),
        "actions: {:?}",
        step.actions()
    );
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::CreateChildClaim(_) | NextAction::AskMainAgent(Question::ApproveChildClaim(_))
    )));
}

#[test]
fn m5_chd4_multiple_criteria_for_same_child_create_once() {
    let mut facts = child_facts("research");
    approve(&mut facts, "research");
    let mut duplicate = facts.spec.acceptance_criteria[0].clone();
    duplicate.id = AcceptanceCriterionId::from("AC-repeat");
    facts.spec.acceptance_criteria.push(duplicate);
    facts.plan.as_mut().unwrap().acceptance_mapping.insert(
        AcceptanceCriterionId::from("AC-repeat"),
        AcceptanceProducer::ChildClaim(ChildName::from("research")),
    );
    let step = derive(&facts);
    created(&step);
}

#[test]
fn m5_chd4_other_parent_approval_does_not_authorize_child() {
    let mut facts = child_facts("research");
    approve(&mut facts, "research");
    facts.decisions[0].claim = Some(ClaimId::from("other-parent"));
    let step = derive(&facts);
    assert!(step
        .actions()
        .contains(&NextAction::AskMainAgent(Question::ApproveChildClaim(
            ChildName::from("research")
        ))));
    assert!(!step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::CreateChildClaim(_))));
}
