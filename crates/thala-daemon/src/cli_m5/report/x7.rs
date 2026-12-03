use std::collections::BTreeMap;

use thala_domain::measurement::{
    CohortItemView, CohortOutcomeKind, ControlSampleRecord, MeasurementFreezeRecord,
    NormalizedCostRecord,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum X7DirectionKind {
    Better,
    Same,
    Worse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X7QualityDimensionView {
    pub name: &'static str,
    pub thala: Option<String>,
    pub control: Option<String>,
    pub direction: X7DirectionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X7SummaryView {
    pub pair_count: u32,
    pub pairs_used: u32,
    pub missing_evidence: bool,
    pub speed: X7DirectionKind,
    pub completion: X7DirectionKind,
    pub quality: Vec<X7QualityDimensionView>,
    pub quality_dimensions: Vec<X7QualityDimensionView>,
    pub interventions: X7DirectionKind,
    pub cost: X7DirectionKind,
    pub cost_ratio_milli: Option<u32>,
    pub cost_ratio_with_judgment_milli: Option<u32>,
    pub judgment_provider_cost_micros: u64,
    pub cost_side_passed: bool,
    pub m6_target_met: bool,
    pub text: String,
    pub direction: BTreeMap<String, X7DirectionKind>,
    pub directions: BTreeMap<String, X7DirectionKind>,
}

pub fn x7_summary(
    items: &[CohortItemView],
    control: &[(ControlSampleRecord, NormalizedCostRecord)],
    freeze: &MeasurementFreezeRecord,
    judgment_cost_micros: u64,
) -> X7SummaryView {
    let pairs = paired_items(items, control);
    let pair_count = u32::try_from(pairs.len()).unwrap_or(u32::MAX);
    let missing_evidence = pair_count < freeze.min_cohort_items;

    let speed = aggregate_signed_direction(
        pairs.iter().map(|(item, sample, _)| {
            let thala = i64::try_from(item.raw_wall_secs.unwrap_or(0)).unwrap_or(i64::MAX);
            let control = i64::try_from(sample.finished_unix.saturating_sub(sample.started_unix))
                .unwrap_or(i64::MAX);
            thala - control
        }),
        true,
    );

    let completion = aggregate_signed_direction(
        pairs.iter().map(|(item, sample, _)| {
            let thala = u8::from(item.first_claim_outcome == CohortOutcomeKind::Merged);
            let control = u8::from(sample.scratch_merged);
            i64::from(thala) - i64::from(control)
        }),
        false,
    );

    let quality_dimensions = vec![
        build_quality_dimension(
            "first_review_passed",
            pairs.iter().map(|(item, sample, _)| {
                let thala = u8::from(item.first_review_pass == Some(true));
                let control = u8::from(sample.first_review_passed);
                i64::from(thala) - i64::from(control)
            }),
            true,
            item_first_review_pass_value,
            control_first_review_pass_value,
        ),
        build_quality_dimension(
            "regression_found",
            pairs.iter().map(|(item, sample, _)| {
                let thala = u8::from(item.regression_found == Some(true));
                let control = u8::from(sample.regression_found == Some(true));
                i64::from(thala) - i64::from(control)
            }),
            false,
            item_regression_value,
            control_regression_value,
        ),
        build_quality_dimension(
            "rework_rounds",
            pairs.iter().map(|(item, sample, _)| {
                let thala = i64::from(item.rework_attempts);
                let control = i64::from(sample.rework_rounds);
                thala - control
            }),
            // 重工越少越好（§9.9：重工品質不劣於 baseline）；與 regression_found 同向。
            false,
            item_rework_value,
            control_rework_value,
        ),
    ];

    let interventions = aggregate_signed_direction(
        pairs.iter().map(|(item, sample, _)| {
            let thala = i64::from(item.counted_interventions);
            let control = i64::from(sample.interventions);
            thala - control
        }),
        true,
    );

    let (
        cost_ratio_milli,
        cost_side_passed,
        cost_direction,
        m6_target_met,
        cost_ratio_with_judgment_milli,
    ) = compute_cost_summary(&pairs, freeze, judgment_cost_micros);

    let mut direction = BTreeMap::new();
    direction.insert("speed".to_string(), speed);
    direction.insert("completion".to_string(), completion);
    direction.insert("interventions".to_string(), interventions);
    direction.insert("cost".to_string(), cost_direction);
    for dimension in &quality_dimensions {
        direction.insert(dimension.name.to_string(), dimension.direction);
    }

    let text = render_text(
        pair_count,
        freeze.min_cohort_items,
        missing_evidence,
        speed,
        completion,
        interventions,
        cost_direction,
        &quality_dimensions,
        cost_ratio_milli,
        cost_ratio_with_judgment_milli,
        judgment_cost_micros,
        cost_side_passed,
        m6_target_met,
        freeze.cost_ratio_max_milli,
    );

    let quality = quality_dimensions.clone();
    let directions = direction.clone();
    X7SummaryView {
        pair_count,
        pairs_used: pair_count,
        missing_evidence,
        speed,
        completion,
        quality,
        quality_dimensions,
        interventions,
        cost: cost_direction,
        cost_ratio_milli,
        cost_ratio_with_judgment_milli,
        judgment_provider_cost_micros: judgment_cost_micros,
        cost_side_passed,
        m6_target_met,
        text,
        direction,
        directions,
    }
}

fn paired_items<'a>(
    items: &'a [CohortItemView],
    control: &'a [(ControlSampleRecord, NormalizedCostRecord)],
) -> Vec<(
    &'a CohortItemView,
    &'a ControlSampleRecord,
    &'a NormalizedCostRecord,
)> {
    let mut matched = BTreeMap::new();
    for (sample, cost) in control {
        // Only the declared Thala key can pair. A control issue is never an alias.
        if matched
            .insert(sample.pair.clone(), (sample, cost))
            .is_some()
        {
            return Vec::new();
        }
    }

    let mut pairs = Vec::new();
    for item in items {
        if let Some((sample, cost)) = matched.get(&item.item) {
            pairs.push((item, *sample, *cost));
        }
    }
    pairs
}

fn aggregate_signed_direction(
    values: impl Iterator<Item = i64>,
    lower_is_better: bool,
) -> X7DirectionKind {
    let sum = values.sum::<i64>();
    if lower_is_better {
        match sum.cmp(&0) {
            std::cmp::Ordering::Less => X7DirectionKind::Better,
            std::cmp::Ordering::Equal => X7DirectionKind::Same,
            std::cmp::Ordering::Greater => X7DirectionKind::Worse,
        }
    } else {
        match sum.cmp(&0) {
            std::cmp::Ordering::Greater => X7DirectionKind::Better,
            std::cmp::Ordering::Equal => X7DirectionKind::Same,
            std::cmp::Ordering::Less => X7DirectionKind::Worse,
        }
    }
}

fn build_quality_dimension(
    name: &'static str,
    values: impl Iterator<Item = i64>,
    prefer_higher: bool,
    thala_value: fn(&CohortItemView) -> Option<String>,
    control_value: fn(&ControlSampleRecord) -> Option<String>,
) -> X7QualityDimensionView {
    let _ = (thala_value, control_value);
    let values: Vec<_> = values.collect();
    let direction = aggregate_signed_direction(values.iter().copied(), !prefer_higher);
    X7QualityDimensionView {
        name,
        thala: None,
        control: None,
        direction,
    }
}

fn item_first_review_pass_value(item: &CohortItemView) -> Option<String> {
    item.first_review_pass.map(|value| value.to_string())
}

fn control_first_review_pass_value(sample: &ControlSampleRecord) -> Option<String> {
    Some(sample.first_review_passed.to_string())
}

fn item_regression_value(item: &CohortItemView) -> Option<String> {
    item.regression_found.map(|value| value.to_string())
}

fn control_regression_value(sample: &ControlSampleRecord) -> Option<String> {
    sample.regression_found.map(|value| value.to_string())
}

fn item_rework_value(item: &CohortItemView) -> Option<String> {
    Some(item.rework_attempts.to_string())
}

fn control_rework_value(sample: &ControlSampleRecord) -> Option<String> {
    Some(sample.rework_rounds.to_string())
}

fn compute_cost_summary(
    pairs: &[(&CohortItemView, &ControlSampleRecord, &NormalizedCostRecord)],
    freeze: &MeasurementFreezeRecord,
    judgment_cost_micros: u64,
) -> (Option<u32>, bool, X7DirectionKind, bool, Option<u32>) {
    let item_total: u128 = pairs
        .iter()
        .map(|(item, _, _)| u128::from(item.cost.micros))
        .sum();
    let control_total: u128 = pairs
        .iter()
        .map(|(_, _, cost)| u128::from(cost.micros))
        .sum();
    let any_unpriced = pairs.iter().any(|(item, _, _)| item.cost.unpriced_jobs > 0)
        || pairs.iter().any(|(_, _, cost)| cost.unpriced_jobs > 0);
    if any_unpriced || control_total == 0 {
        return (None, false, X7DirectionKind::Worse, false, None);
    }
    let ratio = u32::try_from((item_total * 1000_u128) / control_total).unwrap_or(u32::MAX);
    let side_passed = ratio <= freeze.cost_ratio_max_milli;
    let m6_target_met = ratio < 1_000;
    let direction = if ratio < 1_000 {
        X7DirectionKind::Better
    } else if ratio == 1_000 {
        X7DirectionKind::Same
    } else {
        X7DirectionKind::Worse
    };
    let with_judgment = if judgment_cost_micros == 0 {
        Some(ratio)
    } else {
        let with_judgment_total = item_total + u128::from(judgment_cost_micros);
        let value =
            u32::try_from((with_judgment_total * 1000_u128) / control_total).unwrap_or(u32::MAX);
        Some(value)
    };
    (
        Some(ratio),
        side_passed,
        direction,
        m6_target_met,
        with_judgment,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_text(
    pair_count: u32,
    min_cohort_items: u32,
    missing_evidence: bool,
    speed: X7DirectionKind,
    completion: X7DirectionKind,
    interventions: X7DirectionKind,
    cost_direction: X7DirectionKind,
    quality_dimensions: &[X7QualityDimensionView],
    cost_ratio_milli: Option<u32>,
    cost_ratio_with_judgment_milli: Option<u32>,
    judgment_cost_micros: u64,
    cost_side_passed: bool,
    m6_target_met: bool,
    cost_ratio_max_milli: u32,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "X7 配對 {} 組（門檻 {}）",
        pair_count, min_cohort_items
    ));
    if missing_evidence {
        lines.push("X7：實作完成、缺實證".to_string());
    } else {
        lines.push("X7：實作完成".to_string());
    }
    lines.push(format!(
        "速度：{}；完成度：{}；介入：{}；成本：{}",
        direction_label(speed),
        direction_label(completion),
        direction_label(interventions),
        direction_label(cost_direction),
    ));
    for dimension in quality_dimensions {
        lines.push(format!(
            "品質 {}：{}（{} vs {}）",
            dimension.name,
            direction_label(dimension.direction),
            dimension.thala.as_deref().unwrap_or("-"),
            dimension.control.as_deref().unwrap_or("-")
        ));
    }
    match cost_ratio_milli {
        Some(ratio) => {
            lines.push(format!(
                "成本比值：{}×（上限 {}×）",
                ratio, cost_ratio_max_milli
            ));
            if cost_side_passed {
                lines.push("成本面通過".to_string());
            } else {
                lines.push("成本面不通過".to_string());
            }
            if !m6_target_met {
                lines.push("未達 M6 <1.0".to_string());
            }
            if judgment_cost_micros > 0 {
                if let Some(with_judgment) = cost_ratio_with_judgment_milli {
                    lines.push(format!(
                        "judgment 成本 {} micros，帶 judgment 成本比值：{}×",
                        judgment_cost_micros, with_judgment
                    ));
                }
            }
        }
        None => lines.push("成本面不可判".to_string()),
    }
    lines.join("；")
}

fn direction_label(direction: X7DirectionKind) -> &'static str {
    match direction {
        X7DirectionKind::Better => "better",
        X7DirectionKind::Same => "same",
        X7DirectionKind::Worse => "worse",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::digest::Digest;
    use thala_domain::ids::BuildId;
    use thala_domain::intervention::counted_intervention_kinds;
    use thala_domain::measurement::{
        freeze_digest, LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
        SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
    };
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};

    fn sample_freeze() -> MeasurementFreezeRecord {
        let mut freeze = MeasurementFreezeRecord {
            measurement_input: None,
            freeze_digest: Digest([0; 32]),
            schema_version: 1,
            source_repo: "owner/repo".into(),
            rc_build_id: BuildId(Digest([9; 32])),
            target_repo: "owner/repo".into(),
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
                tokens_per_job_p90: None,
                tokens_per_job_p90_by_route: None,
                claude_kilo_tokens_per_basis_point: Default::default(),
                per_harness: vec![HarnessEnvelopeRecord {
                    harness: thala_domain::agent::HarnessKind::Pi,
                    model: Some("gemini-4-argon".into()),
                    profile: Some("vertex".into()),
                    limit: EnvelopeLimitKind::KiloTokens(10_000),
                    share_basis_points: None,
                }],
                per_claim_job_max: 24,
                warn_basis_points: 8_000,
                suspend_basis_points: 10_000,
                max_consecutive_429: 6,
                cooldown_secs: 300,
                throttle_suspend_secs: 7_200,
            },
            lane_caps: std::collections::BTreeMap::from([
                (LaneKind::Coverage, 6),
                (LaneKind::FaultInjection, 14),
            ]),
            skip_cap: 1,
            break_glass_readiness_threshold: 2,
            rc_subset_fixtures: vec!["F-RC1".into()],
            follow_up_issue_authors: std::collections::BTreeSet::from(["owner".to_owned()]),
            follow_up_check_max_age_secs: 86_400,
            break_glass_event_gap_secs: 1_800,
            child_allowance_cap: None,
            judgment_outbound_revision: "m5-outbound-1".into(),
        };
        freeze.freeze_digest = freeze_digest(&freeze);
        freeze
    }

    #[allow(clippy::too_many_arguments)]
    fn item(
        issue: &str,
        outcome: &str,
        raw_wall_secs: u64,
        first_review_pass: bool,
        rework_attempts: u32,
        counted_interventions: u32,
        cost_micros: u64,
        unpriced_jobs: u32,
    ) -> CohortItemView {
        serde_json::from_value(serde_json::json!({
            "item": {"repo": "owner/repo", "issue": issue},
            "claims": [],
            "child_claims": [],
            "outcome": outcome,
            "first_claim_outcome": outcome,
            "reopen_count": 0,
            "clocks": [],
            "raw_wall_secs": raw_wall_secs,
            "adjusted_wall_secs": raw_wall_secs,
            "interventions": [],
            "counted_interventions": counted_interventions,
            "distinct_counted_kinds": 0,
            "first_review_pass": first_review_pass,
            "review_rounds": 0,
            "rework_attempts": rework_attempts,
            "cost": {"micros": cost_micros, "estimated_jobs": 0, "unpriced_jobs": unpriced_jobs},
            "regression_found": null
        }))
        .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn control(
        issue: &str,
        started_unix: u64,
        finished_unix: u64,
        scratch_merged: bool,
        first_review_passed: bool,
        rework_rounds: u32,
        interventions: u32,
        cost_micros: u64,
    ) -> (ControlSampleRecord, NormalizedCostRecord) {
        (
            serde_json::from_value(serde_json::json!({
                "pair": {"repo": "owner/repo", "issue": issue},
                "control_issue": 10,
                "arm": "direct_subagent",
                "agent_model": {"harness": "claude", "model": "haiku"},
                "reviewer": {"harness": "claude", "model": "haiku"},
                "usage_source": "harness_events",
                "raw_usage_digest": "abc",
                "size_bucket": "small",
                "harness_version": "v1",
                "image_id": "img",
                "base_commit": "a".repeat(40),
                "started_unix": started_unix,
                "finished_unix": finished_unix,
                "input_tokens": 1,
                "output_tokens": 1,
                "cache_read_tokens": 0,
                "cache_write_tokens": 0,
                "requests": 1,
                "first_review_passed": first_review_passed,
                "mergeable": true,
                "integration_gate_passed": true,
                "scratch_merged": scratch_merged,
                "regression_found": null,
                "rework_rounds": rework_rounds,
                "interventions": interventions,
                "load_avg_start_milli": 0,
                "notes": ""
            }))
            .unwrap(),
            NormalizedCostRecord {
                micros: cost_micros,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            },
        )
    }

    #[test]
    fn zero_intervention_unpriced_control_invalidates_cost() {
        let mut sample = control("9", 100, 200, true, true, 2, 0, 1000);
        sample.1.unpriced_jobs = 1;
        let result = x7_summary(
            &[item("9", "merged", 100, true, 0, 0, 1000, 0)],
            &[sample],
            &sample_freeze(),
            0,
        );
        assert_eq!(result.cost_ratio_milli, None);
    }

    #[test]
    fn duplicate_control_pair_is_refused() {
        let sample = control("9", 100, 200, true, true, 2, 0, 1000);
        let result = x7_summary(
            &[item("9", "merged", 100, true, 0, 0, 1000, 0)],
            &[sample.clone(), sample],
            &sample_freeze(),
            0,
        );
        assert_eq!(result.pairs_used, 0);
        assert!(result.missing_evidence);
    }

    #[test]
    fn x7_cost_ratio_threshold_and_m6_strict_flag() {
        let freeze = sample_freeze();
        let summary = x7_summary(
            &[item("9", "merged", 120, true, 1, 2, 1_400, 0)],
            &[control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.cost_ratio_milli, Some(1_400));
        assert!(summary.cost_side_passed);
        assert!(!summary.m6_target_met);
        assert!(summary.text.contains("未達 M6 <1.0"), "{}", summary.text);

        let summary = x7_summary(
            &[item("9", "merged", 120, true, 1, 2, 1_600, 0)],
            &[control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.cost_ratio_milli, Some(1_600));
        assert!(!summary.cost_side_passed);
    }

    #[test]
    fn x7_unpriced_model_blocks_cost_side() {
        let freeze = sample_freeze();
        let summary = x7_summary(
            &[item("9", "merged", 120, true, 1, 2, 2_000, 1)],
            &[control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.cost_ratio_milli, None);
        assert!(summary.text.contains("成本面不可判"), "{}", summary.text);
    }

    #[test]
    fn m5_jpv11_report_x7_excludes_judgment_provider_cost() {
        let freeze = sample_freeze();
        let summary = x7_summary(
            &[item("9", "merged", 120, true, 1, 2, 1_400, 0)],
            &[control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            250,
        );
        assert_eq!(summary.judgment_provider_cost_micros, 250);
        assert_eq!(summary.cost_ratio_milli, Some(1_400));
        assert_eq!(summary.cost_ratio_with_judgment_milli, Some(1_650));
    }

    #[test]
    fn x7_withdrawn_counts_as_merge_failure() {
        let freeze = sample_freeze();
        let summary = x7_summary(
            &[item("9", "withdrawn", 120, false, 3, 2, 1_000, 0)],
            &[control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.completion, X7DirectionKind::Worse);
    }

    #[test]
    fn x7_quality_dimensions_reported_separately_without_total() {
        let freeze = sample_freeze();
        let summary = x7_summary(
            &[item("9", "merged", 120, false, 3, 2, 1_500, 0)],
            &[control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.quality_dimensions.len(), 3);
        assert!(summary
            .quality_dimensions
            .iter()
            .any(|dimension| dimension.name == "first_review_passed"));
        assert!(summary
            .quality_dimensions
            .iter()
            .any(|dimension| dimension.name == "regression_found"));
        assert!(summary
            .quality_dimensions
            .iter()
            .any(|dimension| dimension.name == "rework_rounds"));
    }

    /// M5 v8：重工輪數的方向是「越少越好」。Thala 重工較多 → Worse、較少 → Better、相同 → Same。
    #[test]
    fn m5_v8_x7_rework_rounds_direction_prefers_fewer() {
        let freeze = sample_freeze();
        let direction = |thala_rework: u32, control_rework: u32| {
            let summary = x7_summary(
                &[item("9", "merged", 120, true, thala_rework, 0, 1_000, 0)],
                &[control("9", 100, 200, true, true, control_rework, 0, 1_000)],
                &freeze,
                0,
            );
            summary
                .quality_dimensions
                .iter()
                .find(|dimension| dimension.name == "rework_rounds")
                .expect("rework dimension")
                .direction
        };
        assert_eq!(direction(3, 1), X7DirectionKind::Worse);
        assert_eq!(direction(0, 2), X7DirectionKind::Better);
        assert_eq!(direction(2, 2), X7DirectionKind::Same);
    }

    #[test]
    fn x7_pairs_below_min_marks_missing_evidence() {
        let mut freeze = sample_freeze();
        freeze.min_cohort_items = 5;
        let items = [
            item("9", "merged", 120, true, 1, 2, 1_200, 0),
            item("10", "merged", 110, true, 1, 1, 1_100, 0),
            item("11", "merged", 130, false, 2, 3, 1_300, 0),
            item("12", "merged", 140, false, 2, 4, 1_400, 0),
        ];
        let control = [
            control("9", 100, 200, true, true, 2, 1, 1_000),
            control("10", 100, 200, true, true, 2, 1, 1_000),
            control("11", 100, 200, true, true, 2, 1, 1_000),
            control("12", 100, 200, true, true, 2, 1, 1_000),
        ];
        let summary = x7_summary(&items, &control, &freeze, 0);
        assert!(summary.missing_evidence);
        assert!(
            summary.text.contains("實作完成、缺實證"),
            "{}",
            summary.text
        );
    }
}
