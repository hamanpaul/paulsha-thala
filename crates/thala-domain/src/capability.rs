//! M5 capability tier、reviewer tier 規則與 JEV shadow 的領域型別（規格 §4.10、§4.11）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；選模接線歸 WP12、shadow 記錄與評估歸 WP14。

use crate::authorization::{AgentModel, IndependenceRequirement};
use crate::digest::Digest;
use crate::ids::{ClaimId, Seq};
use crate::job::JobRef;
use crate::judgment::{JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey};
use crate::judgment_provider::{JudgmentCallDeferralReason, JudgmentCallOutcomeKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 等級越大越強；比較用 derive(Ord)。封閉值域（S-26）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityTierKind {
    Tier1,
    Tier2,
    Tier3,
    Tier4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityEvidenceKind {
    OwnerAssignment,    // owner 直接指定（M5 起始值）
    PatchMud,           // L1307、L1499
    ModelTierMetrics,   // owner 的模型等級統計
    FirstReviewQuality, // §4.11 彙總（M5 只記錄，不自動改 tier；N3）
}

/// L1311：agent＋model 的 tier 必須帶 evidence source／revision。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCapabilityRecord {
    pub agent_model: AgentModel,
    pub tier: CapabilityTierKind,
    pub evidence_source: CapabilityEvidenceKind,
    pub evidence_revision: String, // 非空
}

/// daemon 設定中的 tier 表；Core 載入時以 revision＋body digest 寫入 capability_tier_sets。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityTierSetRecord {
    pub revision: String,
    pub entries: Vec<ModelCapabilityRecord>, // agent_model 不得重複
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerTierRuleKind {
    #[default]
    Disabled, // M4 相容；Local 部署預設
    ReviewerAboveBuilder, // 容器部署預設（Q-B5 (a)）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerTierVerdict {
    NotRequired, // rule=Disabled
    Satisfied {
        builder: CapabilityTierKind,
        reviewer: CapabilityTierKind,
    },
    ReviewerNotHigher {
        builder: CapabilityTierKind,
        reviewer: CapabilityTierKind,
    },
    TierUnknown {
        agent_model: AgentModel,
    }, // 任一方不在表內（fail-closed）
}

/// 寫進 FallbackTrace.tier（job_selection_traces.trace_json；不需新表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierSelectionTrace {
    pub tier_set_revision: String,
    pub rule: ReviewerTierRuleKind,
    pub builder: Option<AgentModel>,
    pub verdict_per_candidate: Vec<(AgentModel, ReviewerTierVerdict)>,
    pub downgraded_from: Option<AgentModel>, // builder 選擇時為保留 reviewer 空間而跳過的較高 builder
}

pub fn tier_of(set: &CapabilityTierSetRecord, model: &AgentModel) -> Option<CapabilityTierKind> {
    set.entries
        .iter()
        .find(|entry| &entry.agent_model == model)
        .map(|entry| entry.tier)
}

/// reviewer 候選是否合格：rule=ReviewerAboveBuilder 時必須 reviewer tier 嚴格大於 builder tier。
pub fn reviewer_tier_verdict(
    rule: ReviewerTierRuleKind,
    set: Option<&CapabilityTierSetRecord>,
    builder: &AgentModel,
    reviewer: &AgentModel,
) -> ReviewerTierVerdict {
    if rule == ReviewerTierRuleKind::Disabled {
        return ReviewerTierVerdict::NotRequired;
    }
    let unknown = |agent_model: &AgentModel| ReviewerTierVerdict::TierUnknown {
        agent_model: agent_model.clone(),
    };
    let Some(set) = set else {
        return unknown(builder);
    };
    let Some(builder_tier) = tier_of(set, builder) else {
        return unknown(builder);
    };
    let Some(reviewer_tier) = tier_of(set, reviewer) else {
        return unknown(reviewer);
    };
    if reviewer_tier > builder_tier {
        ReviewerTierVerdict::Satisfied {
            builder: builder_tier,
            reviewer: reviewer_tier,
        }
    } else {
        ReviewerTierVerdict::ReviewerNotHigher {
            builder: builder_tier,
            reviewer: reviewer_tier,
        }
    }
}

/// builder 候選是否保留 reviewer 空間：reviewer_candidates（呼叫端已依授權、獨立性與可用性篩過）中
/// 存在 tier 嚴格更高者。
pub fn builder_keeps_reviewer_headroom(
    rule: ReviewerTierRuleKind,
    set: Option<&CapabilityTierSetRecord>,
    builder: &AgentModel,
    reviewer_candidates: &[AgentModel],
) -> bool {
    rule == ReviewerTierRuleKind::Disabled
        || reviewer_candidates.iter().any(|reviewer| {
            matches!(
                reviewer_tier_verdict(rule, set, builder, reviewer),
                ReviewerTierVerdict::Satisfied { .. }
            )
        })
}

/// r2（finding 20）：preflight 用；回傳找不到任何 tier 嚴格更高、獨立性允許的 reviewer 的 builder（空＝覆蓋完整）。
pub fn tier_coverage_gaps(
    rule: ReviewerTierRuleKind,
    set: &CapabilityTierSetRecord,
    builders: &[AgentModel],
    reviewers: &[AgentModel],
    independence: &IndependenceRequirement,
) -> Vec<AgentModel> {
    if rule == ReviewerTierRuleKind::Disabled {
        return Vec::new();
    }
    let independent = |builder: &AgentModel, reviewer: &AgentModel| match independence {
        IndependenceRequirement::None => true,
        IndependenceRequirement::DifferentAgentModel => builder != reviewer,
        IndependenceRequirement::DifferentHarness => builder.harness != reviewer.harness,
    };
    builders
        .iter()
        .filter(|builder| {
            let eligible: Vec<_> = reviewers
                .iter()
                .filter(|reviewer| independent(builder, reviewer))
                .cloned()
                .collect();
            !builder_keeps_reviewer_headroom(rule, Some(set), builder, &eligible)
        })
        .cloned()
        .collect()
}

/// 決策點輸入快照：daemon 在派工／harvest 交易 commit 之後另開交易寫入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowInputRecord {
    pub id: String, // "shadow-<seq>"
    pub claim: ClaimId,
    pub job: Option<JobRef>,
    pub request: JudgmentRequest,
    pub request_digest: Digest,          // Digest::of(request)
    pub actual: serde_json::Value,       // 確定性規則的實際選擇
    pub feature_schema_revision: String, // L1297 qualification key 的 schema 部分
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r4：daemon shadow worker 經 JudgmentProviderPort 取得的結果；每個 (shadow, provider) 恰一列、綁最後一次嘗試。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowResultRecord {
    pub shadow: String,
    pub provider_id: String,         // r4
    pub final_call: String,          // r4：judgment_provider_calls.call_id
    pub requested: QualificationKey, // judgment.rs:27
    pub reply: JudgmentReply,        // Answer{value, qualification}／Unavailable／NotQualified
    pub agrees: Option<bool>,        // 由 shadow_agreement 計算；非 Answer 必為 None
    pub evaluated_unix: u64,
    pub recorded_seq: Seq, // r4：原 imported_seq
}

/// X8 稽核輸出：覆蓋率、一致率、無法比較數；不含任何「採用」欄位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowAuditView {
    pub point: JudgmentPoint,
    pub decisions_total: u32,
    pub inputs_recorded: u32,
    pub missing_inputs: u32,
    pub results_recorded: u32, // r4：原 results_imported
    pub agreements: u32,
    pub disagreements: u32,
    pub unavailable: u32,
    pub missing_results: BTreeMap<JudgmentCallOutcomeKind, u32>, // r4：無 Answer 結果的輸入依最終 outcome 計數
    pub pending_results: u32, // r4：尚未收斂的輸入數（T4 收斂後必為 0）
    pub pending_by_deferral: BTreeMap<JudgmentCallDeferralReason, u32>, // r5：未收斂輸入依當下延後原因計數
    pub inputs_dropped: u32, // r5：Core→worker 佇列滿或寫入失敗而遺失的輸入
    pub expired_by_deferral: BTreeMap<JudgmentCallDeferralReason, u32>, // r5：Expired 結果依最後延後原因計數
    pub provider_calls: u32,       // r4；r5：只計連網嘗試（attempt ≥ 1）
    pub provider_cost_micros: u64, // r4
    pub qualification_keys: Vec<QualificationKey>,
}

/// shadow 四個決策點的一致判定（Thala 自行計算，provider 的「一致」宣告被忽略；I-SH4）。
pub fn shadow_agreement(
    point: JudgmentPoint,
    actual: &serde_json::Value,
    answer: &serde_json::Value,
) -> Option<bool> {
    match point {
        JudgmentPoint::SizingAndUsageForecast
        | JudgmentPoint::AgentModelSelection
        | JudgmentPoint::CostControlOptionEvaluation
        | JudgmentPoint::ModelCapabilityEvidence => Some(actual == answer),
        JudgmentPoint::ClaimOrSkip
        | JudgmentPoint::TaskTypeAndDefaultWorkflow
        | JudgmentPoint::ReviewFindingClassification
        | JudgmentPoint::FailureClassification
        | JudgmentPoint::PrCommentBlocking
        | JudgmentPoint::ConflictResolutionScope => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.into(),
            model: model.into(),
        }
    }

    fn set() -> CapabilityTierSetRecord {
        let entry = |agent_model, tier| ModelCapabilityRecord {
            agent_model,
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "m5-owner-tier-draft".into(),
        };
        CapabilityTierSetRecord {
            revision: "m5-owner-tier-draft".into(),
            entries: vec![
                entry(
                    model("claude", "claude-haiku-5-5"),
                    CapabilityTierKind::Tier1,
                ),
                entry(model("pi", "claude-haiku-5-5"), CapabilityTierKind::Tier1),
                entry(model("pi", "gemini-4-argon"), CapabilityTierKind::Tier2),
                entry(
                    model("copilot", "mai-code-1.1-flash"),
                    CapabilityTierKind::Tier3,
                ),
            ],
        }
    }

    #[test]
    fn s16_reviewer_must_be_strictly_higher_tier() {
        let set = set();
        let rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        let builder = model("claude", "claude-haiku-5-5");
        assert_eq!(tier_of(&set, &builder), Some(CapabilityTierKind::Tier1));
        assert_eq!(
            reviewer_tier_verdict(rule, Some(&set), &builder, &model("pi", "claude-haiku-5-5")),
            ReviewerTierVerdict::ReviewerNotHigher {
                builder: CapabilityTierKind::Tier1,
                reviewer: CapabilityTierKind::Tier1,
            }
        );
        assert_eq!(
            reviewer_tier_verdict(rule, Some(&set), &builder, &model("pi", "gemini-4-argon")),
            ReviewerTierVerdict::Satisfied {
                builder: CapabilityTierKind::Tier1,
                reviewer: CapabilityTierKind::Tier2,
            }
        );
        assert_eq!(
            reviewer_tier_verdict(
                ReviewerTierRuleKind::Disabled,
                Some(&set),
                &builder,
                &builder
            ),
            ReviewerTierVerdict::NotRequired
        );
        assert!(builder_keeps_reviewer_headroom(
            rule,
            Some(&set),
            &builder,
            &[
                model("pi", "claude-haiku-5-5"),
                model("pi", "gemini-4-argon")
            ]
        ));
        assert!(!builder_keeps_reviewer_headroom(
            rule,
            Some(&set),
            &builder,
            &[model("pi", "claude-haiku-5-5")]
        ));
        assert!(builder_keeps_reviewer_headroom(
            ReviewerTierRuleKind::Disabled,
            None,
            &builder,
            &[]
        ));
    }

    #[test]
    fn s16_unknown_tier_blocks_with_no_eligible_agent_model() {
        let set = set();
        let rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        let builder = model("claude", "claude-haiku-5-5");
        let unknown = model("codex", "gpt-6-astra");
        assert_eq!(
            reviewer_tier_verdict(rule, Some(&set), &builder, &unknown),
            ReviewerTierVerdict::TierUnknown {
                agent_model: unknown.clone()
            }
        );
        assert_eq!(
            reviewer_tier_verdict(rule, Some(&set), &unknown, &builder),
            ReviewerTierVerdict::TierUnknown {
                agent_model: unknown.clone()
            }
        );
        assert_eq!(
            reviewer_tier_verdict(rule, None, &builder, &model("pi", "gemini-4-argon")),
            ReviewerTierVerdict::TierUnknown {
                agent_model: builder.clone()
            },
            "從未載入 tier 表＝全部未知"
        );
        assert!(!builder_keeps_reviewer_headroom(
            rule,
            Some(&set),
            &builder,
            &[unknown]
        ));
    }

    #[test]
    fn tier_coverage_gaps_respects_independence() {
        let set = set();
        let rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        let builders = vec![
            model("claude", "claude-haiku-5-5"),
            model("pi", "gemini-4-argon"),
        ];
        let reviewers = vec![
            model("pi", "gemini-4-argon"),
            model("copilot", "mai-code-1.1-flash"),
        ];
        assert!(tier_coverage_gaps(
            rule,
            &set,
            &builders,
            &reviewers,
            &IndependenceRequirement::None
        )
        .is_empty());
        let no_copilot = vec![model("pi", "gemini-4-argon")];
        assert_eq!(
            tier_coverage_gaps(
                rule,
                &set,
                &builders,
                &no_copilot,
                &IndependenceRequirement::None
            ),
            vec![model("pi", "gemini-4-argon")]
        );
        let pi_builder = vec![model("pi", "claude-haiku-5-5")];
        assert_eq!(
            tier_coverage_gaps(
                rule,
                &set,
                &pi_builder,
                &no_copilot,
                &IndependenceRequirement::DifferentHarness
            ),
            pi_builder
        );
        assert!(tier_coverage_gaps(
            ReviewerTierRuleKind::Disabled,
            &set,
            &pi_builder,
            &[],
            &IndependenceRequirement::None
        )
        .is_empty());
    }

    #[test]
    fn shadow_agreement_only_for_shadow_points() {
        let a = serde_json::json!({"model": "x"});
        let b = serde_json::json!({"model": "y"});
        for point in [
            JudgmentPoint::SizingAndUsageForecast,
            JudgmentPoint::AgentModelSelection,
            JudgmentPoint::CostControlOptionEvaluation,
            JudgmentPoint::ModelCapabilityEvidence,
        ] {
            assert_eq!(shadow_agreement(point, &a, &a), Some(true));
            assert_eq!(shadow_agreement(point, &a, &b), Some(false));
        }
        assert_eq!(shadow_agreement(JudgmentPoint::ClaimOrSkip, &a, &a), None);
    }
}
