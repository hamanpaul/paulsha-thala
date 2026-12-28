use crate::authorization::AgentModel;
use crate::authorization::ApiFallback;
use crate::budget::Units;
use crate::ids::Seq;
use crate::job::JobRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionAvailability {
    pub subscription: String,
    pub agent_model: AgentModel,
    pub weekly_remaining_pct: Option<u8>,
    pub five_hour_exhausted: bool,
    pub rate_limited_retry_after_secs: Option<u64>,
    pub credential_ok: bool,
    pub cli_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_reset_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour_reset_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_observed_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour_observed_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityDecision {
    Available,
    AvailableQuotaUnknown,
    SkipToNext,
    TemporarilyUnavailable,
    WaitingOnly { retry_after_secs: Option<u64> },
    UnavailableDoctor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    Weekly,
    FiveHour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSourceKind {
    RealJobEvent,
    FreeCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaWindowRecord {
    pub window: QuotaWindowKind,
    pub used_pct: Option<u8>,
    pub resets_at_unix: Option<u64>,
    pub source: QuotaSourceKind,
    pub observed_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionReservationRecord {
    pub subscription: String,
    pub job: JobRef,
    pub slot: bool,
    pub quota_pct: u8,
    pub reserved_seq: Seq,
    pub released_seq: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionReservationError {
    #[error("訂閱 {subscription} 的並行 slot 已滿（上限 {limit}）")]
    SlotsFull { subscription: String, limit: u32 },
    #[error("訂閱 {subscription} 週額度預留被拒：{refusal}")]
    QuotaRefused {
        subscription: String,
        refusal: QuotaRefusalReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackSkipRecord {
    pub agent_model: AgentModel,
    pub subscription: String,
    pub decision: AvailabilityDecision,
    pub effective_weekly_remaining_pct: Option<u8>,
    pub reset_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackTrace {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<AgentModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded: Vec<(AgentModel, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<crate::next_step::ProduceReason>,
    pub skipped: Vec<FallbackSkipRecord>,
    pub selected: Option<AgentModel>,
    pub entered_api: bool,
    pub api_budget_remaining: Option<Units>,
    pub api_estimate: Option<Units>,
    pub refusal: Option<String>,
    /// M5 additive（§4.10）：tier 選模紀錄。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<crate::capability::TierSelectionTrace>,
    /// 選模時週額度守門的說明：被預留門檻排除（含 R、S、Q、G 原始數值）或 quota_unknown。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_gate_notes: Vec<(AgentModel, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduling: Option<crate::scheduling::SchedulingSelectionTrace>,
}

pub fn decide_availability(obs: &SubscriptionAvailability) -> AvailabilityDecision {
    if !obs.credential_ok || !obs.cli_present {
        AvailabilityDecision::UnavailableDoctor
    } else if let Some(retry_after_secs) = obs.rate_limited_retry_after_secs {
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(retry_after_secs),
        }
    } else if obs.five_hour_exhausted {
        AvailabilityDecision::TemporarilyUnavailable
    } else if matches!(obs.weekly_remaining_pct, Some(pct) if pct < 10) {
        AvailabilityDecision::SkipToNext
    } else if obs.weekly_remaining_pct.is_none() {
        AvailabilityDecision::AvailableQuotaUnknown
    } else {
        AvailabilityDecision::Available
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceFacts {
    pub subscriptions: Vec<SubscriptionAvailability>,
    pub api_budget_remaining: Units,
    pub running_jobs_global: u32,
    pub running_jobs_per_subscription: BTreeMap<String, u32>,
    pub workspace_capacity: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscription_reservations: Vec<SubscriptionReservationRecord>,
    /// M5 additive（§4.6）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency_limits: Option<ConcurrencyLimitRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub running_jobs_per_provider: BTreeMap<crate::trial::ProviderKind, u32>,
    /// Verified model-to-provider mapping supplied by the daemon's API profiles.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "model_providers"
    )]
    pub provider_of_model: BTreeMap<AgentModel, crate::measurement::ProviderClassKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_tiers: Option<crate::capability::CapabilityTierSetRecord>, // §4.10
    #[serde(default)]
    pub reviewer_tier_rule: crate::capability::ReviewerTierRuleKind, // §4.10；預設 Disabled（M4 相容）
    /// daemon 設定的 per-persona 預留比例 Q；缺項時退回 `default_reservation_quota_pct`。
    /// 選模與交易預留都從同一份設定取 Q，避免兩端結論不一致。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reservation_quota_pct: BTreeMap<crate::persona::Persona, u8>,
    /// 啟用策略時各候選模型（以共用後的額度觀測）算出的並行格數；只縮小每訂閱上限。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy_slot_caps: Vec<(AgentModel, u32)>,
}

impl ResourceFacts {
    /// 該 persona 本次預留的 Q：設定值優先，缺項用預設。
    pub fn reservation_quota_pct_for(&self, persona: crate::persona::Persona) -> u8 {
        self.reservation_quota_pct
            .get(&persona)
            .copied()
            .unwrap_or_else(|| default_reservation_quota_pct(persona))
    }
}

// Claude 的 unifiedWindows 與 Codex 的 codex limit_id 觀測屬於訂閱；
// agy 的 Gemini 與 Claude／GPT 額度分組不同，不可共用。
const SHARED_QUOTA_HARNESSES: &[&str] = &["claude", "codex"];

/// 在套用有效期前，將同訂閱的最新額度觀測共用給各模型。
pub fn share_subscription_quota(rows: &mut [SubscriptionAvailability]) {
    let mut groups = BTreeMap::new();
    for row in rows.iter() {
        if !SHARED_QUOTA_HARNESSES.contains(&row.agent_model.harness.as_str()) {
            continue;
        }
        let legacy = if row.weekly_observed_unix.is_none() && row.five_hour_observed_unix.is_none()
        {
            row.observed_unix
        } else {
            None
        };
        let weekly_time = row
            .weekly_observed_unix
            .or_else(|| row.weekly_remaining_pct.and(legacy));
        let five_time = row
            .five_hour_observed_unix
            .or_else(|| row.five_hour_exhausted.then_some(legacy).flatten());
        if weekly_time.is_none() && five_time.is_none() {
            continue;
        }
        let entry = groups
            .entry((row.subscription.clone(), row.agent_model.harness.clone()))
            .or_insert((None, None));
        if let Some(time) = weekly_time {
            let candidate = (
                time,
                row.weekly_remaining_pct.map(|v| 255 - v),
                row.weekly_reset_unix,
            );
            if entry.0.map_or(true, |old| candidate > old) {
                entry.0 = Some(candidate);
            }
        }
        if let Some(time) = five_time {
            let candidate = (time, row.five_hour_exhausted, row.five_hour_reset_unix);
            if entry.1.map_or(true, |old| candidate > old) {
                entry.1 = Some(candidate);
            }
        }
    }
    if groups.is_empty() {
        return;
    }
    for row in rows.iter_mut() {
        if let Some((weekly, five)) =
            groups.get(&(row.subscription.clone(), row.agent_model.harness.clone()))
        {
            if let Some((time, value, reset)) = weekly {
                row.weekly_observed_unix = Some(*time);
                row.weekly_remaining_pct = value.map(|v| 255 - v);
                row.weekly_reset_unix = *reset;
            }
            if let Some((time, exhausted, reset)) = five {
                row.five_hour_observed_unix = Some(*time);
                row.five_hour_exhausted = *exhausted;
                row.five_hour_reset_unix = *reset;
            }
        }
    }
}

/// Merges the newest weekly and five-hour observations into the current availability.
pub fn merge_quota_windows(
    previous: &SubscriptionAvailability,
    windows: &[QuotaWindowRecord],
    now_unix: u64,
    weekly_ttl_secs: u64,
) -> SubscriptionAvailability {
    let mut merged = previous.clone();
    let legacy_observed_unix =
        if previous.weekly_observed_unix.is_none() && previous.five_hour_observed_unix.is_none() {
            previous.observed_unix
        } else {
            None
        };
    let weekly = windows
        .iter()
        .filter(|window| window.window == QuotaWindowKind::Weekly && window.used_pct.is_some())
        .max_by_key(|window| window.observed_unix);
    let five_hour = windows
        .iter()
        .filter(|window| window.window == QuotaWindowKind::FiveHour && window.used_pct.is_some())
        .max_by_key(|window| window.observed_unix);

    if let Some(window) = weekly {
        let is_not_older = match merged.weekly_observed_unix {
            Some(observed) => window.observed_unix >= observed,
            None => true,
        };
        if is_not_older {
            let used = window
                .used_pct
                .expect("filtered to observations with usage");
            merged.weekly_remaining_pct = Some(100u8.saturating_sub(used.min(100)));
            merged.weekly_reset_unix = window.resets_at_unix;
            merged.weekly_observed_unix = Some(window.observed_unix);
        }
    }

    let weekly_observed_unix = merged.weekly_observed_unix.or(legacy_observed_unix);
    let weekly_valid_until = merged.weekly_remaining_pct.and_then(|remaining| {
        weekly_expiry(
            Some(remaining),
            merged.weekly_reset_unix,
            weekly_observed_unix,
            weekly_ttl_secs,
        )
    });
    if weekly_valid_until.is_some_and(|expires_at| now_unix >= expires_at) {
        merged.weekly_remaining_pct = None;
    }

    if let Some(window) = five_hour {
        let is_not_older = match merged.five_hour_observed_unix {
            Some(observed) => window.observed_unix >= observed,
            None => true,
        };
        if is_not_older {
            let used = window
                .used_pct
                .expect("filtered to observations with usage");
            merged.five_hour_reset_unix = window.resets_at_unix;
            merged.five_hour_exhausted = used >= 100;
            merged.five_hour_observed_unix = Some(window.observed_unix);
        }
    }

    let five_hour_observed_unix = merged.five_hour_observed_unix.or(legacy_observed_unix);
    let five_hour_valid_until = if merged.five_hour_exhausted {
        five_hour_observed_unix
            .and_then(|observed| five_hour_expiry(merged.five_hour_reset_unix, observed))
    } else {
        None
    };
    if five_hour_valid_until.is_some_and(|expires_at| now_unix >= expires_at) {
        merged.five_hour_exhausted = false;
    }

    merged.observed_unix = max_option(
        max_option(merged.weekly_observed_unix, merged.five_hour_observed_unix),
        previous.observed_unix,
    );
    merged.valid_until_unix = min_option(weekly_valid_until, five_hour_valid_until);

    merged
}

/// 合併免費額度時保留尚未到期的限流期限。
pub fn merge_free_quota_windows(
    previous: &SubscriptionAvailability,
    windows: &[QuotaWindowRecord],
    now_unix: u64,
    weekly_ttl_secs: u64,
) -> SubscriptionAvailability {
    let mut merged = merge_quota_windows(previous, windows, now_unix, weekly_ttl_secs);
    if previous.rate_limited_retry_after_secs.is_some() {
        if previous
            .valid_until_unix
            .is_some_and(|until| now_unix < until)
        {
            merged.valid_until_unix = previous.valid_until_unix;
        } else {
            merged.rate_limited_retry_after_secs = None;
        }
    }
    merged
}

fn weekly_expiry(
    remaining_pct: Option<u8>,
    resets_at_unix: Option<u64>,
    observed_unix: Option<u64>,
    weekly_ttl_secs: u64,
) -> Option<u64> {
    let ttl_expiry = observed_unix.map(|observed| observed.saturating_add(weekly_ttl_secs));
    if matches!(remaining_pct, Some(remaining) if remaining < 10) {
        resets_at_unix.or(ttl_expiry)
    } else {
        min_option(resets_at_unix, ttl_expiry)
    }
}

fn five_hour_expiry(resets_at_unix: Option<u64>, observed_unix: u64) -> Option<u64> {
    Some(resets_at_unix.unwrap_or_else(|| observed_unix.saturating_add(3_600)))
}

fn min_option(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn max_option(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

/// Returns observed weekly remaining after all active reservations for the same subscription.
pub fn effective_weekly_remaining(
    observed: &SubscriptionAvailability,
    active: &[SubscriptionReservationRecord],
) -> Option<u8> {
    observed.weekly_remaining_pct.map(|remaining| {
        let reserved: u16 = active
            .iter()
            .filter(|reservation| {
                reservation.subscription == observed.subscription
                    && reservation.released_seq.is_none()
            })
            .map(|reservation| u16::from(reservation.quota_pct))
            .sum();
        u16::from(remaining).saturating_sub(reserved).min(100) as u8
    })
}

/// 週額度剩餘的下限：預留後剩餘必須至少這麼多個百分點。
pub const QUOTA_RESERVE_FLOOR_PCT: i64 = 10;

/// 週額度 unknown 時寫進 trace 的標記（設計 §5.2）。
pub const QUOTA_UNKNOWN_NOTE: &str = "quota_unknown：本次未評估數值守門線";

/// 各 persona 預設的預留比例 Q；選模與交易預留共用同一來源（設計 §5.3 第 3 點）。
pub fn default_reservation_quota_pct(persona: crate::persona::Persona) -> u8 {
    match persona {
        crate::persona::Persona::Planner => 2,
        crate::persona::Persona::Builder => 5,
        crate::persona::Persona::Reviewer => 3,
    }
}

/// 一次新預留的需求。`release` 為預覽重選時先投影釋放的舊 JobRef。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QuotaDemandFacts<'a> {
    pub quota_pct: u8,
    pub max_used_pct: Option<u8>,
    pub release: Option<&'a JobRef>,
}

impl<'a> QuotaDemandFacts<'a> {
    pub fn new(quota_pct: u8) -> Self {
        Self {
            quota_pct,
            max_used_pct: None,
            release: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaRefusalKind {
    BelowReserveFloor,
    GuardLineReached,
}

/// 拒絕原因：保留 R、S、Q、G 的原始數值，不經飽和運算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaRefusalReason {
    pub kind: QuotaRefusalKind,
    pub remaining_pct: u8,
    pub reserved_pct: u64,
    pub quota_pct: u8,
    pub max_used_pct: Option<u8>,
    pub remaining_after_pct: i64,
    pub used_after_pct: i64,
}

impl std::fmt::Display for QuotaRefusalReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self
            .max_used_pct
            .map_or_else(|| "未設定".to_owned(), |g| format!("{g}%"));
        let why = match self.kind {
            QuotaRefusalKind::BelowReserveFloor => "預留後剩餘低於 10%",
            QuotaRefusalKind::GuardLineReached => "預留後用量達到守門線",
        };
        write!(
            f,
            "{why}（R={}%、S={}%、Q={}%、G={guard}；預留後剩餘 {}%、預留後用量 {}%）",
            self.remaining_pct,
            self.reserved_pct,
            self.quota_pct,
            self.remaining_after_pct,
            self.used_after_pct
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaGateOutcome {
    Allowed,
    /// 週額度 unknown：不做任何需要 R 的數值比較（含 G），維持可用。
    QuotaUnknown,
    Refused(QuotaRefusalReason),
}

fn open_reservations<'a>(
    subscription: &'a str,
    active: &'a [SubscriptionReservationRecord],
    release: Option<&'a JobRef>,
) -> impl Iterator<Item = &'a SubscriptionReservationRecord> {
    active.iter().filter(move |reservation| {
        reservation.subscription == subscription
            && reservation.released_seq.is_none()
            && release != Some(&reservation.job)
    })
}

/// 選模與交易預留共用的唯一週額度門檻（設計 §5.1～§5.3）。
///
/// 預留後剩餘 = R - S - Q；預留後用量 = 100 - 預留後剩餘。允許條件：預留後剩餘 >= 10，
/// 且 G 未設定或預留後用量 < G。S 依訂閱身分彙總每個開放預留一次，不含本次 Q；
/// `demand.release` 指定的舊 JobRef 先投影釋放。純函式，不讀時鐘、環境或全域狀態。
pub fn quota_reservation_gate(
    subscription: &str,
    remaining_pct: Option<u8>,
    active: &[SubscriptionReservationRecord],
    demand: &QuotaDemandFacts<'_>,
) -> QuotaGateOutcome {
    let Some(remaining) = remaining_pct else {
        return QuotaGateOutcome::QuotaUnknown;
    };
    let reserved: u64 = open_reservations(subscription, active, demand.release)
        .map(|reservation| u64::from(reservation.quota_pct))
        .sum();
    let remaining_after =
        i128::from(remaining) - i128::from(reserved) - i128::from(demand.quota_pct);
    let used_after = 100 - remaining_after;
    let kind = if remaining_after < i128::from(QUOTA_RESERVE_FLOOR_PCT) {
        Some(QuotaRefusalKind::BelowReserveFloor)
    } else if demand
        .max_used_pct
        .is_some_and(|guard| used_after >= i128::from(guard))
    {
        Some(QuotaRefusalKind::GuardLineReached)
    } else {
        None
    };
    match kind {
        None => QuotaGateOutcome::Allowed,
        Some(kind) => QuotaGateOutcome::Refused(QuotaRefusalReason {
            kind,
            remaining_pct: remaining,
            reserved_pct: reserved,
            quota_pct: demand.quota_pct,
            max_used_pct: demand.max_used_pct,
            remaining_after_pct: remaining_after as i64,
            used_after_pct: used_after as i64,
        }),
    }
}

/// 沿用舊簽章的入口：只帶 Q，G 未設定、不投影釋放。
pub fn subscription_reservation_ok(
    subscription: &str,
    active: &[SubscriptionReservationRecord],
    observed: &SubscriptionAvailability,
    limit: u32,
    quota_pct: u8,
) -> Result<(), SubscriptionReservationError> {
    subscription_reservation_check(
        subscription,
        active,
        observed,
        limit,
        &QuotaDemandFacts::new(quota_pct),
    )
}

/// 交易預留的檢查：slot 上限之後呼叫共用的週額度門檻。
pub fn subscription_reservation_check(
    subscription: &str,
    active: &[SubscriptionReservationRecord],
    observed: &SubscriptionAvailability,
    limit: u32,
    demand: &QuotaDemandFacts<'_>,
) -> Result<(), SubscriptionReservationError> {
    let slots = open_reservations(subscription, active, demand.release)
        .filter(|reservation| reservation.slot)
        .count() as u32;
    if slots >= limit {
        return Err(SubscriptionReservationError::SlotsFull {
            subscription: subscription.to_owned(),
            limit,
        });
    }
    match quota_reservation_gate(subscription, observed.weekly_remaining_pct, active, demand) {
        QuotaGateOutcome::Refused(refusal) => Err(SubscriptionReservationError::QuotaRefused {
            subscription: subscription.to_owned(),
            refusal,
        }),
        QuotaGateOutcome::Allowed | QuotaGateOutcome::QuotaUnknown => Ok(()),
    }
}

/// 可用性判斷加上共用的週額度門檻：`decide_availability` 判為可用、但預留後會被門檻拒絕的訂閱，
/// 改為 `SkipToNext`。週額度 unknown 時維持 `AvailableQuotaUnknown`，不做數值比較。
pub fn decide_availability_with_quota_gate(
    obs: &SubscriptionAvailability,
    reservations: &[SubscriptionReservationRecord],
    demand: &QuotaDemandFacts<'_>,
) -> (AvailabilityDecision, QuotaGateOutcome) {
    let decision = decide_availability(obs);
    if decision != AvailabilityDecision::Available {
        return (decision, QuotaGateOutcome::Allowed);
    }
    let gate = quota_reservation_gate(
        &obs.subscription,
        obs.weekly_remaining_pct,
        reservations,
        demand,
    );
    match gate {
        QuotaGateOutcome::Refused(_) => (AvailabilityDecision::SkipToNext, gate),
        _ => (decision, gate),
    }
}

/// 沿用舊簽章的入口：不帶本次預留需求（Q=0、G 未設定），已開放預留仍會扣除。
pub fn fallback_trace(
    order: &[AgentModel],
    resources: &ResourceFacts,
    api_fallback: ApiFallback,
    estimate: Units,
) -> FallbackTrace {
    fallback_trace_with_demand(
        order,
        resources,
        api_fallback,
        estimate,
        &QuotaDemandFacts::default(),
    )
}

/// 選模：可用性之外，再以共用的週額度門檻排除「預留後會被交易預留拒絕」的訂閱。
pub fn fallback_trace_with_demand(
    order: &[AgentModel],
    resources: &ResourceFacts,
    api_fallback: ApiFallback,
    estimate: Units,
    demand: &QuotaDemandFacts<'_>,
) -> FallbackTrace {
    let mut trace = FallbackTrace {
        candidates: order.to_vec(),
        excluded: Vec::new(),
        reason: None,
        skipped: Vec::new(),
        selected: None,
        entered_api: false,
        api_budget_remaining: Some(resources.api_budget_remaining),
        api_estimate: Some(estimate),
        refusal: None,
        tier: None,
        quota_gate_notes: Vec::new(),
        scheduling: None,
    };

    for agent_model in order {
        if agent_model.harness == "pi" {
            if api_fallback == ApiFallback::AllowedAfterSubscriptions
                && resources.api_budget_remaining.0 > 0
            {
                trace.selected = Some(agent_model.clone());
                trace.entered_api = true;
            } else if resources.api_budget_remaining.0 == 0 {
                trace.refusal = Some("API budget 不足".into());
            } else {
                trace.refusal = Some("pi 不可用".into());
            }
            return trace;
        }

        if let Some(subscription) = resources
            .subscriptions
            .iter()
            .find(|subscription| &subscription.agent_model == agent_model)
        {
            let (decision, gate) = decide_availability_with_quota_gate(
                subscription,
                &resources.subscription_reservations,
                demand,
            );
            if let QuotaGateOutcome::Refused(refusal) = &gate {
                trace
                    .quota_gate_notes
                    .push((agent_model.clone(), refusal.to_string()));
            }
            match decision {
                AvailabilityDecision::Available => {
                    trace.selected = Some(agent_model.clone());
                    return trace;
                }
                AvailabilityDecision::AvailableQuotaUnknown => {
                    trace
                        .quota_gate_notes
                        .push((agent_model.clone(), QUOTA_UNKNOWN_NOTE.to_owned()));
                    trace.selected = Some(agent_model.clone());
                    return trace;
                }
                AvailabilityDecision::WaitingOnly { .. } => {
                    trace.skipped.push(FallbackSkipRecord {
                        agent_model: agent_model.clone(),
                        subscription: subscription.subscription.clone(),
                        reset_unix: match decision {
                            AvailabilityDecision::TemporarilyUnavailable => {
                                subscription.five_hour_reset_unix
                            }
                            _ => subscription.weekly_reset_unix,
                        },
                        decision,
                        effective_weekly_remaining_pct: subscription.weekly_remaining_pct,
                    });
                    return trace;
                }
                AvailabilityDecision::SkipToNext
                | AvailabilityDecision::TemporarilyUnavailable
                | AvailabilityDecision::UnavailableDoctor => {}
            }
            trace.skipped.push(FallbackSkipRecord {
                agent_model: agent_model.clone(),
                subscription: subscription.subscription.clone(),
                reset_unix: match decision {
                    AvailabilityDecision::TemporarilyUnavailable => {
                        subscription.five_hour_reset_unix
                    }
                    _ => subscription.weekly_reset_unix,
                },
                decision,
                effective_weekly_remaining_pct: subscription.weekly_remaining_pct,
            });
        } else {
            // M1 derivation treats an absent snapshot as available; this trace must match it.
            trace.selected = Some(agent_model.clone());
            return trace;
        }
    }

    trace
}

/// daemon 設定的硬上限（C-1；r2：Q-B7 (b)、Q-E9）。實際上限＝min(本設定, 所有 active claim 授權的最小值)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyLimitRecord {
    pub global: u32,                   // 暫定 3（Q-A10 (b)）
    pub default_per_subscription: u32, // 暫定 3
    #[serde(default)]
    pub per_subscription: BTreeMap<String, u32>, // 鍵＝HarnessCommandTable.subscription
    #[serde(default)]
    pub per_provider: BTreeMap<crate::trial::ProviderKind, u32>, // 暫定 google_vertex 2、anthropic 3（S-08）
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs() -> SubscriptionAvailability {
        SubscriptionAvailability {
            subscription: "s1".into(),
            agent_model: AgentModel {
                harness: "cli".into(),
                model: "m".into(),
            },
            weekly_remaining_pct: Some(40),
            five_hour_exhausted: false,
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

    #[test]
    fn decide_availability_table_covers_eight_cases() {
        let cases = [
            (obs(), AvailabilityDecision::Available),
            (
                {
                    let mut x = obs();
                    x.weekly_remaining_pct = None;
                    x
                },
                AvailabilityDecision::AvailableQuotaUnknown,
            ),
            (
                {
                    let mut x = obs();
                    x.weekly_remaining_pct = Some(9);
                    x
                },
                AvailabilityDecision::SkipToNext,
            ),
            (
                {
                    let mut x = obs();
                    x.weekly_remaining_pct = Some(10);
                    x
                },
                AvailabilityDecision::Available,
            ),
            (
                {
                    let mut x = obs();
                    x.five_hour_exhausted = true;
                    x
                },
                AvailabilityDecision::TemporarilyUnavailable,
            ),
            (
                {
                    let mut x = obs();
                    x.rate_limited_retry_after_secs = Some(12);
                    x
                },
                AvailabilityDecision::WaitingOnly {
                    retry_after_secs: Some(12),
                },
            ),
            (
                {
                    let mut x = obs();
                    x.credential_ok = false;
                    x
                },
                AvailabilityDecision::UnavailableDoctor,
            ),
            (
                {
                    let mut x = obs();
                    x.cli_present = false;
                    x
                },
                AvailabilityDecision::UnavailableDoctor,
            ),
        ];
        assert_eq!(cases.len(), 8);
        for (input, expected) in cases {
            assert_eq!(decide_availability(&input), expected);
        }
    }

    #[test]
    fn doctor_and_rate_limit_precedence_is_fail_closed() {
        let mut input = obs();
        input.cli_present = false;
        input.rate_limited_retry_after_secs = Some(1);
        assert_eq!(
            decide_availability(&input),
            AvailabilityDecision::UnavailableDoctor
        );
        input.cli_present = true;
        input.rate_limited_retry_after_secs = Some(1);
        input.five_hour_exhausted = true;
        assert_eq!(
            decide_availability(&input),
            AvailabilityDecision::WaitingOnly {
                retry_after_secs: Some(1)
            }
        );
    }
}

// AgentModel is a structured key, so JSON represents this map as ordered pairs.
mod model_providers {
    use super::*;

    pub(super) fn serialize<S: serde::Serializer>(
        providers: &BTreeMap<AgentModel, crate::measurement::ProviderClassKind>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        providers.iter().collect::<Vec<_>>().serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<AgentModel, crate::measurement::ProviderClassKind>, D::Error> {
        let pairs =
            Vec::<(AgentModel, crate::measurement::ProviderClassKind)>::deserialize(deserializer)?;
        let mut providers = BTreeMap::new();
        for (model, provider) in pairs {
            if providers.insert(model, provider).is_some() {
                return Err(serde::de::Error::custom("duplicate model provider"));
            }
        }
        Ok(providers)
    }
}
