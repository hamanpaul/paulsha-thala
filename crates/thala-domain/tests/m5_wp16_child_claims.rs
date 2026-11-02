//! WP16-1：F-CHD4 的公開 next_step 推導；daemon 建立子 claim 由後續子任務接線。
//! r7c（m5-owner-64）CC1：F-CHD20～F-CHD25 的純判定與 additive 型別（檔尾）。

use std::collections::BTreeSet;

use thala_domain::authorization::IndependenceRequirement;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
    CandidateRefRecord, Lineage, Surface,
};
use thala_domain::child_claim::{
    child_output_integrated, child_output_ready, ChildAuthorizationSourceKind,
    ChildClaimAllowanceRecord, ChildClaimIntent, ChildClaimRefusalReason, ChildClaimSpawnRecord,
};
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::{canonical_json, Digest};
use thala_domain::facts::{ChildClaimFact, ClaimFacts};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CandidateId, ChildName, ClaimId, CommitId, DecisionId, JobId,
    NonEmptyString, OperationId, ReservationId, Seq, ShipCandidateId, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    reconcile_pending_ready, InputManifest, Job, JobRef, JobState, PendingReadyOutcome,
    RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, Diagnostic, NextAction, NextStep, Question,
    ReadyJob, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, Stage, StageInput, StageOutput};
use thala_domain::ports::DeterministicFallback;
use thala_domain::projection::next_step_view;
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
    template["id"] = "{parent_claim}+{child_name}".into();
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

#[test]
fn m5_wp16_plan_declares_child_output_checks_integrator_inputs_only_by_name() {
    let mut plan = ClaimFactsBuilder::new("parent").build().plan.unwrap();
    plan.stages[0].inputs = vec![StageInput::ChildOutput(ChildName::from("research"))];
    assert!(thala_domain::child_claim::plan_declares_child_output(
        &plan,
        &ChildName::from("research")
    ));
    assert!(!thala_domain::child_claim::plan_declares_child_output(
        &plan,
        &ChildName::from("other")
    ));

    plan.stages[0].inputs = vec![StageInput::Spec];
    assert!(!thala_domain::child_claim::plan_declares_child_output(
        &plan,
        &ChildName::from("research")
    ));
}

#[test]
fn m5_wp16_parent_child_output_fact_is_serde_compatible_and_omitted_when_none() {
    let facts = ClaimFactsBuilder::new("parent").build();
    let mut legacy = serde_json::to_value(&facts).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("parent_declares_child_output");
    let decoded: ClaimFacts = serde_json::from_value(legacy).unwrap();
    assert_eq!(decoded.parent_declares_child_output, None);
    assert!(serde_json::to_value(&decoded)
        .unwrap()
        .get("parent_declares_child_output")
        .is_none());

    let mut present = decoded;
    present.parent_declares_child_output = Some(true);
    assert_eq!(
        serde_json::from_value::<ClaimFacts>(serde_json::to_value(&present).unwrap())
            .unwrap()
            .parent_declares_child_output,
        Some(true)
    );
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
    assert_eq!(intent.child, ClaimId::from("parent+research"));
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
    approve(&mut facts, "parent+research");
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
        id: ClaimId::from("parent+research"),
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
        child: ClaimId::from("parent+research"),
        parent: ClaimId::from("parent"),
        name: ChildName::from("research"),
        source: ChildAuthorizationSourceKind::ParentAllowance,
        decision: DecisionId::from("authorize-research"),
        child_authorization_digest: Digest::of("child-authorization"),
        parent_authorization_version: 1,
        budget_units: Units(30),
        parent_reservation: ReservationId::from("hold:parent+research"),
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
            child_inputs: Default::default(),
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
            child: ClaimId::from("parent+research"),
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
                        child: ClaimId::from("parent+research"),
                    },
                },
            }]
        );
    }
    // 別的子 claim 有 spawn 列不能掩蓋本子 claim 的缺列。
    let mut unrelated = child_spawn();
    unrelated.child = ClaimId::from("parent+other");
    unrelated.name = ChildName::from("other");
    unrelated.parent_reservation = ReservationId::from("hold:parent+other");
    facts.child_spawns.push(unrelated);
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Blocked {
            reason: BlockedReason::ChildClaim {
                name: ChildName::from("research"),
                reason: ChildClaimRefusalReason::SpawnRecordMissing {
                    child: ClaimId::from("parent+research"),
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
                child: ClaimId::from("parent+research"),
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
            ClaimId::from("parent+research"),
        ]))]
    );
    facts.children[0].closure = Some(rejected_child());
    facts.children[0].terminal_candidate = Some(CandidateId::from("research-output"));
    assert_eq!(derive(&facts).actions(), integrator_actions(&facts));
}

/// r7c（(i)）：spawned 子 claim 的 integrator（build stage）以 `child_inputs` 取子產出，`candidate_input`＝None。
fn child_inputs_actions(facts: &ClaimFacts, inputs: &[(&str, &str)]) -> Vec<NextAction> {
    let plan = facts.plan.as_ref().unwrap();
    let build = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap();
    vec![NextAction::ReadyJob(ReadyJob {
        stage: build.id.clone(),
        persona: Persona::Builder,
        attempt: 1,
        agent_model: builder_model(),
        input: InputManifest {
            skill_list_digest: plan.skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: Default::default(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: inputs
                .iter()
                .map(|(name, candidate)| (ChildName::from(*name), CandidateId::from(*candidate)))
                .collect(),
        },
        stage_contract_digest: build.contract_digest(),
        estimated_units: Units(1),
    })]
}

fn done_child() -> Closure {
    Closure::Done(DoneRecord {
        ship_candidate: ShipCandidateId::from("child-ship"),
        merge_operation: OperationId::from("child-merge"),
        merge_commit: CommitId::from("child-commit"),
        closing_operations: Vec::new(),
    })
}

#[test]
fn m5_chd13_spawned_child_keeps_wait_and_child_output() {
    // M5 的合法 spawn 在未結案時等候，done 時仍交出子產出，不能一律阻擋。
    // r7c（(i)，F-CHD12 授權）：spawned 子 claim 的子產出改經 child_inputs，不再放 candidate_input。
    let mut facts = existing_child_facts(None);
    facts.child_spawns.push(child_spawn());
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Waiting(WaitingCondition::ChildClaims(vec![
            ClaimId::from("parent+research"),
        ]))]
    );
    facts.children[0].closure = Some(done_child());
    facts.children[0].terminal_candidate = Some(CandidateId::from("research-output"));
    assert_eq!(
        derive(&facts).actions(),
        child_inputs_actions(&facts, &[("research", "research-output")])
    );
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

// ── r7c（m5-owner-64）CC1：子 claim 結案 (c′) 的純判定、多子輸入 (i) 與 additive 型別 ──

const CHILD: &str = "parent+research";

fn candidate_ref_operation(claim: &str, candidate: &CandidateId, id: &str) -> GitOperation {
    GitOperation {
        id: OperationId::from(id),
        claim: ClaimId::from(claim),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: Some(candidate.clone()),
        child_candidate: None,
        requested_seq: Seq(600),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(601),
        }),
    }
}

/// Core 建立的子 claim：驗收標準全滿足、ref 已在 candidate 上建立、不在 merge queue。
fn ready_child() -> (ClaimFacts, CandidateId) {
    let mut facts = ClaimFactsBuilder::new(CHILD)
        .accepted_candidate("tree-research", "T0")
        .build();
    facts.claim.parent = Some(ClaimId::from("parent"));
    facts.claim.root = ClaimId::from("parent");
    facts.merge_queue.position = None;
    facts.merge_queue.is_head = false;
    // 子 claim 不 ship：拿掉需要 ship candidate 的整合驗收標準 AC-3。
    let integration = AcceptanceCriterionId::from("AC-3");
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id != integration);
    for binding in &mut facts.workflow.bindings {
        binding.satisfies.retain(|id| id != &integration);
    }
    let workflow = facts.workflow.identity();
    facts.claim.workflow = workflow.clone();
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = workflow;
    plan.acceptance_mapping.remove(&integration);
    plan.required_closing_operations = BTreeSet::from([GitOperationKind::CreateCandidateRef]);
    let spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if let Some(digest) = evidence.required_surfaces.get_mut(&Surface::Spec) {
            *digest = spec_digest;
        }
    }
    facts.authorization.allowed_git_operations =
        BTreeSet::from([GitOperationKind::CreateCandidateRef]);
    let candidate = facts.candidates[0].id.clone();
    facts
        .git_operations
        .push(candidate_ref_operation(CHILD, &candidate, "ref-research"));
    facts.candidate_refs.push(CandidateRefRecord {
        claim: ClaimId::from(CHILD),
        candidate: candidate.clone(),
        ref_name: format!("refs/thala/candidates/{CHILD}/{candidate}"),
        created_by: OperationId::from("ref-research"),
        recycled_by: None,
        retain_until_unix: None,
    });
    facts.spawn_record = Some(child_spawn());
    (facts, candidate)
}

fn derive_child(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("child should stay open: {closure:?}"),
    }
}

fn job_like(facts: &ClaimFacts, job: &str, state: JobState, current: bool) -> Job {
    let mut job_record = facts.jobs[0].clone();
    job_record.r#ref = JobRef {
        job: JobId::from(job),
        attempt: 1,
    };
    job_record.state = state;
    job_record.current = current;
    job_record
}

fn launched() -> JobState {
    JobState::Launched(RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 7,
        process_start_time: 1,
        process_group_id: 7,
        nonce: "nonce".into(),
    })
}

type Breakage = (&'static str, fn(&mut ClaimFacts));

#[test]
fn m5_wp16_child_output_ready_requires_all_criteria_no_job_no_queue() {
    // F-CHD20：任一條件被拿掉而仍回 Some，就會把未就緒的子產出交給父整合。
    let (facts, candidate) = ready_child();
    // 夾具自證：同一份 facts 的一般推導走到 EnqueueMergeQueue（驗收標準全滿足、沒有待辦）。
    assert_eq!(
        derive_child(&facts).actions(),
        [NextAction::Waiting(WaitingCondition::MergeQueueTurn {
            ahead: Vec::new()
        })]
    );
    assert_eq!(child_output_ready(&facts), Some(candidate.clone()));
    // 只有 current 的 job 才擋：已被取代的 Ready job 不影響就緒。
    let mut superseded = facts.clone();
    let stale = job_like(&facts, "job-superseded", JobState::Ready, false);
    superseded.jobs.push(stale);
    assert_eq!(child_output_ready(&superseded), Some(candidate.clone()));

    let breakages: [Breakage; 9] = [
        ("沒有 spawn 列", |facts| facts.spawn_record = None),
        ("少一條驗收標準", |facts| {
            let review = AcceptanceCriterionId::from("AC-2");
            facts
                .evidence
                .retain(|evidence| !evidence.criteria.contains(&review));
        }),
        ("有 current 的 Ready job", |facts| {
            let job = job_like(facts, "job-ready", JobState::Ready, true);
            facts.jobs.push(job);
        }),
        ("有 current 的 Launched job", |facts| {
            let job = job_like(facts, "job-launched", launched(), true);
            facts.jobs.push(job);
        }),
        ("有未對帳的 git 操作", |facts| {
            let candidate = facts.candidates[0].id.clone();
            let mut pending = candidate_ref_operation(CHILD, &candidate, "archive-pending");
            pending.kind = GitOperationKind::Archive;
            pending.candidate = None;
            pending.result = None;
            facts.git_operations.push(pending);
        }),
        ("在 merge queue", |facts| {
            facts.merge_queue.position = Some(0);
            facts.merge_queue.is_head = true;
        }),
        ("definitions 不成立", |facts| {
            facts.claim.authorization_version += 1;
        }),
        ("current source 不是最新已採信 candidate", |facts| {
            let older = facts.candidates[0].clone();
            let mut accepted = older.accepted.clone().unwrap();
            accepted.seq = Seq(accepted.seq.0 + 100);
            let newer = Candidate::new(
                facts.claim.id.clone(),
                CandidateIdentity::Git {
                    tree: TreeId::from("tree-newer"),
                    base: CommitId::from("T0"),
                    work_diff: WorkDiffId::from("wd-tree-newer"),
                },
                facts.spec.version,
                older.lineage.clone(),
                Some(accepted),
            );
            facts.decisions.push(Decision {
                id: DecisionId::from("select-older"),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::CandidateSelected {
                    selected: older.id.clone(),
                    considered: BTreeSet::from([older.id.clone(), newer.id.clone()]),
                    selection_evidence: BTreeSet::new(),
                    spec_version: facts.spec.version,
                },
                seq: Seq(800),
            });
            // newer 也有成功的 CreateCandidateRef 與 live ref：只剩「current source ≠ 最新」不成立。
            let operation = format!("ref-{}", newer.id);
            facts
                .git_operations
                .push(candidate_ref_operation(CHILD, &newer.id, &operation));
            facts.candidate_refs.push(CandidateRefRecord {
                claim: facts.claim.id.clone(),
                candidate: newer.id.clone(),
                ref_name: format!("refs/thala/candidates/{CHILD}/{}", newer.id),
                created_by: OperationId::from(operation),
                recycled_by: None,
                retain_until_unix: None,
            });
            facts.candidates.push(newer);
        }),
        ("candidate ref 已回收", |facts| {
            facts.candidate_refs[0].recycled_by = Some(OperationId::from("recycle-research"));
        }),
    ];
    for (label, breakage) in breakages {
        let mut broken = facts.clone();
        breakage(&mut broken);
        assert_eq!(child_output_ready(&broken), None, "{label}");
    }
}

#[test]
fn m5_wp16_child_output_not_ready_after_spec_change() {
    // F-CHD21（domain 半邊；父端 child_outputs 由 CC2 的 store loader 以同一函式推導）：
    // 舊 spec 下的產出在 spec 改版後仍被當成就緒，父就會整合過時的子產出。
    let (facts, candidate) = ready_child();
    assert_eq!(child_output_ready(&facts), Some(candidate));
    let mut next = facts.spec.clone();
    next.version = 2;
    next.acceptance_criteria[0].statement = "unit gate passes under the revised scope".into();
    // 新版本已寫入、子 claim 尚未改採。
    let mut written = facts.clone();
    written.spec_latest_version = 2;
    written.latest_spec = Some(next.clone());
    assert_eq!(child_output_ready(&written), None);
    // 子 claim 已改採新版本（驗收標準改變）：舊版 candidate 不再是就緒產出。
    let mut adopted = facts.clone();
    adopted.spec = next;
    adopted.claim.spec.version = 2;
    adopted.spec_latest_version = 2;
    adopted.plan.as_mut().unwrap().spec_version = 2;
    assert_eq!(child_output_ready(&adopted), None);
}

#[test]
fn m5_wp16_child_output_requires_closing_ops_subset() {
    // F-CHD22（domain 半邊；子 claim 推導 Blocked(NoLegalPath) 由 CC4 接線）：
    // DoneRecord 只取就緒 candidate 上成功的 CreateCandidateRef，其他 closing 操作一律不就緒。
    let (facts, candidate) = ready_child();
    assert_eq!(child_output_ready(&facts), Some(candidate));
    let breakages: [Breakage; 5] = [
        ("CreateCandidateRef 尚未成功", |facts| {
            facts.git_operations.clear();
            facts.candidate_refs.clear();
        }),
        (
            "成功的 CreateCandidateRef 屬於別的 candidate",
            |facts| {
                facts.git_operations[0].candidate = Some(CandidateId::from("other-candidate"));
            },
        ),
        ("plan 另要求 Archive（即使已成功）", |facts| {
            facts
                .plan
                .as_mut()
                .unwrap()
                .required_closing_operations
                .insert(GitOperationKind::Archive);
            let mut archive = facts.git_operations[0].clone();
            archive.id = OperationId::from("archive-research");
            archive.kind = GitOperationKind::Archive;
            archive.candidate = None;
            facts.git_operations.push(archive);
        }),
        (
            "Git candidate 而 plan 未要求 CreateCandidateRef",
            |facts| {
                facts
                    .plan
                    .as_mut()
                    .unwrap()
                    .required_closing_operations
                    .clear();
            },
        ),
        ("子授權不含 CreateCandidateRef", |facts| {
            facts.authorization.allowed_git_operations.clear();
        }),
    ];
    for (label, breakage) in breakages {
        let mut broken = facts.clone();
        breakage(&mut broken);
        assert_eq!(child_output_ready(&broken), None, "{label}");
    }
}

fn parent_job(
    parent: &ClaimFacts,
    job: &str,
    candidate_input: Option<CandidateId>,
    child_inputs: &[(&str, &CandidateId)],
) -> Job {
    Job {
        r#ref: JobRef {
            job: JobId::from(job),
            attempt: 1,
        },
        claim: parent.claim.id.clone(),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: Digest::of(job),
        input: InputManifest {
            skill_list_digest: Digest::of("skill-list"),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: Default::default(),
            candidate_input,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: child_inputs
                .iter()
                .map(|(name, candidate)| (ChildName::from(*name), (*candidate).clone()))
                .collect(),
        },
        reservation: ReservationId::from(format!("reservation-{job}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: None,
        current: false,
    }
}

fn parent_candidate(
    parent: &mut ClaimFacts,
    tree: &str,
    lineage_parent: Option<&CandidateId>,
    origin: CandidateOrigin,
    accepted_seq: u64,
) -> CandidateId {
    let accepted = AcceptanceRecord::new(
        None,
        Some(OperationId::from(format!("accept-{tree}"))),
        Seq(accepted_seq),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .unwrap();
    let candidate = Candidate::new(
        parent.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from(tree),
            base: CommitId::from("T0"),
            work_diff: WorkDiffId::from(format!("wd-{tree}")),
        },
        parent.spec.version,
        Lineage {
            parent: lineage_parent.cloned(),
            origin,
        },
        Some(accepted),
    );
    let id = candidate.id.clone();
    parent.candidates.push(candidate);
    id
}

fn job_output(job: &str) -> CandidateOrigin {
    CandidateOrigin::JobOutput(JobRef {
        job: JobId::from(job),
        attempt: 1,
    })
}

#[test]
fn m5_wp16_child_output_integrated_follows_resync_and_job_inputs_not_selection() {
    // F-CHD23：走 selection 會 fail-open（未選中的內容被當成祖先）；漏走 Resync／Archive 或
    // 改用 current source 會讓已整合的子產出被誤判未整合。
    let mut parent = ClaimFactsBuilder::new("parent").build();
    let output = CandidateId::from("research-output");
    let job = parent_job(&parent, "job-integrator", None, &[("research", &output)]);
    parent.jobs.push(job);
    let integrated = parent_candidate(
        &mut parent,
        "tree-integrated",
        None,
        job_output("job-integrator"),
        10,
    );
    let resynced = parent_candidate(
        &mut parent,
        "tree-resynced",
        Some(&integrated),
        CandidateOrigin::Resync {
            from: integrated.clone(),
            new_base: CommitId::from("T1"),
        },
        20,
    );
    let archived = parent_candidate(
        &mut parent,
        "tree-archived",
        Some(&resynced),
        CandidateOrigin::Archive {
            from: resynced.clone(),
        },
        30,
    );
    for from in [&integrated, &resynced, &archived] {
        assert!(child_output_integrated(&parent, from, &output), "{from}");
    }

    // JobOutput 也沿 candidate_input 往上走（後續 job 以整合後的 candidate 為輸入）。
    let job = parent_job(&parent, "job-follow-up", Some(integrated.clone()), &[]);
    parent.jobs.push(job);
    let follow_up = parent_candidate(
        &mut parent,
        "tree-follow-up",
        Some(&integrated),
        job_output("job-follow-up"),
        40,
    );
    assert!(child_output_integrated(&parent, &follow_up, &output));
    // 單一子輸入的 legacy 形式：candidate_input 直接指向子產出。
    let job = parent_job(&parent, "job-single", Some(output.clone()), &[]);
    parent.jobs.push(job);
    let single = parent_candidate(
        &mut parent,
        "tree-single",
        None,
        job_output("job-single"),
        41,
    );
    assert!(child_output_integrated(&parent, &single, &output));

    // selection 邊（未選中→選中）不是內容祖先。
    let job = parent_job(&parent, "job-unselected", None, &[("research", &output)]);
    parent.jobs.push(job);
    let unselected = parent_candidate(
        &mut parent,
        "tree-unselected",
        None,
        job_output("job-unselected"),
        50,
    );
    let job = parent_job(&parent, "job-selected", None, &[]);
    parent.jobs.push(job);
    let selected = parent_candidate(
        &mut parent,
        "tree-selected",
        None,
        job_output("job-selected"),
        51,
    );
    parent.decisions.push(Decision {
        id: DecisionId::from("select-parent"),
        claim: Some(parent.claim.id.clone()),
        kind: DecisionKind::CandidateSelected {
            selected: selected.clone(),
            considered: BTreeSet::from([unselected.clone(), selected.clone()]),
            selection_evidence: BTreeSet::new(),
            spec_version: parent.spec.version,
        },
        seq: Seq(52),
    });
    assert!(child_output_integrated(&parent, &unselected, &output));
    assert!(!child_output_integrated(&parent, &selected, &output));

    // legacy ChildOutput(child) → 該子 claim 的 terminal candidate。
    let legacy_output = CandidateId::from("legacy-output");
    parent.children.push(ChildClaimFact {
        id: ClaimId::from("parent+legacy"),
        name: ChildName::from("legacy"),
        closure: Some(Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId::from("legacy-ship"),
            merge_operation: OperationId::from("legacy-merge"),
            merge_commit: CommitId::from("legacy-commit"),
            closing_operations: Vec::new(),
        })),
        terminal_candidate: Some(legacy_output.clone()),
    });
    let legacy = parent_candidate(
        &mut parent,
        "tree-legacy",
        None,
        CandidateOrigin::ChildOutput(ClaimId::from("parent+legacy")),
        60,
    );
    assert!(child_output_integrated(&parent, &legacy, &legacy_output));
    assert!(!child_output_integrated(&parent, &legacy, &output));

    // Imported 起點與找不到 job 的 JobOutput 都停止。
    let imported = parent_candidate(
        &mut parent,
        "tree-imported",
        None,
        CandidateOrigin::Imported,
        99,
    );
    assert!(!child_output_integrated(&parent, &imported, &output));
    let orphan = parent_candidate(
        &mut parent,
        "tree-orphan",
        None,
        job_output("job-missing"),
        70,
    );
    assert!(!child_output_integrated(&parent, &orphan, &output));

    // 起點以參數為準：最新已採信的 imported（current source）不含子產出，但 archived 仍是整合結果。
    assert!(child_output_integrated(&parent, &archived, &output));
}

#[test]
fn m5_wp16_input_manifest_digest_unchanged_without_child_inputs() {
    // F-CHD24：golden 取自追補前的 InputManifest 欄位集合（sha256 of canonical JSON）；
    // 空的 child_inputs 一旦被序列化，既有 job 的 manifest digest 全部改變。
    const GOLDEN_JSON: &str = r#"{"candidate_input":"candidate-parent","memory_bundle":null,"required_skill_digests":["0202020202020202020202020202020202020202020202020202020202020202"],"seed_inputs":{"seed":"0303030303030303030303030303030303030303030303030303030303030303"},"ship_candidate_input":null,"skill_list_digest":"0101010101010101010101010101010101010101010101010101010101010101"}"#;
    const GOLDEN_DIGEST: &str = "f1a1baf689c2e6f1f213ce801b9ee014c305216a0e5367214dcb965a7eaba322";
    let manifest = InputManifest {
        skill_list_digest: Digest([1; 32]),
        required_skill_digests: BTreeSet::from([Digest([2; 32])]),
        seed_inputs: [("seed".to_owned(), Digest([3; 32]))].into(),
        candidate_input: Some(CandidateId::from("candidate-parent")),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: Default::default(),
    };
    assert_eq!(
        String::from_utf8(canonical_json(&manifest)).unwrap(),
        GOLDEN_JSON
    );
    assert_eq!(manifest.digest().to_string(), GOLDEN_DIGEST);
    // 追補前寫入的 manifest（沒有 child_inputs 鍵）照常可讀。
    assert_eq!(
        serde_json::from_str::<InputManifest>(GOLDEN_JSON).unwrap(),
        manifest
    );
    assert!(serde_json::from_str::<InputManifest>(&GOLDEN_JSON.replacen(
        '{',
        r#"{"child_input":{},"#,
        1
    ))
    .is_err());

    let mut with_children = manifest.clone();
    with_children.candidate_input = None;
    with_children.child_inputs.insert(
        ChildName::from("research"),
        CandidateId::from("research-output"),
    );
    with_children.child_inputs.insert(
        ChildName::from("survey"),
        CandidateId::from("survey-output"),
    );
    let value = serde_json::to_value(&with_children).unwrap();
    assert_eq!(
        value["child_inputs"],
        serde_json::json!({"research": "research-output", "survey": "survey-output"})
    );
    assert_eq!(
        serde_json::from_value::<InputManifest>(value).unwrap(),
        with_children
    );
    assert_ne!(with_children.digest(), manifest.digest());
}

#[test]
fn m5_wp16_waiting_parent_integration_round_trip() {
    // F-CHD25：serde 名稱、空值不序列化、未知欄位拒收、projection 文字。
    let condition = WaitingCondition::ParentIntegration(ClaimId::from("parent"));
    let value = serde_json::to_value(&condition).unwrap();
    assert_eq!(value, serde_json::json!({"parent_integration": "parent"}));
    assert_eq!(
        serde_json::from_value::<WaitingCondition>(value).unwrap(),
        condition
    );
    assert!(serde_json::from_value::<WaitingCondition>(
        serde_json::json!({"parent_integrations": "parent"})
    )
    .is_err());

    let facts = ClaimFactsBuilder::new("parent").build();
    let value = serde_json::to_value(&facts).unwrap();
    assert!(value.get("spawn_record").is_none());
    assert!(value.get("child_outputs").is_none());
    assert_eq!(
        serde_json::from_value::<ClaimFacts>(value.clone()).unwrap(),
        facts
    );
    let mut unknown = value;
    unknown["spawn_records"] = serde_json::json!([]);
    assert!(serde_json::from_value::<ClaimFacts>(unknown).is_err());

    let (mut child, _) = ready_child();
    child.child_outputs.insert(
        ClaimId::from("parent+survey"),
        CandidateId::from("survey-output"),
    );
    let value = serde_json::to_value(&child).unwrap();
    assert_eq!(value["spawn_record"]["child"], CHILD);
    assert_eq!(value["child_outputs"]["parent+survey"], "survey-output");
    assert_eq!(serde_json::from_value::<ClaimFacts>(value).unwrap(), child);

    let trace = derive(&child_facts("research")).trace;
    let waiting = NextStep::new(
        NextAction::Waiting(condition),
        Vec::new(),
        Vec::new(),
        trace,
    );
    assert_eq!(
        next_step_view(&waiting).actions,
        vec!["等待父 claim 整合".to_owned()]
    );
}

// ── r7c（m5-owner-64）CC3：integrator 多子輸入 (i) ──

/// 父 plan 的 build stage 作 integrator，宣告 `ChildOutput(p1)`、`ChildOutput(p2)`；AC-1／AC-2 各對到一個
/// Core 建立（有 spawn 列）、未結案的子 claim。
fn two_child_facts() -> ClaimFacts {
    let mut facts = child_facts("p1");
    facts.workflow.children[1] = ChildClaimDeclaration {
        name: ChildName::from("p2"),
        ..facts.workflow.children[0].clone()
    };
    facts.workflow.bindings[1].from = BindingSource::Child(ChildName::from("p2"));
    let integration = AcceptanceCriterionId::from("AC-3");
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id != integration);
    facts.claim.workflow = facts.workflow.identity();
    facts.authorization.allowed_agent_models = vec![builder_model()];
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = facts.workflow.identity();
    plan.acceptance_mapping.remove(&integration);
    plan.acceptance_mapping.insert(
        AcceptanceCriterionId::from("AC-2"),
        AcceptanceProducer::ChildClaim(ChildName::from("p2")),
    );
    plan.stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap()
        .inputs = vec![
        StageInput::ChildOutput(ChildName::from("p1")),
        StageInput::ChildOutput(ChildName::from("p2")),
    ];
    for name in ["p1", "p2"] {
        let child = ClaimId::from(format!("parent+{name}"));
        facts.children.push(ChildClaimFact {
            id: child.clone(),
            name: ChildName::from(name),
            closure: None,
            terminal_candidate: None,
        });
        let mut spawn = child_spawn();
        spawn.child = child.clone();
        spawn.name = ChildName::from(name);
        spawn.parent_reservation = ReservationId::from(format!("hold:{child}"));
        facts.child_spawns.push(spawn);
    }
    facts
}

#[test]
fn m5_wp16_integrator_single_ready_job_for_all_children() {
    // F-CHD31：每個子名稱各推一個帶單一子產出的 integrator job，會被同 stage 不同綁定去重成 NoLegalPath；
    // 部分就緒就派，integrator 會漏掉尚未就緒的子產出。
    let mut facts = two_child_facts();
    let (p1, p2) = (ClaimId::from("parent+p1"), ClaimId::from("parent+p2"));
    // 只有 p1 就緒 → 等 p2，不派。
    facts
        .child_outputs
        .insert(p1.clone(), CandidateId::from("p1-output"));
    assert_eq!(
        derive(&facts).actions(),
        vec![NextAction::Waiting(WaitingCondition::ChildClaims(vec![
            p2.clone()
        ]))]
    );
    // 兩個都就緒 → 恰一個 integrator ReadyJob：child_inputs＝{p1, p2}、candidate_input＝None。
    facts
        .child_outputs
        .insert(p2.clone(), CandidateId::from("p2-output"));
    let expected = child_inputs_actions(&facts, &[("p1", "p1-output"), ("p2", "p2-output")]);
    assert_eq!(derive(&facts).actions(), expected);
    let outcome = dispatch(&facts);
    assert_eq!(outcome.effective_actions, expected);
    assert_eq!(outcome.dispatch.len(), 1);
    // 已 Done 的子 claim 保留 Done 分支：取其 terminal candidate，同樣放進 child_inputs。
    facts.child_outputs.remove(&p1);
    facts.children[0].closure = Some(done_child());
    facts.children[0].terminal_candidate = Some(CandidateId::from("p1-terminal"));
    assert_eq!(
        derive(&facts).actions(),
        child_inputs_actions(&facts, &[("p1", "p1-terminal"), ("p2", "p2-output")])
    );
    // 被 reject 的子 claim 不算就緒：其他子 claim 都就緒也不派 integrator。
    facts.children[0].closure = Some(rejected_child());
    let actions = derive(&facts).actions().to_vec();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, NextAction::ReadyJob(_))),
        "{actions:?}"
    );
    // p2 尚未建立：先建立 p2（allowance 涵蓋），就緒的 p1 不得先派 integrator。
    let mut pending = two_child_facts();
    pending.children.retain(|child| child.id == p1);
    pending.child_spawns.retain(|spawn| spawn.child == p1);
    pending
        .child_outputs
        .insert(p1.clone(), CandidateId::from("p1-output"));
    pending
        .authorization
        .child_claim_allowance
        .as_mut()
        .unwrap()
        .allowed_children = BTreeSet::from([ChildName::from("p1"), ChildName::from("p2")]);
    let actions = derive(&pending).actions().to_vec();
    assert!(
        actions.iter().any(|action| matches!(
            action,
            NextAction::CreateChildClaim(intent) if intent.name == ChildName::from("p2")
        )),
        "{actions:?}"
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, NextAction::ReadyJob(_))),
        "{actions:?}"
    );

    // N＝1 也走 child_inputs：以 spawn 列為閘門，不是以 N≥2 為閘門。
    let mut single = existing_child_facts(None);
    single.child_spawns.push(child_spawn());
    single
        .child_outputs
        .insert(ClaimId::from(CHILD), CandidateId::from("research-output"));
    assert_eq!(
        derive(&single).actions(),
        child_inputs_actions(&single, &[("research", "research-output")])
    );

    // 無 spawn 列的 legacy 照舊：每個子 claim 各推一個單一 candidate_input 的 job，派工時互相去重成 NoLegalPath。
    let mut legacy = two_child_facts();
    legacy.child_spawns.clear();
    legacy.authorization.child_claim_allowance = None;
    legacy.authorization.measurement_freeze = None;
    for child in &mut legacy.children {
        child.closure = Some(done_child());
        child.terminal_candidate =
            Some(CandidateId::from(format!("{}-output", child.name.as_ref())));
    }
    let inputs = derive(&legacy)
        .actions()
        .iter()
        .map(|action| match action {
            NextAction::ReadyJob(ready) => {
                assert!(ready.input.child_inputs.is_empty());
                ready.input.candidate_input.clone()
            }
            other => panic!("legacy 只推 integrator job：{other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        inputs,
        [
            Some(CandidateId::from("p1-output")),
            Some(CandidateId::from("p2-output"))
        ]
    );
    let outcome = dispatch(&legacy);
    assert!(outcome.dispatch.is_empty());
    assert_eq!(
        outcome.effective_actions,
        [NextAction::Blocked {
            reason: BlockedReason::NoLegalPath {
                diagnostics: vec![Diagnostic::ResourcePolicy(
                    "同一 stage 推導出兩個綁定不同的 job：build".into()
                )],
            },
        }]
    );
}

/// Core 的派工正規化（同 stage 不同綁定 → NoLegalPath；相同綁定只派一個）。
fn dispatch(facts: &ClaimFacts) -> PendingReadyOutcome {
    let actions = derive(facts).actions().to_vec();
    reconcile_pending_ready(facts, &actions, &actions)
}
