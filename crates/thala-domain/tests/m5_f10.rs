use thala_domain::digest::{canonical_json, Digest};
use thala_domain::measurement::{
    freeze_digest, measurement_input, MeasurementFreezeRecord, MeasurementInputRecord,
};

#[test]
fn f_f10_content_compat_real_legacy_freeze() {
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/m5/f10-legacy-freeze.json")).unwrap();
    assert_eq!(raw.as_object().unwrap().len(), 43);
    let freeze: MeasurementFreezeRecord = serde_json::from_value(raw.clone()).unwrap();
    assert!(freeze.measurement_input.is_none());
    assert_eq!(canonical_json(&freeze), canonical_json(&raw));
    assert_eq!(freeze_digest(&freeze), freeze.freeze_digest);
    let mut explicit_null = raw.clone();
    explicit_null["measurement_input"] = serde_json::Value::Null;
    let decoded: MeasurementFreezeRecord = serde_json::from_value(explicit_null).unwrap();
    assert_eq!(canonical_json(&decoded), canonical_json(&raw));
    assert!(measurement_input(&freeze).is_err());
}

#[test]
fn f_f10_unknown_input_fields_are_not_legacy_fallback() {
    let mut raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/m5/f10-legacy-freeze.json")).unwrap();
    raw["measurement_input"] = serde_json::json!({"unknown":true});
    assert!(serde_json::from_value::<MeasurementFreezeRecord>(raw).is_err());
    assert!(
        serde_json::from_value::<MeasurementInputRecord>(serde_json::json!({"unknown":true}))
            .is_err()
    );
    assert_ne!(Digest::of(&"input-a"), Digest::of(&"input-b"));
}

// 固定取自 F10 前 4cd050c6 的 43 欄 decoder；與新型別共用底層欄位型別，未知鍵規則不變。
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::child_claim::ChildClaimAllowanceRecord;
use thala_domain::ids::BuildId;
use thala_domain::intervention::{CommandClassRecord, InterventionKind};
use thala_domain::measurement::{
    LaneKind, RouteVersionKind, StatDefinitionKind, SuspensionClockKind, WallClockPolicyKind,
};
use thala_domain::trial::TrialEnvelopeRecord;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyMeasurementFreezeRecord {
    pub freeze_digest: Digest,
    pub schema_version: u32,                                    // 1
    pub source_repo: String,     // m5-owner-1："hamanpaul/paulsha-thala"
    pub rc_build_id: BuildId,    // m5-owner-1：起算時的 RC build-id
    pub target_repo: String,     // 受管 repo 的 claims.repo 值
    pub trial_branch: String,    // 暫定 "m5-trial"：cohort 與 coverage claim 的唯一 target
    pub inject_branch: String,   // 暫定 "m5-inject"：fault_injection lane 的唯一 target；永不推送
    pub evidence_branch: String, // 暫定 "m5-evidence"：證據與簽註；永不成為任何 claim 的 target
    pub base_commit: String,     // 40 hex；= RC image label source_tree 的 commit
    pub issue_registry_digest: Digest, // docs/m5-exit/issues.json
    pub taxonomy_revision: String, // TAXONOMY_REVISION（§4.4）
    pub counted_kinds: Vec<InterventionKind>, // 必須等於 counted_intervention_kinds()
    pub min_cohort_items: u32,   // 8
    pub wall_limit_secs: u64,    // 172_800；一律以 raw_wall_secs 判定 Timeout
    pub wall_clock_policy: WallClockPolicyKind, // 只影響 adjusted_wall_secs
    pub suspension_clock: SuspensionClockKind, // 只扣 cause=EnvelopeTrialUsage，只影響 adjusted
    pub approval_wait_cap_secs: u64, // 43_200
    pub deduction_total_cap_secs: u64, // 86_400
    pub mean_intervention_max_milli: u32, // 1000
    pub zero_intervention_min_milli: u32, // 750
    pub cost_ratio_max_milli: u32, // 1500
    pub statistic: StatDefinitionKind, // NearestRank
    pub regression_window_secs: u64, // 604_800
    pub parallel_window_secs: u64, // 1800
    pub parallel_min_active_claims: u32, // 3
    pub parallel_gap_tolerance_secs: u64, // r2 暫定 300
    pub price_table_digest: Digest, // docs/m5-exit/price-table.json
    pub control_group_schema_revision: String, // "m5-control-1"
    pub size_rule_revision: String, // r2："m5-size-1"
    pub route_version: RouteVersionKind, // Full；NoCopilot 只在 owner 豁免時
    pub tier_set_revision: String, // r2：T1 前凍結的 tier 表
    pub tier_set_digest: Digest, // = Digest::of(CapabilityTierSetRecord.entries)
    pub command_map: Vec<CommandClassRecord>, // r2：ops 命令 → 候選介入種類
    pub envelope: TrialEnvelopeRecord, // §4.8
    pub lane_caps: BTreeMap<LaneKind, u32>, // 暫定 coverage 6、fault_injection 14
    pub skip_cap: u32,           // r2 暫定 1
    pub break_glass_readiness_threshold: u32, // 暫定 2
    pub rc_subset_fixtures: Vec<String>, // r2：hot upgrade 後必重跑的 F-RC1 子集 fixture ID
    pub follow_up_issue_authors: BTreeSet<String>, // r5：follow-up issue 的 user.login 白名單
    pub follow_up_check_max_age_secs: u64, // 暫定 86_400
    pub break_glass_event_gap_secs: u64, // 暫定 1_800
    pub child_allowance_cap: Option<ChildClaimAllowanceRecord>, // Q-F1：None＝不允許補
    pub judgment_outbound_revision: String, // "m5-outbound-1"
}

#[test]
fn f_f10_old_decoder_rejects_some_and_explicit_null() {
    let mut raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/m5/f10-legacy-freeze.json")).unwrap();
    serde_json::from_value::<LegacyMeasurementFreezeRecord>(raw.clone()).unwrap();
    for value in [
        serde_json::Value::Null,
        serde_json::to_value(thala_testkit::m5_input::anthropic_trial("claude-haiku-5-5")).unwrap(),
    ] {
        raw["measurement_input"] = value;
        let error =
            serde_json::from_value::<LegacyMeasurementFreezeRecord>(raw.clone()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown field `measurement_input`"),
            "{error}"
        );
    }
}

#[test]
fn f_f10_input_shape_and_all_roles_bind_digest() {
    let mut freeze: MeasurementFreezeRecord =
        serde_json::from_str(include_str!("fixtures/m5/f10-legacy-freeze.json")).unwrap();
    thala_testkit::m5_input::attach(
        &mut freeze,
        thala_testkit::m5_input::anthropic_trial("claude-haiku-5-5"),
    );
    let original = freeze.clone();
    for field in [
        "planners",
        "builders",
        "reviewers",
        "required_routes",
        "tier_set",
    ] {
        let mut raw = serde_json::to_value(&original).unwrap();
        if field == "tier_set" {
            raw["measurement_input"][field]["entries"][0]["evidence_revision"] =
                serde_json::json!("changed");
        } else {
            raw["measurement_input"][field][0]["model"] = serde_json::json!("changed");
        }
        let changed: MeasurementFreezeRecord = serde_json::from_value(raw).unwrap();
        assert!(measurement_input(&changed).is_err(), "{field}");
        assert_ne!(freeze_digest(&changed), original.freeze_digest);
    }
    let mut duplicate = original.measurement_input.clone().unwrap();
    duplicate.builders.push(duplicate.builders[0].clone());
    assert!(duplicate.validate().is_err());
    let mut missing_tier = original.measurement_input.clone().unwrap();
    missing_tier.tier_set.entries.pop();
    assert!(missing_tier.validate().is_err());
    let mut missing_required = original.measurement_input.clone().unwrap();
    missing_required.required_routes.pop();
    assert!(missing_required.validate().is_err());
    let mut no_headroom = original.measurement_input.unwrap();
    for entry in &mut no_headroom.tier_set.entries {
        entry.tier = thala_domain::capability::CapabilityTierKind::Tier1;
    }
    assert!(no_headroom.validate().is_err());
}
