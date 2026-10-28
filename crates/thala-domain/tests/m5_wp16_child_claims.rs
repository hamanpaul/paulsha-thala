//! WP16-1：F-CHD4 的公開 next_step 推導；daemon 建立子 claim 由後續子任務接線。

use std::collections::BTreeSet;

use thala_domain::authorization::IndependenceRequirement;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::child_claim::{
    ChildAuthorizationSourceKind, ChildClaimAllowanceRecord, ChildClaimIntent,
    ChildClaimRefusalReason, ChildClaimSpawnRecord,
};
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::facts::{ChildClaimFact, ClaimFacts};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CandidateId, ChildName, ClaimId, CommitId, DecisionId,
    NonEmptyString, OperationId, ReservationId, Seq, ShipCandidateId, StageId,
};
use thala_domain::job::InputManifest;
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, Question, ReadyJob,
    WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, Stage, StageInput, StageOutput};
use thala_domain::ports::DeterministicFallback;
use thala_domain::spec::VerificationKind;
use thala_domain::workflow::{BindingSource, ChildClaimDeclaration, Workflow};
use thala_testkit::builders::{builder_model, facts_git_for_test, ClaimFactsBuilder};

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

fn existing_child_facts(closure: Option<Closure>) -> ClaimFacts {
    let mut facts = child_facts("research");
    facts.spec.acceptance_criteria.truncate(1);
    facts.workflow.bindings.truncate(1);
    facts.claim.workflow = facts.workflow.identity();
    facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
    facts
        .plan
        .as_mut()
        .unwrap()
        .acceptance_mapping
        .retain(|id, _| id == &AcceptanceCriterionId::from("AC-1"));
    facts.authorization.allowed_agent_models = vec![builder_model()];
    facts.children.push(ChildClaimFact {
        id: ClaimId::from("parent~research"),
        name: ChildName::from("research"),
        terminal_candidate: closure
            .as_ref()
            .map(|_| CandidateId::from("research-output")),
        closure,
    });
    facts
}

fn rejected_child() -> Closure {
    Closure::Reject {
        reason: NonEmptyString::new("research failed").unwrap(),
        decided_by: DecisionId::from("reject-research"),
    }
}

fn child_spawn() -> ChildClaimSpawnRecord {
    ChildClaimSpawnRecord {
        child: ClaimId::from("parent~research"),
        parent: ClaimId::from("parent"),
        name: ChildName::from("research"),
        source: ChildAuthorizationSourceKind::ParentAllowance,
        decision: DecisionId::from("authorize-research"),
        child_authorization_digest: Digest::of("child-authorization"),
        parent_authorization_version: 1,
        budget_units: Units(30),
        parent_reservation: ReservationId::from("hold:parent~research"),
        intent_digest: Digest::of("research-intent"),
        recorded_unix: 100,
        recorded_seq: Seq(500),
    }
}

fn integrator_actions(facts: &ClaimFacts) -> Vec<NextAction> {
    // M1～M4 的 terminal child 路徑：build stage 作 integrator，輸入來自 ChildOutput。
    // 完整比對 actions，避免只驗「沒有 Blocked」卻漏掉改派 planner 或丟失子產物。
    let plan = facts.plan.as_ref().unwrap();
    vec![NextAction::ReadyJob(ReadyJob {
        stage: StageId::from("build"),
        persona: Persona::Builder,
        attempt: 1,
        agent_model: builder_model(),
        input: InputManifest {
            skill_list_digest: plan.skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: Default::default(),
            candidate_input: Some(CandidateId::from("research-output")),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
        },
        stage_contract_digest: plan.stages[0].contract_digest(),
        estimated_units: Units(1),
    })]
}

#[test]
fn m5_chd9_rejected_child_blocks_parent_no_respawn() {
    // 拿掉有 spawn 列的 reject 判定，就會錯派 integrator 而非阻擋。
    let mut facts = existing_child_facts(Some(rejected_child()));
    facts.child_spawns.push(child_spawn());
    let reason = BlockedReason::ChildClaim {
        name: ChildName::from("research"),
        reason: ChildClaimRefusalReason::ChildNotDone {
            child: ClaimId::from("parent~research"),
        },
    };
    for m5_authorization in [true, false] {
        if !m5_authorization {
            facts.authorization.child_claim_allowance = None;
            facts.authorization.measurement_freeze = None;
        }
        for expired in [false, true] {
            facts.blocked_deadline_passed = expired;
            let mut expected = vec![NextAction::Blocked {
                reason: reason.clone(),
            }];
            if expired {
                expected.push(NextAction::AskMainAgent(Question::ResolveBlocked(
                    reason.clone(),
                )));
            }
            assert_eq!(derive(&facts).actions(), expected);
        }
    }
}

#[test]
fn m5_chd9_legacy_rejected_child_keeps_integrator_child_output() {
    // 把所有 reject（不論 spawn 列）都擋下，會破壞 M1～M4 的既有路徑。
    let mut facts = existing_child_facts(Some(rejected_child()));
    facts.authorization.child_claim_allowance = None;
    facts.authorization.measurement_freeze = None;
    for expired in [false, true] {
        facts.blocked_deadline_passed = expired;
        assert_eq!(derive(&facts).actions(), integrator_actions(&facts));
    }
}

#[test]
fn m5_chd13_m5_parent_with_unspawned_child_blocks() {
    // 漏判 freeze 或 allowance 的任一種，會讓未經 Core 建立的子 claim 走 WaitChildren。
    let mut facts = existing_child_facts(None);
    let allowance = facts.authorization.child_claim_allowance.clone();
    for (freeze, allowance_present) in [(true, false), (false, true), (true, true)] {
        facts.authorization.measurement_freeze = freeze.then(|| Digest::of("freeze"));
        facts.authorization.child_claim_allowance =
            allowance_present.then(|| allowance.clone().unwrap());
        assert_eq!(
            derive(&facts).actions(),
            vec![NextAction::Blocked {
                reason: BlockedReason::ChildClaim {
                    name: ChildName::from("research"),
                    reason: ChildClaimRefusalReason::SpawnRecordMissing {
                        child: ClaimId::from("parent~research"),
                    },
                },
            }]
        );
    }
    // 別的子 claim 有 spawn 列不能掩蓋本子 claim 的缺列。
    let mut unrelated = child_spawn();
    unrelated.child = ClaimId::from("parent~other");
    unrelated.name = ChildName::from("other");
    unrelated.parent_reservation = ReservationId::from("hold:parent~other");
    facts.child_spawns.push(unrelated);
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Blocked {
            reason: BlockedReason::ChildClaim {
                name: ChildName::from("research"),
                reason: ChildClaimRefusalReason::SpawnRecordMissing {
                    child: ClaimId::from("parent~research"),
                },
            },
        }]
    );
    // 同一拒絕子 claim 若無 spawn 列，M5 應報缺列，不能當作 Core 建立而報 ChildNotDone。
    facts.children[0].closure = Some(rejected_child());
    assert!(derive(&facts).actions().contains(&NextAction::Blocked {
        reason: BlockedReason::ChildClaim {
            name: ChildName::from("research"),
            reason: ChildClaimRefusalReason::SpawnRecordMissing {
                child: ClaimId::from("parent~research"),
            },
        },
    }));
}

#[test]
fn m5_chd13_legacy_unspawned_child_keeps_wait_and_child_output() {
    // 把缺列檢查套到 M1～M4 父授權，這個反例必紅。
    let mut facts = existing_child_facts(None);
    facts.authorization.child_claim_allowance = None;
    facts.authorization.measurement_freeze = None;
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Waiting(WaitingCondition::ChildClaims(vec![
            ClaimId::from("parent~research"),
        ]))]
    );
    facts.children[0].closure = Some(rejected_child());
    facts.children[0].terminal_candidate = Some(CandidateId::from("research-output"));
    assert_eq!(derive(&facts).actions(), integrator_actions(&facts));
}

#[test]
fn m5_chd13_spawned_child_keeps_wait_and_child_output() {
    // M5 的合法 spawn 在未結案時等候，done 時仍送 ChildOutput，不能一律阻擋。
    let mut facts = existing_child_facts(None);
    facts.child_spawns.push(child_spawn());
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Waiting(WaitingCondition::ChildClaims(vec![
            ClaimId::from("parent~research"),
        ]))]
    );
    facts.children[0].closure = Some(Closure::Done(DoneRecord {
        ship_candidate: ShipCandidateId::from("child-ship"),
        merge_operation: OperationId::from("child-merge"),
        merge_commit: CommitId::from("child-commit"),
        closing_operations: Vec::new(),
    }));
    facts.children[0].terminal_candidate = Some(CandidateId::from("research-output"));
    assert_eq!(derive(&facts).actions(), integrator_actions(&facts));
}

#[test]
fn m5_wp16_undeclared_child_blocks_before_asking() {
    // 若先走核准詢問，未宣告名稱會被問 ApproveChildClaim，而非直接阻擋。
    let mut facts = existing_child_facts(None);
    facts.children.clear();
    facts.plan.as_mut().unwrap().acceptance_mapping.insert(
        AcceptanceCriterionId::from("AC-1"),
        AcceptanceProducer::ChildClaim(ChildName::from("undeclared")),
    );
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Blocked {
            reason: BlockedReason::ChildClaim {
                name: ChildName::from("undeclared"),
                reason: ChildClaimRefusalReason::UndeclaredChild,
            },
        }]
    );
}
