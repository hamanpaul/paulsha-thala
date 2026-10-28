//! Cohort item counts and statistics (M5 WP6-5).

use thala_domain::measurement::{
    stat_summary, CohortItemView, CohortOutcomeKind, MeasurementFreezeRecord, StatSummaryView,
};

pub(crate) struct ItemSummary {
    pub(crate) denominator: u32,
    pub(crate) merged: u32,
    pub(crate) merged_first_claim: u32,
    pub(crate) zero_intervention_milli: u32,
    pub(crate) interventions: StatSummaryView,
    pub(crate) raw_wall_secs: StatSummaryView,
    pub(crate) adjusted_wall_secs: StatSummaryView,
    pub(crate) cost_micros: StatSummaryView,
}

/// Counts use the complete root-item set supplied by store, including failures and open items.
// Keep the Vec argument required by the WP6 assembly contract.
#[allow(clippy::ptr_arg)]
pub(crate) fn summarize_items(
    items: &mut Vec<CohortItemView>,
    freeze: &MeasurementFreezeRecord,
) -> ItemSummary {
    items.sort_by(|left, right| left.item.cmp(&right.item));
    if freeze.regression_window_secs == 0 {
        for item in items.iter_mut() {
            if item.outcome != CohortOutcomeKind::Open && item.regression_found.is_none() {
                item.regression_found = Some(false);
            }
        }
    }
    let count = |predicate: fn(&CohortItemView) -> bool| {
        u32::try_from(items.iter().filter(|item| predicate(item)).count()).unwrap_or(u32::MAX)
    };
    let zero_intervention_successes =
        count(|item| item.outcome == CohortOutcomeKind::Merged && item.counted_interventions == 0);
    let zero_intervention_milli = if items.is_empty() {
        0
    } else {
        (u128::from(zero_intervention_successes) * 1000 / items.len() as u128) as u32
    };
    ItemSummary {
        denominator: u32::try_from(items.len()).unwrap_or(u32::MAX),
        merged: count(|item| item.outcome == CohortOutcomeKind::Merged),
        merged_first_claim: count(|item| item.first_claim_outcome == CohortOutcomeKind::Merged),
        zero_intervention_milli,
        interventions: statistics(
            items
                .iter()
                .map(|item| u64::from(item.counted_interventions)),
        ),
        raw_wall_secs: statistics(
            items
                .iter()
                .filter(|item| item.outcome != CohortOutcomeKind::Unmeasurable)
                .filter_map(|item| item.raw_wall_secs),
        ),
        adjusted_wall_secs: statistics(
            items
                .iter()
                .filter(|item| item.outcome != CohortOutcomeKind::Unmeasurable)
                .filter_map(|item| item.adjusted_wall_secs),
        ),
        cost_micros: statistics(items.iter().map(|item| item.cost.micros)),
    }
}

fn statistics(values: impl Iterator<Item = u64>) -> StatSummaryView {
    stat_summary(&values.collect::<Vec<_>>()).unwrap_or_else(|| StatSummaryView {
        n: 0,
        mean_milli: 0,
        median_milli: 0,
        p90: 0,
        worst_decile: Vec::new(),
        worst_decile_mean_milli: 0,
        max: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::digest::Digest;
    use thala_domain::ids::{BuildId, ClaimId};
    use thala_domain::intervention::counted_intervention_kinds;
    use thala_domain::measurement::{
        freeze_digest, CohortItemKey, LaneKind, NormalizedCostRecord, RouteVersionKind,
        StatDefinitionKind, SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
    };
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};

    fn sample_freeze(repo: &str) -> MeasurementFreezeRecord {
        let mut freeze = MeasurementFreezeRecord {
            freeze_digest: Digest([0; 32]),
            schema_version: 1,
            source_repo: "owner/repo".into(),
            rc_build_id: BuildId(Digest([9; 32])),
            target_repo: repo.into(),
            trial_branch: "m5-trial".into(),
            inject_branch: "m5-inject".into(),
            evidence_branch: "m5-evidence".into(),
            base_commit: "a".repeat(40),
            issue_registry_digest: Digest([1; 32]),
            taxonomy_revision: TAXONOMY_REVISION.into(),
            counted_kinds: counted_intervention_kinds(),
            min_cohort_items: 5,
            wall_limit_secs: 172_800,
            wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
            suspension_clock: SuspensionClockKind::ExcludeSuspended,
            approval_wait_cap_secs: 43_200,
            deduction_total_cap_secs: 86_400,
            mean_intervention_max_milli: 1_000,
            zero_intervention_min_milli: 750,
            cost_ratio_max_milli: 1_500,
            statistic: StatDefinitionKind::NearestRank,
            regression_window_secs: 0,
            parallel_window_secs: 1_800,
            parallel_min_active_claims: 3,
            parallel_gap_tolerance_secs: 300,
            price_table_digest: Digest([2; 32]),
            control_group_schema_revision: "m5-control-1".into(),
            size_rule_revision: "m5-size-1".into(),
            route_version: RouteVersionKind::Full,
            tier_set_revision: "tier-1".into(),
            tier_set_digest: Digest([3; 32]),
            command_map: Vec::new(),
            envelope: TrialEnvelopeRecord {
                per_harness: vec![HarnessEnvelopeRecord {
                    harness: thala_domain::agent::HarnessKind::Pi,
                    model: Some("gemini-4-argon".into()),
                    profile: Some("vertex".into()),
                    limit: EnvelopeLimitKind::KiloTokens(10_000),
                }],
                per_claim_job_max: 24,
                warn_basis_points: 8_000,
                suspend_basis_points: 10_000,
                max_consecutive_429: 6,
                cooldown_secs: 300,
                throttle_suspend_secs: 7_200,
            },
            lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
            skip_cap: 1,
            break_glass_readiness_threshold: 2,
            rc_subset_fixtures: vec!["F-RC1".into()],
            follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
            follow_up_check_max_age_secs: 86_400,
            break_glass_event_gap_secs: 1_800,
            child_allowance_cap: None,
            judgment_outbound_revision: "m5-outbound-1".into(),
        };
        freeze.freeze_digest = freeze_digest(&freeze);
        freeze
    }

    fn item(issue: &str, outcome: CohortOutcomeKind) -> CohortItemView {
        CohortItemView {
            item: CohortItemKey {
                repo: "owner/repo".into(),
                issue: issue.into(),
            },
            claims: vec![ClaimId::from(format!("claim-{issue}"))],
            child_claims: Vec::new(),
            outcome,
            first_claim_outcome: outcome,
            reopen_count: 0,
            clocks: Vec::new(),
            raw_wall_secs: None,
            adjusted_wall_secs: None,
            interventions: Vec::new(),
            counted_interventions: 0,
            distinct_counted_kinds: 0,
            first_review_pass: None,
            review_rounds: 0,
            rework_attempts: 0,
            cost: NormalizedCostRecord {
                micros: 0,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            },
            regression_found: None,
        }
    }

    /// F-RPT1: dropping failed/withdrawn items would inflate the success rate.
    #[test]
    fn x2_report_cohort_denominator_includes_reject_timeout_withdrawn() {
        use CohortOutcomeKind::*;
        let mut items: Vec<_> = [
            Merged, Merged, Merged, Merged, Merged, Rejected, Timeout, Withdrawn,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, outcome)| item(&i.to_string(), outcome))
        .collect();
        let summary = summarize_items(&mut items, &sample_freeze("owner/repo"));
        assert_eq!(summary.denominator, 8);
        assert_eq!(summary.merged, 5);
        assert_eq!(summary.merged_first_claim, 5);
        assert_eq!(summary.zero_intervention_milli, 625);
    }

    /// F-RPT12: the final merge must not overwrite the first claim's failure.
    #[test]
    fn m5_rpt12_first_claim_outcome_and_reopen_count() {
        let mut reopened = item("12", CohortOutcomeKind::Merged);
        reopened.first_claim_outcome = CohortOutcomeKind::Rejected;
        reopened.reopen_count = 1;
        reopened.claims.push(ClaimId::from("claim-12-again"));
        let mut items = vec![reopened];
        let summary = summarize_items(&mut items, &sample_freeze("owner/repo"));
        assert_eq!(
            (
                summary.denominator,
                summary.merged,
                summary.merged_first_claim
            ),
            (1, 1, 0)
        );
        assert_eq!(items[0].reopen_count, 1);
        assert_eq!(items[0].claims.len(), 2);
    }

    #[test]
    fn m5_report_regression_window_zero_sets_closed_items_false() {
        use CohortOutcomeKind::*;
        let mut items: Vec<_> = [Merged, Rejected, Timeout, Withdrawn, Unmeasurable, Open]
            .into_iter()
            .enumerate()
            .map(|(i, outcome)| item(&i.to_string(), outcome))
            .collect();
        let freeze = sample_freeze("owner/repo");
        summarize_items(&mut items, &freeze);
        assert!(items[..5]
            .iter()
            .all(|item| item.regression_found == Some(false)));
        assert_eq!(items[5].regression_found, None);
        items[0].regression_found = Some(true);
        summarize_items(&mut items, &freeze);
        assert_eq!(items[0].regression_found, Some(true));

        let mut observed = vec![item("1", Merged)];
        let mut freeze = freeze;
        freeze.regression_window_secs = 1;
        summarize_items(&mut observed, &freeze);
        assert_eq!(observed[0].regression_found, None);
    }

    #[test]
    fn m5_report_statistics_use_each_item_and_omit_only_unmeasurable_wall() {
        use CohortOutcomeKind::*;
        let mut items = vec![item("3", Unmeasurable), item("2", Open), item("1", Merged)];
        for (index, item) in items.iter_mut().enumerate() {
            item.counted_interventions = (index * 2) as u32;
            item.cost.micros = ((index + 1) * 10) as u64;
            item.raw_wall_secs = Some([999, 20, 10][index]);
            item.adjusted_wall_secs = Some([888, 16, 8][index]);
        }
        items[2].child_claims = vec![ClaimId::from("child-a"), ClaimId::from("child-b")];
        let summary = summarize_items(&mut items, &sample_freeze("owner/repo"));
        assert_eq!(
            items
                .iter()
                .map(|item| item.item.issue.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        assert_eq!(summary.denominator, 3);
        assert_eq!(summary.zero_intervention_milli, 0);
        assert_eq!(
            (
                summary.interventions.n,
                summary.interventions.mean_milli,
                summary.interventions.max
            ),
            (3, 2000, 4)
        );
        assert_eq!(
            (
                summary.raw_wall_secs.n,
                summary.raw_wall_secs.mean_milli,
                summary.raw_wall_secs.max
            ),
            (2, 15000, 20)
        );
        assert_eq!(
            (
                summary.adjusted_wall_secs.n,
                summary.adjusted_wall_secs.mean_milli,
                summary.adjusted_wall_secs.max
            ),
            (2, 12000, 16)
        );
        assert_eq!(
            (
                summary.cost_micros.n,
                summary.cost_micros.mean_milli,
                summary.cost_micros.max
            ),
            (3, 20000, 30)
        );
        assert_eq!(items[2].raw_wall_secs, Some(999));
    }

    #[test]
    fn m5_report_empty_statistics_are_zero_without_panicking() {
        let summary = summarize_items(&mut Vec::new(), &sample_freeze("owner/repo"));
        assert_eq!(
            (
                summary.denominator,
                summary.merged,
                summary.merged_first_claim,
                summary.zero_intervention_milli
            ),
            (0, 0, 0, 0)
        );
        let empty = StatSummaryView {
            n: 0,
            mean_milli: 0,
            median_milli: 0,
            p90: 0,
            worst_decile: Vec::new(),
            worst_decile_mean_milli: 0,
            max: 0,
        };
        assert_eq!(summary.interventions, empty);
        assert_eq!(summary.raw_wall_secs, empty);
        assert_eq!(summary.adjusted_wall_secs, empty);
        assert_eq!(summary.cost_micros, empty);
    }
}
