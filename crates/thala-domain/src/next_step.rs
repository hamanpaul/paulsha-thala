use crate::authorization::AgentModel;
use crate::budget::{BudgetScope, Units};
use crate::closure::{Closure, DoneRecord};
use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::evidence::{FindingDisposition, NotApplicableReason};
use crate::git_operation::MergeReconciliation;
use crate::ids::{
    AcceptanceCriterionId, CandidateId, ChildName, ClaimId, CommitId, EvidenceId, OperationId,
    ShipCandidateId, StageId,
};
use crate::job::{BindingMismatch, InputManifest, JobRef, JobResult};
use crate::judgment::{Judgment, JudgmentPoint};
use crate::merge_queue::MergeQueueEvent;
use crate::persona::Persona;
use crate::plan::StageInput;
use crate::ship_candidate::{MergeStrategy, ShipBinding, ShipCandidate, TargetTip};
use crate::snapshot::SnapshotKind;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum WaitingCondition {
    RateLimitRetryAfter {
        subscription: String,
        retry_after_secs: Option<u64>,
    },
    WindowReset {
        subscription: String,
    },
    WeeklyReset {
        subscription: String,
    },
    MergeQueueTurn {
        ahead: Vec<ClaimId>,
    },
    ChildClaims(Vec<ClaimId>),
    GitOperationPending(OperationId),
    RunningJob(JobRef),
    ExternalSnapshot(SnapshotKind),
    AgentCapacity,
    WorkspaceCapacity,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Derivation {
    Close(Closure),
    Continue(NextStep),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NextStep {
    actions: Vec<NextAction>,
    pub diagnostics: Vec<Diagnostic>,
    pub trace: DerivationTrace,
}

impl NextStep {
    pub fn new(
        first: NextAction,
        rest: Vec<NextAction>,
        diagnostics: Vec<Diagnostic>,
        trace: DerivationTrace,
    ) -> Self {
        let mut actions = Vec::with_capacity(rest.len() + 1);
        actions.push(first);
        actions.extend(rest);
        Self {
            actions,
            diagnostics,
            trace,
        }
    }

    pub fn actions(&self) -> &[NextAction] {
        &self.actions
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    ReadyJob(ReadyJob),
    Waiting(WaitingCondition),
    Blocked { reason: BlockedReason },
    AskMainAgent(Question),
    GitOperation(GitOperationIntent),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyJob {
    pub stage: StageId,
    pub persona: Persona,
    pub attempt: u32,
    pub agent_model: AgentModel,
    pub input: InputManifest,
    pub stage_contract_digest: Digest,
    pub estimated_units: Units,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationIntent {
    FormShipCandidate {
        source: CandidateId,
        source_commit: CommitId,
        target: TargetTip,
        strategy: MergeStrategy,
    },
    Merge(ShipBinding),
    CreatePullRequest {
        source: CandidateId,
    },
    CloseIssue,
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    SpecContradiction(String),
    AdversarialReviewExhausted { rounds: u32 },
    RetryExhausted(StageId),
    AuthorizationInsufficient(crate::git_operation::GitOperationKind),
    NoEligibleAgentModel,
    BudgetExhausted(BudgetScope),
    MergeResultMismatch(MergeReconciliation),
    RequiredSkillInvalid { name: String },
    RequiredSkillMissing { name: String },
    NoLegalPath { diagnostics: Vec<Diagnostic> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Question {
    ApproveSpecChange {
        evidence: EvidenceId,
    },
    ResolveBlocked(BlockedReason),
    FinalApproval(ShipCandidateId),
    ConflictScopeNeedsApproval(ShipCandidateId),
    RejectOrAdjustAuthorization(crate::git_operation::GitOperationKind),
    JudgmentFallback(JudgmentPoint),
    ApproveChildClaim(ChildName),
    FindingDisposition {
        evidence: EvidenceId,
        finding: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Diagnostic {
    NonApplicableEvidence {
        evidence: EvidenceId,
        reason: NotApplicableReason,
    },
    ResourcePolicy(String),
    DefinitionLowConfidence(Vec<&'static str>),
    HistoryOnlyResult(JobRef, Vec<BindingMismatch>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum DiagnosticWire {
    NonApplicableEvidence {
        evidence: EvidenceId,
        reason: NotApplicableReason,
    },
    ResourcePolicy(String),
    DefinitionLowConfidence(Vec<String>),
    HistoryOnlyResult(JobRef, Vec<BindingMismatch>),
}

impl<'de> Deserialize<'de> for Diagnostic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match DiagnosticWire::deserialize(deserializer)? {
            DiagnosticWire::NonApplicableEvidence { evidence, reason } => {
                Ok(Self::NonApplicableEvidence { evidence, reason })
            }
            DiagnosticWire::ResourcePolicy(message) => Ok(Self::ResourcePolicy(message)),
            DiagnosticWire::DefinitionLowConfidence(fields) => Ok(Self::DefinitionLowConfidence(
                fields
                    .into_iter()
                    .map(|field| static_spec_field::<D::Error>(&field))
                    .collect::<Result<_, _>>()?,
            )),
            DiagnosticWire::HistoryOnlyResult(job, mismatches) => {
                Ok(Self::HistoryOnlyResult(job, mismatches))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefinitionProblem {
    SpecInvalid,
    SpecStale,
    AuthorizationVersionMismatch,
    PlanMissing,
    PlanStale,
    PlanInvalid,
    GatePinUnresolved,
    SkillSnapshotMissing,
    WorkflowMismatch,
}

/// §4 names the uncertainty payload; §6.4 specifies its definition-problem cases.
pub type UnknownReason = DefinitionProblem;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DefinitionStatus {
    pub ok: bool,
    pub problems: Vec<DefinitionProblem>,
    pub low_confidence: Vec<&'static str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefinitionStatusWire {
    ok: bool,
    problems: Vec<DefinitionProblem>,
    low_confidence: Vec<String>,
}

impl<'de> Deserialize<'de> for DefinitionStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = DefinitionStatusWire::deserialize(deserializer)?;
        Ok(Self {
            ok: wire.ok,
            problems: wire.problems,
            low_confidence: wire
                .low_confidence
                .iter()
                .map(|field| static_spec_field::<D::Error>(field))
                .collect::<Result<_, _>>()?,
        })
    }
}

fn static_spec_field<E>(field: &str) -> Result<&'static str, E>
where
    E: serde::de::Error,
{
    match field {
        "task_class" => Ok("task_class"),
        "sizing_inputs" => Ok("sizing_inputs"),
        "uncertainty" => Ok("uncertainty"),
        "candidate_context" => Ok("candidate_context"),
        "agent_model_context" => Ok("agent_model_context"),
        _ => Err(E::custom("unknown low-confidence field")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceCriterionEvaluation {
    pub id: AcceptanceCriterionId,
    pub verdict: CriterionVerdict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionVerdict {
    Satisfied {
        evidence: EvidenceId,
    },
    Failed {
        evidence: EvidenceId,
        dispositions: Vec<FindingDisposition>,
    },
    Missing,
    Unknown(UnknownReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProduceReason {
    Initial,
    AlreadyRunning,
    IntegrationRepair { evidence: EvidenceId },
    Retry,
    Reassign,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Producer {
    Stage {
        stage: StageId,
        input: StageInput,
        reason: ProduceReason,
    },
    WaitChildren(Vec<ClaimId>),
    WaitGit(OperationId),
    WaitQueueTurn,
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizedProducer {
    Stage {
        stage: StageId,
        input: StageInput,
        reason: ProduceReason,
        attempt: u32,
        agent_model: AgentModel,
        input_manifest: InputManifest,
        stage_contract_digest: Digest,
        estimated_units: Units,
    },
    WaitChildren(Vec<ClaimId>),
    WaitGit(OperationId),
    WaitQueueTurn,
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledProducer {
    ReadyJob(ReadyJob),
    Waiting(WaitingCondition),
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconcileSummary {
    pub applied_results: Vec<JobResult>,
    pub history_only: Vec<(JobRef, Vec<BindingMismatch>)>,
    pub pending_git_ops: Vec<OperationId>,
    pub target_moved_to: Option<CommitId>,
    pub merge_reconciliation: Option<MergeReconciliation>,
    pub current_tip: CommitId,
    pub current_source: Option<CandidateId>,
    pub active_ship: Option<ShipCandidate>,
    pub children_terminal: BTreeMap<ChildName, Option<CandidateId>>,
    pub running_current: Vec<JobRef>,
    pub retry_counts: BTreeMap<StageId, u32>,
    pub adversarial_rounds: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationTrace {
    pub reconciled: ReconcileSummary,
    pub definitions: DefinitionStatus,
    pub criteria: Vec<AcceptanceCriterionEvaluation>,
    pub producers: Vec<Producer>,
    pub authorized: Vec<AuthorizedProducer>,
    pub removed: Vec<(Producer, BlockedReason)>,
    pub scheduled: Vec<ScheduledProducer>,
    pub judgments: Vec<Judgment>,
    pub queue_event: Option<MergeQueueEvent>,
    pub derived_approval: Option<DecisionKind>,
}

#[cfg(test)]
mod wp7_tests {
    use super::{
        BlockedReason, DefinitionProblem, DefinitionStatus, DerivationTrace, Diagnostic,
        NextAction, NextStep, ReconcileSummary, WaitingCondition,
    };
    use crate::budget::BudgetScope;
    use crate::evidence::NotApplicableReason;
    use crate::git_operation::{GitOperationKind, MergeReconciliation};
    use crate::ids::{CommitId, EvidenceId, StageId};
    use std::collections::BTreeMap;

    fn empty_trace() -> DerivationTrace {
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: CommitId::from("tip"),
                current_source: None,
                active_ship: None,
                children_terminal: BTreeMap::new(),
                running_current: Vec::new(),
                retry_counts: BTreeMap::new(),
                adversarial_rounds: 0,
            },
            definitions: DefinitionStatus {
                ok: true,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: Vec::new(),
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        }
    }

    #[test]
    fn next_step_constructor_keeps_actions_nonempty() {
        let step = NextStep::new(
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel,
            },
            Vec::new(),
            Vec::new(),
            empty_trace(),
        );

        assert_eq!(step.actions().len(), 1);
        assert!(matches!(
            step.actions().first(),
            Some(NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            })
        ));
    }

    #[test]
    fn blocked_reason_variants_are_the_specified_set() {
        fn classify(reason: &BlockedReason) -> &'static str {
            match reason {
                BlockedReason::SpecContradiction(_) => "spec_contradiction",
                BlockedReason::AdversarialReviewExhausted { .. } => "adversarial_review_exhausted",
                BlockedReason::RetryExhausted(_) => "retry_exhausted",
                BlockedReason::AuthorizationInsufficient(_) => "authorization_insufficient",
                BlockedReason::NoEligibleAgentModel => "no_eligible_agent_model",
                BlockedReason::BudgetExhausted(_) => "budget_exhausted",
                BlockedReason::MergeResultMismatch(_) => "merge_result_mismatch",
                BlockedReason::RequiredSkillInvalid { .. } => "required_skill_invalid",
                BlockedReason::RequiredSkillMissing { .. } => "required_skill_missing",
                BlockedReason::NoLegalPath { .. } => "no_legal_path",
            }
        }

        assert_eq!(
            classify(&BlockedReason::NoEligibleAgentModel),
            "no_eligible_agent_model"
        );
    }

    #[test]
    fn next_step_and_blocked_reason_json_roundtrip() {
        let step = NextStep::new(
            NextAction::Waiting(WaitingCondition::AgentCapacity),
            vec![NextAction::Blocked {
                reason: BlockedReason::BudgetExhausted(BudgetScope::Claim),
            }],
            Vec::new(),
            empty_trace(),
        );
        let step_json = serde_json::to_value(&step).unwrap();
        assert_eq!(step_json["actions"].as_array().unwrap().len(), 2);
        assert_eq!(step_json["actions"][0]["waiting"], "agent_capacity");

        let reasons = [
            BlockedReason::SpecContradiction("conflicting constraints".into()),
            BlockedReason::AdversarialReviewExhausted { rounds: 8 },
            BlockedReason::RetryExhausted(StageId::from("build")),
            BlockedReason::AuthorizationInsufficient(GitOperationKind::Merge),
            BlockedReason::NoEligibleAgentModel,
            BlockedReason::BudgetExhausted(BudgetScope::Claim),
            BlockedReason::MergeResultMismatch(MergeReconciliation::Pending),
            BlockedReason::RequiredSkillInvalid {
                name: "domain-modeling".into(),
            },
            BlockedReason::RequiredSkillMissing {
                name: "domain-modeling".into(),
            },
            BlockedReason::NoLegalPath {
                diagnostics: vec![Diagnostic::ResourcePolicy("unavailable".into())],
            },
        ];
        for reason in reasons {
            let value = serde_json::to_value(&reason).unwrap();
            let decoded: BlockedReason = serde_json::from_value(value).unwrap();
            assert_eq!(decoded, reason);
        }
    }

    #[test]
    fn handwritten_diagnostic_and_definition_status_deserializers_validate_wire_data() {
        let diagnostic = Diagnostic::NonApplicableEvidence {
            evidence: EvidenceId::from("evidence"),
            reason: NotApplicableReason::FreshnessExpired,
        };
        let diagnostic_value = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(
            serde_json::from_value::<Diagnostic>(diagnostic_value.clone()).unwrap(),
            diagnostic
        );
        let mut diagnostic_with_unknown_field = diagnostic_value;
        diagnostic_with_unknown_field["non_applicable_evidence"]["unexpected"] =
            serde_json::json!(true);
        assert!(serde_json::from_value::<Diagnostic>(diagnostic_with_unknown_field).is_err());

        let status = DefinitionStatus {
            ok: false,
            problems: vec![DefinitionProblem::PlanInvalid],
            low_confidence: vec!["task_class", "uncertainty"],
        };
        let status_value = serde_json::to_value(&status).unwrap();
        assert_eq!(
            serde_json::from_value::<DefinitionStatus>(status_value.clone()).unwrap(),
            status
        );
        let mut status_with_unknown_field = status_value;
        status_with_unknown_field["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<DefinitionStatus>(status_with_unknown_field).is_err());
        assert!(
            serde_json::from_value::<DefinitionStatus>(serde_json::json!({
                "ok": true,
                "problems": [],
                "low_confidence": ["not_a_spec_field"]
            }))
            .is_err()
        );
    }
}
