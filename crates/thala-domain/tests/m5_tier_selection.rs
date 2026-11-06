//! WP12 domain：reviewer tier 過濾接進選模（F-TIER1、F-TIER3、F-TIER4、F-TIER8、F-TIER10）。
//!
//! tier 表為 m5-owner-63：Tier1＝claude haiku 與 copilot mai-code；Tier2＝pi argon；
//! Tier3＝claude sonnet（只當 reviewer）。codex 不在表內。

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{
    DiscoveryRecord, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
};
use thala_domain::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
    ReviewerTierRuleKind, ReviewerTierVerdict, TierSelectionTrace,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{AcceptanceCriterionId, BudgetId, JobId, ReservationId, Seq, StageId};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::measurement::ProviderClassKind;
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, ProduceReason,
};
use thala_domain::persona::Persona;
use thala_domain::ports::DeterministicFallback;
use thala_domain::resource::{AvailabilityDecision, SubscriptionAvailability};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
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

fn set_owner_disabled_harness(
    facts: &mut ClaimFacts,
    harness: HarnessKind,
    available: Vec<AgentModel>,
) {
    let discovery = DiscoveryRecord {
        harness,
        cli_present: false,
        version: None,
        available_models: Vec::new(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 10,
        login_failure_valid_until_unix: None,
        unavailable_reason: Some(UnavailableReasonKind::OwnerDisabled),
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(10),
            SnapshotBody::AgentCapability {
                available,
                discovered: vec![discovery],
            },
        )
        .expect("agent capability snapshot is valid"),
    );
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
    match derive_full(facts) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("review fixture closed: {closure:?}"),
    }
}

fn derive_full(facts: &ClaimFacts) -> Derivation {
    derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback)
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
    // 審查 #5（round 19）修訂：`m5_reviewer_model_available` 對「非 pi、無訂閱紀錄」的
    // reviewer 改與主派工路徑（`next_step.rs:5224`）及 `m5_builder_currently_available` 同
    // 語意（無快照＝可用）。為守住 F-TIER2 斷言而不依賴舊的「無訂閱＝不可用」語意，
    // 本 Fixture 讓最高 tier builder 與 Tier2 reviewer 同 harness（claude），並用
    // `DifferentHarness` 獨立性：最高 tier builder 無法當自己的 reviewer，於是「無更高
    // reviewer → 降級到 Tier1、trace 記 downgraded_from」與「全部不合格 → NoEligibleAgentModel」
    // 仍然成立。
    let tier3_builder = model("claude", "fixture-tier3-builder");
    let tier1_builder = model("agy", "fixture-tier1-builder");
    let tier2_reviewer = model("claude", "fixture-tier2-reviewer");
    let tiers = custom_tiers(&[
        (tier3_builder.clone(), CapabilityTierKind::Tier3),
        (tier1_builder.clone(), CapabilityTierKind::Tier1),
        (tier2_reviewer.clone(), CapabilityTierKind::Tier2),
    ]);
    let mut facts = builder_facts("tier2-builder-headroom", tiers);
    facts.authorization.independence = IndependenceRequirement::DifferentHarness;
    facts.authorization.allowed_agent_models =
        vec![tier3_builder.clone(), tier1_builder.clone(), tier2_reviewer];

    let selected = derive(&facts);
    assert_eq!(
        builder_models(&selected),
        vec![tier1_builder.clone()],
        "Tier3 builder 沒有更高 reviewer 時應降級到 Tier1，actions: {:?}",
        selected.actions()
    );
    assert_eq!(
        builder_stage_tier_trace(&selected).downgraded_from,
        Some(tier3_builder.clone()),
        "被 headroom 排除的最高 tier builder 必須記錄為 downgraded_from，actions: {:?}",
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
fn m5_tier_builder_rejects_owner_disabled_reviewer_without_subscription_snapshot() {
    let tier1_builder = haiku();
    let disabled_reviewer = model("agy", "fixture-tier2-reviewer");
    let tiers = custom_tiers(&[
        (tier1_builder.clone(), CapabilityTierKind::Tier1),
        (disabled_reviewer.clone(), CapabilityTierKind::Tier2),
    ]);
    let mut facts = builder_facts("tier-owner-disabled-reviewer", tiers);
    facts.authorization.allowed_agent_models = vec![tier1_builder, disabled_reviewer.clone()];
    set_owner_disabled_harness(&mut facts, HarnessKind::Agy, vec![haiku()]);
    assert!(facts
        .resources
        .subscriptions
        .iter()
        .all(|subscription| subscription.agent_model != disabled_reviewer));

    let blocked = derive(&facts);
    assert!(
        builder_models(&blocked).is_empty(),
        "OwnerDisabled 的唯一較高 tier reviewer 不得保留 headroom，actions: {:?}",
        blocked.actions()
    );
    assert!(
        blocked_without_eligible_model(&blocked),
        "沒有可用 reviewer 時必須回 NoEligibleAgentModel，actions: {:?}",
        blocked.actions()
    );
}

#[test]
fn m5_tier_builder_downgrades_with_owner_disabled_reviewer_and_available_reviewer() {
    let tier3_builder = model("agy", "fixture-tier3-builder");
    let tier1_builder = model("claude", "fixture-tier1-builder");
    let disabled_reviewer = model("pi", "fixture-tier2-disabled-reviewer");
    let available_reviewer = model("claude", "fixture-tier3-reviewer");
    let tiers = custom_tiers(&[
        (tier3_builder.clone(), CapabilityTierKind::Tier3),
        (tier1_builder.clone(), CapabilityTierKind::Tier1),
        (disabled_reviewer.clone(), CapabilityTierKind::Tier2),
        (available_reviewer.clone(), CapabilityTierKind::Tier3),
    ]);
    let mut facts = builder_facts("tier-owner-disabled-reviewer-downgrade", tiers);
    facts.authorization.allowed_agent_models = vec![
        tier3_builder.clone(),
        tier1_builder.clone(),
        disabled_reviewer,
        available_reviewer,
    ];
    set_owner_disabled_harness(
        &mut facts,
        HarnessKind::Pi,
        vec![
            tier3_builder.clone(),
            tier1_builder.clone(),
            model("claude", "fixture-tier3-reviewer"),
        ],
    );

    let selected = derive(&facts);
    assert_eq!(
        builder_models(&selected),
        vec![tier1_builder],
        "Tier3 builder 沒有更高 reviewer 時，應降級到有可用 reviewer headroom 的 Tier1 builder，actions: {:?}",
        selected.actions()
    );
    assert_eq!(
        builder_stage_tier_trace(&selected).downgraded_from,
        Some(tier3_builder),
        "因 headroom 排除的高 tier builder 必須保留在 trace"
    );
}

// 審查 #5（round 19）新增：discovery 尚未寫入某非 pi reviewer 的訂閱紀錄時，
// 該 reviewer 仍視為可用（無快照＝可用，與 `m5_builder_currently_available` 同語意）。
// 因此 builder 不因 headroom 被跳過，trace 也不得記 downgraded_from=<builder>。
#[test]
fn m5_tier_builder_keeps_headroom_when_reviewer_snapshot_not_yet_discovered() {
    let mut facts = builder_facts("tier-headroom-reviewer-no-snapshot", owner_63_tiers());
    // argon（Tier2）當 builder、sonnet（Tier3）當 reviewer；兩者都未放訂閱紀錄，
    // 模擬 discovery 尚未寫入 sonnet 快照的情境。
    facts.resources.provider_of_model.insert(
        argon(),
        ProviderClassKind::Classified(ProviderKind::GoogleVertex),
    );
    facts.authorization.allowed_agent_models = vec![argon(), sonnet()];
    assert!(
        facts
            .resources
            .subscriptions
            .iter()
            .all(|subscription| subscription.agent_model != sonnet()),
        "前置：本測試不得預先寫入 sonnet 訂閱紀錄"
    );

    let selected = derive(&facts);
    assert_eq!(
        builder_models(&selected),
        vec![argon()],
        "discovery 尚未寫入 sonnet 訂閱紀錄時，argon builder 不因 headroom 被跳過，actions: {:?}",
        selected.actions()
    );

    let trace = builder_stage_tier_trace(&selected);
    assert_ne!(
        trace.downgraded_from.as_ref(),
        Some(&argon()),
        "argon 未被 headroom 跳過，trace 不得記 downgraded_from=argon，actions: {:?}",
        selected.actions()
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

fn selection_tier_trace(step: &NextStep, stage: &str) -> Option<TierSelectionTrace> {
    step.selection_traces
        .get(&StageId::from(stage))
        .and_then(|trace| trace.tier.clone())
}

fn builder_stage_tier_trace(step: &NextStep) -> TierSelectionTrace {
    let stage = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.persona == Persona::Builder => Some(job.stage.clone()),
            _ => None,
        })
        .expect("builder ReadyJob 必須存在");
    step.selection_traces
        .get(&stage)
        .and_then(|trace| trace.tier.clone())
        .expect("builder 選模必須寫入 tier trace")
}

#[test]
fn m5_tier_trace_lists_verdicts_for_reviewer_stage() {
    let facts = review_facts(
        "tier-trace-reviewer",
        &haiku(),
        &[copilot(), argon()],
        IndependenceRequirement::DifferentAgentModel,
        Some(owner_63_tiers()),
    );
    let step = derive(&facts);
    assert_eq!(review_models(&step), vec![argon()]);

    let trace = selection_tier_trace(&step, "review").expect("reviewer 選模必須寫入 tier trace");
    assert_eq!(trace.tier_set_revision, "m5-owner-63");
    assert_eq!(trace.rule, ReviewerTierRuleKind::ReviewerAboveBuilder);
    assert_eq!(trace.builder, Some(haiku()));
    assert_eq!(trace.downgraded_from, None);
    assert_eq!(
        trace.verdict_per_candidate,
        vec![
            (
                copilot(),
                ReviewerTierVerdict::ReviewerNotHigher {
                    builder: CapabilityTierKind::Tier1,
                    reviewer: CapabilityTierKind::Tier1,
                }
            ),
            (
                argon(),
                ReviewerTierVerdict::Satisfied {
                    builder: CapabilityTierKind::Tier1,
                    reviewer: CapabilityTierKind::Tier2,
                }
            ),
        ],
        "verdict 必須依 allowed_agent_models 順序涵蓋每個授權候選"
    );

    let review_trace = &step.selection_traces[&StageId::from("review")];
    assert!(
        review_trace
            .excluded
            .contains(&(copilot(), "tier：reviewer 未高於 builder".to_owned())),
        "Tier1 reviewer 應以 tier 原因排除，excluded: {:?}",
        review_trace.excluded
    );
}

#[test]
fn m5_tier_trace_separates_tier_and_independence_reasons() {
    let facts = review_facts(
        "tier-trace-reasons",
        &haiku(),
        &[copilot(), sonnet(), argon()],
        IndependenceRequirement::DifferentHarness,
        Some(owner_63_tiers()),
    );
    let step = derive(&facts);
    assert_eq!(review_models(&step), vec![argon()]);
    let excluded = &step.selection_traces[&StageId::from("review")].excluded;
    assert!(
        excluded.contains(&(copilot(), "tier：reviewer 未高於 builder".to_owned())),
        "同 harness 之外的 Tier1 reviewer 只因 tier 被排除，excluded: {excluded:?}"
    );
    assert!(
        excluded.contains(&(sonnet(), "未滿足獨立性要求".to_owned())),
        "Tier3 但同 harness 的 reviewer 只因獨立性被排除，excluded: {excluded:?}"
    );
}

#[test]
fn m5_tier_trace_records_downgraded_from_for_builder_stage() {
    let tier3_builder = model("claude", "fixture-tier3-builder");
    let tier1_builder = model("agy", "fixture-tier1-builder");
    let tier2_reviewer = model("pi", "fixture-tier2-reviewer");
    let tiers = custom_tiers(&[
        (tier3_builder.clone(), CapabilityTierKind::Tier3),
        (tier1_builder.clone(), CapabilityTierKind::Tier1),
        (tier2_reviewer.clone(), CapabilityTierKind::Tier2),
    ]);
    let mut facts = builder_facts("tier-trace-downgrade", tiers);
    facts.authorization.allowed_agent_models =
        vec![tier3_builder.clone(), tier1_builder.clone(), tier2_reviewer];

    let step = derive(&facts);
    assert_eq!(builder_models(&step), vec![tier1_builder]);
    let trace = builder_stage_tier_trace(&step);
    assert_eq!(trace.builder, None, "builder stage 不指定 builder");
    assert!(
        trace.verdict_per_candidate.is_empty(),
        "builder stage 不產生 reviewer verdict"
    );
    assert_eq!(
        trace.downgraded_from,
        Some(tier3_builder),
        "被 headroom 排除的最高 tier builder 必須記錄為 downgraded_from"
    );
}

#[test]
fn m5_tier_trace_downgraded_from_absent_without_known_tier_exclusion() {
    let unknown_builder = model("codex", "gpt-6-luna");
    let mut facts = builder_facts("tier-trace-unknown-builder", owner_63_tiers());
    facts.authorization.allowed_agent_models = vec![unknown_builder];

    let step = derive(&facts);
    assert!(
        builder_models(&step).is_empty(),
        "未知 tier 的 builder 不得派工，actions: {:?}",
        step.actions()
    );
    let trace = selection_tier_trace(&step, "build").expect("build 選模必須寫入 tier trace");
    assert_eq!(
        trace.downgraded_from, None,
        "未知 tier 不是較高 tier，不得成為 downgraded_from"
    );
}

#[test]
fn s16_unknown_builder_tier_is_excluded_as_tier_unknown() {
    let unknown_builder = model("codex", "gpt-6-luna");
    let mut facts = builder_facts("tier-unknown-builder-exclusion", owner_63_tiers());
    facts.authorization.allowed_agent_models = vec![unknown_builder.clone()];

    let step = derive(&facts);
    assert!(
        stage_trace(&step, "build")
            .excluded
            .contains(&(unknown_builder, "tier：tier 未知".to_owned())),
        "表內無 builder 時 exclusion 原因應是 TIER_UNKNOWN，trace: {:?}",
        stage_trace(&step, "build")
    );
}

#[test]
fn s16_unloaded_tier_set_builder_is_excluded_as_tier_unknown() {
    let unknown_builder = model("codex", "gpt-6-luna");
    let mut facts = builder_facts("tier-unloaded-builder-exclusion", owner_63_tiers());
    facts.resources.capability_tiers = None;
    facts.authorization.allowed_agent_models = vec![unknown_builder.clone()];

    let step = derive(&facts);
    assert!(
        stage_trace(&step, "build")
            .excluded
            .contains(&(unknown_builder, "tier：tier 未知".to_owned())),
        "tier 表未載入時 exclusion 原因應是 TIER_UNKNOWN，trace: {:?}",
        stage_trace(&step, "build")
    );
}

#[test]
fn m5_tier_trace_absent_when_rule_disabled() {
    let mut facts = builder_facts("tier-trace-disabled", owner_63_tiers());
    facts.authorization.allowed_agent_models = vec![haiku(), argon()];
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::Disabled;

    let step = derive(&facts);
    assert!(!step.selection_traces.is_empty(), "應有選模 trace 可檢查");
    for trace in step.selection_traces.values() {
        assert!(trace.tier.is_none(), "Disabled 不得寫入 tier trace");
        let json = serde_json::to_value(trace).expect("trace serializes");
        assert!(
            json.get("tier").is_none(),
            "Disabled 的 trace_json 不得含 tier 鍵：{json}"
        );
    }
}

/// Disabled 時，沒有 tier 表與載入 m5-owner-63 表的整份推導必須相同。
fn assert_disabled_matches_unloaded_table(label: &str, mut facts: ClaimFacts) -> NextStep {
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::Disabled;
    facts.resources.capability_tiers = None;
    let unloaded = derive_full(&facts);
    facts.resources.capability_tiers = Some(owner_63_tiers());
    let loaded = derive_full(&facts);
    let Derivation::Continue(step) = &unloaded else {
        panic!("{label}: M4 基準應繼續推導，得到 {unloaded:?}");
    };
    assert!(
        step.selection_traces
            .values()
            .all(|trace| trace.tier.is_none()),
        "{label}: Disabled 的 tier 應為 None，traces: {:?}",
        step.selection_traces
    );
    assert_eq!(
        unloaded, loaded,
        "{label}: 載入 tier 表不得改變 Disabled 選模"
    );
    step.clone()
}

fn stage_trace<'a>(step: &'a NextStep, stage: &str) -> &'a thala_domain::resource::FallbackTrace {
    step.selection_traces
        .get(&StageId::from(stage))
        .unwrap_or_else(|| {
            panic!(
                "{stage} 選模 trace 必須存在，traces: {:?}",
                step.selection_traces
            )
        })
}

fn with_subscriptions(facts: &mut ClaimFacts, models: &[AgentModel], exhausted: &[AgentModel]) {
    facts.resources.subscriptions = models
        .iter()
        .cloned()
        .map(|agent_model| {
            let exhausted = exhausted.contains(&agent_model);
            subscription(agent_model, exhausted)
        })
        .collect();
}

fn record_semantic_review_failure(facts: &mut ClaimFacts, agent_model: AgentModel) {
    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages
                .iter()
                .find(|stage| stage.id == StageId::from("review"))
        })
        .expect("fixture 有 review stage")
        .clone();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().expect("plan").skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(
            facts
                .candidates
                .first()
                .expect("semantic repair 需要受審 candidate")
                .id
                .clone(),
        ),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 100,
        process_start_time: 10,
        process_group_id: 100,
        nonce: "semantic-failed".into(),
    };
    let job_ref = JobRef {
        job: JobId::from("review-semantic-failed"),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("review-semantic-failed-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    });
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: agent_model,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(FailureClass::OutputInvalid),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: None,
    });
}

fn push_unavailable_resets(facts: &mut ClaimFacts, extra_secs: u64) {
    let mut touched = false;
    for subscription in &mut facts.resources.subscriptions {
        if subscription.five_hour_exhausted {
            subscription.five_hour_reset_unix = Some(extra_secs);
            subscription.weekly_reset_unix = Some(extra_secs);
            touched = true;
        }
    }
    assert!(touched, "應有不可用訂閱可往後推重置時間");
}

/// trace 會原樣記下 reset unix。比對決策時清掉這段回聲，才能看出持續時間沒有改變選模。
fn derivation_ignoring_reset_echo(mut derivation: Derivation) -> Derivation {
    if let Derivation::Continue(step) = &mut derivation {
        for trace in step.selection_traces.values_mut() {
            for skip in &mut trace.skipped {
                skip.reset_unix = None;
            }
        }
    }
    derivation
}

fn assert_no_ask_or_waiting(step: &NextStep) {
    assert!(
        step.actions()
            .iter()
            .all(|action| !matches!(action, NextAction::AskMainAgent(_) | NextAction::Waiting(_))),
        "不得 Ask 或 Waiting，actions: {:?}",
        step.actions()
    );
}

fn owner_route_builder(claim: &str, sonnet_exhausted: bool) -> ClaimFacts {
    let mut facts = builder_facts(claim, owner_63_tiers());
    facts.authorization.independence = IndependenceRequirement::DifferentHarness;
    facts.authorization.allowed_agent_models = vec![haiku(), copilot(), argon(), sonnet()];
    facts.resources.provider_of_model.insert(
        argon(),
        ProviderClassKind::Classified(ProviderKind::GoogleVertex),
    );
    let mut exhausted = vec![copilot()];
    if sonnet_exhausted {
        exhausted.push(sonnet());
    }
    with_subscriptions(&mut facts, &[haiku(), copilot(), sonnet()], &exhausted);
    facts
}

fn owner_route_review(claim: &str, builder: &AgentModel, sonnet_exhausted: bool) -> ClaimFacts {
    let mut facts = review_facts(
        claim,
        builder,
        &[haiku(), copilot(), argon(), sonnet()],
        IndependenceRequirement::DifferentHarness,
        Some(owner_63_tiers()),
    );
    let mut exhausted = vec![copilot()];
    if sonnet_exhausted {
        exhausted.push(sonnet());
    }
    with_subscriptions(&mut facts, &[haiku(), copilot(), sonnet()], &exhausted);
    facts
}

#[test]
fn s16_rule_disabled_preserves_m4_selection() {
    let mut builder = builder_facts("tier4-builder-many", owner_63_tiers());
    builder.authorization.allowed_agent_models = vec![sonnet(), haiku(), copilot()];
    with_subscriptions(&mut builder, &[sonnet(), haiku(), copilot()], &[]);
    let builder_step = assert_disabled_matches_unloaded_table("builder 多候選", builder);
    let builder_trace = stage_trace(&builder_step, "build");
    assert!(
        builder_trace.candidates.len() >= 2,
        "builder stage 應同時有多個候選，candidates: {:?}",
        builder_trace.candidates
    );
    assert_eq!(
        builder_models(&builder_step),
        vec![sonnet()],
        "Disabled 應照授權順序選第一個可用模型，不因 Tier3 降級，actions: {:?}",
        builder_step.actions()
    );

    let mut review = review_facts(
        "tier4-reviewer",
        &haiku(),
        &[copilot(), argon()],
        IndependenceRequirement::DifferentAgentModel,
        Some(owner_63_tiers()),
    );
    with_subscriptions(&mut review, &[copilot()], &[]);
    let review_step = assert_disabled_matches_unloaded_table("reviewer", review);
    assert_eq!(
        review_models(&review_step),
        vec![copilot()],
        "Disabled 應允許與 builder 同級的 reviewer，actions: {:?}",
        review_step.actions()
    );

    let mut repair = review_facts(
        "tier4-semantic",
        &haiku(),
        &[argon(), haiku(), copilot()],
        IndependenceRequirement::DifferentAgentModel,
        Some(owner_63_tiers()),
    );
    with_subscriptions(&mut repair, &[copilot(), haiku()], &[]);
    record_semantic_review_failure(&mut repair, copilot());
    let repair_step = assert_disabled_matches_unloaded_table("SemanticRepair", repair);
    let repair_trace = stage_trace(&repair_step, "review");
    assert!(
        matches!(
            repair_trace.reason,
            Some(ProduceReason::SemanticRepair { .. })
        ),
        "應沿用失敗 attempt，reason: {:?}",
        repair_trace.reason
    );
    assert_eq!(
        review_models(&repair_step),
        vec![copilot()],
        "SemanticRepair 應沿用前次模型，而不是授權清單的第一個，actions: {:?}",
        repair_step.actions()
    );

    let mut fallback = builder_facts("tier4-subscription-fallback", owner_63_tiers());
    fallback.authorization.allowed_agent_models = vec![sonnet(), haiku(), copilot()];
    with_subscriptions(&mut fallback, &[sonnet(), haiku(), copilot()], &[sonnet()]);
    let fallback_step = assert_disabled_matches_unloaded_table("訂閱不可用改選下一個", fallback);
    let fallback_trace = stage_trace(&fallback_step, "build");
    assert!(
        fallback_trace.skipped.iter().any(|skip| {
            skip.agent_model == sonnet()
                && skip.decision == AvailabilityDecision::TemporarilyUnavailable
        }),
        "第一個訂閱暫時不可用應記入 skipped，skipped: {:?}",
        fallback_trace.skipped
    );
    assert_eq!(
        builder_models(&fallback_step),
        vec![haiku()],
        "暫時不可用應改選下一個訂閱，actions: {:?}",
        fallback_step.actions()
    );
}

#[test]
fn s16_copilot_outage_downgrades_builder_not_blocks_all() {
    let builder = derive(&owner_route_builder("tier10-builder-copilot-down", false));
    let selected = builder_models(&builder);
    // argon 因 harness=pi 不進 builder 候選、sonnet 因 headroom（Tier3 無更高 reviewer）被
    // tier 過濾排除，剩 haiku 與不可用的 copilot；raw 照走選 haiku。
    assert_eq!(
        selected,
        vec![haiku()],
        "copilot 不可用時 builder 應確定選 haiku，actions: {:?}",
        builder.actions()
    );
    assert!(
        !selected.iter().any(|agent_model| agent_model == &copilot()),
        "不可用的 copilot 不得當 builder"
    );
    assert!(
        !blocked_without_eligible_model(&builder),
        "copilot 單點不可用不得讓 builder blocked，actions: {:?}",
        builder.actions()
    );

    let argon_review = derive(&owner_route_review(
        "tier10-review-argon-copilot-down",
        &argon(),
        false,
    ));
    assert_eq!(
        review_models(&argon_review),
        vec![sonnet()],
        "argon 建的 candidate 在 copilot 不可用時應改由 sonnet 審查，actions: {:?}",
        argon_review.actions()
    );

    let builder_facts = owner_route_builder("tier10-builder-both-down", true);
    let builder_before = derive_full(&builder_facts);
    let Derivation::Continue(builder_down) = &builder_before else {
        panic!("builder 應繼續推導，得到 {builder_before:?}");
    };
    assert_eq!(
        builder_models(builder_down),
        vec![haiku()],
        "sonnet 也不可用時 builder 應改選 haiku，不選 argon，actions: {:?}",
        builder_down.actions()
    );
    assert_eq!(
        builder_stage_tier_trace(builder_down).downgraded_from,
        Some(argon()),
        "避開的 argon 應記在 downgraded_from"
    );

    let argon_blocked_facts = owner_route_review("tier10-review-argon-both-down", &argon(), true);
    let argon_before = derive_full(&argon_blocked_facts);
    let Derivation::Continue(argon_blocked) = &argon_before else {
        panic!("argon reviewer 應繼續推導，得到 {argon_before:?}");
    };
    assert!(
        review_models(argon_blocked).is_empty(),
        "沒有合格 reviewer 時不得派審查，actions: {:?}",
        argon_blocked.actions()
    );
    assert!(
        blocked_without_eligible_model(argon_blocked),
        "argon 的 reviewer 應為 NoEligibleAgentModel，actions: {:?}",
        argon_blocked.actions()
    );
    assert_no_ask_or_waiting(argon_blocked);

    let haiku_review_facts = owner_route_review("tier10-review-haiku-both-down", &haiku(), true);
    let haiku_before = derive_full(&haiku_review_facts);
    let Derivation::Continue(haiku_review) = &haiku_before else {
        panic!("haiku reviewer 應繼續推導，得到 {haiku_before:?}");
    };
    assert_eq!(
        review_models(haiku_review),
        vec![argon()],
        "haiku 建的 candidate 仍應由 argon 審查，actions: {:?}",
        haiku_review.actions()
    );
    assert!(
        !blocked_without_eligible_model(haiku_review),
        "不得因 copilot 與 sonnet 不可用而全部 blocked，actions: {:?}",
        haiku_review.actions()
    );

    // ClaimFacts 沒有「現在」。reset unix 只會被原樣寫進 skipped，不參與選模。
    let duration_secs = 7_201;
    assert_duration_does_not_change_decision(
        "builder",
        builder_facts,
        builder_before,
        duration_secs,
    );
    assert_duration_does_not_change_decision(
        "argon reviewer",
        argon_blocked_facts,
        argon_before,
        duration_secs,
    );
    assert_duration_does_not_change_decision(
        "haiku reviewer",
        haiku_review_facts,
        haiku_before,
        duration_secs,
    );
}

fn assert_duration_does_not_change_decision(
    label: &str,
    mut facts: ClaimFacts,
    before: Derivation,
    extra_secs: u64,
) {
    push_unavailable_resets(&mut facts, extra_secs);
    let after = derive_full(&facts);
    assert_eq!(
        derivation_ignoring_reset_echo(before),
        derivation_ignoring_reset_echo(after),
        "{label}: 重置時間往後推 {extra_secs} 秒不得改變選模、暫停或介入"
    );
}
