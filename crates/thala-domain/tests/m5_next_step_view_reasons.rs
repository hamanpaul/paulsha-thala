//! NextStepView 的 blocked_reasons／waiting_conditions 必須等於 Core 同一次推導的結果。

#[allow(dead_code)]
mod common;

use common::{continue_step, ensure_claim_budget};
use thala_domain::budget::Units;
use thala_domain::candidate::Surface;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::AcceptanceCriterionId;
use thala_domain::ids::{ClaimId, CommitId};
use thala_domain::next_step::{
    BlockedReason, DefinitionStatus, DerivationTrace, NextAction, NextStep, ReconcileSummary,
    WaitingCondition,
};
use thala_domain::plan::AcceptanceProducer;
use thala_domain::projection::{next_step_view, NextStepView};
use thala_domain::snapshot::SnapshotKind;
use thala_domain::spec::{AcceptanceCriterion, VerificationKind};
use thala_testkit::builders::{assert_both_paths, ClaimFactsBuilder};
use thala_testkit::judgment_stub::JudgmentStub;

fn empty_trace() -> DerivationTrace {
    DerivationTrace {
        reconciled: ReconcileSummary {
            applied_results: Vec::new(),
            history_only: Vec::new(),
            pending_git_ops: Vec::new(),
            target_moved_to: None,
            merge_reconciliation: None,
            current_tip: CommitId::from("T0"),
            current_source: None,
            active_ship: None,
            children_terminal: Default::default(),
            running_current: Vec::new(),
            retry_counts: Default::default(),
            adversarial_rounds: 0,
        },
        definitions: DefinitionStatus {
            ok: true,
            problems: Vec::new(),
            low_confidence: Vec::new(),
        },
        criteria: Vec::new(),
        producers: Vec::new(),
        authorized: Vec::new(),
        removed: Vec::new(),
        scheduled: Vec::new(),
        judgments: Vec::new(),
        queue_event: None,
        derived_approval: None,
    }
}

#[test]
fn blocked_claim_view_equals_the_same_derivation_blocked_set() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("view-blocked-tree", "T0")
        .build();
    facts.evidence.clear();
    facts
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    ensure_claim_budget(&mut facts);
    facts
        .budgets
        .iter_mut()
        .find(|budget| budget.scope == thala_domain::budget::BudgetScope::Claim)
        .unwrap()
        .limit = Units(0);
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let expected: Vec<BlockedReason> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::Blocked { reason } => Some(reason.clone()),
            _ => None,
        })
        .collect();
    assert!(!expected.is_empty(), "fixture 必須推導出受阻原因");
    let view = next_step_view(step);
    assert_eq!(view.blocked_reasons, Some(expected));
}

#[test]
fn waiting_view_equals_the_same_derivation_waiting_set_and_round_trips() {
    let waits = vec![
        WaitingCondition::AgentCapacity,
        WaitingCondition::ChildClaims(vec![ClaimId::from("child-a")]),
    ];
    let blocked = BlockedReason::SpecContradiction("矛盾".into());
    let step = NextStep::new(
        NextAction::Waiting(waits[0].clone()),
        vec![
            NextAction::Blocked {
                reason: blocked.clone(),
            },
            NextAction::Waiting(waits[1].clone()),
        ],
        Vec::new(),
        empty_trace(),
    );
    let view = next_step_view(&step);
    assert_eq!(view.waiting_conditions, Some(waits));
    assert_eq!(view.blocked_reasons, Some(vec![blocked]));
    let json = serde_json::to_string(&view).unwrap();
    assert_eq!(serde_json::from_str::<NextStepView>(&json).unwrap(), view);
}

#[test]
fn waiting_claim_view_equals_the_same_derivation_waiting_set() {
    let mut facts = ClaimFactsBuilder::scenario_a();
    let criterion = AcceptanceCriterionId::from("AC-4");
    facts.spec.acceptance_criteria.push(AcceptanceCriterion {
        id: criterion.clone(),
        statement: "pull request snapshot is available".into(),
        verification: VerificationKind::GitSnapshot {
            kind: SnapshotKind::PullRequest,
        },
        gherkin: Vec::new(),
    });
    facts.plan.as_mut().unwrap().acceptance_mapping.insert(
        criterion,
        AcceptanceProducer::GitSnapshot(SnapshotKind::PullRequest),
    );
    let spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if evidence.required_surfaces.contains_key(&Surface::Spec) {
            evidence
                .required_surfaces
                .insert(Surface::Spec, spec_digest);
        }
    }
    ensure_claim_budget(&mut facts);
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let expected: Vec<WaitingCondition> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::Waiting(condition) => Some(condition.clone()),
            _ => None,
        })
        .collect();
    assert!(
        expected.contains(&WaitingCondition::ExternalSnapshot(
            SnapshotKind::PullRequest
        )),
        "fixture 必須推導出等待條件：{expected:?}"
    );
    let view = next_step_view(step);
    assert_eq!(view.waiting_conditions, Some(expected));
}

#[test]
fn fields_are_omitted_without_blocked_or_waiting() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("view-plain-tree", "T0")
        .build();
    facts.evidence.clear();
    ensure_claim_budget(&mut facts);
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let has_neither = step
        .actions()
        .iter()
        .all(|a| !matches!(a, NextAction::Blocked { .. } | NextAction::Waiting(_)));
    assert!(
        has_neither,
        "fixture 不得有受阻或等待：{:#?}",
        step.actions()
    );
    let view = next_step_view(step);
    assert_eq!(view.blocked_reasons, None);
    assert_eq!(view.waiting_conditions, None);
    let json = serde_json::to_value(&view).unwrap();
    assert!(json.get("blocked_reasons").is_none());
    assert!(json.get("waiting_conditions").is_none());
}

#[test]
fn legacy_json_without_new_fields_still_deserializes() {
    let view: NextStepView =
        serde_json::from_str(r#"{"actions":["x"],"action_attempts":[null]}"#).unwrap();
    assert_eq!(view.blocked_reasons, None);
    assert_eq!(view.waiting_conditions, None);
}

#[test]
fn n1_derived_view_carries_claim_identity_and_old_json_decodes() {
    use thala_domain::projection::{derived_view_for, DerivedViewRecord};

    let facts = ClaimFactsBuilder::development_m2().build();
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let view = derived_view_for(step, &facts, &facts.workflow, 7);
    assert_eq!(view.repo.as_ref(), Some(&facts.claim.repo));
    assert_eq!(view.workflow_identity.as_ref(), Some(&facts.claim.workflow));
    assert_eq!(view.workflow_kind, Some(facts.workflow.kind));
    assert_eq!(
        view.target_branch.as_ref(),
        Some(&facts.claim.target_branch)
    );
    assert_eq!(view.issue, facts.claim.issue);
    assert_eq!(view.parent, facts.claim.parent);
    assert_eq!(view.root.as_ref(), Some(&facts.claim.root));

    let mut json = serde_json::to_value(&view).unwrap();
    assert_eq!(json.get("parent").is_none(), facts.claim.parent.is_none());
    for key in [
        "repo",
        "workflow_identity",
        "workflow_kind",
        "target_branch",
        "issue",
        "parent",
        "root",
    ] {
        json.as_object_mut().unwrap().remove(key);
    }
    let old: DerivedViewRecord = serde_json::from_value(json).unwrap();
    assert!(old.repo.is_none() && old.root.is_none() && old.parent.is_none());
}
