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
    #[error("訂閱 {subscription} 扣除預留後週額度低於 10%")]
    QuotaReservedBelowThreshold { subscription: String },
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

pub fn subscription_reservation_ok(
    subscription: &str,
    active: &[SubscriptionReservationRecord],
    observed: &SubscriptionAvailability,
    limit: u32,
    quota_pct: u8,
) -> Result<(), SubscriptionReservationError> {
    let matching: Vec<_> = active
        .iter()
        .filter(|reservation| {
            reservation.subscription == subscription && reservation.released_seq.is_none()
        })
        .collect();
    let slots = matching
        .iter()
        .filter(|reservation| reservation.slot)
        .count() as u32;
    if slots >= limit {
        return Err(SubscriptionReservationError::SlotsFull {
            subscription: subscription.to_owned(),
            limit,
        });
    }
    if effective_weekly_remaining(observed, active)
        .is_some_and(|remaining| remaining.saturating_sub(quota_pct) < 10)
    {
        return Err(SubscriptionReservationError::QuotaReservedBelowThreshold {
            subscription: subscription.to_owned(),
        });
    }
    Ok(())
}

pub fn fallback_trace(
    order: &[AgentModel],
    resources: &ResourceFacts,
    api_fallback: ApiFallback,
    estimate: Units,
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
            let decision = decide_availability(subscription);
            match decision {
                AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown => {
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
