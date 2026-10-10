use crate::authorization::AgentModel;
use crate::budget::Units;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
