//! WP12 domain：reviewer tier 過濾接進選模（F-TIER1、F-TIER3、F-TIER8）。
//!
//! tier 表為 m5-owner-63：Tier1＝claude haiku 與 copilot mai-code；Tier2＝pi argon；
//! Tier3＝claude sonnet（只當 reviewer）。codex 不在表內。

use thala_domain::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
    ReviewerTierRuleKind,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{AcceptanceCriterionId, BudgetId, StageId};
use thala_domain::measurement::ProviderClassKind;
use thala_domain::next_step::{derive_next_step, BlockedReason, Derivation, NextAction, NextStep};
use thala_domain::persona::Persona;
use thala_domain::ports::DeterministicFallback;
use thala_domain::trial::ProviderKind;
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}

fn haiku() -> AgentModel {
    model("claude", "claude-haiku-5-5")
}

fn copilot() -> AgentModel {
    model("copilot", "mai-code-1.1-flash")
}

fn argon() -> AgentModel {
    model("pi", "gemini-4-argon")
}

fn sonnet() -> AgentModel {
    model("claude", "claude-sonnet-5-5")
}

/// m5-owner-63 定案表。§4.10 暫定表不作數。
fn owner_63_tiers() -> CapabilityTierSetRecord {
    let entry = |agent_model, tier| ModelCapabilityRecord {
        agent_model,
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "m5-owner-63".into(),
    };
    CapabilityTierSetRecord {
        revision: "m5-owner-63".into(),
        entries: vec![
            entry(haiku(), CapabilityTierKind::Tier1),
            entry(copilot(), CapabilityTierKind::Tier1),
            entry(argon(), CapabilityTierKind::Tier2),
            entry(sonnet(), CapabilityTierKind::Tier3),
        ],
    }
}

fn review_facts(
    claim: &str,
    builder: &AgentModel,
    reviewers: &[AgentModel],
    independence: IndependenceRequirement,
    tiers: Option<CapabilityTierSetRecord>,
) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new(claim)
        .accepted_candidate("tree-tier", "T0")
        .build();
    for job in &mut facts.jobs {
        if job.persona == Persona::Builder {
            job.agent_model = builder.clone();
        }
    }
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    facts.authorization.independence = independence;
    facts.authorization.allowed_agent_models = reviewers.to_vec();
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(8);
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = tiers;
    for reviewer in reviewers {
        if reviewer.harness == "pi" {
            facts.resources.provider_of_model.insert(
                reviewer.clone(),
                ProviderClassKind::Classified(ProviderKind::GoogleVertex),
            );
        }
    }
    facts.budgets.push(
        Budget::new(
            BudgetId::from(format!("{claim}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("claim budget scope matches its owner"),
    );
    facts
}

fn derive(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("review fixture closed: {closure:?}"),
    }
}

fn review_models(step: &NextStep) -> Vec<AgentModel> {
    step.actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from("review") => {
                Some(job.agent_model.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn s16_reviewer_must_be_strictly_higher_tier() {
    let facts = review_facts(
        "tier1-higher",
        &haiku(),
        &[copilot(), argon()],
        IndependenceRequirement::DifferentAgentModel,
        Some(owner_63_tiers()),
    );
    let step = derive(&facts);
    assert_eq!(
        review_models(&step),
        vec![argon()],
        "Tier1 builder 的 reviewer 只能是嚴格更高的 Tier2，actions: {:?}",
        step.actions()
    );
}

#[test]
fn s16_unknown_tier_blocks_with_no_eligible_agent_model() {
    let unknown = model("codex", "gpt-6-luna");
    let missing = review_facts(
        "tier3-unknown",
        &haiku(),
        &[unknown],
        IndependenceRequirement::DifferentAgentModel,
        Some(owner_63_tiers()),
    );
    let missing_step = derive(&missing);
    assert!(
        review_models(&missing_step).is_empty(),
        "不在 tier 表的 reviewer 不得派工，actions: {:?}",
        missing_step.actions()
    );
    assert!(
        missing_step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )),
        "未知 tier 走既有 NoEligibleAgentModel，actions: {:?}",
        missing_step.actions()
    );

    let unloaded = review_facts(
        "tier3-unloaded",
        &haiku(),
        &[sonnet()],
        IndependenceRequirement::DifferentAgentModel,
        None,
    );
    let unloaded_step = derive(&unloaded);
    assert!(
        review_models(&unloaded_step).is_empty(),
        "規則啟用但尚未載入 tier 表時不得把 reviewer 當合格，actions: {:?}",
        unloaded_step.actions()
    );
    assert!(
        unloaded_step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )),
        "未載入 tier 表走既有 NoEligibleAgentModel，actions: {:?}",
        unloaded_step.actions()
    );
}

#[test]
fn s16_independence_and_tier_both_apply() {
    let both = review_facts(
        "tier8-both",
        &haiku(),
        &[sonnet(), argon()],
        IndependenceRequirement::DifferentHarness,
        Some(owner_63_tiers()),
    );
    let both_step = derive(&both);
    assert_eq!(
        review_models(&both_step),
        vec![argon()],
        "同 harness 的 Tier3 與不同 harness 的 Tier2 同時在場時只選後者，actions: {:?}",
        both_step.actions()
    );

    let same_harness_only = review_facts(
        "tier8-sonnet",
        &haiku(),
        &[sonnet()],
        IndependenceRequirement::DifferentHarness,
        Some(owner_63_tiers()),
    );
    let blocked = derive(&same_harness_only);
    assert!(
        review_models(&blocked).is_empty(),
        "只剩同 harness 的較高 tier 時不得派工，actions: {:?}",
        blocked.actions()
    );
    assert!(
        blocked.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )),
        "tier 合格但獨立性不合格仍是 NoEligibleAgentModel，actions: {:?}",
        blocked.actions()
    );
}
