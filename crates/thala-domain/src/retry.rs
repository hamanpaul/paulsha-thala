//! 重試用完後由主 agent 決定下一步（#36、#60）。
//!
//! 決定沿用 `DecisionKind::BlockedResolved` 保存，以 `reason_resolved` 的前綴區分，不新增 decision
//! 種類，也不需要更新 schema。舊版讀到時只當成一般解除紀錄。

use serde::{Deserialize, Serialize};

use crate::authorization::AgentModel;
use crate::child_claim::effective_authorization;
use crate::decision::{AnswerError, DecisionKind};
use crate::facts::ClaimFacts;
use crate::ids::StageId;
use crate::next_step;

const PREFIX: &str = "retry_granted:";
/// 一次最多再給的次數，避免誤填成沒有上限。
pub const MAX_ADDITIONAL: u32 = 20;

/// 主 agent 的回答。欄位拼錯時必須拒絕，否則會被當成沒有指定模型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryAnswerRecord {
    pub additional: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<AgentModel>,
}

/// `until` 是該 stage 的累計上限，重送同一決定不會疊加。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryGrantRecord {
    pub stage: StageId,
    pub until: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<AgentModel>,
}

pub(crate) fn is_grant(kind: &DecisionKind) -> bool {
    matches!(kind, DecisionKind::BlockedResolved { reason_resolved } if reason_resolved.starts_with(PREFIX))
}

fn grants<'a>(
    facts: &'a ClaimFacts,
    stage: &'a StageId,
) -> impl Iterator<Item = RetryGrantRecord> + 'a {
    facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter_map(|decision| match &decision.kind {
            DecisionKind::BlockedResolved { reason_resolved } => {
                serde_json::from_str::<RetryGrantRecord>(reason_resolved.strip_prefix(PREFIX)?).ok()
            }
            _ => None,
        })
        .filter(move |grant| &grant.stage == stage)
}

/// 該 stage 目前的重試上限：授權上限與歷次決定取最大值。
pub fn limit(facts: &ClaimFacts, stage: &StageId) -> u32 {
    grants(facts, stage)
        .map(|grant| grant.until)
        .fold(effective_authorization(facts).retry_limit, u32::max)
}

/// 主 agent 為該 stage 指定的模型。已移出授權名單時不再套用。
pub fn model(facts: &ClaimFacts, stage: &StageId) -> Option<AgentModel> {
    let last = grants(facts, stage).max_by_key(|grant| grant.until)?;
    last.agent_model.filter(|model| {
        effective_authorization(facts)
            .allowed_agent_models
            .contains(model)
    })
}

/// 已計入上限的次數。規劃 stage 另計未通過審查的 plan。
pub fn used(facts: &ClaimFacts, stage: &StageId) -> u32 {
    let retries = next_step::reconcile_from_facts(facts)
        .retry_counts
        .get(stage)
        .copied()
        .unwrap_or(0);
    retries.saturating_add(next_step::plan_review::failed_outputs(facts, stage))
}

pub(crate) fn grant(
    facts: &ClaimFacts,
    stage: &StageId,
    answer: &RetryAnswerRecord,
) -> Result<DecisionKind, AnswerError> {
    let current = limit(facts, stage);
    let used = used(facts, stage);
    // 問題顯示後可能已由新版授權解除，不可再疊加次數。
    if used < current {
        return Err(AnswerError::AnswerNotApplicable);
    }
    if !(1..=MAX_ADDITIONAL).contains(&answer.additional) {
        return Err(AnswerError::RetryCountOutOfRange);
    }
    if answer
        .agent_model
        .as_ref()
        .is_some_and(|model| !next_step::retry_models(facts, stage).contains(model))
    {
        return Err(AnswerError::ModelNotAllowed);
    }
    let record = RetryGrantRecord {
        stage: stage.clone(),
        until: used.saturating_add(answer.additional),
        // 沒有指定時沿用先前選的模型，不可換回原本一直失敗的那個。
        agent_model: answer.agent_model.clone().or_else(|| model(facts, stage)),
    };
    let json = serde_json::to_string(&record).map_err(|_| AnswerError::AnswerNotApplicable)?;
    Ok(DecisionKind::BlockedResolved {
        reason_resolved: format!("{PREFIX}{json}"),
    })
}
