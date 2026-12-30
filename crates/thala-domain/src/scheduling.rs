//! M6 WP-B0：版本化調度策略資料（設計 `docs/m6-design/wp-b0-dynamic-scheduling.md` §3.1）。
//!
//! 只定義資料、解析、確定性 digest 與驗證；尚未接到選模。
//! 角色下限依 owner 2026-12-05 裁決：planner 至少 tier3、builder 至少 tier1，
//! reviewer 的下限必須嚴格高於 builder 的下限（沿用 reviewer 嚴格高於 builder 的規則）。

use crate::authorization::AgentModel;
use crate::capability::{CapabilityEvidenceKind, CapabilityTierKind};
use crate::digest::Digest;
use crate::ids::{ClaimId, NonEmptyString, Seq};
use crate::job::JobRef;
use crate::persona::Persona;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEDULING_SCHEMA_VERSION: u32 = 1;
/// owner 裁決：planner 下限。
pub const PLANNER_FLOOR: CapabilityTierKind = CapabilityTierKind::Tier3;
/// owner 裁決：builder 下限。
pub const BUILDER_FLOOR: CapabilityTierKind = CapabilityTierKind::Tier1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingModelRecord {
    pub agent_model: AgentModel,
    pub tier: CapabilityTierKind,
    pub evidence_source: CapabilityEvidenceKind,
    pub evidence_revision: String,
    pub personas: Vec<Persona>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleMinTierRecord {
    pub planner: CapabilityTierKind,
    pub builder: CapabilityTierKind,
    pub reviewer: CapabilityTierKind,
}

/// 同 tier 且同樣合格時的規則（設計 §6）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SameTierOrderKind {
    HigherRemainingFirst,
    LeastRecentlySelectedFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierOrderPerRoleRecord {
    pub planner: Vec<CapabilityTierKind>,
    pub builder: Vec<CapabilityTierKind>,
    pub reviewer: Vec<CapabilityTierKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingProfileRecord {
    pub tier_order_per_role: TierOrderPerRoleRecord,
    pub same_tier_order: SameTierOrderKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingProfilesRecord {
    pub fast: SchedulingProfileRecord,
    pub balanced: SchedulingProfileRecord,
    pub stable: SchedulingProfileRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyRuleRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_gte_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_within_secs: Option<u64>,
    pub slots: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionPolicyRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_used_pct: Option<u8>,
    #[serde(default)]
    pub concurrency_rules: Vec<ConcurrencyRuleRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileNameKind {
    Fast,
    Balanced,
    Stable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingPolicyRecord {
    pub schema_version: u32,
    pub revision: String,
    pub models: Vec<SchedulingModelRecord>,
    pub role_min_tier: RoleMinTierRecord,
    pub profiles: SchedulingProfilesRecord,
    pub subscriptions: BTreeMap<String, SubscriptionPolicyRecord>,
    pub active_profile: ProfileNameKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingPolicyVersionRecord {
    pub revision: String,
    pub policy_digest: Digest,
    pub schema_version: u32,
    pub policy: SchedulingPolicyRecord,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchedulingEventKind {
    PolicyActivated,
    PolicyDeactivated,
    AuthorizationRestored,
    AuthorizationRestoreSkipped,
    Reselected,
    SelectionWaiting,
    SelectionAsked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingEventIntent {
    pub kind: SchedulingEventKind,
    pub input_digest: Digest,
    pub reason: NonEmptyString,
    pub claim: Option<ClaimId>,
    pub job: Option<JobRef>,
    pub successor: Option<JobRef>,
    pub policy_digest: Option<Digest>,
    pub profile: Option<ProfileNameKind>,
    pub authorization_version: Option<u32>,
    pub detail: serde_json::Value,
}

impl SchedulingEventIntent {
    pub fn validate(&self) -> Result<(), SchedulingPolicyError> {
        use SchedulingEventKind::*;
        if !self.detail.is_object() {
            return invalid("事件 detail 必須是 JSON 物件");
        }
        let valid = match self.kind {
            PolicyActivated | PolicyDeactivated => {
                self.policy_digest.is_some()
                    && self.profile.is_some()
                    && self.claim.is_none()
                    && self.job.is_none()
                    && self.successor.is_none()
                    && self.authorization_version.is_none()
            }
            AuthorizationRestored | AuthorizationRestoreSkipped => {
                self.claim.is_some()
                    && self.authorization_version.is_some()
                    && self.job.is_none()
                    && self.successor.is_none()
            }
            Reselected => {
                self.claim.is_some()
                    && self.job.is_some()
                    && self.successor.is_some()
                    && self.job != self.successor
            }
            SelectionWaiting | SelectionAsked => self.claim.is_some() && self.successor.is_none(),
        };
        if !valid {
            return invalid("調度事件欄位與種類不符");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingEventRecord {
    pub intent: SchedulingEventIntent,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchedulingEventOutcome {
    Inserted(Seq),
    Duplicate(Seq),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingActivationRecord {
    pub version: SchedulingPolicyVersionRecord,
    pub profile: ProfileNameKind,
    pub activated_seq: Seq,
    pub previous_activated_seq: Option<Seq>,
    pub reason: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingSelectionFacts {
    pub revision: String,
    pub policy_digest: Digest,
    pub profile: ProfileNameKind,
    pub activated_seq: Seq,
    pub policy: SchedulingPolicyRecord,
    pub adapter_supported: Vec<AgentModel>,
    pub dispatch_disabled_harnesses: Vec<String>,
    /// Core 為了尋找替代模型而暫時標成不可用、實際未耗盡 5 小時額度的模型。
    /// 只供這輪選模紀錄辨別原因，不寫入策略、snapshot 或授權。
    #[serde(skip)]
    pub provider_cooldowns: BTreeSet<AgentModel>,
}

impl SchedulingPolicyRecord {
    pub fn guard_line(&self, subscription: &str) -> Option<u8> {
        self.subscriptions
            .get(subscription)
            .and_then(|s| s.max_used_pct)
    }
}

impl SchedulingSelectionFacts {
    pub fn new(
        activation: SchedulingActivationRecord,
        mut adapter_supported: Vec<AgentModel>,
        mut dispatch_disabled_harnesses: Vec<String>,
    ) -> Self {
        adapter_supported.sort_unstable();
        adapter_supported.dedup();
        dispatch_disabled_harnesses.sort_unstable();
        dispatch_disabled_harnesses.dedup();
        Self {
            revision: activation.version.revision,
            policy_digest: activation.version.policy_digest,
            profile: activation.profile,
            activated_seq: activation.activated_seq,
            policy: activation.version.policy,
            adapter_supported,
            dispatch_disabled_harnesses,
            provider_cooldowns: BTreeSet::new(),
        }
    }
    pub fn active_profile_record(&self) -> &SchedulingProfileRecord {
        self.policy.profile(self.profile)
    }
    pub fn guard_line(&self, subscription: &str) -> Option<u8> {
        self.policy.guard_line(subscription)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionPolicyRef {
    pub revision: String,
    pub policy_digest: Digest,
    pub profile: ProfileNameKind,
    pub activated_seq: Seq,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingSelectionTrace {
    pub policy: SelectionPolicyRef,
    pub reasons: Vec<SelectionReasonRecord>,
    pub order: Vec<CandidateOrderRecord>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionReasonRecord {
    pub agent_model: Option<AgentModel>,
    pub subscription: Option<String>,
    pub kind: SelectionReasonKind,
    pub detail: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReasonKind {
    NotAuthorized,
    RoleMismatch,
    BelowRoleMinTier,
    TierUnknown,
    AdapterUnsupported,
    OwnerDisabled,
    DispatchDisabled,
    NotIndependent,
    ReassignExcludesPrevious,
    SemanticRepairKeepsModel,
    ReviewerHeadroomMissing,
    ReviewerNotHigher,
    WeeklyQuotaLow,
    FiveHourExhausted,
    SubscriptionDoctorUnavailable,
    ReserveFloorRefused,
    GuardLineReached,
    QuotaUnknownGuardNotEvaluated,
    RateLimited,
    TierPreference,
    ExpiryFirst,
    HigherRemainingFirst,
    LeastRecentlySelectedFirst,
    StableTieBreak,
    SingleCandidate,
    JudgmentAdopted,
    JudgmentFallback,
    JudgmentOutputNotCandidate,
    JudgmentAskMainAgent,
    ApiDeferredSubscriptionFirst,
    ApiNoSubscriptionApplicable,
    ApiNotAuthorized,
    ApiBudgetInsufficient,
    SubscriptionSlotsFull,
    GlobalCapacityFull,
    ProviderCapacityFull,
    WorktreeCapacityFull,
    ConcurrencyRuleMatched,
}

/// 並行格數規則的比對結果（設計 §3.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcurrencySlotOutcome {
    /// 第一個符合的規則：索引與格數。
    Matched { rule_index: usize, slots: u32 },
    /// 無規則符合或所需額度／到期時間未知：沿用固定 concurrency_limits。
    Fixed,
}

/// 依序比對規則，第一個符合者生效；時間由參數傳入。
/// 規則需要的值未知（或 reset_unix 已過期）時立即回 Fixed，不再往下比對。
pub fn concurrency_slots(
    rules: &[ConcurrencyRuleRecord],
    remaining_pct: Option<u8>,
    reset_unix: Option<u64>,
    now_unix: u64,
) -> ConcurrencySlotOutcome {
    let reset_unix = reset_unix.filter(|reset| *reset > now_unix);
    for (rule_index, rule) in rules.iter().enumerate() {
        let mut matched = true;
        if let Some(min) = rule.remaining_gte_pct {
            match remaining_pct {
                Some(remaining) => matched &= remaining >= min,
                None => return ConcurrencySlotOutcome::Fixed,
            }
        }
        if let Some(within) = rule.expires_within_secs {
            match reset_unix {
                Some(reset) => matched &= reset - now_unix <= within,
                None => return ConcurrencySlotOutcome::Fixed,
            }
        }
        if matched {
            return ConcurrencySlotOutcome::Matched {
                rule_index,
                slots: rule.slots,
            };
        }
    }
    ConcurrencySlotOutcome::Fixed
}
/// 啟用策略對單一訂閱的並行格數上限（設計 §3.3）。Core 與 store 派工交易共用本函式。
/// `observed` 為經 `merge_quota_windows` 的額度觀測，取週剩餘與週重置時間（不扣預留）；
/// 策略沒列該訂閱、無規則符合或所需值未知（Fixed）時回 None，沿用既有上限。
pub fn subscription_slot_cap(
    policy: &SchedulingPolicyRecord,
    subscription: &str,
    observed: Option<&crate::resource::SubscriptionAvailability>,
    now_unix: u64,
) -> Option<u32> {
    let rules = &policy.subscriptions.get(subscription)?.concurrency_rules;
    match concurrency_slots(
        rules,
        observed.and_then(|o| o.weekly_remaining_pct),
        observed.and_then(|o| o.weekly_reset_unix),
        now_unix,
    ) {
        ConcurrencySlotOutcome::Matched { slots, .. } => Some(slots),
        ConcurrencySlotOutcome::Fixed => None,
    }
}

/// 策略格數只能縮小既有上限，不能放大。
pub fn cap_subscription_limit(existing: u32, cap: Option<u32>) -> u32 {
    cap.map_or(existing, |cap| existing.min(cap))
}

/// 把各訂閱的策略格數併入 concurrency_limits（取 min）；沒有格數時原樣回傳。
/// 沒有既有 record 時建立不限全域與預設的 record，只帶有策略格數的訂閱。
pub fn fold_slot_caps(
    limits: Option<&crate::resource::ConcurrencyLimitRecord>,
    caps: &BTreeMap<String, u32>,
) -> Option<crate::resource::ConcurrencyLimitRecord> {
    if caps.is_empty() {
        return limits.cloned();
    }
    let mut folded = limits
        .cloned()
        .unwrap_or_else(|| crate::resource::ConcurrencyLimitRecord {
            global: u32::MAX,
            default_per_subscription: u32::MAX,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::new(),
        });
    for (subscription, cap) in caps {
        let existing = folded
            .per_subscription
            .get(subscription)
            .copied()
            .unwrap_or(folded.default_per_subscription);
        folded.per_subscription.insert(
            subscription.clone(),
            cap_subscription_limit(existing, Some(*cap)),
        );
    }
    Some(folded)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateOrderRecord {
    pub agent_model: AgentModel,
    pub tier: CapabilityTierKind,
    pub tier_rank: u32,
    pub expiry_unix: Option<u64>,
    pub effective_remaining_pct: Option<i64>,
    pub last_selected_seq: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateOrderFacts {
    pub agent_model: AgentModel,
    pub tier: CapabilityTierKind,
    pub subscription: Option<String>,
    pub expiry_unix: Option<u64>,
    pub effective_remaining_pct: Option<i64>,
    pub last_selected_seq: Option<Seq>,
}

/// 根據目前 stage 的投影建立單一合格候選的排序輸入。
pub fn candidate_order_facts(
    facts: &crate::facts::ClaimFacts,
    stage: &crate::plan::Stage,
    persona: Persona,
    model: &AgentModel,
) -> Result<CandidateOrderFacts, Vec<SelectionReasonKind>> {
    let selection = facts.scheduling.as_ref().expect("排序需要啟用的策略");
    let tier = policy_eligibility(selection, persona, model)?;
    let subscription = facts
        .resources
        .subscriptions
        .iter()
        .find(|s| &s.agent_model == model);
    let release = crate::next_step::stage_quota_demand(facts, &stage.id, persona).release;
    let reservations = facts
        .resources
        .subscription_reservations
        .iter()
        .filter(|r| {
            subscription.is_some_and(|s| r.subscription == s.subscription)
                && Some(&r.job) != release
        });
    let reserved: i64 = reservations
        .clone()
        .filter(|r| r.released_seq.is_none())
        .map(|r| i64::from(r.quota_pct))
        .sum();
    Ok(CandidateOrderFacts {
        agent_model: model.clone(),
        tier,
        subscription: subscription.map(|s| s.subscription.clone()),
        expiry_unix: subscription.and_then(|s| s.weekly_reset_unix),
        effective_remaining_pct: subscription
            .and_then(|s| s.weekly_remaining_pct)
            .map(|r| i64::from(r) - reserved),
        last_selected_seq: reservations.map(|r| r.reserved_seq).max(),
    })
}

/// 依策略排序合格候選；完全同分時以模型識別決定順序。
pub fn order_candidates(
    selection: &SchedulingSelectionFacts,
    persona: Persona,
    inputs: &[CandidateOrderFacts],
) -> Vec<CandidateOrderRecord> {
    use std::cmp::Reverse;
    let profile = selection.active_profile_record();
    let tiers = match persona {
        Persona::Planner => &profile.tier_order_per_role.planner,
        Persona::Builder => &profile.tier_order_per_role.builder,
        Persona::Reviewer => &profile.tier_order_per_role.reviewer,
    };
    let rank = |tier| tiers.iter().position(|t| *t == tier).unwrap_or(tiers.len()) as u32;
    let mut sorted: Vec<_> = inputs.iter().collect();
    sorted.sort_by(|a, b| {
        (a.agent_model.harness == "pi")
            .cmp(&(b.agent_model.harness == "pi"))
            .then_with(|| rank(a.tier).cmp(&rank(b.tier)))
            .then_with(|| b.tier.cmp(&a.tier))
            .then_with(|| {
                (a.expiry_unix.is_none(), a.expiry_unix)
                    .cmp(&(b.expiry_unix.is_none(), b.expiry_unix))
            })
            .then_with(|| match profile.same_tier_order {
                SameTierOrderKind::HigherRemainingFirst => (
                    a.effective_remaining_pct.is_none(),
                    Reverse(a.effective_remaining_pct),
                )
                    .cmp(&(
                        b.effective_remaining_pct.is_none(),
                        Reverse(b.effective_remaining_pct),
                    )),
                SameTierOrderKind::LeastRecentlySelectedFirst => {
                    a.last_selected_seq.cmp(&b.last_selected_seq)
                }
            })
            .then_with(|| a.agent_model.cmp(&b.agent_model))
    });
    sorted
        .into_iter()
        .map(|c| CandidateOrderRecord {
            agent_model: c.agent_model.clone(),
            tier: c.tier,
            tier_rank: rank(c.tier),
            expiry_unix: c.expiry_unix,
            effective_remaining_pct: c.effective_remaining_pct,
            last_selected_seq: c.last_selected_seq,
        })
        .collect()
}

pub fn policy_eligibility(
    selection: &SchedulingSelectionFacts,
    persona: Persona,
    model: &AgentModel,
) -> Result<CapabilityTierKind, Vec<SelectionReasonKind>> {
    let mut reasons = Vec::new();
    let entry = selection
        .policy
        .models
        .iter()
        .find(|m| &m.agent_model == model);
    if let Some(entry) = entry {
        if !entry.personas.contains(&persona) {
            reasons.push(SelectionReasonKind::RoleMismatch);
        }
        let minimum = match persona {
            Persona::Planner => selection.policy.role_min_tier.planner,
            Persona::Builder => selection.policy.role_min_tier.builder,
            Persona::Reviewer => selection.policy.role_min_tier.reviewer,
        };
        if entry.tier < minimum {
            reasons.push(SelectionReasonKind::BelowRoleMinTier);
        }
    } else {
        reasons.push(SelectionReasonKind::TierUnknown);
    }
    if !selection.adapter_supported.contains(model) {
        reasons.push(SelectionReasonKind::AdapterUnsupported);
    }
    if reasons.is_empty() {
        Ok(entry.expect("合格模型必須存在").tier)
    } else {
        Err(reasons)
    }
}

/// 以預期啟用序號區分不同切換操作，同一請求則維持相同 digest。
pub fn scheduling_activation_input_digest(
    policy_digest: Digest,
    profile: ProfileNameKind,
    expected_active_seq: Option<Seq>,
) -> Digest {
    Digest::of(&(policy_digest, profile, expected_active_seq))
}

/// 停用請求的 digest：固定標記加預期狀態序號，同一請求重送則維持相同 digest。
pub fn scheduling_deactivation_input_digest(expected_state_seq: Seq) -> Digest {
    Digest::of(&("policy_deactivated", expected_state_seq))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchedulingPolicyError {
    #[error("調度策略解析失敗：{0}")]
    Parse(String),
    #[error("調度策略不合法：{0}")]
    Invalid(String),
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, SchedulingPolicyError> {
    Err(SchedulingPolicyError::Invalid(msg.into()))
}

impl SchedulingPolicyRecord {
    /// 解析並驗證；任何非法資料都回錯誤。
    pub fn parse(json: &str) -> Result<Self, SchedulingPolicyError> {
        let policy: Self =
            serde_json::from_str(json).map_err(|e| SchedulingPolicyError::Parse(e.to_string()))?;
        policy.validate()?;
        Ok(policy)
    }

    /// 內容的確定性 digest（canonical JSON 的 SHA-256）。
    pub fn digest(&self) -> Digest {
        Digest::of(self)
    }

    pub fn active(&self) -> &SchedulingProfileRecord {
        self.profile(self.active_profile)
    }

    pub fn profile(&self, kind: ProfileNameKind) -> &SchedulingProfileRecord {
        match kind {
            ProfileNameKind::Fast => &self.profiles.fast,
            ProfileNameKind::Balanced => &self.profiles.balanced,
            ProfileNameKind::Stable => &self.profiles.stable,
        }
    }

    pub fn validate(&self) -> Result<(), SchedulingPolicyError> {
        if self.schema_version != SCHEDULING_SCHEMA_VERSION {
            return invalid(format!("schema_version 必須為 {SCHEDULING_SCHEMA_VERSION}"));
        }
        if self.revision.trim().is_empty() {
            return invalid("revision 不得為空");
        }
        if self.models.is_empty() {
            return invalid("models 不得為空");
        }
        let mut seen = BTreeSet::new();
        for m in &self.models {
            if m.agent_model.harness.trim().is_empty() || m.agent_model.model.trim().is_empty() {
                return invalid("模型的 harness 與 model 不得為空");
            }
            if !seen.insert(&m.agent_model) {
                return invalid(format!(
                    "模型重複：{}/{}",
                    m.agent_model.harness, m.agent_model.model
                ));
            }
            if m.evidence_revision.trim().is_empty() {
                return invalid(format!("模型 {} 缺少能力證據版本", m.agent_model.model));
            }
            if m.personas.is_empty() {
                return invalid(format!("模型 {} 未指定角色", m.agent_model.model));
            }
            let unique: BTreeSet<_> = m.personas.iter().collect();
            if unique.len() != m.personas.len() {
                return invalid(format!("模型 {} 的角色重複", m.agent_model.model));
            }
        }
        let r = &self.role_min_tier;
        if r.planner < PLANNER_FLOOR {
            return invalid("planner 最低 tier 不得低於 tier3（owner 裁決）");
        }
        if r.builder < BUILDER_FLOOR {
            return invalid("builder 最低 tier 不得低於 tier1（owner 裁決）");
        }
        if r.reviewer <= r.builder {
            return invalid("reviewer 最低 tier 必須嚴格高於 builder");
        }
        for (name, p) in [
            ("fast", &self.profiles.fast),
            ("balanced", &self.profiles.balanced),
            ("stable", &self.profiles.stable),
        ] {
            for (role, order) in [
                ("planner", &p.tier_order_per_role.planner),
                ("builder", &p.tier_order_per_role.builder),
                ("reviewer", &p.tier_order_per_role.reviewer),
            ] {
                if order.is_empty() {
                    return invalid(format!("profile {name} 的 {role} tier 順序不得為空"));
                }
                let unique: BTreeSet<_> = order.iter().collect();
                if unique.len() != order.len() {
                    return invalid(format!("profile {name} 的 {role} tier 順序有重複"));
                }
            }
        }
        for (name, s) in &self.subscriptions {
            if name.trim().is_empty() {
                return invalid("訂閱名稱不得為空");
            }
            if let Some(p) = s.max_used_pct {
                if p == 0 || p > 100 {
                    return invalid(format!("訂閱 {name} 的 max_used_pct 須在 1..=100"));
                }
            }
            for rule in &s.concurrency_rules {
                if rule.slots == 0 {
                    return invalid(format!("訂閱 {name} 的並行格數須大於 0"));
                }
                if rule.remaining_gte_pct.is_some_and(|p| p > 100) {
                    return invalid(format!("訂閱 {name} 的 remaining_gte_pct 不得大於 100"));
                }
                if rule.remaining_gte_pct.is_none() && rule.expires_within_secs.is_none() {
                    return invalid(format!("訂閱 {name} 的並行規則至少要有一個條件"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JobId;
    use serde_json::json;

    fn event(kind: SchedulingEventKind) -> SchedulingEventIntent {
        SchedulingEventIntent {
            kind,
            input_digest: Digest::of(&"input"),
            reason: NonEmptyString::new("原因").unwrap(),
            claim: None,
            job: None,
            successor: None,
            policy_digest: None,
            profile: None,
            authorization_version: None,
            detail: json!({}),
        }
    }
    fn job(id: &str) -> JobRef {
        JobRef {
            job: JobId(id.into()),
            attempt: 1,
        }
    }

    #[test]
    fn event_validation_covers_each_kind() {
        use SchedulingEventKind::*;
        for kind in [
            PolicyActivated,
            PolicyDeactivated,
            AuthorizationRestored,
            AuthorizationRestoreSkipped,
            Reselected,
            SelectionWaiting,
            SelectionAsked,
        ] {
            let mut e = event(kind);
            assert!(e.validate().is_err());
            match kind {
                PolicyActivated | PolicyDeactivated => {
                    e.policy_digest = Some(Digest::of(&"policy"));
                    assert!(e.validate().is_err());
                    e.profile = Some(ProfileNameKind::Fast);
                }
                AuthorizationRestored | AuthorizationRestoreSkipped => {
                    e.claim = Some(ClaimId("claim".into()));
                    assert!(e.validate().is_err());
                    e.authorization_version = Some(1);
                }
                Reselected => {
                    e.claim = Some(ClaimId("claim".into()));
                    assert!(e.validate().is_err());
                    e.job = Some(job("a"));
                    assert!(e.validate().is_err());
                    e.successor = Some(job("b"));
                }
                SelectionWaiting | SelectionAsked => {
                    e.claim = Some(ClaimId("claim".into()));
                    e.job = Some(job("a"));
                }
            }
            assert!(e.validate().is_ok());
            let required_fields: &[&str] = match kind {
                PolicyActivated | PolicyDeactivated => &["policy_digest", "profile"],
                AuthorizationRestored | AuthorizationRestoreSkipped => {
                    &["claim", "authorization_version"]
                }
                Reselected => &["claim", "job", "successor"],
                SelectionWaiting | SelectionAsked => &["claim"],
            };
            for field in required_fields {
                let mut missing = e.clone();
                match *field {
                    "policy_digest" => missing.policy_digest = None,
                    "profile" => missing.profile = None,
                    "claim" => missing.claim = None,
                    "authorization_version" => missing.authorization_version = None,
                    "job" => missing.job = None,
                    "successor" => missing.successor = None,
                    _ => unreachable!(),
                }
                assert!(missing.validate().is_err(), "{kind:?} 缺少 {field}");
            }
            if kind != PolicyActivated && kind != PolicyDeactivated {
                e.policy_digest = Some(Digest::of(&"policy"));
                assert!(e.validate().is_ok());
            }
            let mut bad = e.clone();
            bad.detail = json!([]);
            assert!(bad.validate().is_err());
            match kind {
                PolicyActivated | PolicyDeactivated => {
                    for field in 0..4 {
                        let mut bad = e.clone();
                        match field {
                            0 => bad.claim = Some(ClaimId("claim".into())),
                            1 => bad.job = Some(job("a")),
                            2 => bad.successor = Some(job("b")),
                            _ => bad.authorization_version = Some(1),
                        };
                        assert!(bad.validate().is_err());
                    }
                }
                AuthorizationRestored | AuthorizationRestoreSkipped => {
                    let mut bad = e.clone();
                    bad.job = Some(job("a"));
                    assert!(bad.validate().is_err());
                    bad.job = None;
                    bad.successor = Some(job("b"));
                    assert!(bad.validate().is_err());
                }
                Reselected => {
                    let mut bad = e.clone();
                    bad.successor = bad.job.clone();
                    assert!(bad.validate().is_err());
                }
                SelectionWaiting | SelectionAsked => {
                    let mut bad = e.clone();
                    bad.successor = Some(job("b"));
                    assert!(bad.validate().is_err());
                }
            }
        }
    }

    #[test]
    fn kind_names_and_activation_digest() {
        use SchedulingEventKind::*;
        for (kind, name) in [
            (PolicyActivated, "policy_activated"),
            (PolicyDeactivated, "policy_deactivated"),
            (AuthorizationRestored, "authorization_restored"),
            (AuthorizationRestoreSkipped, "authorization_restore_skipped"),
            (Reselected, "reselected"),
            (SelectionWaiting, "selection_waiting"),
            (SelectionAsked, "selection_asked"),
        ] {
            let s = serde_json::to_value(kind).unwrap();
            assert_eq!(s, name);
            assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
        for (p, name) in [
            (ProfileNameKind::Fast, "fast"),
            (ProfileNameKind::Balanced, "balanced"),
            (ProfileNameKind::Stable, "stable"),
        ] {
            assert_eq!(serde_json::to_value(p).unwrap(), name);
        }
        let a = Digest::of(&"a");
        let b = Digest::of(&"b");
        let first = scheduling_activation_input_digest(a, ProfileNameKind::Fast, None);
        assert_eq!(
            first,
            scheduling_activation_input_digest(a, ProfileNameKind::Fast, None)
        );
        assert_ne!(
            first,
            scheduling_activation_input_digest(a, ProfileNameKind::Balanced, None)
        );
        assert_ne!(
            first,
            scheduling_activation_input_digest(b, ProfileNameKind::Fast, None)
        );
        assert_ne!(
            first,
            scheduling_activation_input_digest(a, ProfileNameKind::Fast, Some(Seq(1)))
        );
        assert_ne!(
            scheduling_activation_input_digest(a, ProfileNameKind::Fast, Some(Seq(1))),
            scheduling_activation_input_digest(a, ProfileNameKind::Fast, Some(Seq(2)))
        );
    }

    #[test]
    fn deactivation_digest_depends_on_expected_seq() {
        assert_eq!(
            scheduling_deactivation_input_digest(Seq(1)),
            scheduling_deactivation_input_digest(Seq(1))
        );
        assert_ne!(
            scheduling_deactivation_input_digest(Seq(1)),
            scheduling_deactivation_input_digest(Seq(2))
        );
    }

    #[test]
    fn records_round_trip() {
        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        let version = SchedulingPolicyVersionRecord {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            schema_version: policy.schema_version,
            policy,
            recorded_unix: 1,
            recorded_seq: Seq(2),
        };
        let encoded = serde_json::to_string(&version).unwrap();
        assert_eq!(version, serde_json::from_str(&encoded).unwrap());
        let record = SchedulingEventRecord {
            intent: event(SchedulingEventKind::SelectionAsked),
            recorded_unix: 1,
            recorded_seq: Seq(2),
        };
        let encoded = serde_json::to_string(&record).unwrap();
        assert_eq!(record, serde_json::from_str(&encoded).unwrap());
    }
}
