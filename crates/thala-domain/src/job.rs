use crate::authorization::AgentModel;
use crate::digest::Digest;
use crate::ids::CandidateId;
use crate::ids::{
    ClaimId, DomainError, JobId, OperationId, ReservationId, Seq, ShipCandidateId, StageId,
};
use crate::persona::Persona;
use crate::skill::SkillListSnapshot;
use crate::snapshot::SnapshotKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

macro_rules! public_copy_enum {
    ($name:ident { $($body:tt)* }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($body)* }
    };
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRef {
    pub job: JobId,
    pub attempt: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shell {
    Bash,
    PowerShell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputManifest {
    pub skill_list_digest: Digest,
    pub required_skill_digests: BTreeSet<Digest>,
    pub seed_inputs: BTreeMap<String, Digest>,
    pub candidate_input: Option<CandidateId>,
    pub ship_candidate_input: Option<ShipCandidateId>,
    pub memory_bundle: Option<Digest>,
}

impl InputManifest {
    pub fn new(manifest: Self, list: &SkillListSnapshot) -> Result<Self, DomainError> {
        for digest in &manifest.required_skill_digests {
            let entry = list.entries.iter().find(|entry| entry.digest == *digest);
            match entry {
                None => {
                    return Err(DomainError::RequiredSkillMissing {
                        name: digest.to_string(),
                    })
                }
                Some(entry) => match &entry.validation {
                    crate::skill::SkillValidation::Valid => {}
                    crate::skill::SkillValidation::Invalid { reason } => {
                        return Err(DomainError::RequiredSkillInvalid {
                            name: entry.name.clone(),
                            reason: reason.clone(),
                        });
                    }
                },
            }
        }
        Ok(manifest)
    }

    pub fn digest(&self) -> Digest {
        Digest::of(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeEnvelope {
    pub runtime_instance_id: String,
    pub pid: u64,
    pub process_start_time: u64,
    pub process_group_id: u64,
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Ready,
    Launched(RuntimeEnvelope),
    Terminal { collected: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub r#ref: JobRef,
    pub claim: ClaimId,
    pub stage: StageId,
    pub persona: Persona,
    pub agent_model: AgentModel,
    pub shell: Shell,
    pub stage_contract_digest: Digest,
    pub input: InputManifest,
    pub reservation: ReservationId,
    pub generation: u32,
    pub state: JobState,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResultBinding {
    pub job: JobRef,
    pub stage_contract_digest: Digest,
    pub input_manifest_digest: Digest,
    pub runtime_instance_id: String,
    pub resolved_agent_model: AgentModel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOutcome {
    Completed { payload: serde_json::Value },
    Failed(FailureClass),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResult {
    pub binding: JobResultBinding,
    pub outcome: JobOutcome,
    pub used_skills: Vec<(String, Digest)>,
    pub result_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultAcceptance {
    Applied,
    HistoryOnly(Vec<BindingMismatch>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingMismatch {
    JobId,
    Attempt,
    StageContract,
    InputManifest,
    RuntimeInstance,
    AgentModel,
}

/// Compares immutable result bindings; callers turn an AgentModel mismatch into a
/// `ContractViolation` and refuse evidence acceptance.
pub fn accept_job_result(job: &Job, result: &JobResult) -> ResultAcceptance {
    let binding = &result.binding;
    let mut mismatches = Vec::new();
    if job.r#ref.job != binding.job.job {
        mismatches.push(BindingMismatch::JobId);
    }
    if job.r#ref.attempt != binding.job.attempt {
        mismatches.push(BindingMismatch::Attempt);
    }
    if job.stage_contract_digest != binding.stage_contract_digest {
        mismatches.push(BindingMismatch::StageContract);
    }
    if job.input.digest() != binding.input_manifest_digest {
        mismatches.push(BindingMismatch::InputManifest);
    }
    let expected_runtime = match &job.state {
        JobState::Launched(env) => Some(env.runtime_instance_id.as_str()),
        _ => None,
    };
    if expected_runtime != Some(binding.runtime_instance_id.as_str()) {
        mismatches.push(BindingMismatch::RuntimeInstance);
    }
    if job.agent_model != binding.resolved_agent_model {
        mismatches.push(BindingMismatch::AgentModel);
    }
    if mismatches.is_empty() {
        ResultAcceptance::Applied
    } else {
        ResultAcceptance::HistoryOnly(mismatches)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    RateLimited,
    WeeklyQuotaLow,
    WeeklyQuotaExhausted,
    Capacity,
    Auth,
    Sandbox,
    ExecutorConfig,
    ModelUnavailable,
    ModelMismatch,
    ContractViolation,
    OutputInvalid,
    Timeout,
    ProcessCrash,
    InputMutation,
    BranchMutation,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    Retry,
    Reassign,
    Wait(WaitingCondition),
    Semantic,
    Blocked,
}

impl FailureClass {
    pub fn recovery(&self) -> Recovery {
        match self {
            // This static classification has no observed subscription or retry-after value;
            // next-step derivation must replace these placeholders from resource facts.
            Self::RateLimited => Recovery::Wait(WaitingCondition::RateLimitRetryAfter {
                subscription: String::new(),
                retry_after_secs: None,
            }),
            Self::WeeklyQuotaLow
            | Self::WeeklyQuotaExhausted
            | Self::ModelUnavailable
            | Self::ModelMismatch => Recovery::Reassign,
            Self::Capacity => Recovery::Wait(WaitingCondition::AgentCapacity),
            Self::Auth | Self::Sandbox | Self::ExecutorConfig => Recovery::Blocked,
            Self::Timeout | Self::ProcessCrash => Recovery::Retry,
            Self::ContractViolation
            | Self::OutputInvalid
            | Self::InputMutation
            | Self::BranchMutation
            | Self::Unknown => Recovery::Semantic,
        }
    }
}

// This value is needed by FailureClass::recovery before the later next-step module is built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeEvent {
    CoreRestart,
    DaemonRestart,
    ConfirmedAbsent,
}

pub fn generation_after(current: u32, event: &RuntimeEvent) -> u32 {
    match event {
        RuntimeEvent::CoreRestart | RuntimeEvent::DaemonRestart => current,
        RuntimeEvent::ConfirmedAbsent => current.saturating_add(1),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivenessReason {
    DifferentRuntimeInstance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Liveness {
    Impossible(LivenessReason),
    Unknown,
}

pub fn liveness(envelope: &RuntimeEnvelope, current_instance: &str) -> Liveness {
    if envelope.runtime_instance_id == current_instance {
        Liveness::Unknown
    } else {
        Liveness::Impossible(LivenessReason::DifferentRuntimeInstance)
    }
}

public_copy_enum!(LaunchRefusal {
    JobNotCurrent,
    AuthorizationDoesNotApply,
    AgentModelIneligible,
    ReservationInvalid,
    PinnedSnapshotMissing,
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRecheck {
    pub job_current: bool,
    pub authorization_applies: bool,
    pub agent_model_eligible: bool,
    pub reservation_valid: bool,
    pub pinned_snapshots_present: bool,
}

impl LaunchRecheck {
    pub fn may_launch(&self) -> Result<(), Vec<LaunchRefusal>> {
        let mut refusal = Vec::new();
        if !self.job_current {
            refusal.push(LaunchRefusal::JobNotCurrent);
        }
        if !self.authorization_applies {
            refusal.push(LaunchRefusal::AuthorizationDoesNotApply);
        }
        if !self.agent_model_eligible {
            refusal.push(LaunchRefusal::AgentModelIneligible);
        }
        if !self.reservation_valid {
            refusal.push(LaunchRefusal::ReservationInvalid);
        }
        if !self.pinned_snapshots_present {
            refusal.push(LaunchRefusal::PinnedSnapshotMissing);
        }
        if refusal.is_empty() {
            Ok(())
        } else {
            Err(refusal)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JobId;
    use crate::skill::{SkillListEntry, SkillValidation};

    fn model() -> AgentModel {
        AgentModel {
            harness: "cli".into(),
            model: "m".into(),
        }
    }
    fn list(validation: SkillValidation) -> SkillListSnapshot {
        SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "must".into(),
                description: "required".into(),
                digest: Digest([4; 32]),
                validation,
            }],
            scanned_seq: Seq(1),
        }
    }
    fn manifest(required: BTreeSet<Digest>) -> InputManifest {
        InputManifest {
            skill_list_digest: Digest([1; 32]),
            required_skill_digests: required,
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
        }
    }
    fn job() -> Job {
        Job {
            r#ref: JobRef {
                job: JobId("job".into()),
                attempt: 2,
            },
            claim: ClaimId("claim".into()),
            stage: StageId("stage".into()),
            persona: Persona::Builder,
            agent_model: model(),
            shell: Shell::Bash,
            stage_contract_digest: Digest([2; 32]),
            input: manifest(BTreeSet::new()),
            reservation: ReservationId("r".into()),
            generation: 3,
            state: JobState::Launched(RuntimeEnvelope {
                runtime_instance_id: "instance".into(),
                pid: 1,
                process_start_time: 1,
                process_group_id: 1,
                nonce: "n".into(),
            }),
            current: true,
        }
    }
    fn result(binding: JobResultBinding) -> JobResult {
        JobResult {
            binding,
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"data":"not hashed"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(9),
        }
    }
    fn binding(job: &Job) -> JobResultBinding {
        JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "instance".into(),
            resolved_agent_model: job.agent_model.clone(),
        }
    }

    #[test]
    fn input_manifest_missing_invalid_and_valid_required_skills() {
        let missing = manifest(BTreeSet::from([Digest([8; 32])]));
        assert!(matches!(
            InputManifest::new(missing, &list(SkillValidation::Valid)),
            Err(DomainError::RequiredSkillMissing { .. })
        ));
        let invalid = manifest(BTreeSet::from([Digest([4; 32])]));
        assert_eq!(
            InputManifest::new(
                invalid,
                &list(SkillValidation::Invalid {
                    reason: "bad schema".into()
                })
            ),
            Err(DomainError::RequiredSkillInvalid {
                name: "must".into(),
                reason: "bad schema".into()
            })
        );
        let valid = manifest(BTreeSet::from([Digest([4; 32])]));
        assert!(InputManifest::new(valid, &list(SkillValidation::Valid)).is_ok());
    }

    #[test]
    fn accept_job_result_checks_six_binding_fields_and_ignores_payload_hash() {
        let job = job();
        let good_binding = binding(&job);
        assert_eq!(
            accept_job_result(&job, &result(good_binding.clone())),
            ResultAcceptance::Applied
        );
        let mut cases = Vec::new();
        let mut v = good_binding.clone();
        v.job.job = JobId("other".into());
        cases.push((v, BindingMismatch::JobId));
        let mut v = good_binding.clone();
        v.job.attempt += 1;
        cases.push((v, BindingMismatch::Attempt));
        let mut v = good_binding.clone();
        v.stage_contract_digest = Digest([3; 32]);
        cases.push((v, BindingMismatch::StageContract));
        let mut v = good_binding.clone();
        v.input_manifest_digest = Digest([3; 32]);
        cases.push((v, BindingMismatch::InputManifest));
        let mut v = good_binding.clone();
        v.runtime_instance_id = "other".into();
        cases.push((v, BindingMismatch::RuntimeInstance));
        let mut v = good_binding;
        v.resolved_agent_model.model = "other".into();
        cases.push((v, BindingMismatch::AgentModel));
        for (binding, mismatch) in cases {
            assert_eq!(
                accept_job_result(&job, &result(binding)),
                ResultAcceptance::HistoryOnly(vec![mismatch])
            );
        }
    }

    #[test]
    fn accept_job_result_requires_launched_runtime_and_keeps_model_mismatch_history_only() {
        let launched = job();
        let mut terminal = launched.clone();
        terminal.state = JobState::Terminal { collected: false };
        assert_eq!(
            accept_job_result(&terminal, &result(binding(&launched))),
            ResultAcceptance::HistoryOnly(vec![BindingMismatch::RuntimeInstance])
        );

        let mut wrong_model = binding(&launched);
        wrong_model.resolved_agent_model.model = "other".into();
        // WP9 consumes this mismatch as a ContractViolation and rejects its evidence.
        assert_eq!(
            accept_job_result(&launched, &result(wrong_model)),
            ResultAcceptance::HistoryOnly(vec![BindingMismatch::AgentModel])
        );
    }

    #[test]
    fn launch_recheck_has_five_independent_refusals() {
        let valid = LaunchRecheck {
            job_current: true,
            authorization_applies: true,
            agent_model_eligible: true,
            reservation_valid: true,
            pinned_snapshots_present: true,
        };
        assert_eq!(valid.may_launch(), Ok(()));
        let cases = [
            LaunchRefusal::JobNotCurrent,
            LaunchRefusal::AuthorizationDoesNotApply,
            LaunchRefusal::AgentModelIneligible,
            LaunchRefusal::ReservationInvalid,
            LaunchRefusal::PinnedSnapshotMissing,
        ];
        for (index, expected) in cases.into_iter().enumerate() {
            let mut changed = valid;
            match index {
                0 => changed.job_current = false,
                1 => changed.authorization_applies = false,
                2 => changed.agent_model_eligible = false,
                3 => changed.reservation_valid = false,
                _ => changed.pinned_snapshots_present = false,
            }
            assert_eq!(changed.may_launch(), Err(vec![expected]));
        }
    }

    #[test]
    fn generation_and_liveness_follow_runtime_identity_rules() {
        assert_eq!(generation_after(4, &RuntimeEvent::CoreRestart), 4);
        assert_eq!(generation_after(4, &RuntimeEvent::DaemonRestart), 4);
        assert_eq!(generation_after(4, &RuntimeEvent::ConfirmedAbsent), 5);
        let envelope = match job().state {
            JobState::Launched(envelope) => envelope,
            _ => unreachable!(),
        };
        assert_eq!(liveness(&envelope, "instance"), Liveness::Unknown);
        assert_eq!(
            liveness(&envelope, "other"),
            Liveness::Impossible(LivenessReason::DifferentRuntimeInstance)
        );
    }

    #[test]
    fn failure_class_recovery_table_has_sixteen_cases() {
        use FailureClass::*;
        let rows = [
            (RateLimited, "wait"),
            (WeeklyQuotaLow, "reassign"),
            (WeeklyQuotaExhausted, "reassign"),
            (Capacity, "wait"),
            (Auth, "blocked"),
            (Sandbox, "blocked"),
            (ExecutorConfig, "blocked"),
            (ModelUnavailable, "reassign"),
            (ModelMismatch, "reassign"),
            (ContractViolation, "semantic"),
            (OutputInvalid, "semantic"),
            (Timeout, "retry"),
            (ProcessCrash, "retry"),
            (InputMutation, "semantic"),
            (BranchMutation, "semantic"),
            (Unknown, "semantic"),
        ];
        assert_eq!(rows.len(), 16);
        for (failure, expected) in rows {
            let actual = match failure.recovery() {
                Recovery::Wait(_) => "wait",
                Recovery::Reassign => "reassign",
                Recovery::Blocked => "blocked",
                Recovery::Retry => "retry",
                Recovery::Semantic => "semantic",
            };
            assert_eq!(actual, expected);
        }
        assert_eq!(
            FailureClass::RateLimited.recovery(),
            Recovery::Wait(WaitingCondition::RateLimitRetryAfter {
                subscription: String::new(),
                retry_after_secs: None,
            })
        );
        assert_eq!(
            FailureClass::Capacity.recovery(),
            Recovery::Wait(WaitingCondition::AgentCapacity)
        );
    }
}
