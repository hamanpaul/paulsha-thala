use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::BudgetId;
use thala_domain::next_step::Derivation;
use thala_domain::next_step::{
    AuthorizedProducer, GitOperationIntent, NextAction, Producer, ScheduledProducer,
};
use thala_domain::ports::{GitHistoryPort, JudgmentPort};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::ClaimFactsBuilder;
use thala_testkit::git_sim::SimGit;

pub struct Fixture {
    pub facts: ClaimFacts,
    pub git: SimGit,
}

pub fn fixture() -> Fixture {
    let mut facts = ClaimFactsBuilder::t0();
    let mut git = SimGit::new();
    let tip = git.create_branch(
        &facts.claim.repo,
        &facts.claim.target_branch,
        "fixture-target",
    );
    facts.merge_queue.current_tip = tip.clone();
    // §13.8 wp5-dev-05：fixture 的 gate 來源必須是 SimGit 歷史上的 commit（production 不變式：
    // gate 定義取自 target base）；builder 的佔位 "T0" 不在這個 SimGit 裡，直接推導會被
    // GateSourceNotOnTarget 擋成 PlanInvalid。
    for source in facts.gate_sources.values_mut() {
        *source = tip.clone();
    }
    facts.merge_queue.position = None;
    facts.merge_queue.is_head = false;
    facts.merge_queue.ahead.clear();
    let observed_seq = facts.snapshots[&SnapshotKind::GitTargetTip].observed_seq;
    let mut target = match facts.snapshots[&SnapshotKind::GitTargetTip].body.clone() {
        SnapshotBody::GitTargetTip(target) => target,
        _ => panic!("target-tip snapshot has the matching body"),
    };
    target.commit = tip;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("new target-tip snapshot is valid"),
    );
    Fixture { facts, git }
}

pub fn assert_paths(facts: &ClaimFacts, git: &SimGit, judgment: &dyn JudgmentPort) -> Derivation {
    assert_eq!(
        git.tip(&facts.claim.repo, &facts.claim.target_branch),
        facts.merge_queue.current_tip,
        "SimGit and ClaimFacts must share the current target tip"
    );
    // §13.8 wp5-dev-05：兩條路都用正規化後的 facts（佔位 gate source → SimGit 當前 tip），否則直接推導會因
    // GateSourceNotOnTarget 與 store 路分歧。
    let normalized = thala_testkit::builders::normalize_placeholder_gate_sources(facts, Some(git));
    let facts = &normalized;
    let stored = thala_testkit::builders::assert_both_paths_with_git(facts, git, judgment);
    let simulated = thala_domain::next_step::derive_next_step(facts, git, judgment);
    match (&simulated, &stored) {
        (Derivation::Close(left), Derivation::Close(right)) => assert_eq!(left, right),
        (Derivation::Continue(left), Derivation::Continue(right)) => {
            assert_eq!(left.actions().len(), right.actions().len());
            for (simulated, stored) in left.actions().iter().zip(right.actions()) {
                assert!(
                    same_action(simulated, stored),
                    "SimGit action {simulated:?} differs from store action {stored:?}"
                );
            }
            assert_eq!(left.trace.definitions, right.trace.definitions);
            assert_eq!(left.trace.criteria, right.trace.criteria);
            assert_eq!(left.trace.producers.len(), right.trace.producers.len());
            for (simulated, stored) in left.trace.producers.iter().zip(&right.trace.producers) {
                assert!(same_producer(simulated, stored));
            }
            assert_eq!(left.trace.authorized.len(), right.trace.authorized.len());
            for (simulated, stored) in left.trace.authorized.iter().zip(&right.trace.authorized) {
                assert!(same_authorized(simulated, stored));
            }
            assert_eq!(left.trace.scheduled.len(), right.trace.scheduled.len());
            for (simulated, stored) in left.trace.scheduled.iter().zip(&right.trace.scheduled) {
                assert!(same_scheduled(simulated, stored));
            }
            assert_eq!(
                left.trace.reconciled.current_source,
                right.trace.reconciled.current_source
            );
            assert_eq!(
                left.trace.reconciled.active_ship,
                right.trace.reconciled.active_ship
            );
        }
        (left, right) => panic!("SimGit and SQLite fixture paths diverged: {left:?} != {right:?}"),
    }
    simulated
}

fn same_intent(left: &GitOperationIntent, right: &GitOperationIntent) -> bool {
    match (left, right) {
        (
            GitOperationIntent::FormShipCandidate {
                source: left_source,
                target: left_target,
                strategy: left_strategy,
                ..
            },
            GitOperationIntent::FormShipCandidate {
                source: right_source,
                target: right_target,
                strategy: right_strategy,
                ..
            },
        ) => {
            left_source == right_source
                && left_target == right_target
                && left_strategy == right_strategy
        }
        (GitOperationIntent::Merge(left), GitOperationIntent::Merge(right)) => {
            left.ship_candidate() == right.ship_candidate()
                && left.source() == right.source()
                && left.expected_target() == right.expected_target()
                && left.strategy() == right.strategy()
                && left.expected_result() == right.expected_result()
                && left.integration_evidence() == right.integration_evidence()
                && left.approval() == right.approval()
                && left.approval_applicability() == right.approval_applicability()
        }
        _ => left == right,
    }
}

fn same_action(left: &NextAction, right: &NextAction) -> bool {
    match (left, right) {
        (NextAction::GitOperation(left), NextAction::GitOperation(right)) => {
            same_intent(left, right)
        }
        _ => left == right,
    }
}

fn same_producer(left: &Producer, right: &Producer) -> bool {
    match (left, right) {
        (Producer::Git(left), Producer::Git(right)) => same_intent(left, right),
        _ => left == right,
    }
}

fn same_authorized(left: &AuthorizedProducer, right: &AuthorizedProducer) -> bool {
    match (left, right) {
        (AuthorizedProducer::Git(left), AuthorizedProducer::Git(right)) => same_intent(left, right),
        _ => left == right,
    }
}

fn same_scheduled(left: &ScheduledProducer, right: &ScheduledProducer) -> bool {
    match (left, right) {
        (ScheduledProducer::Git(left), ScheduledProducer::Git(right)) => same_intent(left, right),
        _ => left == right,
    }
}

#[allow(dead_code)]
pub fn ensure_claim_budget(facts: &mut ClaimFacts) {
    if facts
        .budgets
        .iter()
        .any(|budget| budget.scope == BudgetScope::Claim)
    {
        return;
    }
    facts.budgets.push(
        Budget::new(
            BudgetId::from("fixture-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("claim budget owner matches its scope"),
    );
}

#[allow(dead_code)]
pub fn continue_step(derivation: &Derivation) -> &thala_domain::next_step::NextStep {
    match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("expected an open claim, got {closure:?}"),
    }
}
