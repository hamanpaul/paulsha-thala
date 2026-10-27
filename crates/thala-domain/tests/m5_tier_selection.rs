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
use thala_domain::resource::SubscriptionAvailability;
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

fn custom_tiers(entries: &[(AgentModel, CapabilityTierKind)]) -> CapabilityTierSetRecord {
    CapabilityTierSetRecord {
        revision: "fixture-custom".into(),
        entries: entries
            .iter()
            .map(|(agent_model, tier)| ModelCapabilityRecord {
                agent_model: agent_model.clone(),
                tier: *tier,
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: "fixture-custom".into(),
            })
            .collect(),
    }
}

fn builder_facts(claim: &str, tiers: CapabilityTierSetRecord) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new(claim).queue_position(0, &[]).build();
    facts.authorization.independence = IndependenceRequirement::DifferentAgentModel;
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(8);
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = Some(tiers);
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

fn subscription(agent_model: AgentModel, five_hour_exhausted: bool) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: format!("{}:{}", agent_model.harness, agent_model.model),
        agent_model,
        weekly_remaining_pct: Some(100),
        five_hour_exhausted,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

fn builder_models(step: &NextStep) -> Vec<AgentModel> {
    step.actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) if job.persona == Persona::Builder => {
                Some(job.agent_model.clone())
            }
            _ => None,
        })
        .collect()
}

fn blocked_without_eligible_model(step: &NextStep) -> bool {
    step.actions().iter().any(|action| {
        matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )
    })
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

#[test]
fn s16_top_tier_builder_downgraded_to_keep_reviewer_headroom() {
    let tier3_builder = model("claude", "fixture-tier3-builder");
    let tier1_builder = model("agy", "fixture-tier1-builder");
    let tier2_reviewer = model("pi", "fixture-tier2-reviewer");
    let tiers = custom_tiers(&[
        (tier3_builder.clone(), CapabilityTierKind::Tier3),
        (tier1_builder.clone(), CapabilityTierKind::Tier1),
        (tier2_reviewer.clone(), CapabilityTierKind::Tier2),
    ]);
    let mut facts = builder_facts("tier2-builder-headroom", tiers);
    facts.authorization.allowed_agent_models =
        vec![tier3_builder.clone(), tier1_builder.clone(), tier2_reviewer];

    let selected = derive(&facts);
    assert_eq!(
        builder_models(&selected),
        vec![tier1_builder.clone()],
        "Tier3 builder 沒有更高 reviewer 時應降級到 Tier1，actions: {:?}",
        selected.actions()
    );

    facts
        .authorization
        .allowed_agent_models
        .retain(|agent_model| agent_model != &tier1_builder);
    let blocked = derive(&facts);
    assert!(
        builder_models(&blocked).is_empty(),
        "移除唯一合格 builder 後不得派出無 headroom 的模型，actions: {:?}",
        blocked.actions()
    );
    assert!(
        blocked_without_eligible_model(&blocked),
        "全部 builder 不合格時必須回 NoEligibleAgentModel，actions: {:?}",
        blocked.actions()
    );
}

#[test]
fn m5_tier_builder_headroom_ignores_unavailable_reviewer() {
    let tier1_builder = haiku();
    let unavailable_reviewer = model("agy", "fixture-tier2-reviewer");
    let tiers = custom_tiers(&[
        (tier1_builder.clone(), CapabilityTierKind::Tier1),
        (unavailable_reviewer.clone(), CapabilityTierKind::Tier2),
    ]);
    let mut facts = builder_facts("tier-unavailable-reviewer", tiers);
    facts.authorization.allowed_agent_models = vec![tier1_builder, unavailable_reviewer.clone()];
    facts
        .resources
        .subscriptions
        .push(subscription(unavailable_reviewer, true));

    let blocked = derive(&facts);
    assert!(
        builder_models(&blocked).is_empty(),
        "暫時不可用的唯一較高 tier reviewer 不得保留 headroom，actions: {:?}",
        blocked.actions()
    );
    assert!(
        blocked_without_eligible_model(&blocked),
        "無可用 reviewer 時必須 fail closed，actions: {:?}",
        blocked.actions()
    );
}

#[test]
fn m5_tier_sonnet_never_builder_under_owner_table() {
    let mut facts = builder_facts("tier-owner-63-sonnet-role", owner_63_tiers());
    facts.authorization.allowed_agent_models = vec![sonnet(), haiku(), argon()];

    let selected = derive(&facts);
    assert_eq!(
        builder_models(&selected),
        vec![haiku()],
        "m5-owner-63 的 Tier3 Sonnet 只當 reviewer，builder 應改選 Tier1 Haiku，actions: {:?}",
        selected.actions()
    );
}
