//! 純讀取投影：畫面 actions 與 workflow 進度，不新增或持久化狀態。

use crate::agent::DiscoveryRecord;
use crate::authorization::{AgentModel, Authorization, IndependenceRequirement};
use crate::budget::Budget;
use crate::closure::Closure;
use crate::digest::Digest;
use crate::evidence::{Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict};
use crate::facts::ClaimFacts;
use crate::ids::{
    BranchName, CandidateId, ClaimId, DomainError, EvidenceId, NonEmptyString, RepoId, Seq,
};
use crate::job::{Job, JobIsolation, JobRef, JobResult, LaunchRefusal, RuntimeRecord};
use crate::next_step::{
    self, BlockedReason, CriterionVerdict, Diagnostic, GitOperationIntent, NextAction, NextStep,
    Question, WaitingCondition,
};
use crate::resource::AvailabilityDecision;
use crate::spec::Spec;
use crate::workflow::{ComparisonSchedule, KindParams, Workflow, WorkflowIdentity, WorkflowKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseKey {
    Claim(ClaimId),
    Repo(RepoId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseStateKind {
    Queued,
    Waiting,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseRequestKind {
    Pause,
    Resume,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PausePendingRecord {
    pub jobs: Vec<JobRef>,
    pub git_operations: Vec<crate::ids::OperationId>,
}

impl PausePendingRecord {
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty() && self.git_operations.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseRecord {
    pub scope: PauseKey,
    pub action: PauseRequestKind,
    pub state: PauseStateKind,
    pub opened_seq: Seq,
    pub opened_unix: u64,
    pub opened_by: String,
    pub reason: Option<String>,
    pub applied_seq: Option<Seq>,
    pub applied_unix: Option<u64>,
    pub pending: PausePendingRecord,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NextStepView {
    pub actions: Vec<String>,
    #[serde(default)]
    pub action_attempts: Vec<Option<u32>>,
    /// Claim-level selection diagnostics from the same derivation; never recomputed by monitor.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub selection_traces:
        std::collections::BTreeMap<crate::ids::StageId, crate::resource::FallbackTrace>,
    /// 同一次推導中所有 `NextAction::Blocked` 的結構化原因；無受阻時省略（monitor 協定 3 起）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reasons: Option<Vec<BlockedReason>>,
    /// 同一次推導中所有 `NextAction::Waiting` 的等待條件；無等待時省略（monitor 協定 3 起）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_conditions: Option<Vec<WaitingCondition>>,
    /// Core 寫入特殊 view 時的投影錯誤。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection_errors: Option<Vec<ProjectionError>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionError {
    pub code: String,
    pub job: Option<JobRef>,
    pub cause_code: Option<String>,
    pub detail: String,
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
    let blocked: Vec<BlockedReason> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::Blocked { reason } => Some(reason.clone()),
            _ => None,
        })
        .collect();
    let waiting: Vec<WaitingCondition> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::Waiting(condition) => Some(condition.clone()),
            _ => None,
        })
        .collect();
    NextStepView {
        projection_errors: None,
        blocked_reasons: (!blocked.is_empty()).then_some(blocked),
        waiting_conditions: (!waiting.is_empty()).then_some(waiting),
        actions: step.actions().iter().map(action_label).collect(),
        selection_traces: step.selection_traces.clone(),
        action_attempts: step
            .actions()
            .iter()
            .map(|action| match action {
                NextAction::ReadyJob(ready) => Some(ready.attempt),
                _ => None,
            })
            .collect(),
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
            let mut has_candidate = next_step::candidate_stage_lookup(
                &facts.jobs,
                facts.candidates.iter().filter(|candidate| {
                    candidate.accepted.is_some()
                        && next_step::candidate_serves_spec(facts, candidate)
                }),
            );
            let done = workflow
                .producers
                .iter()
                .filter(|producer| {
                    producer_complete(&producer.name, producer.output, facts, &mut has_candidate)
                })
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
            let candidates = current_candidates(facts);
            WorkflowProgress::Candidates {
                count: candidates.len(),
                selected: next_step::latest_current_selection(facts, &candidates).cloned(),
            }
        }
        WorkflowKind::SatisfyUntilDone => {
            let total = facts.spec.acceptance_criteria.len();
            // Done 已核對全部驗收標準。合併後 tip 前進，純投影無法再由當前 tip 找回原 ship candidate。
            if matches!(facts.claim.closure, Some(Closure::Done(_))) {
                return WorkflowProgress::Criteria {
                    satisfied: total,
                    total,
                };
            }
            let evaluations = next_step::evaluate_criteria_for_progress(facts);
            let satisfied = evaluations
                .iter()
                .filter(|evaluation| {
                    matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })
                })
                .count();
            WorkflowProgress::Criteria { satisfied, total }
        }
        WorkflowKind::CompareTournament => {
            let candidates = current_candidates(facts);
            let (schedule, required) = match workflow.params {
                KindParams::CompareTournament { comparisons } => (
                    comparisons,
                    comparisons.required_comparisons(candidates.len()),
                ),
                _ => (ComparisonSchedule::RoundRobin, 0),
            };
            let (done, _, _) = next_step::comparison_schedule_state(facts, &candidates, schedule);
            WorkflowProgress::Comparisons { done, required }
        }
    }
}

pub fn workflow_progress_with_trace(
    workflow: &Workflow,
    facts: &ClaimFacts,
    trace: &next_step::DerivationTrace,
) -> WorkflowProgress {
    if workflow.kind == WorkflowKind::SatisfyUntilDone
        && !matches!(facts.claim.closure, Some(Closure::Done(_)))
    {
        let satisfied = trace
            .criteria
            .iter()
            .filter(|evaluation| matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. }))
            .count();
        let post_merge_snapshots = if matches!(
            &trace.reconciled.merge_reconciliation,
            Some(crate::git_operation::MergeReconciliation::Done { .. })
        ) {
            facts
                .spec
                .acceptance_criteria
                .iter()
                .filter(|criterion| {
                    matches!(
                        criterion.verification,
                        crate::spec::VerificationKind::GitSnapshot { .. }
                    )
                })
                .filter(|criterion| {
                    !trace.criteria.iter().any(|evaluation| {
                        evaluation.id == criterion.id
                            && matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })
                    })
                })
                .count()
        } else {
            0
        };
        return WorkflowProgress::Criteria {
            satisfied: satisfied + post_merge_snapshots,
            total: facts.spec.acceptance_criteria.len(),
        };
    }
    workflow_progress(workflow, facts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MonitorProtocolVersion(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MonitorCursor(pub i64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivedViewRecord {
    pub claim: ClaimId,
    pub facts_seq: Seq,
    pub rendered: NextStepView,
    pub questions: Vec<Question>,
    pub progress: WorkflowProgress,
    pub closed: bool,
    pub derived_unix: u64,
    /// claim 身分（N1，additive）：取自 claims 表同名欄位，由 Core 寫入 view 時帶出；舊 view 沒有這些欄位時為 None，monitor 不推導。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_identity: Option<WorkflowIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_kind: Option<WorkflowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<BranchName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    /// 沒有父 claim 時省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ClaimId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ClaimId>,
}

fn revise_authorization_hint(claim: &ClaimId) -> String {
    format!("用 `thala submit --revise-authorization {claim} --file auth.json` 提交完整新版授權")
}

fn limit_hint(claim: &ClaimId, field: &str, used: u32) -> String {
    match used.checked_add(1) {
        Some(minimum) => format!(
            "請將 {field} 至少調到 {minimum}，再{}。",
            revise_authorization_hint(claim)
        ),
        None => format!("{field} 已無法再提高，可用 `thala cancel` 撤回。"),
    }
}

pub fn derived_view_for(
    step: &NextStep,
    facts: &ClaimFacts,
    workflow: &Workflow,
    derived_unix: u64,
) -> DerivedViewRecord {
    let questions = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::AskMainAgent(question) if question_is_offered(question) => {
                Some(question.clone())
            }
            _ => None,
        })
        .collect();
    let mut rendered = next_step_view(step);
    for (action, label) in step.actions().iter().zip(&mut rendered.actions) {
        if let NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval {
            ship_candidate_id,
            ..
        }) = action
        {
            label.push_str(&conflict_approval_detail(step, facts, ship_candidate_id));
        }
        if matches!(action, NextAction::AskMainAgent(Question::SplitPlan { .. })) {
            if let Some((plan, _)) = crate::next_step::plan_review::latest_output(facts) {
                if crate::next_step::plan_review::sizing_child_gap(facts, &plan)
                    == Some(crate::next_step::plan_review::SizingChildGapKind::NoUsableDeclaration)
                {
                    let details = if facts.workflow.children.is_empty() {
                        "workflow.children 為空".to_string()
                    } else {
                        facts
                            .workflow
                            .children
                            .iter()
                            .map(|child| {
                                let mut reasons = Vec::new();
                                if crate::child_claim::child_claim_id(&facts.claim.id, &child.name)
                                    .is_none()
                                {
                                    reasons.push("名稱不合法");
                                }
                                if crate::measurement::is_satisfy_until_done(&child.workflow) {
                                    reasons.push("子 workflow 為 satisfy_until_done");
                                }
                                format!("{}：{}", child.name, reasons.join("、"))
                            })
                            .collect::<Vec<_>>()
                            .join("；")
                    };
                    *label = format!("授權的 child_claim_allowance 允許子 claim，但 workflow.children 沒有可用宣告，planner 無法引用（{details}）；要讓 Core 拆分須另送 claim：workflow 在 children 宣告子 claim（子 workflow 不得是 satisfy_until_done），child_claim_allowance 的預算與數量足夠，名稱列入 allowed_children 或由主 agent 逐項核准；或拆分並撤回此 claim，或回答 approve 繼續原 plan（仍須通過適用的 plan review）");
                }
            }
        }
        // 完整步驟在受阻當下就顯示。到期後只補上回答無法解除的提示。
        let reason = match action {
            NextAction::Blocked { reason } => reason,
            NextAction::AskMainAgent(
                question @ Question::ResolveBlocked(BlockedReason::RetryExhausted(stage)),
            ) => {
                *label = question_label(question);
                let models = next_step::retry_models(facts, stage);
                if !models.is_empty() {
                    let names = models
                        .iter()
                        .map(|model| format!("{}/{}", model.harness, model.model))
                        .collect::<Vec<_>>();
                    label.push_str(&format!("。可改用 {}", names.join("、")));
                }
                continue;
            }
            NextAction::AskMainAgent(Question::ResolveBlocked(
                BlockedReason::AdversarialReviewExhausted { .. },
            )) => {
                *label = "審查輪數不會因回答而減少。可用 `thala cancel` 撤回。".into();
                continue;
            }
            _ => continue,
        };
        let authorization = crate::child_claim::effective_authorization(facts);
        let stage = match reason {
            BlockedReason::RetryExhausted(stage) => {
                let used = crate::retry::used(facts, stage);
                *label = format!(
                    "待處理：job {stage} 已達重試上限，已用 {used} 次，上限 {} 次。\
                     可用 `thala decide` 選擇下一步，或修訂授權：{}",
                    crate::retry::limit(facts, stage),
                    limit_hint(&facts.claim.id, "retry_limit", used)
                );
                stage
            }
            BlockedReason::AdversarialReviewExhausted { rounds } => {
                *label = format!(
                    "目前受阻：對抗審查已用 {rounds} 輪，已達 {} 輪上限。{}",
                    authorization.adversarial_review_limit,
                    limit_hint(&facts.claim.id, "adversarial_review_limit", *rounds)
                );
                continue;
            }
            BlockedReason::JobRecoveryBlocked(class) => {
                let repair = match class {
                    crate::job::FailureClass::Auth => "修復登入並執行 `thala refresh --agents`",
                    crate::job::FailureClass::ExecutorConfig => "修正執行設定",
                    crate::job::FailureClass::Sandbox => "修復沙箱環境",
                    _ => "修復環境",
                };
                *label = format!(
                    "目前受阻：請先{repair}，再{}。回答核准無法重派。",
                    revise_authorization_hint(&facts.claim.id)
                );
                continue;
            }
            BlockedReason::IsolationIncident { .. } => {
                label.push_str("。用 `thala trial isolation list` 查詢，再以 `thala trial isolation resolve` 裁決。");
                continue;
            }
            _ => continue,
        };
        let latest = facts
            .jobs
            .iter()
            .filter(|job| job.stage == *stage && job.persona == crate::persona::Persona::Planner)
            .filter_map(|job| {
                step.trace
                    .reconciled
                    .applied_results
                    .iter()
                    .find(|result| result.binding.job == job.r#ref)
                    .map(|result| (job, result))
            })
            .max_by_key(|(job, _)| job.r#ref.attempt);
        if latest.is_some_and(|(_, result)| {
            matches!(
                result.outcome,
                crate::job::JobOutcome::Failed(crate::job::FailureClass::OutputInvalid)
            )
        }) {
            *label = format!("planner 輸出無效；{label}");
        }
    }
    DerivedViewRecord {
        claim: facts.claim.id.clone(),
        facts_seq: facts.observed_seq,
        rendered,
        questions,
        progress: workflow_progress_with_trace(workflow, facts, &step.trace),
        closed: facts.claim.closure.is_some(),
        derived_unix,
        repo: Some(facts.claim.repo.clone()),
        workflow_identity: Some(facts.claim.workflow.clone()),
        workflow_kind: Some(workflow.kind),
        target_branch: Some(facts.claim.target_branch.clone()),
        issue: facts.claim.issue.clone(),
        parent: facts.claim.parent.clone(),
        root: Some(facts.claim.root.clone()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectTarget {
    Job(JobRef),
    Candidate(CandidateId),
    Evidence(EvidenceId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "query", rename_all = "snake_case", deny_unknown_fields)]
pub enum MonitorQuery {
    Status {
        claim: Option<ClaimId>,
    },
    StatusWithPauses {
        claim: Option<ClaimId>,
    },
    Inspect {
        claim: ClaimId,
        target: InspectTarget,
    },
    NextStep {
        claim: ClaimId,
    },
    NextStepWithPauses {
        claim: ClaimId,
    },
    DecisionQueue,
    WorkflowProgress {
        claim: ClaimId,
    },
    Events {
        after: MonitorCursor,
        limit: u32,
    },
    RecentClosures {
        limit: u32,
        before: Option<ClosureCursorView>,
    },
    Subscribe {
        after: MonitorCursor,
    },
    Tables,
    TableRows {
        table: String,
        #[serde(default)]
        filter: std::collections::BTreeMap<String, serde_json::Value>,
        before: Option<i64>,
        limit: u32,
    },
    RuntimeStatus,
    Doctor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorRequest {
    pub protocol: MonitorProtocolVersion,
    pub query: MonitorQuery,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum InspectView {
    Job {
        job: Job,
        runtime: Option<RuntimeRecord>,
        results: Vec<JobResult>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<crate::budget::UsageRecord>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trace: Option<crate::resource::FallbackTrace>,
        /// ISO-3：此 attempt 有任何隔離事故（不論是否已裁決）即為 true；與 claim 受阻（未裁決事故）分開推導。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        isolation_suspect: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal_unix: Option<u64>,
    },
    Candidate(serde_json::Value),
    Evidence(serde_json::Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosureCursorView {
    pub closure_unix: u64,
    pub closure_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableView {
    pub name: String,
    pub rows: i64,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableRowView {
    pub rowid: i64,
    pub values: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableRowsView {
    pub table: String,
    pub columns: Vec<String>,
    pub rows: Vec<TableRowView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosureView {
    pub claim: ClaimId,
    pub closure: crate::closure::Closure,
    pub closure_unix: Option<u64>,
    pub closure_seq: Seq,
    pub repo: RepoId,
    pub target_branch: BranchName,
    pub issue: Option<String>,
    pub parent: Option<ClaimId>,
    pub root: ClaimId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceMetricView {
    pub numerator: u64,
    pub denominator: u64,
    pub missing: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPerformanceView {
    pub harness: String,
    pub model: String,
    pub planner_progress: PerformanceMetricView,
    pub builder_progress: PerformanceMetricView,
    pub reviewer_progress: PerformanceMetricView,
    pub first_gate_pass: PerformanceMetricView,
    pub review_findings: PerformanceMetricView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceSummaryView {
    pub as_of_seq: Seq,
    pub unattributed_candidates: u64,
    pub models: Vec<ModelPerformanceView>,
}

/// 一種工作流程的使用情形。成效各欄只計已結案的 claim。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowUsageView {
    pub workflow: WorkflowKind,
    pub claims: u64,
    /// 和任務類型的預設相同。
    pub by_task_class: u64,
    pub by_reason: u64,
    pub from_split: u64,
    /// 和任務類型的預設不同，也沒有留下理由。
    pub unrecorded: u64,
    /// 依任務類型應該用這種流程，實際用了別種的 claim 數。
    pub missed: u64,
    pub closed: u64,
    pub first_review_pass: PerformanceMetricView,
    pub rework: u64,
    pub interventions: u64,
    pub median_tokens: Option<u64>,
    pub median_elapsed_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowClaimView {
    pub claim: ClaimId,
    pub repo: RepoId,
    pub issue: Option<String>,
    pub workflow: WorkflowKind,
    pub task_class: Option<crate::workflow::TaskClass>,
    pub from_split: bool,
    /// 沒有依任務類型選用時，主 agent 說明的理由。
    pub reason: Option<String>,
    /// `done`、`reject`，未結案為 None。
    pub closure: Option<String>,
    pub submitted_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowIssueView {
    pub repo: RepoId,
    pub issue: String,
    pub claims: u64,
    pub workflows: BTreeMap<WorkflowKind, u64>,
    /// 同一個 issue 已用多張一般 claim 處理。
    pub consider_split: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpClaimsView {
    pub closed: u64,
    pub first_review_pass: PerformanceMetricView,
    pub rework: u64,
}

/// 同一個 issue 第二張以後的 claim，依有沒有附上同案經驗分開計。只計已結案的，子 claim 不算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SameIssueStatsView {
    pub with_experience: FollowUpClaimsView,
    pub without_experience: FollowUpClaimsView,
    /// agent 回報每筆經驗的使用情形。
    pub usage: BTreeMap<crate::experience::ExperienceUsageKind, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowStatsView {
    pub as_of_seq: Seq,
    /// 最近 20 張 claim 都用同一種流程時為該流程。
    pub same_workflow: Option<WorkflowKind>,
    pub workflows: Vec<WorkflowUsageView>,
    pub same_issue: SameIssueStatsView,
    pub issues: Vec<WorkflowIssueView>,
    pub claims: Vec<WorkflowClaimView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimStatusView {
    pub claim: ClaimId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pauses: Vec<PauseRecord>,
    pub closed: bool,
    pub rendered: NextStepView,
    pub facts_seq: Seq,
    pub view_stale: bool,
    pub derived_unix: u64,
    pub running_jobs: Vec<JobRef>,
    pub pending_launch: Vec<JobRef>,
    pub launch_refusals: Vec<(JobRef, Vec<LaunchRefusal>)>,
    pub pending_answers: u32,
    pub recent_answer_outcomes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<crate::resource::FallbackTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<crate::budget::CostView>,
    /// M5 additive（WP4-L1）：claim 掛的 lane_id（由 `claim_lanes` 讀出）；None 不序列化，M1～M4 的 status 輸出不變。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// claim 身分（N1，additive）：取自 claims 表同名欄位，由 Core 寫入 view 時帶出；舊 view 沒有這些欄位時為 None，monitor 不推導。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_identity: Option<WorkflowIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_kind: Option<WorkflowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<BranchName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    /// 沒有父 claim 時省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ClaimId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ClaimId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closure: Option<crate::closure::Closure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closure_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentStatusView {
    pub agent_model: AgentModel,
    pub subscription: String,
    pub decision: AvailabilityDecision,
    pub label: String,
    pub verified: bool,
    pub discovery: Option<DiscoveryRecord>,
    pub observed_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionQuotaView {
    pub subscription: String,
    pub agent_model: Option<AgentModel>,
    pub weekly_remaining_pct: Option<u8>,
    pub weekly_reset_unix: Option<u64>,
    pub weekly_observed_unix: Option<u64>,
    pub source: Option<crate::resource::QuotaSourceKind>,
}

pub fn subscription_quota_views(
    subscriptions: &[crate::resource::SubscriptionAvailability],
    now_unix: u64,
) -> Vec<SubscriptionQuotaView> {
    let mut views: Vec<_> = subscriptions
        .iter()
        .filter(|row| row.agent_model.harness != "pi")
        .map(|row| {
            let observed = row.weekly_observed_unix.or_else(|| {
                if row.weekly_remaining_pct.is_some() && row.five_hour_observed_unix.is_none() {
                    row.observed_unix
                } else {
                    None
                }
            });
            // 來源未保存：SubscriptionAvailability 拒絕未知欄位，快照又不可刪改，新增欄位會讓退回舊版
            // 的讀取失敗。copilot 一律是免費查詢；agy 由觀測時刻推得：真實 job 一次只寫一個視窗，
            // 免費查詢同時寫兩個，所以週與 5 小時的觀測時刻都有值且相同為 FreeCommand；週較舊時
            // （免費查詢之後 5 小時視窗又被 job 更新）分不出來，回 None 而不猜；其他為 RealJobEvent。
            let source = if row.weekly_remaining_pct.is_some() || observed.is_some() {
                match row.agent_model.harness.as_str() {
                    "copilot" => Some(crate::resource::QuotaSourceKind::FreeCommand),
                    "agy" => match (observed, row.five_hour_observed_unix) {
                        (Some(weekly), Some(five)) if weekly == five => {
                            Some(crate::resource::QuotaSourceKind::FreeCommand)
                        }
                        (Some(weekly), Some(five)) if weekly < five => None,
                        _ => Some(crate::resource::QuotaSourceKind::RealJobEvent),
                    },
                    _ => Some(crate::resource::QuotaSourceKind::RealJobEvent),
                }
            } else {
                None
            };
            SubscriptionQuotaView {
                subscription: row.subscription.clone(),
                agent_model: Some(row.agent_model.clone()),
                weekly_remaining_pct: row.weekly_remaining_pct,
                weekly_reset_unix: row.weekly_reset_unix.filter(|reset| *reset > now_unix),
                weekly_observed_unix: observed,
                source,
            }
        })
        .collect();
    for name in ["agy", "claude", "codex", "copilot"] {
        if !subscriptions
            .iter()
            .any(|row| row.agent_model.harness == name)
        {
            views.push(SubscriptionQuotaView {
                subscription: name.to_owned(),
                agent_model: None,
                weekly_remaining_pct: None,
                weekly_reset_unix: None,
                weekly_observed_unix: None,
                source: None,
            });
        }
    }
    views.sort_by(|a, b| (&a.subscription, &a.agent_model).cmp(&(&b.subscription, &b.agent_model)));
    views
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillStatusView {
    pub list_digest: Digest,
    pub valid: Vec<(String, Digest)>,
    pub invalid: Vec<(String, String)>,
    pub scanned_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickStatsView {
    pub last_tick_ms: u64,
    pub slowest_claim_ms: u64,
    pub open_claims: u32,
    pub live_jobs: u32,
    pub live_worktrees: u32,
    pub tick_unix: u64,
    /// 連續耗時 > 5 s 的 tick 數（tick ≤ 5 s 歸零）；Doctor 在 >= 3 時回 TickSlow（§14.6 m3-wp11-r6-rulings (c)）。
    #[serde(default)]
    pub slow_tick_streak: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeStatusView {
    pub runtime_instance_id: Option<String>,
    pub isolation: Option<JobIsolation>,
    pub agents: Vec<AgentStatusView>,
    pub skills: Option<SkillStatusView>,
    pub tick: Option<TickStatsView>,
    #[serde(default)]
    pub init: Option<crate::release::InitHealthRecord>,
    #[serde(default)]
    pub gates: Vec<crate::release::DispatchGateRecord>,
    #[serde(default)]
    pub release: Option<crate::release::ReleaseStatusView>,
    #[serde(default)]
    pub refresh: Vec<crate::release::RefreshFreshnessRecord>,
    #[serde(default)]
    pub volumes: Vec<VolumeUsageRecord>,
    #[serde(default)]
    pub api_budgets: Vec<crate::release::ApiBudgetStatusView>,
    #[serde(default)]
    pub forge: Option<crate::forge::ExternalApiBudgetFacts>,
    /// M5 §8.4：每 repo 目前有 active job 的根 claim 數（無列表示 0）。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub active_claims_per_repo: std::collections::BTreeMap<String, u32>,
    /// M5 §8.4：每 repo 目前 launched 且未收取的 builder／reviewer job 數。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub active_jobs_per_repo: std::collections::BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscription_quotas: Vec<SubscriptionQuotaView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusView {
    pub claims: Vec<ClaimStatusView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_pauses: Vec<PauseRecord>,
    pub runtime: RuntimeStatusView,
    pub degraded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorKind {
    SkillInvalid,
    GateInvalid,
    AgentUnavailable,
    WorktreeKept,
    WorktreeIsolated,
    WorktreeCleanupFailed,
    WorktreeAddFailed,
    LocalBranchResidual,
    TemporaryRefResidual,
    CandidateRefCount,
    UidSeparationUnavailable,
    CredentialNotCopied,
    SharedArtifactDir,
    JobUndetermined,
    CoreRestartsExhausted,
    TickSlow,
    SnapshotIsolated,
    DiskWarn,
    DiskCritical,
    UidPoolExhausted,
    UidLeaseHeld,
    CredentialSourceMissing,
    CredentialRevokeFailed,
    ReleaseIncompatible,
    ReleaseRolledBack,
    ForgeBudgetExhausted,
    ForgeDegraded,
    ForgeNotApplicable,
    RetentionFailed,
    ThalaRefResidual,
    SkillGenerationIncomplete,
    CredentialRefreshedInAttempt,
    DockerApiReachable,
    ApiBudgetExhausted,
    StorageFault,
    ObjectImportRejected,
    // ---- M5 additive（規格 §4.9）----
    ShadowWriteFailed,
    TierSetRejected,
    /// 規則啟用時授權內 agent＋model 無 tier，或規則啟用但沒有已載入的 tier 表（§10.1 第 3 點）。
    TierUnresolved,
    HarnessConfigWriteFailed,
    BreakGlassRecorded,
    StateWitnessMismatch,
    TrialSuspended,
    IsolationLeak,
    UnexpectedEgress,
    ProbeResultRejected,
    MutationUnattested,
    TriggerSetDrift,
    WorktreeChangedBeforeHarvest,
    OpsReceiptMismatch,
    FollowUpIssueUnverified,
    ChildClaimRefused,
    JudgmentProviderDegraded,
    ChildHoldPending,
    JudgmentProxyRefused,
    ShadowPayloadRefused,
    MergeQueueClosedClaim,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorEntry {
    pub kind: DoctorKind,
    pub claim: Option<ClaimId>,
    pub job: Option<JobRef>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKind {
    State,
    Git,
    Claim,
    Releases,
    Skills,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeUsageRecord {
    pub volume: VolumeKind,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub thala_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskWatermarkCondition {
    Normal,
    Warn,
    Critical,
}

pub fn disk_condition(
    usage: &VolumeUsageRecord,
    warn_bytes: u64,
    critical_bytes: u64,
) -> DiskWatermarkCondition {
    if usage.available_bytes <= critical_bytes {
        DiskWatermarkCondition::Critical
    } else if usage.available_bytes <= warn_bytes {
        DiskWatermarkCondition::Warn
    } else {
        DiskWatermarkCondition::Normal
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThalaRefResidueRecord {
    pub prefix: String,
    pub count: u32,
    pub residual: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorView {
    pub orphan_worktrees: u32,
    pub residual_local_branches: u32,
    pub temporary_refs: u32,
    pub candidate_refs: u32,
    pub entries: Vec<DoctorEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<VolumeUsageRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thala_refs: Vec<ThalaRefResidueRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    WorktreeNotRegistered,
    WorktreeCleanupFailed,
    ClaimSubmitted,
    NextStepChanged,
    JobDispatched,
    LaunchRefused,
    JobLaunched,
    JobTerminalCollected,
    JobCancelRequested,
    DecisionRecorded,
    ClaimClosed,
    SnapshotChanged,
    RuntimeInstanceChanged,
    AnswerRequested,
    DispatchGateChanged,
    ReleaseChanged,
    DiskAlert,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationRecord {
    pub cursor: MonitorCursor,
    pub event_id: String,
    pub claim: Option<ClaimId>,
    pub kind: NotificationKind,
    pub facts_seq: Seq,
    pub created_at_core: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JobRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorError {
    ProtocolMismatch { supported: MonitorProtocolVersion },
    CursorExpired { oldest: MonitorCursor },
    NotFound,
    Malformed,
    ViewUnavailable { claim: ClaimId, reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum MonitorReply {
    Status(StatusView),
    Inspect(InspectView),
    NextStep(DerivedViewRecord),
    PausedNextStep {
        claim: ClaimId,
        repo: RepoId,
        view: Option<DerivedViewRecord>,
        view_stale: bool,
        pauses: Vec<PauseRecord>,
    },
    DecisionQueue(Vec<(ClaimId, Question)>),
    WorkflowProgress(WorkflowProgress),
    Events {
        events: Vec<NotificationRecord>,
        next: MonitorCursor,
    },
    RecentClosures {
        closures: Vec<ClosureView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<ClosureCursorView>,
    },
    Tables(Vec<TableView>),
    TableRows(TableRowsView),
    Event(NotificationRecord),
    RuntimeStatus(RuntimeStatusView),
    Doctor(DoctorView),
    Error(MonitorError),
}

pub fn notification_event_id(
    kind: NotificationKind,
    claim: Option<ClaimId>,
    facts_seq: Seq,
    ordinal: u32,
    prev_cursor: MonitorCursor,
) -> String {
    let digest = Digest::of(&(kind, claim, facts_seq, ordinal, prev_cursor)).to_string();
    digest[..32].to_owned()
}

pub fn events_page_is_gapless(after: MonitorCursor, events: &[NotificationRecord]) -> bool {
    let mut cursor = after;
    for event in events {
        if event.cursor <= cursor {
            return false;
        }
        cursor = event.cursor;
    }
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitRecord {
    pub claim: ClaimId,
    pub issue: Option<String>,
    pub repo: String,
    pub target_branch: String,
    pub spec: Spec,
    pub authorization: Authorization,
    pub budget: Budget,
    pub workflow: WorkflowKind,
}

pub fn validate_submit(record: &SubmitRecord) -> Result<(), DomainError> {
    let claim_id = record.claim.as_ref();
    if claim_id.is_empty()
        || claim_id.len() > 128
        || claim_id.starts_with('.')
        || !claim_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(DomainError::EmptyString);
    }
    if record.spec.acceptance_criteria.is_empty() {
        return Err(DomainError::EmptyString);
    }
    Ok(())
}

fn current_candidates(facts: &ClaimFacts) -> Vec<&crate::candidate::Candidate> {
    let contract_violation_jobs = next_step::agent_model_contract_violation_jobs(facts);
    next_step::candidates_current_for_facts(facts, &contract_violation_jobs)
}

fn producer_complete(
    name: &str,
    output: crate::workflow::ProducerOutput,
    facts: &ClaimFacts,
    has_candidate: &mut impl FnMut(&crate::ids::StageId) -> bool,
) -> bool {
    let Some(stage) = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id.0 == name))
    else {
        return false;
    };
    match output {
        crate::workflow::ProducerOutput::Plan => {
            stage.outputs.contains(&crate::plan::StageOutput::Plan)
        }
        crate::workflow::ProducerOutput::Candidate => has_candidate(&stage.id),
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

/// 為什麼要主 agent 核准這份衝突解法、涉及哪些檔案，以及兩種回答的結果。
fn conflict_approval_detail(
    step: &NextStep,
    facts: &ClaimFacts,
    ship: &crate::ids::ShipCandidateId,
) -> String {
    let files = facts
        .ship_candidates
        .iter()
        .find(|candidate| candidate.id == *ship)
        .and_then(|candidate| candidate.conflict.as_ref())
        .map(|conflict| {
            conflict
                .hunks
                .iter()
                .map(|hunk| format!("{:?}", hunk.file))
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    let outside = step
        .diagnostics
        .iter()
        .find_map(|diagnostic| match diagnostic {
            Diagnostic::ResourcePolicy(message) => {
                message.strip_prefix(next_step::RESOLUTION_OUTSIDE_HUNKS)
            }
            _ => None,
        });
    let reason = if let Some(file) = outside {
        format!("解法改到衝突範圍以外，或該檔無法比對範圍：{file}")
    } else if step.trace.judgments.iter().any(|judgment| {
        judgment.request.point == crate::judgment::JudgmentPoint::ConflictResolutionScope
    }) {
        "判斷服務未啟用，或無法確認只解決了衝突".into()
    } else {
        "無法比對衝突範圍，或 plan 沒有審查階段".into()
    };
    format!(
        "。衝突檔案：{}。原因：{reason}。核准後以這份解法重新形成 ship candidate 並跑 gate，駁回則由 builder 依理由重解",
        files.into_iter().collect::<Vec<_>>().join("、")
    )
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
            WaitingCondition::ParentIntegration(_) => "等待父 claim 整合".into(),
        },
        NextAction::Blocked { reason } => format!("目前受阻：{}", blocked_label(reason)),
        NextAction::AskMainAgent(question) => question_label(question),
        NextAction::GitOperation(intent) => git_intent_label(intent),
        NextAction::CreateChildClaim(intent) => format!("建立子 claim {}", intent.child),
    }
}

pub(crate) fn blocked_label(reason: &BlockedReason) -> String {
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
        BlockedReason::NoLegalPath { .. } => match next_step::authorization_revision_block(reason) {
            Some(reason @ crate::job::BUILD_MEASUREMENT_BLOCK_REASON) => format!(
                "同一 stage 連續兩次{reason}。排除原因後由 owner 以 thala submit --revise-authorization 更新授權，即可重新派工"
            ),
            Some(reason) => reason.into(),
            None => "目前找不到合法的下一步".into(),
        },
        BlockedReason::ChildClaim { name, .. } => format!("子 claim {name} 無法建立或未完成"),
        BlockedReason::IsolationIncident { job, kind } => format!(
            "job {}@{} 有未裁決的隔離事故（{kind}），等 owner 裁決",
            job.job, job.attempt
        ),
    }
}

/// R101-C（F9）：回答 Approve 也無法前進的問題不提供給主 agent。`AdversarialReviewExhausted` 的次數只增不減，
/// 推導不讀 `BlockedResolved`，回答只會多一筆介入、同一個問題再出現；出口是撤回或 owner 提交新版授權
/// （調高對應的重試或審查上限），所以只在投影（`questions` 與渲染文字）省略，推導與 `NextStep` 動作維持不變。
fn question_is_offered(question: &Question) -> bool {
    !matches!(
        question,
        Question::ResolveBlocked(BlockedReason::AdversarialReviewExhausted { .. })
    ) && !matches!(
        question,
        Question::ResolveBlocked(reason) if next_step::authorization_revision_block(reason).is_some()
    )
}

/// 下一步與決策佇列共用的問題說明。
pub fn question_label(question: &Question) -> String {
    match question {
        Question::SplitPlan { .. } => "plan 的 sizing_not_green 且未授權拆分子 claim；請主 agent 拆分並撤回此 claim，或回答 approve 繼續原 plan（仍須通過適用的 plan review）".into(),
        Question::ResolveBlocked(BlockedReason::RetryExhausted(stage)) => format!(
            "job {stage} 的重試已用完，請決定下一步：用 `thala decide` 再給幾次或換模型，或用 `thala cancel` 撤回"
        ),
        Question::ResolveBlocked(BlockedReason::AdversarialReviewExhausted { rounds }) => format!(
            "目前受阻：對抗審查已達 {rounds} 輪上限；輪數不會減少，回答無法解除。\
             可撤回（`thala cancel`），或由 owner 以 `thala submit --revise-authorization` 調整授權的 adversarial_review_limit 後重新評估"
        ),
        Question::ApproveSpecChange { .. } => "請主 agent 核准 spec 變更".into(),
        Question::ResolveBlocked(reason) => match next_step::authorization_revision_block(reason) {
            Some(crate::job::BUILD_MEASUREMENT_BLOCK_REASON) =>
                "回答無法解除量測受阻。若不再派工，可用 `thala cancel` 撤回。".into(),
            Some(detail) => format!(
                "目前受阻：{detail}；回答無法解除。\
                 可撤回（`thala cancel`），或由 owner 以 `thala submit --revise-authorization` 調整授權後重新評估"
            ),
            None => format!("請主 agent 處理阻塞：{}", blocked_label(reason)),
        },
        Question::FinalApproval(id) => format!("請主 agent 核准 ship candidate {id}"),
        Question::ConflictScopeNeedsApproval {
            ship_candidate_id,
            resolution_candidate,
        } => {
            format!("請主 agent 核准衝突範圍 {ship_candidate_id} 的解決候選 {resolution_candidate}")
        }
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
        Question::BuilderBlocker { blocker, .. } => {
            use crate::job::BuilderBlockerKind;
            let kind = match blocker.kind {
                BuilderBlockerKind::SpecConflict => "與 spec 衝突",
                BuilderBlockerKind::NotFixableByFileChanges => "無法以檔案變更滿足",
            };
            format!("builder 回報{kind}（{}），請主 agent 決定 evidence {} 的 finding {} 如何處置",
                blocker.reason.as_str(), blocker.evidence, blocker.finding)
        }
    }
}

fn git_intent_label(intent: &GitOperationIntent) -> String {
    match intent {
        GitOperationIntent::FormShipCandidate { .. } => "建立 ship candidate".into(),
        GitOperationIntent::Merge(_) => "合併 ship candidate".into(),
        GitOperationIntent::CreatePullRequest { .. } => "建立 pull request".into(),
        GitOperationIntent::CreateCandidateRef { .. } => "建立 candidate ref".into(),
        GitOperationIntent::RecycleCandidateRef => "回收 candidate ref".into(),
        GitOperationIntent::DeleteBranch => "刪除 branch".into(),
        GitOperationIntent::CloseIssue => "關閉 issue".into(),
        GitOperationIntent::Archive => "封存 claim".into(),
        GitOperationIntent::Resync { .. } => "git 操作：sync candidate 到新 target".into(),
    }
}

#[allow(dead_code)]
fn diagnostic_label(diagnostic: &next_step::Diagnostic) -> Option<&'static str> {
    match diagnostic {
        next_step::Diagnostic::GateImplementationTouched { .. } => {
            Some("candidate 修改了 gate 實作路徑")
        }
        next_step::Diagnostic::SelectionCriterionUnmapped { .. } => {
            Some("selection 準則對不到 spec 驗收標準")
        }
        _ => None,
    }
}

#[allow(dead_code)]
fn ship_blocker_label(blocker: &crate::ship_candidate::ShipBlocker) -> Option<&'static str> {
    use crate::ship_candidate::ShipBlocker;
    match blocker {
        ShipBlocker::ShipGateNotPassed(_) => Some("ship gate 尚未通過"),
        ShipBlocker::SelectionMissing => Some("尚無 candidate 選擇"),
        _ => None,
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
#[cfg(test)]
#[path = "m2_domain_type_tests/projection.rs"]
mod m2_projection_wp1_tests;

#[cfg(test)]
mod wp5_projection_tests {
    use super::*;
    use crate::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage, Surface};
    use crate::decision::{Decision, DecisionKind};
    use crate::digest::Digest;
    use crate::evidence::{
        Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
    };
    use crate::ids::{
        AcceptanceCriterionId, CommitId, DecisionId, EvidenceId, JobId, OperationId, Seq, TreeId,
    };
    use crate::job::JobRef;
    use crate::persona::Persona;
    use crate::workflow::{ComparisonSchedule, KindParams, WorkflowKind};
    use std::collections::{BTreeMap, BTreeSet};
    use thala_testkit::builders::ClaimFactsBuilder;

    #[test]
    fn new_ship_blockers_have_user_facing_labels() {
        assert_eq!(
            ship_blocker_label(&crate::ship_candidate::ShipBlocker::ShipGateNotPassed(
                crate::ids::GateId::from("conventions"),
            )),
            Some("ship gate 尚未通過")
        );
        assert_eq!(
            ship_blocker_label(&crate::ship_candidate::ShipBlocker::SelectionMissing),
            Some("尚無 candidate 選擇")
        );
    }

    #[test]
    fn producer_progress_requires_an_accepted_candidate_of_the_current_spec_and_attempt() {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = WorkflowKind::MultiProducerIntegrate;
        facts
            .workflow
            .producers
            .retain(|role| role.output == crate::workflow::ProducerOutput::Candidate);
        let count = |facts: &ClaimFacts| workflow_progress(&facts.workflow, facts);
        let empty = WorkflowProgress::Producers { done: 0, total: 1 };
        assert_eq!(
            count(&facts),
            WorkflowProgress::Producers { done: 1, total: 1 }
        );
        let mut unaccepted = facts.candidates[0].clone();
        unaccepted.accepted = None;
        facts.candidates[0].spec_version += 1;
        facts.candidates.push(unaccepted);
        assert_eq!(count(&facts), empty);
        facts.candidates[0].spec_version = facts.spec.version;
        facts
            .jobs
            .iter_mut()
            .find(|job| job.stage.0 == "build")
            .unwrap()
            .r#ref
            .attempt += 1;
        assert_eq!(count(&facts), empty);
    }

    #[test]
    fn generate_select_projects_the_latest_current_selection() {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree-a", "T0")
                .accepted_candidate("tree-b", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: crate::facts::ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = WorkflowKind::GenerateSelect;
        facts.workflow.params = KindParams::GenerateSelect {
            generators: 2,
            selection: crate::workflow::SelectionContract {
                selector: "review".into(),
                criteria: vec![AcceptanceCriterionId::from("AC-2")],
            },
        };
        let selected = facts.candidates[1].id.clone();
        facts.decisions.push(Decision {
            id: DecisionId::from("candidate-selection"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateSelected {
                selected: selected.clone(),
                considered: facts
                    .candidates
                    .iter()
                    .map(|candidate| candidate.id.clone())
                    .collect(),
                selection_evidence: BTreeSet::new(),
                spec_version: facts.spec.version,
            },
            seq: Seq(100),
        });
        assert_eq!(
            workflow_progress(&facts.workflow, &facts),
            WorkflowProgress::Candidates {
                count: 2,
                selected: Some(selected),
            }
        );
    }

    #[test]
    fn comparison_projection_counts_unique_applicable_preferred_pairs() {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree-a", "T0")
                .accepted_candidate("tree-b", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: crate::facts::ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = WorkflowKind::CompareTournament;
        facts.workflow.params = KindParams::CompareTournament {
            comparisons: ComparisonSchedule::RoundRobin,
        };
        let mut candidates = facts.candidates.clone();
        candidates.sort_by(|left, right| left.id.cmp(&right.id));
        let left = &candidates[0];
        let right = &candidates[1];
        let (left_diff, right_diff) = match (&left.identity, &right.identity) {
            (
                CandidateIdentity::Git {
                    work_diff: left, ..
                },
                CandidateIdentity::Git {
                    work_diff: right, ..
                },
            ) => (left.clone(), right.clone()),
            _ => unreachable!("fixture candidates are Git"),
        };
        let evidence = Evidence {
            id: EvidenceId::from("preferred"),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::CandidatePair {
                left: left.id.clone(),
                right: right.id.clone(),
            },
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::from([
                (Surface::WorkDiff, Digest::of(&(left_diff, right_diff))),
                (
                    Surface::Spec,
                    facts
                        .latest_spec
                        .as_ref()
                        .unwrap_or(&facts.spec)
                        .content_digest(),
                ),
            ]),
            verdict: EvidenceVerdict::Preferred {
                winner: left.id.clone(),
            },
            origin: JobRef {
                job: JobId::from("compare-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: crate::authorization::AgentModel {
                    harness: "reviewer".into(),
                    model: "m1".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::CompareTournament,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        };
        facts.evidence.push(evidence.clone());
        let mut duplicate = evidence;
        duplicate.id = EvidenceId::from("preferred-duplicate");
        duplicate.origin.job = JobId::from("compare-job-2");
        facts.evidence.push(duplicate);

        assert_eq!(
            workflow_progress(&facts.workflow, &facts),
            WorkflowProgress::Comparisons {
                done: 1,
                required: 1,
            }
        );
    }

    #[test]
    fn cross_validation_projection_deduplicates_by_harness() {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: crate::facts::ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = WorkflowKind::CrossValidation;
        facts.workflow.params = KindParams::CrossValidation {
            required_independent_reviews: 2,
            independence: crate::authorization::IndependenceRequirement::DifferentHarness,
        };
        let mut second = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        second.id = EvidenceId::from("same-harness-other-model");
        second.origin.job = JobId::from("review-job-2");
        second.provenance.agent_model.model = "different-model".into();
        facts.evidence.push(second);

        assert_eq!(
            workflow_progress(&facts.workflow, &facts),
            WorkflowProgress::Reviews {
                satisfied: 1,
                required: 2,
            }
        );
    }

    #[test]
    fn cross_validation_projection_counts_applicable_lineage_reviews() {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: crate::facts::ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = WorkflowKind::CrossValidation;
        facts.workflow.params = KindParams::CrossValidation {
            required_independent_reviews: 2,
            independence: IndependenceRequirement::DifferentAgentModel,
        };
        let parent = facts.candidates[0].clone();
        let parent_subject = EvidenceSubject::Candidate(parent.id.clone());
        for evidence in &mut facts.evidence {
            if evidence.subject == parent_subject
                && evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            {
                evidence
                    .required_surfaces
                    .retain(|surface, _| *surface != Surface::Base);
            }
        }
        let CandidateIdentity::Git {
            work_diff,
            base: _,
            tree: _,
        } = &parent.identity
        else {
            unreachable!("fixture candidate is Git")
        };
        let mut accepted = parent.accepted.clone().unwrap();
        accepted.by_job = None;
        accepted.by_operation = Some(OperationId::from("projection-resync"));
        accepted.seq = Seq(200);
        let child = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resync-tree"),
                base: CommitId::from("T1"),
                work_diff: work_diff.clone(),
            },
            facts.spec.version,
            Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::Resync {
                    from: parent.id,
                    new_base: CommitId::from("T1"),
                },
            },
            Some(accepted),
        );
        facts.candidates.push(child);

        assert_eq!(
            workflow_progress(&facts.workflow, &facts),
            WorkflowProgress::Reviews {
                satisfied: 1,
                required: 2,
            }
        );
    }

    #[test]
    fn completed_merge_trace_counts_git_snapshot_criteria() {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: crate::facts::ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = WorkflowKind::SatisfyUntilDone;
        facts.spec.acceptance_criteria[0].verification =
            crate::spec::VerificationKind::GitSnapshot {
                kind: crate::snapshot::SnapshotKind::GitTargetTip,
            };
        facts.plan = None;

        let before = workflow_progress(&facts.workflow, &facts);
        let reconciled = next_step::ReconcileSummary {
            applied_results: Vec::new(),
            history_only: Vec::new(),
            pending_git_ops: Vec::new(),
            target_moved_to: None,
            merge_reconciliation: Some(crate::git_operation::MergeReconciliation::Done {
                merge_commit: crate::ids::CommitId::from("merge-commit"),
            }),
            current_tip: crate::ids::CommitId::from("T0"),
            current_source: None,
            active_ship: None,
            children_terminal: BTreeMap::new(),
            running_current: Vec::new(),
            retry_counts: BTreeMap::new(),
            adversarial_rounds: 0,
        };
        let trace = next_step::DerivationTrace {
            reconciled,
            definitions: next_step::DefinitionStatus {
                ok: true,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: vec![next_step::AcceptanceCriterionEvaluation {
                id: facts.spec.acceptance_criteria[1].id.clone(),
                verdict: next_step::CriterionVerdict::Satisfied {
                    evidence: crate::ids::EvidenceId::from("trace-review-pass"),
                },
            }],
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        };

        let after = workflow_progress_with_trace(&facts.workflow, &facts, &trace);
        let (
            WorkflowProgress::Criteria {
                satisfied: _before_satisfied,
                total: before_total,
            },
            WorkflowProgress::Criteria {
                satisfied: after_satisfied,
                total: after_total,
            },
        ) = (before, after)
        else {
            panic!("SatisfyUntilDone projects criterion progress");
        };
        assert_eq!(after_satisfied, 2);
        assert_eq!(after_total, before_total);
    }
}

#[cfg(test)]
mod wp13_submit_claim_id_tests {
    use super::{validate_submit, SubmitRecord};
    use crate::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use crate::ids::{BudgetId, ClaimId};
    use crate::workflow::WorkflowKind;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn record(claim: &str) -> SubmitRecord {
        let facts = ClaimFactsBuilder::new("submit-claim-id-template").build();
        let spec = serde_json::from_value(serde_json::to_value(facts.spec).unwrap()).unwrap();
        let authorization =
            serde_json::from_value(serde_json::to_value(facts.authorization).unwrap()).unwrap();
        SubmitRecord {
            claim: ClaimId::from(claim),
            issue: None,
            repo: facts.claim.repo.as_ref().to_owned(),
            target_branch: facts.claim.target_branch.as_ref().to_owned(),
            spec,
            authorization,
            budget: Budget::new(
                BudgetId::from("budget-submit-claim-id"),
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId::from(claim)),
                Units(100),
            )
            .unwrap(),
            workflow: WorkflowKind::SatisfyUntilDone,
        }
    }

    #[test]
    fn m3_wp7_r9_submit_claim_id_accepts_only_the_safe_ascii_boundary() {
        for claim in ["a", "A9._-", &"a".repeat(128)] {
            assert!(
                validate_submit(&record(claim)).is_ok(),
                "accepted ID: {claim:?}"
            );
        }
        for claim in ["", ".a", "../outside", "a/b", "a b", "é"] {
            assert!(
                validate_submit(&record(claim)).is_err(),
                "rejected ID: {claim:?}"
            );
        }
        assert!(validate_submit(&record(&"a".repeat(129))).is_err());
    }
}

// ---- M5 提交位置（規格 §4.3；S-15；不改 SubmitRecord；WP1）----

/// 提交位置：由 `thala submit` 的 --lane／--spec-input 帶入；store 在同一交易寫 claim_lanes、claim_spec_inputs。
/// r4（m5-owner-13）：子 claim 只由 Core 經 NextAction::CreateChildClaim 建立；`deny_unknown_fields` 使帶 parent 的舊檔案被拒。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitPlacementRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>, // lane_id
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spec_inputs: Vec<ClaimId>, // A→B：已 done 的 coverage（research）claim
}

/// 指定日期與事實序號的每日彙整。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailySummaryView {
    pub start_unix: i64,
    pub end_unix: i64,
    pub as_of_seq: Seq,
    pub usage: Vec<DailyUsageView>,
    pub api_spend: Vec<DailyApiSpendView>,
    pub reassignments: DailyReassignmentView,
    pub splits: DailySplitView,
    pub policy_at_start: Option<DailyPolicyChangeView>,
    pub policy_changes: Vec<DailyPolicyChangeView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyUsageView {
    pub harness: String,
    pub model: String,
    pub attempts: u64,
    pub unobserved_attempts: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyApiSpendView {
    pub profile: String,
    pub attempts: u64,
    pub settled_kilo_tokens: u64,
    pub overrun_kilo_tokens: u64,
    pub cost_micros: Option<u64>,
    pub cost_unknown_attempts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyReassignmentView {
    pub after_failure: u64,
    pub slots_full: u64,
    pub reselected: u64,
    pub reason_unknown_attempts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailySplitView {
    pub child_claims: u64,
    pub parent_claims: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyPolicyChangeView {
    pub kind: crate::scheduling::SchedulingEventKind,
    pub revision: String,
    pub policy_digest: Digest,
    pub profile: crate::scheduling::ProfileNameKind,
    pub recorded_seq: Seq,
    pub recorded_unix: u64,
}
