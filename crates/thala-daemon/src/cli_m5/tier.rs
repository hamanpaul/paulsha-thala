//! M5 tier 選模判定顯示（規格 §10.2 第 3 點「`thala inspect` 顯示」、F-TIER5）。
//!
//! 把寫進 `FallbackTrace.tier` 的 `TierSelectionTrace` 轉成人可讀的行。
//! `None`（rule=Disabled 或從未選擇）時回傳空集合，讓輸出與 M4 逐字相同。

use thala_domain::authorization::AgentModel;
use thala_domain::capability::{ReviewerTierRuleKind, ReviewerTierVerdict, TierSelectionTrace};

/// 把一個 `TierSelectionTrace` 轉成顯示行；`None` 回空。
pub(crate) fn tier_trace_lines(trace: Option<&TierSelectionTrace>) -> Vec<String> {
    let Some(trace) = trace else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    lines.push(header_line(&trace.tier_set_revision, trace.rule));
    if let Some(builder) = &trace.builder {
        lines.push(builder_line(builder));
    }
    for (model, verdict) in &trace.verdict_per_candidate {
        lines.push(verdict_line(model, verdict));
    }
    if let Some(downgraded) = &trace.downgraded_from {
        lines.push(downgrade_line(downgraded));
    }
    lines
}

/// 第一行：revision 為空寫「tier 表未載入」，否則附規則標籤。
fn header_line(revision: &str, rule: ReviewerTierRuleKind) -> String {
    if revision.is_empty() {
        return "tier 表未載入".to_owned();
    }
    format!("tier 表 {revision}（規則 {}）", rule_label(rule))
}

fn rule_label(rule: ReviewerTierRuleKind) -> String {
    match rule {
        ReviewerTierRuleKind::ReviewerAboveBuilder => "reviewer_above_builder".to_owned(),
        ReviewerTierRuleKind::Disabled => "disabled".to_owned(),
    }
}

fn builder_line(model: &AgentModel) -> String {
    format!("builder {}/{}", model.harness, model.model)
}

fn verdict_line(model: &AgentModel, verdict: &ReviewerTierVerdict) -> String {
    match verdict {
        ReviewerTierVerdict::NotRequired => format!("{}/{}：不需要", model.harness, model.model),
        ReviewerTierVerdict::Satisfied { builder, reviewer } => format!(
            "tier {}/{}：合格 {:?}>{:?}",
            model.harness, model.model, reviewer, builder
        ),
        ReviewerTierVerdict::ReviewerNotHigher { builder, reviewer } => format!(
            "{}/{}：未高於 builder {:?}≤{:?}",
            model.harness, model.model, builder, reviewer
        ),
        ReviewerTierVerdict::TierUnknown { agent_model } => {
            format!("tier 未知 {}/{}", agent_model.harness, agent_model.model)
        }
    }
}

fn downgrade_line(model: &AgentModel) -> String {
    format!(
        "降級：跳過 {}/{}（無更高 tier 的可用 reviewer）",
        model.harness, model.model
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::capability::CapabilityTierKind;

    fn model(harness: &str, name: &str) -> AgentModel {
        AgentModel {
            harness: harness.into(),
            model: name.into(),
        }
    }

    #[test]
    fn m5_tier_trace_lines_empty_when_absent() {
        assert!(tier_trace_lines(None).is_empty());
    }

    #[test]
    fn m5_tier_trace_lines_show_verdicts_and_downgrade() {
        let trace = TierSelectionTrace {
            tier_set_revision: "m5-owner-63".to_owned(),
            rule: ReviewerTierRuleKind::ReviewerAboveBuilder,
            builder: Some(model("pi", "gemini-4-argon")),
            verdict_per_candidate: vec![
                (
                    model("pi", "gemini-4-argon"),
                    ReviewerTierVerdict::Satisfied {
                        builder: CapabilityTierKind::Tier1,
                        reviewer: CapabilityTierKind::Tier2,
                    },
                ),
                (
                    model("claude", "claude-haiku-5-5"),
                    ReviewerTierVerdict::ReviewerNotHigher {
                        builder: CapabilityTierKind::Tier1,
                        reviewer: CapabilityTierKind::Tier1,
                    },
                ),
                (
                    model("codex", "gpt-6-luna"),
                    ReviewerTierVerdict::TierUnknown {
                        agent_model: model("codex", "gpt-6-luna"),
                    },
                ),
                (model("pi", "model"), ReviewerTierVerdict::NotRequired),
            ],
            downgraded_from: Some(model("pi", "gemini-4-argon")),
        };
        let lines = tier_trace_lines(Some(&trace));
        let expected = vec![
            "tier 表 m5-owner-63（規則 reviewer_above_builder）".to_owned(),
            "builder pi/gemini-4-argon".to_owned(),
            "tier pi/gemini-4-argon：合格 Tier2>Tier1".to_owned(),
            "claude/claude-haiku-5-5：未高於 builder Tier1≤Tier1".to_owned(),
            "tier 未知 codex/gpt-6-luna".to_owned(),
            "pi/model：不需要".to_owned(),
            "降級：跳過 pi/gemini-4-argon（無更高 tier 的可用 reviewer）".to_owned(),
        ];
        assert_eq!(lines, expected, "{lines:?}");
    }

    #[test]
    fn m5_tier_trace_lines_empty_revision_reports_not_loaded() {
        let trace = TierSelectionTrace {
            tier_set_revision: String::new(),
            rule: ReviewerTierRuleKind::ReviewerAboveBuilder,
            builder: None,
            verdict_per_candidate: Vec::new(),
            downgraded_from: None,
        };
        let lines = tier_trace_lines(Some(&trace));
        assert_eq!(lines, vec!["tier 表未載入".to_owned()]);
    }
}
