//! 純讀取投影：畫面 actions 與 workflow 進度，不新增或持久化狀態。

use crate::authorization::IndependenceRequirement;
use crate::candidate::CandidateOrigin;
use crate::evidence::{Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict};
use crate::facts::ClaimFacts;
use crate::ids::CandidateId;
use crate::ids::NonEmptyString;
use crate::next_step::{
    self, BlockedReason, CriterionVerdict, GitOperationIntent, NextAction, NextStep, Question,
    WaitingCondition,
};
use crate::workflow::{KindParams, Workflow, WorkflowKind};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NextStepView {
    pub actions: Vec<String>,
}

pub type RequestedAction = Result<Box<NextAction>, NonEmptyString>;

pub fn independent_review_count(
    evidence: &[Evidence],
    requirement: IndependenceRequirement,
) -> usize {
    let mut jobs = std::collections::BTreeSet::new();
    let mut models = std::collections::BTreeSet::new();
    let mut harnesses = std::collections::BTreeSet::new();
    for item in evidence.iter().filter(|item| {
        item.accepted
            && matches!(item.producer, EvidenceProducer::Reviewer { .. })
            && matches!(item.verdict, EvidenceVerdict::Pass)
    }) {
        match requirement {
            IndependenceRequirement::None => {
                jobs.insert(item.origin.clone());
            }
            IndependenceRequirement::DifferentAgentModel => {
                models.insert(item.provenance.agent_model.clone());
            }
            IndependenceRequirement::DifferentHarness => {
                harnesses.insert(item.provenance.agent_model.harness.clone());
            }
        }
    }
    match requirement {
        IndependenceRequirement::None => jobs.len(),
        IndependenceRequirement::DifferentAgentModel => models.len(),
        IndependenceRequirement::DifferentHarness => harnesses.len(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    NotAdmitted,
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAdmitted => formatter.write_str("requested action is not admitted"),
        }
    }
}

impl std::error::Error for AdmissionError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowProgress {
    Children {
        done: usize,
        total: usize,
    },
    Producers {
        done: usize,
        total: usize,
    },
    Reviews {
        satisfied: usize,
        required: usize,
    },
    Candidates {
        count: usize,
        selected: Option<CandidateId>,
    },
    Comparisons {
        done: usize,
        required: usize,
    },
    Criteria {
        satisfied: usize,
        total: usize,
    },
}

pub fn next_step_view(step: &NextStep) -> NextStepView {
    NextStepView {
        actions: step.actions().iter().map(action_label).collect(),
    }
}

pub fn admit(step: &NextStep, requested: &RequestedAction) -> Result<(), AdmissionError> {
    match requested {
        Err(_reject_reason) => Ok(()),
        Ok(action) if step.actions().contains(action.as_ref()) => Ok(()),
        Ok(_) => Err(AdmissionError::NotAdmitted),
    }
}

pub fn workflow_progress(workflow: &Workflow, facts: &ClaimFacts) -> WorkflowProgress {
    match workflow.kind {
        WorkflowKind::ClassifyChildren => {
            let done = facts
                .children
                .iter()
                .filter(|child| child.closure.is_some())
                .count();
            WorkflowProgress::Children {
                done,
                total: workflow.children.len(),
            }
        }
        WorkflowKind::MultiProducerIntegrate => {
            let done = workflow
                .producers
                .iter()
                .filter(|producer| producer_complete(&producer.name, producer.output, facts))
                .count();
            WorkflowProgress::Producers {
                done,
                total: workflow.producers.len(),
            }
        }
        WorkflowKind::CrossValidation => {
            let required = match workflow.params {
                KindParams::CrossValidation {
                    required_independent_reviews,
                    ..
                } => usize::from(required_independent_reviews),
                _ => 0,
            };
            let independence = match workflow.params {
                KindParams::CrossValidation { independence, .. } => independence,
                _ => IndependenceRequirement::None,
            };
            WorkflowProgress::Reviews {
                satisfied: next_step::reviewer_pass_count(facts, independence).min(required),
                required,
            }
        }
        WorkflowKind::GenerateSelect => {
            let count = next_step::current_candidate_ids_from_facts(facts).len();
            // DecisionKind has no candidate-selection decision shape yet; do not confuse a
            // final approval with selection.
            WorkflowProgress::Candidates {
                count,
                selected: None,
            }
        }
        WorkflowKind::SatisfyUntilDone => {
            let evaluations = next_step::evaluate_criteria_for_progress(facts);
            let satisfied = evaluations
                .iter()
                .filter(|evaluation| {
                    matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })
                })
                .count();
            let total = facts.spec.acceptance_criteria.len();
            WorkflowProgress::Criteria { satisfied, total }
        }
        WorkflowKind::CompareTournament => {
            let count = next_step::current_candidate_ids_from_facts(facts).len();
            let required = match workflow.params {
                KindParams::CompareTournament { comparisons } => match comparisons {
                    crate::workflow::ComparisonSchedule::RoundRobin => {
                        count.saturating_mul(count.saturating_sub(1)) / 2
                    }
                    crate::workflow::ComparisonSchedule::SingleElimination => {
                        count.saturating_sub(1)
                    }
                },
                _ => 0,
            };
            // EvidenceSubject has no comparison-pair identity, so unrelated review evidence
            // cannot safely be counted as tournament comparisons.
            let done = 0;
            WorkflowProgress::Comparisons { done, required }
        }
    }
}

fn producer_complete(
    name: &str,
    output: crate::workflow::ProducerOutput,
    facts: &ClaimFacts,
) -> bool {
    let Some(stage) = facts.plan.as_ref().and_then(|plan| {
        plan.stages
            .iter()
            .find(|stage| stage.id == crate::ids::StageId::from(name))
    }) else {
        return false;
    };
    match output {
        crate::workflow::ProducerOutput::Plan => {
            stage.outputs.contains(&crate::plan::StageOutput::Plan)
        }
        crate::workflow::ProducerOutput::Candidate => facts.candidates.iter().any(|candidate| {
            candidate.accepted.is_some()
                && candidate.spec_version == facts.spec.version
                && facts.jobs.iter().any(|job| {
                    job.stage == stage.id
                        && matches!(
                            &candidate.lineage.origin,
                            CandidateOrigin::JobOutput(origin) if origin == &job.r#ref
                        )
                })
        }),
        crate::workflow::ProducerOutput::Review => {
            if !stage.outputs.iter().any(|output| {
                matches!(
                    output,
                    crate::plan::StageOutput::Review | crate::plan::StageOutput::Evidence { .. }
                )
            }) {
                return false;
            }
            let Some(source) = next_step::current_source_from_facts(facts) else {
                return false;
            };
            facts.evidence.iter().any(|evidence| {
                evidence.accepted
                    && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                    && evidence.subject == EvidenceSubject::Candidate(source.clone())
                    && matches!(evidence.verdict, EvidenceVerdict::Pass)
                    && facts.workflow.bindings.iter().any(|binding| {
                        binding.from == crate::workflow::BindingSource::Producer(name.to_owned())
                            && binding
                                .satisfies
                                .iter()
                                .any(|criterion| evidence.criteria.contains(criterion))
                    })
                    && facts
                        .jobs
                        .iter()
                        .any(|job| job.r#ref == evidence.origin && job.stage == stage.id)
            })
        }
    }
}

fn action_label(action: &NextAction) -> String {
    match action {
        NextAction::ReadyJob(job) => format!("啟動 job {}", job.stage),
        NextAction::Waiting(condition) => match condition {
            WaitingCondition::RateLimitRetryAfter { subscription, .. } => {
                format!("等待訂閱 {subscription} 的速率限制重置")
            }
            WaitingCondition::WindowReset { subscription } => {
                format!("等待訂閱 {subscription} 的視窗重置")
            }
            WaitingCondition::WeeklyReset { subscription } => {
                format!("等待訂閱 {subscription} 的週額度重置")
            }
            WaitingCondition::MergeQueueTurn { .. } => "等待 merge queue 輪次".into(),
            WaitingCondition::ChildClaims(_) => "等待子 claim 完成".into(),
            WaitingCondition::GitOperationPending(_) => "等待 git 操作結果".into(),
            WaitingCondition::RunningJob(_) => "等待執行中的 job".into(),
            WaitingCondition::ExternalSnapshot(_) => "等待外部 snapshot".into(),
            WaitingCondition::AgentCapacity => "等待 agent 容量".into(),
            WaitingCondition::WorkspaceCapacity => "等待 workspace 容量".into(),
        },
        NextAction::Blocked { reason } => format!("目前受阻：{}", blocked_label(reason)),
        NextAction::AskMainAgent(question) => question_label(question),
        NextAction::GitOperation(intent) => git_intent_label(intent),
    }
}

fn blocked_label(reason: &BlockedReason) -> String {
    match reason {
        BlockedReason::SpecContradiction(_) => "spec 定義需要釐清".into(),
        BlockedReason::DefinitionUnresolved(_) => "spec 定義尚未解決".into(),
        BlockedReason::JobRecoveryBlocked(_) => "job recovery 受阻".into(),
        BlockedReason::InputManifestUnavailable => "job 輸入資料不可用".into(),
        BlockedReason::AdversarialReviewExhausted { rounds } => {
            format!("對抗審查已達 {rounds} 輪上限")
        }
        BlockedReason::RetryExhausted(stage) => format!("job {} 已達重試上限", stage),
        BlockedReason::AuthorizationInsufficient(_) => "授權不足".into(),
        BlockedReason::NoEligibleAgentModel => "沒有可用的 agent model".into(),
        BlockedReason::BudgetExhausted(_) => "budget 不足".into(),
        BlockedReason::MergeResultMismatch(_) => "merge 結果與預期不符".into(),
        BlockedReason::RequiredSkillInvalid { name } => format!("必要 skill {name} 無效"),
        BlockedReason::RequiredSkillMissing { name } => format!("缺少必要 skill {name}"),
        BlockedReason::NoLegalPath { .. } => "目前找不到合法的下一步".into(),
    }
}

pub fn question_label(question: &Question) -> String {
    match question {
        Question::ApproveSpecChange { .. } => "請主 agent 核准 spec 變更".into(),
        Question::ResolveBlocked(reason) => {
            format!("請主 agent 處理阻塞：{}", blocked_label(reason))
        }
        Question::FinalApproval(id) => format!("請主 agent 核准 ship candidate {id}"),
        Question::ConflictScopeNeedsApproval(id) => format!("請主 agent 核准衝突範圍 {id}"),
        Question::RejectOrAdjustAuthorization(kind) => {
            format!(
                "請主 agent 拒絕或調整 git 操作授權：{}",
                git_kind_label(*kind)
            )
        }
        Question::JudgmentFallback(_) => "請主 agent 決定判斷結果".into(),
        Question::ApproveChildClaim(name) => format!("請主 agent 核准子 claim {name}"),
        Question::ApproveGateChange { .. } => "請主 agent 核准 gate 變更".into(),
        Question::SelectCandidate { .. } => "請主 agent 選擇 candidate".into(),
        Question::FindingDisposition { finding, .. } => {
            format!("請主 agent 決定發現事項 {finding} 的處置")
        }
    }
}

pub fn git_intent_label(intent: &GitOperationIntent) -> String {
    match intent {
        GitOperationIntent::FormShipCandidate { .. } => "建立 ship candidate".into(),
        GitOperationIntent::Merge(_) => "合併 ship candidate".into(),
        GitOperationIntent::CreatePullRequest { .. } => "建立 pull request".into(),
        GitOperationIntent::CreateCandidateRef => "建立 candidate ref".into(),
        GitOperationIntent::RecycleCandidateRef => "回收 candidate ref".into(),
        GitOperationIntent::DeleteBranch => "刪除 branch".into(),
        GitOperationIntent::CloseIssue => "關閉 issue".into(),
        GitOperationIntent::Archive => "封存 claim".into(),
        GitOperationIntent::Resync { .. } => "git 操作：sync candidate 到新 target".into(),
    }
}

pub fn diagnostic_label(diagnostic: &next_step::Diagnostic) -> String {
    match diagnostic {
        next_step::Diagnostic::NonApplicableEvidence { .. } => "evidence 不適用".into(),
        next_step::Diagnostic::ResourcePolicy(message) => message.clone(),
        next_step::Diagnostic::DefinitionLowConfidence(_) => "spec 定義信心不足".into(),
        next_step::Diagnostic::HistoryOnlyResult(_, _) => "job 結果僅保留歷史".into(),
        next_step::Diagnostic::GateImplementationTouched { .. } => {
            "candidate 修改了 gate 實作路徑".into()
        }
        next_step::Diagnostic::SelectionCriterionUnmapped { .. } => {
            "selection 準則對不到 spec 驗收標準".into()
        }
    }
}

pub fn ship_blocker_label(blocker: &crate::ship_candidate::ShipBlocker) -> String {
    use crate::ship_candidate::ShipBlocker;
    match blocker {
        ShipBlocker::ShipGateNotPassed(_) => "ship gate 尚未通過".into(),
        ShipBlocker::SelectionMissing => "尚無 candidate 選擇".into(),
        ShipBlocker::CriterionNotSatisfied(_) => "驗收標準尚未滿足".into(),
        ShipBlocker::IntegrationEvidenceMissing(_) => "缺少 integration gate evidence".into(),
        ShipBlocker::IntegrationEvidenceFailed(_) => "integration gate 未通過".into(),
        ShipBlocker::IntegrationEvidenceNotApplicable(_) => "integration evidence 不適用".into(),
        ShipBlocker::SourceCandidateMissing => "缺少 source candidate".into(),
        ShipBlocker::ApprovalMissing => "缺少 final approval".into(),
        ShipBlocker::ApprovalNeedsRenewal(_) => "final approval 需要更新".into(),
        ShipBlocker::NotQueueHead => "claim 尚未輪到 merge queue".into(),
        ShipBlocker::TargetMoved { .. } => "target 已移動".into(),
        ShipBlocker::Conflict => "merge 發生衝突".into(),
    }
}

fn git_kind_label(kind: crate::git_operation::GitOperationKind) -> &'static str {
    match kind {
        crate::git_operation::GitOperationKind::FormShipCandidate => "建立 ship candidate",
        crate::git_operation::GitOperationKind::CreatePullRequest => "建立 pull request",
        crate::git_operation::GitOperationKind::Merge => "合併",
        crate::git_operation::GitOperationKind::CloseIssue => "關閉 issue",
        crate::git_operation::GitOperationKind::Archive => "封存",
        crate::git_operation::GitOperationKind::CreateCandidateRef => "建立 candidate ref",
        crate::git_operation::GitOperationKind::RecycleCandidateRef => "回收 candidate ref",
        crate::git_operation::GitOperationKind::DeleteBranch => "刪除 branch",
        crate::git_operation::GitOperationKind::Resync => "sync candidate 到新 target",
    }
}
