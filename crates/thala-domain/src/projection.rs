//! 純讀取投影：畫面 actions 與 workflow 進度，不新增或持久化狀態。

use crate::authorization::IndependenceRequirement;
use crate::candidate::{CandidateOrigin, Surface};
use crate::evidence::{
    evidence_applicability, Applicability, EvidenceProducer, EvidenceSubject, EvidenceVerdict,
};
use crate::facts::ClaimFacts;
use crate::ids::CandidateId;
use crate::job::JobRef;
use crate::next_step::{
    BlockedReason, GitOperationIntent, NextAction, NextStep, Question, WaitingCondition,
};
use crate::plan::{AcceptanceProducer, StageOutput};
use crate::ship_candidate::ShipCandidate;
use crate::spec::VerificationKind;
use crate::workflow::{KindParams, Workflow, WorkflowKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NextStepView {
    pub actions: Vec<String>,
}

/// `Some(action)` requests that exact action; `None` means reject, which is always admitted.
pub type RequestedAction = Option<NextAction>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    NotAdmitted,
}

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
        None => Ok(()),
        Some(action) if step.actions().contains(action) => Ok(()),
        Some(_) => Err(AdmissionError::NotAdmitted),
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
                satisfied: reviewer_passes(facts, independence).min(required),
                required,
            }
        }
        WorkflowKind::GenerateSelect => {
            let (count, selected) = current_candidates(facts);
            WorkflowProgress::Candidates { count, selected }
        }
        WorkflowKind::SatisfyUntilDone => {
            let (satisfied, total) = satisfied_criteria(facts);
            WorkflowProgress::Criteria { satisfied, total }
        }
        WorkflowKind::CompareTournament => {
            let (count, _) = current_candidates(facts);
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
            // M1 evidence has no explicit comparison-pair identity; accepted reviewer results are
            // the available progress signal until the comparison evidence contract is specified.
            let done = reviewer_passes(facts, IndependenceRequirement::None).min(required);
            WorkflowProgress::Comparisons { done, required }
        }
    }
}

fn producer_complete(
    name: &str,
    output: crate::workflow::ProducerOutput,
    facts: &ClaimFacts,
) -> bool {
    match output {
        crate::workflow::ProducerOutput::Plan => facts.plan.is_some(),
        crate::workflow::ProducerOutput::Candidate => facts.candidates.iter().any(|candidate| {
            candidate.accepted.is_some()
                && candidate.spec_version == facts.spec.version
                && facts.jobs.iter().any(|job| {
                    job.stage.0 == name
                        && matches!(
                            &candidate.lineage.origin,
                            CandidateOrigin::JobOutput(origin) if origin == &job.r#ref
                        )
                })
        }),
        crate::workflow::ProducerOutput::Review => {
            let Some(source) = current_source(facts) else {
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
            })
        }
    }
}

fn current_candidates(facts: &ClaimFacts) -> (usize, Option<CandidateId>) {
    let candidates = facts
        .candidates
        .iter()
        .filter(|candidate| {
            candidate.claim == facts.claim.id
                && candidate.spec_version == facts.spec.version
                && candidate.accepted.is_some()
        })
        .collect::<Vec<_>>();
    let replaced = candidates
        .iter()
        .filter_map(|candidate| {
            matches!(
                candidate.lineage.origin,
                CandidateOrigin::Resync { .. } | CandidateOrigin::ConflictResolution { .. }
            )
            .then(|| candidate.lineage.parent.clone())
            .flatten()
        })
        .collect::<BTreeSet<_>>();
    let selected = candidates
        .iter()
        .filter(|candidate| !replaced.contains(&candidate.id))
        .max_by_key(|candidate| {
            (
                candidate
                    .accepted
                    .as_ref()
                    .map_or(0, |accepted| accepted.seq.0),
                &candidate.id,
            )
        })
        .map(|candidate| candidate.id.clone());
    (candidates.len(), selected)
}

fn current_source(facts: &ClaimFacts) -> Option<CandidateId> {
    current_candidates(facts).1
}

fn current_ship<'a>(facts: &'a ClaimFacts, source: &CandidateId) -> Option<&'a ShipCandidate> {
    facts
        .ship_candidates
        .iter()
        .filter(|ship| {
            ship.claim == facts.claim.id
                && ship.source == *source
                && ship.expected_target.commit == facts.merge_queue.current_tip
        })
        .max_by_key(|ship| (ship.created_seq, &ship.id))
}

fn reviewer_passes(facts: &ClaimFacts, independence: IndependenceRequirement) -> usize {
    let Some(source) = current_source(facts) else {
        return 0;
    };
    let Some(candidate) = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == source)
    else {
        return 0;
    };
    let current = crate::candidate::SubjectSurfaces::new(
        candidate.surfaces(facts.spec.content_digest()).surfaces,
        facts.observed_seq,
    );
    let pins = facts
        .plan
        .as_ref()
        .map(|plan| {
            plan.gate_pins
                .iter()
                .map(|pin| pin.identity())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut reviewers = BTreeSet::new();
    for evidence in facts.evidence.iter() {
        if evidence.subject != EvidenceSubject::Candidate(source.clone())
            || !matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
            || !matches!(evidence.verdict, EvidenceVerdict::Pass)
            || evidence_applicability(evidence, &evidence.subject, &current, &pins)
                != Applicability::Applicable
            || !reviewer_is_independent(facts, &source, evidence, independence)
        {
            continue;
        }
        reviewers.insert(evidence.provenance.agent_model.clone());
    }
    reviewers.len()
}

fn satisfied_criteria(facts: &ClaimFacts) -> (usize, usize) {
    let Some(plan) = facts.plan.as_ref() else {
        return (0, facts.spec.acceptance_criteria.len());
    };
    let source = current_source(facts);
    let ship = source
        .as_ref()
        .and_then(|source| current_ship(facts, source));
    let pins = plan
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    let satisfied = facts
        .spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| {
            if let VerificationKind::GitSnapshot { kind } = &criterion.verification {
                return facts.snapshots.contains_key(kind);
            }
            if let Some(AcceptanceProducer::GitSnapshot(kind)) =
                plan.acceptance_mapping.get(&criterion.id)
            {
                return facts.snapshots.contains_key(kind);
            }
            let integration = match plan.acceptance_mapping.get(&criterion.id) {
                Some(AcceptanceProducer::Stage(stage_id)) => plan
                    .stages
                    .iter()
                    .find(|stage| &stage.id == stage_id)
                    .is_some_and(|stage| {
                        stage.outputs.iter().any(|output| match output {
                            StageOutput::Evidence { gate } => facts
                                .gates
                                .iter()
                                .find(|candidate| &candidate.id == gate)
                                .is_some_and(|gate| {
                                    gate.evidence_surfaces.contains(&Surface::IntegrationTree)
                                }),
                            StageOutput::Candidate | StageOutput::Review | StageOutput::Plan => {
                                false
                            }
                        })
                    }),
                _ => false,
            };
            let subject = if integration {
                ship.map(|ship| EvidenceSubject::ShipCandidate(ship.id.clone()))
            } else {
                source.clone().map(EvidenceSubject::Candidate)
            };
            let Some(subject) = subject else {
                return false;
            };
            let current = match &subject {
                EvidenceSubject::Candidate(id) => facts
                    .candidates
                    .iter()
                    .find(|candidate| &candidate.id == id)
                    .map(|candidate| {
                        crate::candidate::SubjectSurfaces::new(
                            candidate.surfaces(facts.spec.content_digest()).surfaces,
                            facts.observed_seq,
                        )
                    }),
                EvidenceSubject::ShipCandidate(id) => facts
                    .ship_candidates
                    .iter()
                    .find(|candidate| &candidate.id == id)
                    .and_then(|ship| {
                        facts
                            .candidates
                            .iter()
                            .find(|candidate| candidate.id == ship.source)
                            .map(|candidate| {
                                crate::candidate::SubjectSurfaces::new(
                                    ship.surfaces(candidate, facts.spec.content_digest())
                                        .surfaces,
                                    facts.observed_seq,
                                )
                            })
                    }),
                EvidenceSubject::Spec(_) => None,
            };
            let Some(current) = current else {
                return false;
            };
            facts.evidence.iter().any(|evidence| {
                evidence.criteria.contains(&criterion.id)
                    && matches!(evidence.verdict, EvidenceVerdict::Pass)
                    && evidence_applicability(evidence, &subject, &current, &pins)
                        == Applicability::Applicable
                    && criterion_contract_matches(facts, criterion, &subject, evidence)
            })
        })
        .count();
    (satisfied, facts.spec.acceptance_criteria.len())
}

fn criterion_contract_matches(
    facts: &ClaimFacts,
    criterion: &crate::spec::AcceptanceCriterion,
    subject: &EvidenceSubject,
    evidence: &crate::evidence::Evidence,
) -> bool {
    match &criterion.verification {
        VerificationKind::MachineGate { gate } => {
            let EvidenceProducer::Gate { identity } = evidence.producer else {
                return false;
            };
            facts.plan.as_ref().is_some_and(|plan| {
                plan.gate_pins
                    .iter()
                    .any(|pin| &pin.gate == gate && pin.identity() == identity)
            })
        }
        VerificationKind::Review { independence } => {
            matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && reviewer_is_independent(
                    facts,
                    match subject {
                        EvidenceSubject::Candidate(candidate) => candidate,
                        EvidenceSubject::ShipCandidate(ship) => {
                            let Some(ship) = facts
                                .ship_candidates
                                .iter()
                                .find(|candidate| &candidate.id == ship)
                            else {
                                return false;
                            };
                            &ship.source
                        }
                        EvidenceSubject::Spec(_) => return false,
                    },
                    evidence,
                    *independence,
                )
        }
        VerificationKind::GitSnapshot { .. } => false,
    }
}

fn reviewer_is_independent(
    facts: &ClaimFacts,
    candidate: &CandidateId,
    evidence: &crate::evidence::Evidence,
    independence: IndependenceRequirement,
) -> bool {
    if independence == IndependenceRequirement::None {
        return true;
    }
    let Some(builder_ref) = candidate_builder_job(candidate, &facts.candidates) else {
        return false;
    };
    let Some(builder) = facts.jobs.iter().find(|job| job.r#ref == builder_ref) else {
        return false;
    };
    match independence {
        IndependenceRequirement::None => true,
        IndependenceRequirement::DifferentAgentModel => {
            evidence.provenance.agent_model != builder.agent_model
        }
        IndependenceRequirement::DifferentHarness => {
            evidence.provenance.agent_model.harness != builder.agent_model.harness
        }
    }
}

fn candidate_builder_job(
    candidate_id: &CandidateId,
    candidates: &[crate::candidate::Candidate],
) -> Option<JobRef> {
    let mut candidate = candidates
        .iter()
        .find(|candidate| &candidate.id == candidate_id)?;
    let mut seen = BTreeSet::new();
    loop {
        match &candidate.lineage.origin {
            CandidateOrigin::JobOutput(job) => return Some(job.clone()),
            CandidateOrigin::Resync { .. } | CandidateOrigin::ConflictResolution { .. } => {
                let parent = candidate.lineage.parent.as_ref()?;
                if !seen.insert(parent.clone()) {
                    return None;
                }
                candidate = candidates
                    .iter()
                    .find(|candidate| &candidate.id == parent)?;
            }
            CandidateOrigin::ChildOutput(_) | CandidateOrigin::Imported => return None,
        }
    }
}

fn action_label(action: &NextAction) -> String {
    match action {
        NextAction::ReadyJob(job) => format!("啟動工作 {}", job.stage),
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
            WaitingCondition::RunningJob(_) => "等待執行中的工作".into(),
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
        BlockedReason::SpecContradiction(detail) => format!("規格互相矛盾：{detail}"),
        BlockedReason::AdversarialReviewExhausted { rounds } => {
            format!("對抗審查已達 {rounds} 輪上限")
        }
        BlockedReason::RetryExhausted(stage) => format!("工作 {} 已達重試上限", stage),
        BlockedReason::AuthorizationInsufficient(_) => "授權不足".into(),
        BlockedReason::NoEligibleAgentModel => "沒有可用的 agent model".into(),
        BlockedReason::BudgetExhausted(_) => "預算不足".into(),
        BlockedReason::MergeResultMismatch(_) => "merge 結果與預期不符".into(),
        BlockedReason::RequiredSkillInvalid { name } => format!("必要 skill {name} 無效"),
        BlockedReason::RequiredSkillMissing { name } => format!("缺少必要 skill {name}"),
        BlockedReason::NoLegalPath { .. } => "目前找不到合法的下一步".into(),
    }
}

fn question_label(question: &Question) -> String {
    match question {
        Question::ApproveSpecChange { .. } => "請主 agent 核准規格變更".into(),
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
        Question::FindingDisposition { finding, .. } => {
            format!("請主 agent 決定發現事項 {finding} 的處置")
        }
    }
}

fn git_intent_label(intent: &GitOperationIntent) -> String {
    match intent {
        GitOperationIntent::FormShipCandidate { .. } => "建立 ship candidate".into(),
        GitOperationIntent::Merge(_) => "合併 ship candidate".into(),
        GitOperationIntent::CreatePullRequest { .. } => "建立 pull request".into(),
        GitOperationIntent::CloseIssue => "關閉 issue".into(),
        GitOperationIntent::Archive => "封存工作".into(),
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
    }
}
