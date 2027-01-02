use crate::agent::BuildInputKind;
use crate::authorization::AgentModel;
use crate::digest::Digest;
use crate::ids::CandidateId;
use crate::ids::{
    BuildId, ChildName, ClaimId, CommitId, DomainError, JobId, ReservationId, Seq, ShipCandidateId,
    StageId,
};
use crate::persona::Persona;
use crate::plan::{resolve_required_skills, Stage};
use crate::skill::SkillListSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRef {
    pub job: JobId,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UidLeaseId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CredentialGrantId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UidPoolKind {
    Planner,
    Builder,
    Reviewer,
    CandidateTest,
}

pub fn uid_pool_for(persona: Persona, local_gate: bool) -> UidPoolKind {
    if local_gate {
        UidPoolKind::CandidateTest
    } else {
        match persona {
            Persona::Planner => UidPoolKind::Planner,
            Persona::Builder => UidPoolKind::Builder,
            Persona::Reviewer => UidPoolKind::Reviewer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UidLeaseRecord {
    pub id: UidLeaseId,
    pub pool: UidPoolKind,
    pub uid: u32,
    pub gid: u32,
    pub job: JobRef,
    pub leased_seq: Seq,
    pub processes_cleared_seq: Option<Seq>,
    pub released_seq: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UidLeaseFacts {
    pub collected: bool,
    pub tree_exit_recorded: bool,
    pub live_pids_with_uid: Vec<u32>,
    pub home_removed: bool,
    pub tmpdir_removed: bool,
    pub candidate_test_removed: bool,
    pub worktree_released: bool,
    pub attempt_objects_removed: bool,
    pub residual_files_with_uid: u32,
    pub residual_ipc_with_uid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UidReleaseCondition {
    Releasable,
    NotCollected,
    TreeExitMissing,
    ProcessesRemain { pids: Vec<u32> },
    CleanupPending,
}

pub fn uid_release_condition(facts: &UidLeaseFacts) -> UidReleaseCondition {
    if !facts.tree_exit_recorded {
        return UidReleaseCondition::TreeExitMissing;
    }
    if !facts.live_pids_with_uid.is_empty() {
        return UidReleaseCondition::ProcessesRemain {
            pids: facts.live_pids_with_uid.clone(),
        };
    }
    if !facts.collected {
        return UidReleaseCondition::NotCollected;
    }
    if !facts.home_removed
        || !facts.tmpdir_removed
        || !facts.candidate_test_removed
        || !facts.worktree_released
        || !facts.attempt_objects_removed
        || facts.residual_files_with_uid != 0
        || facts.residual_ipc_with_uid != 0
    {
        UidReleaseCondition::CleanupPending
    } else {
        UidReleaseCondition::Releasable
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialGrantStateKind {
    Intended,
    Materialized,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialGrantRecord {
    pub id: CredentialGrantId,
    pub job: JobRef,
    pub harness: crate::agent::HarnessKind,
    pub files: Vec<String>,
    pub state: CredentialGrantStateKind,
    pub refreshed_in_attempt: Option<bool>,
    pub seq: Seq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shell {
    Bash,
    // The jobs.shell CHECK in 0001_init.sql accepts the tag "powershell", not "power_shell".
    #[serde(rename = "powershell")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_build: Option<BuildId>,
    /// M5 additive（§4.3a，m5-owner-64 (i)）：integrator stage 宣告的每個 ChildOutput(name) → 該 spawned
    /// 子 claim 的就緒 candidate；空時不序列化，既有 manifest JSON 與 digest 不變。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_inputs: BTreeMap<ChildName, CandidateId>,
}

impl InputManifest {
    pub fn new(manifest: Self, list: &SkillListSnapshot) -> Result<Self, DomainError> {
        let mut by_digest = list.by_digest();
        for digest in &manifest.required_skill_digests {
            match by_digest(digest) {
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

/// §6.6／§7.5(a)（§13.8 wp5-dev-13）：stage 在 launch 當下實際需要的 skill digest 集合。
/// 名稱以最新清單解析（新 job 用新 digest）；`stage.required_skill_digests` 中仍在清單（不論 Valid／Invalid）
/// 的 digest 保留；不在清單的 digest 在 stage **有**名稱宣告時視為被名稱解析取代而退休，stage **沒有**
/// 名稱宣告時一律保留（明確 pin 消失 → `InputManifest::new` 回 `RequiredSkillMissing`，fail-closed）。
/// `input_manifest`（§6.6）與 `input_manifest_covers_stage`（G8）同源使用。
pub fn stage_required_skill_digests(
    stage: &Stage,
    list: &SkillListSnapshot,
) -> Result<BTreeSet<Digest>, DomainError> {
    stage_required_skill_digests_with_adopted(stage, list, None)
}

/// M3 preserves explicit pins while retiring digests that were resolved from names at adoption.
/// As with `stage_required_skill_digests`, unresolved names are returned as a domain error.
pub fn stage_required_skill_digests_with_adopted(
    stage: &Stage,
    latest: &SkillListSnapshot,
    adopted: Option<&SkillListSnapshot>,
) -> Result<BTreeSet<Digest>, DomainError> {
    if stage.required_skill_names.is_empty() {
        return Ok(stage.required_skill_digests.clone());
    }
    // 名稱解析成功時，第一筆同名記錄必定有效，毋須再次查找有效的同名項目。
    let mut required = resolve_required_skills(&stage.required_skill_names, latest)?;
    if stage.required_skill_digests.is_empty() {
        return Ok(required);
    }
    if let Some(adopted) = adopted {
        // 採信時的同名項目全部退休，包含重複名稱或已失效的項目。新解析的 digest 仍保留。
        let mut pins = stage.required_skill_digests.clone();
        for entry in &adopted.entries {
            if stage.required_skill_names.contains(&entry.name) {
                pins.remove(&entry.digest);
            }
        }
        required.extend(pins);
    } else {
        // 無採信清單時只保留最新清單中仍存在的舊 digest。
        for entry in &latest.entries {
            if stage.required_skill_digests.contains(&entry.digest) {
                required.insert(entry.digest);
            }
        }
    }
    Ok(required)
}

pub fn input_manifest_covers_stage(
    manifest: &InputManifest,
    stage: &Stage,
    list: &SkillListSnapshot,
) -> Result<(), DomainError> {
    input_manifest_covers_stage_with_adopted(manifest, stage, list, None)
}

pub(crate) fn input_manifest_covers_stage_with_adopted(
    manifest: &InputManifest,
    stage: &Stage,
    list: &SkillListSnapshot,
    adopted: Option<&SkillListSnapshot>,
) -> Result<(), DomainError> {
    for digest in &stage_required_skill_digests_with_adopted(stage, list, adopted)? {
        if !manifest.required_skill_digests.contains(digest) {
            let name = list
                .entries
                .iter()
                .find(|entry| entry.digest == *digest)
                .map(|entry| entry.name.clone())
                .unwrap_or_else(|| digest.to_string());
            return Err(DomainError::RequiredSkillMissing { name });
        }
    }
    Ok(())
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
    /// Most recent launch envelope, retained after state transitions to Terminal.
    pub last_runtime_envelope: Option<RuntimeEnvelope>,
    pub current: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobWire {
    r#ref: JobRef,
    claim: ClaimId,
    stage: StageId,
    persona: Persona,
    agent_model: AgentModel,
    shell: Shell,
    stage_contract_digest: Digest,
    input: InputManifest,
    reservation: ReservationId,
    generation: u32,
    state: JobState,
    last_runtime_envelope: Option<RuntimeEnvelope>,
    current: bool,
}

impl<'de> Deserialize<'de> for Job {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = JobWire::deserialize(deserializer)?;
        if let JobState::Launched(envelope) = &wire.state {
            if wire.last_runtime_envelope.as_ref() != Some(envelope) {
                return Err(serde::de::Error::custom(
                    "launched job state must match last runtime envelope",
                ));
            }
        }
        Ok(Self {
            r#ref: wire.r#ref,
            claim: wire.claim,
            stage: wire.stage,
            persona: wire.persona,
            agent_model: wire.agent_model,
            shell: wire.shell,
            stage_contract_digest: wire.stage_contract_digest,
            input: wire.input,
            reservation: wire.reservation,
            generation: wire.generation,
            state: wire.state,
            last_runtime_envelope: wire.last_runtime_envelope,
            current: wire.current,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResultBinding {
    pub job: JobRef,
    pub stage_contract_digest: Digest,
    pub input_manifest_digest: Digest,
    pub runtime_instance_id: String,
    pub resolved_agent_model: AgentModel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_build: Option<BuildId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOutcome {
    Completed { payload: serde_json::Value },
    Failed(FailureClass),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuilderBlockerKind {
    SpecConflict,
    NotFixableByFileChanges,
}

/// builder 只回報修復限制，不替主 agent 改判 finding。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuilderBlockerRecord {
    pub kind: BuilderBlockerKind,
    pub evidence: crate::ids::EvidenceId,
    pub finding: String,
    pub reason: crate::ids::NonEmptyString,
}

impl JobOutcome {
    /// 只有明確的結構化回報才交主 agent，summary 仍只用於顯示。
    pub fn builder_blocker(&self) -> Option<BuilderBlockerRecord> {
        let Self::Completed { payload } = self else {
            return None;
        };
        let value = payload.get("blocker")?;
        if payload
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "blocker" | "summary"))
            || payload
                .get("summary")
                .is_some_and(|summary| !summary.is_string())
        {
            return None;
        }
        let blocker = BuilderBlockerRecord::deserialize(value).ok()?;
        (!blocker.finding.trim().is_empty()).then_some(blocker)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResult {
    pub binding: JobResultBinding,
    pub outcome: JobOutcome,
    pub used_skills: Vec<(String, Digest)>,
    pub result_seq: Seq,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_exit: Option<i32>,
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
    BuildId,
}

pub const BUILD_MEASUREMENT_BLOCK_REASON: &str =
    "無法量測 BuildId，請檢查 baseline.json 與啟動時的摘要是否一致，以及 job 記錄中的 worktree 量測錯誤";

impl JobResult {
    /// 用於已指定 expected_build 的 job。收取端將無法完成量測記為執行設定錯誤。
    pub fn failed_to_measure_build(&self) -> bool {
        self.binding.actual_build.is_none()
            && matches!(
                self.outcome,
                JobOutcome::Failed(FailureClass::ExecutorConfig)
            )
    }
}

/// 只有量測失敗而無實測值時才另計連續次數。實際測得別的 build、其他綁定不符，
/// 或沒有量測失敗事實的缺值，仍走原來的契約違規處理。
pub(crate) fn history_only_failure(
    result: &JobResult,
    mismatches: &[BindingMismatch],
) -> Option<FailureClass> {
    if mismatches == [BindingMismatch::BuildId] && result.failed_to_measure_build() {
        return Some(FailureClass::ExecutorConfig);
    }
    (mismatches.contains(&BindingMismatch::AgentModel)
        || mismatches.contains(&BindingMismatch::BuildId))
    .then_some(FailureClass::ContractViolation)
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
        JobState::Launched(envelope) => job
            .last_runtime_envelope
            .as_ref()
            .filter(|last| *last == envelope)
            .map(|last| last.runtime_instance_id.as_str()),
        JobState::Ready | JobState::Terminal { .. } => job
            .last_runtime_envelope
            .as_ref()
            .map(|env| env.runtime_instance_id.as_str()),
    };
    if expected_runtime != Some(binding.runtime_instance_id.as_str()) {
        mismatches.push(BindingMismatch::RuntimeInstance);
    }
    if job.agent_model != binding.resolved_agent_model {
        mismatches.push(BindingMismatch::AgentModel);
    }
    if job
        .input
        .expected_build
        .is_some_and(|expected| binding.actual_build != Some(expected))
    {
        mismatches.push(BindingMismatch::BuildId);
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
    Wait(WaitKind),
    Semantic,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    RateLimit,
    // 目前沒有失敗類別對應它：Capacity 失敗改為 Reassign；本機格數已滿的等待走 resource_capacity_wait。
    AgentCapacity,
}

impl FailureClass {
    pub fn recovery(&self) -> Recovery {
        match self {
            Self::RateLimited => Recovery::Wait(WaitKind::RateLimit),
            Self::WeeklyQuotaLow
            | Self::WeeklyQuotaExhausted
            | Self::ModelUnavailable
            | Self::ModelMismatch
            | Self::Capacity => Recovery::Reassign,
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
    if current_instance.is_empty() || envelope.runtime_instance_id == current_instance {
        Liveness::Unknown
    } else {
        Liveness::Impossible(LivenessReason::DifferentRuntimeInstance)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum LaunchRefusal {
    JobNotCurrent,
    AuthorizationDoesNotApply,
    AgentModelIneligible,
    ReservationInvalid,
    PinnedSnapshotMissing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRecheck {
    pub job_current: bool,
    pub authorization_applies: bool,
    pub agent_model_eligible: bool,
    pub reservation_valid: bool,
    pub pinned_snapshots_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessTreeRef {
    ProcessGroup { pgid: u64 },
    JobObject { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchKind {
    Harness,
    Gate {
        gate: crate::gate::GateIdentity,
        command: String,
        required_environment: String,
        runner: Option<crate::agent::GateRunnerKind>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Process isolation boundary for local gate and harness launches.
pub enum JobIsolation {
    /// The job runs under a UID separated from Core and the user's session.
    UidSeparated,
    /// The job shares Core's UID and is permitted only by explicit authorization opt-in.
    SameUidOptIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRecord {
    pub format_version: u32,
    pub job: JobRef,
    pub claim: ClaimId,
    pub stage: StageId,
    pub persona: Persona,
    pub kind: LaunchKind,
    pub agent_model: AgentModel,
    pub shell: Shell,
    pub shell_program: String,
    pub stage_contract_digest: Digest,
    pub input_manifest_digest: Digest,
    pub skill_list_digest: Digest,
    pub materialized_skills: Vec<(String, Digest)>,
    pub skill_mount: String,
    pub runtime_instance_id: String,
    pub nonce: String,
    pub isolation: JobIsolation,
    pub worktree_path: Option<String>,
    pub job_home: String,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub uid_gid: Option<(u32, u32)>,
    pub timeout_secs: u64,
    pub launch_commit: Option<CommitId>,
    pub worktrees_before: BTreeSet<String>,
    pub seed_digests: BTreeMap<String, Digest>,
    pub checkout_baseline_digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_input: Option<BuildInputKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRecord {
    pub format_version: u32,
    pub job: JobRef,
    pub envelope: RuntimeEnvelope,
    pub resolved_agent_model: AgentModel,
    pub process_tree: ProcessTreeRef,
    pub isolation: JobIsolation,
    pub launched_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalRecord {
    pub format_version: u32,
    pub job: JobRef,
    pub runtime_instance_id: String,
    pub nonce: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stragglers_killed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_retry_after_secs: Option<u64>,
    /// Sanitized rollout quota observations collected by the job UID (M4 WP7 adv2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_windows: Vec<crate::resource::QuotaWindowRecord>,
    pub observed_agent_model: Option<AgentModel>,
    pub payload: Option<serde_json::Value>,
    pub failure_markers: BTreeSet<crate::agent::FailureMarker>,
    pub used_skills: Vec<(String, Digest)>,
    pub skill_usage_reported: bool,
    pub skills_after: Vec<(String, Digest)>,
    pub build_location: Option<crate::agent::BuildLocationFacts>,
    pub workspace_check: Option<WorkspaceCheckFacts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackedFileBaseline {
    pub path: String,
    pub mode: u32,
    pub digest: Digest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCheckFacts {
    pub head_branch: Option<String>,
    pub head_commit: Option<CommitId>,
    pub head_descends_from_launch: bool,
    pub registered_branch: Option<String>,
    pub worktrees_after: BTreeSet<String>,
    pub seed_digests_after: BTreeMap<String, Digest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessFacts {
    pub readable: bool,
    pub leader_present: bool,
    pub leader_start_time_matches: Option<bool>,
    pub nonce_matches: Option<bool>,
    pub tree_member_count: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectOutcome {
    Alive,
    Exited,
    ForeignProcess,
    Unreadable,
}

pub fn inspect_outcome(facts: &ProcessFacts) -> InspectOutcome {
    if !facts.readable {
        return InspectOutcome::Unreadable;
    }
    if !facts.leader_present {
        return match facts.tree_member_count {
            Some(0) => InspectOutcome::Exited,
            Some(_) => InspectOutcome::Alive,
            None => InspectOutcome::Unreadable,
        };
    }
    match facts.leader_start_time_matches {
        None => InspectOutcome::Unreadable,
        Some(false) => match facts.tree_member_count {
            Some(0) => InspectOutcome::ForeignProcess,
            Some(_) => InspectOutcome::Alive,
            None => InspectOutcome::Unreadable,
        },
        Some(true) => match facts.nonce_matches {
            None => InspectOutcome::Unreadable,
            Some(true) => InspectOutcome::Alive,
            Some(false) => match facts.tree_member_count {
                Some(0) => InspectOutcome::ForeignProcess,
                Some(_) => InspectOutcome::Alive,
                None => InspectOutcome::Unreadable,
            },
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStateKind {
    Ready,
    Launched,
    Terminal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RediscoverFacts {
    pub job: JobRef,
    pub sqlite_state: Option<JobStateKind>,
    pub runtime_dir_present: bool,
    pub launch_present: bool,
    pub runtime: Option<RuntimeRecord>,
    pub sqlite_envelope: Option<RuntimeEnvelope>,
    pub terminal_present: bool,
    pub terminal_parseable: bool,
    pub inspect: Option<InspectOutcome>,
    pub nonce_process_found: Option<bool>,
    pub current_runtime_instance_id: String,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RediscoverOutcome {
    Reattach,
    Adopt(RuntimeEnvelope),
    Harvestable,
    ExitedWithoutTerminal,
    ConfirmedAbsent,
    AbandonUnlaunched,
    KeepForDoctor,
    NoAction,
}

pub fn rediscover_decision(f: &RediscoverFacts) -> RediscoverOutcome {
    use InspectOutcome as I;
    use JobStateKind as S;
    use RediscoverOutcome as O;
    if f.sqlite_state == Some(S::Terminal) {
        return O::NoAction;
    }
    let Some(state) = f.sqlite_state else {
        return O::KeepForDoctor;
    };
    if state == S::Ready && f.runtime.is_none() {
        if !f.launch_present {
            return if f.runtime_dir_present {
                O::AbandonUnlaunched
            } else {
                O::NoAction
            };
        }
        return match f.nonce_process_found {
            Some(false) => O::AbandonUnlaunched,
            Some(true) | None => O::KeepForDoctor,
        };
    }
    if state == S::Launched && f.runtime.is_none() && f.sqlite_envelope.is_none() {
        return O::KeepForDoctor;
    }
    // Ready rows are reconciled from runtime.json only. The SQLite envelope is
    // a recovery fallback for a Launched row whose runtime file is missing.
    let envelope = f.runtime.as_ref().map(|r| &r.envelope).or_else(|| {
        (state == S::Launched)
            .then_some(f.sqlite_envelope.as_ref())
            .flatten()
    });
    let instance = f
        .runtime
        .as_ref()
        .map(|r| r.envelope.runtime_instance_id.as_str())
        .or_else(|| envelope.map(|e| e.runtime_instance_id.as_str()));
    let same_instance = instance == Some(f.current_runtime_instance_id.as_str());
    let inspect = f.inspect.unwrap_or(I::Unreadable);
    match inspect {
        I::Alive => {
            if !same_instance {
                return O::KeepForDoctor;
            }
            if state == S::Ready {
                return envelope.cloned().map(O::Adopt).unwrap_or(O::KeepForDoctor);
            }
            O::Reattach
        }
        I::Unreadable => O::KeepForDoctor,
        I::Exited | I::ForeignProcess => {
            if !same_instance {
                return if state == S::Launched {
                    O::ConfirmedAbsent
                } else {
                    O::AbandonUnlaunched
                };
            }
            if state == S::Ready {
                return envelope.cloned().map(O::Adopt).unwrap_or(O::KeepForDoctor);
            }
            if f.terminal_present && f.terminal_parseable {
                O::Harvestable
            } else {
                O::ExitedWithoutTerminal
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInstanceSource {
    Injected,
    BootEpoch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeInstanceRecord {
    pub runtime_instance_id: String,
    pub source: RuntimeInstanceSource,
    pub epoch: String,
    pub created_unix: u64,
}

pub fn runtime_instance_for(
    prev: Option<&RuntimeInstanceRecord>,
    source: RuntimeInstanceSource,
    epoch: &str,
    now_unix: u64,
) -> (RuntimeInstanceRecord, bool) {
    if let Some(prev) = prev.filter(|p| p.source == source && p.epoch == epoch) {
        return (prev.clone(), false);
    }
    let hash = Digest::of(&(source, epoch)).to_string();
    (
        RuntimeInstanceRecord {
            runtime_instance_id: format!("ri-{}", &hash[..16]),
            source,
            epoch: epoch.into(),
            created_unix: now_unix,
        },
        true,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelReason {
    ClaimRejected,
    Timeout,
    AuthorizationTightened,
    StaleAttempt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelIntent {
    pub job: JobRef,
    pub reason: CancelReason,
    pub detail: crate::ids::NonEmptyString,
    pub origin: crate::decision::DecisionOrigin,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotUsage {
    pub pending_ready_global: u32,
    pub pending_ready_per_subscription: BTreeMap<String, u32>,
    pub launched_global: u32,
    pub launched_per_subscription: BTreeMap<String, u32>,
    pub live_worktrees: u32,
    pub reserved_worktrees: u32,
    /// M5 WP7（§8.2 第 3 點）：per-provider 的 pending_ready 計數；M1～M4 的快照無此欄，缺省為空。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_ready_per_provider: BTreeMap<crate::trial::ProviderKind, u32>,
    /// M5 WP7（§8.2 第 3 點）：per-provider 的 launched 計數；M1～M4 的快照無此欄，缺省為空。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub launched_per_provider: BTreeMap<crate::trial::ProviderKind, u32>,
}

// ---- M5 掛點（規格 §13.4「實際上限」；WP7 實作）----
/// §8.2 第 3 點：既有兩函式委派 M5 的 `*_within`，limits=None、只帶本 claim 授權（F-LIM5：
/// 與 M1～M4 的判定逐格等價）。跨 claim 的 active 授權最小值由 store 派工交易與 next_step 資源段處理。
fn m5_actual_limit_hook(
    auth: &crate::authorization::Authorization,
    harness: Option<&str>,
) -> (u32, Option<u32>, Option<u32>) {
    crate::measurement::effective_concurrency_limit(&[auth], None, harness, None)
}

pub fn dispatch_capacity_ok(
    usage: &SlotUsage,
    harness: Option<&str>,
    needs_worktree: bool,
    auth: &crate::authorization::Authorization,
    worktree_capacity: u32,
) -> bool {
    let (global, per_subscription, per_provider) = m5_actual_limit_hook(auth, harness);
    crate::measurement::dispatch_capacity_within(
        usage,
        harness,
        None,
        needs_worktree,
        global,
        per_subscription,
        per_provider,
        worktree_capacity,
    )
}

pub fn launch_capacity_ok(
    usage: &SlotUsage,
    job: &Job,
    needs_worktree: bool,
    own_worktree_created: bool,
    auth: &crate::authorization::Authorization,
    worktree_capacity: u32,
) -> bool {
    let harness = (!job.agent_model.is_local_gate()).then_some(job.agent_model.harness.as_str());
    let (global, per_subscription, per_provider) = m5_actual_limit_hook(auth, harness);
    crate::measurement::launch_capacity_within(
        usage,
        job,
        None,
        needs_worktree,
        own_worktree_created,
        global,
        per_subscription,
        per_provider,
        worktree_capacity,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReadyOutcome {
    pub dispatch: Vec<crate::next_step::ReadyJob>,
    pub keep_pending: Vec<JobRef>,
    pub supersede: Vec<JobRef>,
    pub held: Vec<(StageId, DispatchHoldReason)>,
    pub effective_actions: Vec<crate::next_step::NextAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// An unresolved launch record holds dispatch for its stage until it is cleared or exit evidence arrives.
pub enum DispatchHoldReason {
    ExitUnconfirmed(JobRef),
}

pub fn stage_dispatch_holds(
    facts: &crate::facts::ClaimFacts,
) -> BTreeMap<StageId, DispatchHoldReason> {
    let mut holds = BTreeMap::new();
    for job in &facts.jobs {
        let unconfirmed = match &job.state {
            JobState::Launched(envelope) => {
                !facts.exited_process_trees.contains(&job.r#ref)
                    && !matches!(
                        liveness(envelope, &facts.current_runtime_instance_id),
                        Liveness::Impossible(_)
                    )
            }
            JobState::Ready => facts.launch_pending_jobs.contains(&job.r#ref),
            JobState::Terminal { .. } => false,
        };
        if !unconfirmed {
            continue;
        }
        holds
            .entry(job.stage.clone())
            .and_modify(|reason| match reason {
                DispatchHoldReason::ExitUnconfirmed(existing) => {
                    if job.r#ref < *existing {
                        *existing = job.r#ref.clone();
                    }
                }
            })
            .or_insert_with(|| DispatchHoldReason::ExitUnconfirmed(job.r#ref.clone()));
    }
    holds
}

/// Ready job 預留後策略或授權被切換的原因（序號比較，不讀凍結 trace）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadyReselectReason {
    /// 排程策略在預留之後啟用。
    PolicyActivated { activated_seq: Seq },
    /// 授權在預留之後修訂；授權優先於策略。
    AuthorizationRevised { version: u32, seq: Seq },
}

/// job 的預留序號：ledger 中 reservation 相同的 Reserve 條目最大序號。
pub(crate) fn reserved_seq(facts: &crate::facts::ClaimFacts, job: &Job) -> Option<Seq> {
    facts
        .ledger
        .iter()
        .filter(|entry| {
            entry.kind == crate::budget::LedgerKind::Reserve && entry.reservation == job.reservation
        })
        .map(|entry| entry.seq)
        .max()
}

/// 判斷 current Ready job 是否因預留後的策略啟用或授權修訂而需要重選。
/// 以 store 序號比較：預留序號取自 ledger 中 reservation 等於 job.reservation 的 Reserve 條目最大序號（store 寫入的 Reserve job 欄位為 None）。
/// launch pending、非 Ready、非 current、local gate 或找不到預留序號一律回 None。
pub fn ready_reselect_reason(
    facts: &crate::facts::ClaimFacts,
    job: &Job,
) -> Option<ReadyReselectReason> {
    if !job.current
        || job.state != JobState::Ready
        || job.agent_model.is_local_gate()
        || facts.launch_pending_jobs.contains(&job.r#ref)
    {
        return None;
    }
    let reserved = reserved_seq(facts, job)?;
    if let Some(seq) = facts.authorization_latest_seq.filter(|seq| *seq > reserved) {
        return Some(ReadyReselectReason::AuthorizationRevised {
            version: facts.authorization_latest_version,
            seq,
        });
    }
    facts
        .scheduling
        .as_ref()
        .filter(|scheduling| scheduling.activated_seq > reserved)
        .map(|scheduling| ReadyReselectReason::PolicyActivated {
            activated_seq: scheduling.activated_seq,
        })
}

/// 凍結的 Ready job：有啟用策略，stage 有本 claim 的 current Ready job，不是 local gate、
/// 且 `ready_reselect_reason` 回 None。多個時取 attempt 最小者。
/// 這是凍結判定的唯一來源；選模（next_step）與對帳（reconcile_pending_ready）都由它或
/// `ready_reselect_reason` 衍生。
pub fn frozen_ready_job<'a>(
    facts: &'a crate::facts::ClaimFacts,
    stage: &StageId,
) -> Option<&'a Job> {
    facts.scheduling.as_ref()?;
    facts
        .jobs
        .iter()
        .filter(|job| {
            job.stage == *stage
                && job.current
                && job.state == JobState::Ready
                && !job.agent_model.is_local_gate()
                && ready_reselect_reason(facts, job).is_none()
        })
        .min_by(|left, right| {
            left.r#ref
                .attempt
                .cmp(&right.r#ref.attempt)
                .then_with(|| left.r#ref.cmp(&right.r#ref))
        })
}

pub fn ready_binding_eq(job: &Job, ready: &crate::next_step::ReadyJob) -> bool {
    job.stage == ready.stage
        && job.persona == ready.persona
        && job.agent_model == ready.agent_model
        && job.stage_contract_digest == ready.stage_contract_digest
        // 同案經驗在派工時才附上，只供參考，不影響輸入是否相同。
        && ready.input
            == InputManifest {
                memory_bundle: ready.input.memory_bundle,
                ..job.input.clone()
            }
}

pub fn reconcile_pending_ready(
    facts: &crate::facts::ClaimFacts,
    actions: &[crate::next_step::NextAction],
    binding_actions: &[crate::next_step::NextAction],
) -> PendingReadyOutcome {
    use crate::next_step::{BlockedReason, Diagnostic, NextAction as A, WaitingCondition as W};
    let holds = stage_dispatch_holds(facts);
    let actual = ready_actions_by_stage(actions);
    let mut neutral = None;
    let mut dispatch = Vec::new();
    let mut keep_pending = Vec::new();
    let mut supersede = Vec::new();
    let mut held = Vec::new();
    let mut ready_jobs: Vec<_> = facts
        .jobs
        .iter()
        .filter(|j| j.current && j.state == JobState::Ready)
        .collect();
    ready_jobs.sort_by(|left, right| {
        left.stage
            .cmp(&right.stage)
            .then_with(|| left.r#ref.attempt.cmp(&right.r#ref.attempt))
            .then_with(|| left.r#ref.cmp(&right.r#ref))
    });
    let mut kept_stage = None;
    for job in &ready_jobs {
        // 有實際動作卻綁定衝突時不能改取容量中立的結果。
        let candidate = actual
            .get(&job.stage)
            .or_else(|| {
                neutral
                    .get_or_insert_with(|| ready_actions_by_stage(binding_actions))
                    .get(&job.stage)
            })
            .and_then(|choices| choices.selected);
        // 預留後策略啟用或授權修訂：即使新綁定相同也取代並重新派工（僅限有啟用策略）。
        let reselect = facts.scheduling.is_some() && ready_reselect_reason(facts, job).is_some();
        if !reselect
            && candidate.is_some_and(|(_, ready)| ready_binding_eq(job, ready))
            && kept_stage != Some(&job.stage)
        {
            kept_stage = Some(&job.stage);
            keep_pending.push(job.r#ref.clone());
        } else {
            supersede.push(job.r#ref.clone());
        }
    }
    // 重複的 job 與 attempt 仍依原來的 keep_pending 歸屬，不能只依 stage 取代。
    let kept: BTreeSet<_> = keep_pending.iter().collect();
    let mut effective_actions = Vec::with_capacity(actual.len());
    for (index, action) in actions.iter().enumerate() {
        let A::ReadyJob(ready) = action else {
            effective_actions.push(action.clone());
            continue;
        };
        let choices = &actual[&ready.stage];
        let Some((selected, _)) = choices.selected else {
            if index == choices.first.0 {
                effective_actions.push(A::Blocked {
                    reason: BlockedReason::NoLegalPath {
                        diagnostics: vec![Diagnostic::ResourcePolicy(format!(
                            "同一 stage 推導出兩個綁定不同的 job：{}",
                            ready.stage
                        ))],
                    },
                });
            }
            continue;
        };
        if index != selected {
            continue;
        }
        let start = ready_jobs.partition_point(|job| job.stage < ready.stage);
        if let Some(job) = ready_jobs[start..]
            .iter()
            .take_while(|job| job.stage == ready.stage)
            .find(|job| kept.contains(&job.r#ref))
        {
            // 沿用第一筆的估計用量，但顯示保留的 attempt，位置仍依入選動作。
            let mut current = choices.first.1.clone();
            current.attempt = job.r#ref.attempt;
            effective_actions.push(A::ReadyJob(current));
        } else if let Some((stage, reason)) = holds.get_key_value(&ready.stage) {
            held.push((stage.clone(), reason.clone()));
            let DispatchHoldReason::ExitUnconfirmed(reference) = reason;
            effective_actions.push(A::Waiting(W::RunningJob(reference.clone())));
        } else {
            dispatch.push(ready.clone());
            effective_actions.push(action.clone());
        }
    }
    PendingReadyOutcome {
        dispatch,
        keep_pending,
        supersede,
        held,
        effective_actions,
    }
}

fn ready_action_same_binding(
    left: &crate::next_step::ReadyJob,
    right: &crate::next_step::ReadyJob,
) -> bool {
    left.stage == right.stage
        && left.persona == right.persona
        && left.agent_model == right.agent_model
        && left.input == right.input
        && left.stage_contract_digest == right.stage_contract_digest
}

struct ReadyActions<'a> {
    first: (usize, &'a crate::next_step::ReadyJob),
    // 同一 stage 有不同綁定就無法選取，其他情況依 attempt、估計用量及原順序選取。
    selected: Option<(usize, &'a crate::next_step::ReadyJob)>,
}

fn ready_actions_by_stage(
    actions: &[crate::next_step::NextAction],
) -> BTreeMap<&StageId, ReadyActions<'_>> {
    let mut by_stage = BTreeMap::new();
    for (index, action) in actions.iter().enumerate() {
        let crate::next_step::NextAction::ReadyJob(ready) = action else {
            continue;
        };
        by_stage
            .entry(&ready.stage)
            .and_modify(|choices: &mut ReadyActions<'_>| {
                if let Some((_, selected)) = choices.selected {
                    if !ready_action_same_binding(choices.first.1, ready) {
                        choices.selected = None;
                    } else if (ready.attempt, ready.estimated_units.0)
                        < (selected.attempt, selected.estimated_units.0)
                    {
                        choices.selected = Some((index, ready));
                    }
                }
            })
            .or_insert(ReadyActions {
                first: (index, ready),
                selected: Some((index, ready)),
            });
    }
    by_stage
}

pub fn capacity_neutral_facts(facts: &crate::facts::ClaimFacts) -> crate::facts::ClaimFacts {
    let mut neutral = facts.clone();
    neutral.resources.running_jobs_global = 0;
    neutral.resources.running_jobs_per_subscription.clear();
    neutral.resources.workspace_capacity = neutral.resources.workspace_capacity.max(1);

    // Neutralize only transient capacity and quota observations while binding
    // a current Ready job. Its ledger reservation and all hard availability facts
    // remain part of the derived decision.
    let pending_models = neutral
        .jobs
        .iter()
        .filter(|job| job.current && job.state == JobState::Ready)
        .map(|job| job.agent_model.clone())
        .collect::<BTreeSet<_>>();
    for availability in &mut neutral.resources.subscriptions {
        if pending_models.contains(&availability.agent_model) {
            if matches!(availability.weekly_remaining_pct, Some(pct) if pct < 10) {
                availability.weekly_remaining_pct = None;
            }
            availability.five_hour_exhausted = false;
            availability.rate_limited_retry_after_secs = None;
            availability.weekly_reset_unix = None;
            availability.five_hour_reset_unix = None;
            availability.observed_unix = None;
            availability.valid_until_unix = None;
        }
    }
    neutral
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
            source: None,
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

            expected_build: None,
            child_inputs: BTreeMap::new(),
        }
    }
    #[test]
    fn attached_memory_does_not_change_ready_binding() {
        let mut job = job();
        let ready = crate::next_step::ReadyJob {
            stage: job.stage.clone(),
            persona: job.persona,
            attempt: 1,
            agent_model: job.agent_model.clone(),
            input: job.input.clone(),
            stage_contract_digest: job.stage_contract_digest,
            estimated_units: crate::budget::Units(1),
        };
        job.input.memory_bundle = Some(Digest([9; 32]));
        assert!(ready_binding_eq(&job, &ready));
        job.input.candidate_input = Some(CandidateId::from("other"));
        assert!(!ready_binding_eq(&job, &ready));
    }

    fn job() -> Job {
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "instance".into(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "n".into(),
        };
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
            state: JobState::Launched(envelope.clone()),
            last_runtime_envelope: Some(envelope),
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

            terminal_exit: None,
        }
    }
    fn binding(job: &Job) -> JobResultBinding {
        JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "instance".into(),
            resolved_agent_model: job.agent_model.clone(),

            actual_build: None,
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
    fn skill_lookup_keeps_first_name_and_digest_on_unsorted_snapshots() {
        let mut skills = list(SkillValidation::Valid);
        skills.entries = (0..64)
            .rev()
            .map(|i| SkillListEntry {
                name: format!("skill-{i:02}"),
                digest: Digest([i; 32]),
                description: String::new(),
                validation: SkillValidation::Valid,
            })
            .collect();
        let names = skills
            .entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        let required = skills.valid_digests();
        let mut duplicate = skills.entries[12].clone();
        duplicate.validation = SkillValidation::Invalid {
            reason: "bad".into(),
        };
        skills.entries.push(duplicate.clone());
        assert_eq!(
            resolve_required_skills(&names, &skills),
            Ok(required.clone())
        );
        assert!(InputManifest::new(manifest(required.clone()), &skills).is_ok());
        skills.entries.insert(0, duplicate.clone());
        assert_eq!(
            resolve_required_skills(&names, &skills),
            Err(DomainError::RequiredSkillUnresolved {
                name: duplicate.name.clone()
            })
        );
        assert_eq!(
            InputManifest::new(manifest(required), &skills),
            Err(DomainError::RequiredSkillInvalid {
                name: duplicate.name,
                reason: "bad".into()
            })
        );
    }

    #[test]
    fn stage_retires_every_adopted_name_and_keeps_the_resolved_and_explicit_digests() {
        let mut latest = list(SkillValidation::Valid);
        let mut adopted = latest.clone();
        let retired = Digest([7; 32]);
        let pin = Digest([9; 32]);
        let current = latest.entries[0].digest;
        let mut old = latest.entries[0].clone();
        old.digest = retired;
        old.validation = SkillValidation::Invalid {
            reason: "old".into(),
        };
        adopted.entries.push(old.clone());
        old.name = "elsewhere".into();
        latest.entries.push(old);
        let mut stage = Stage {
            id: StageId::from("planning"),
            persona: Persona::Planner,
            inputs: Vec::new(),
            outputs: Vec::new(),
            required_skill_digests: BTreeSet::from([current, retired, pin]),
            required_skill_names: BTreeSet::from(["must".into()]),
        };
        assert_eq!(
            stage_required_skill_digests_with_adopted(&stage, &latest, Some(&adopted)),
            Ok(BTreeSet::from([current, pin]))
        );
        assert_eq!(
            stage_required_skill_digests(&stage, &latest),
            Ok(BTreeSet::from([current, retired]))
        );
        stage.required_skill_names.clear();
        for snapshot in [Some(&adopted), None] {
            assert_eq!(
                stage_required_skill_digests_with_adopted(&stage, &latest, snapshot),
                Ok(stage.required_skill_digests.clone())
            );
        }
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
    fn accept_job_result_uses_last_runtime_after_terminal_transition() {
        let launched = job();
        let mut terminal = launched.clone();
        terminal.state = JobState::Terminal { collected: false };
        assert_eq!(
            accept_job_result(&terminal, &result(binding(&launched))),
            ResultAcceptance::Applied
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
    fn accept_job_result_rejects_ready_or_inconsistent_runtime_envelopes() {
        let launched = job();
        let mut ready = launched.clone();
        ready.state = JobState::Ready;
        ready.last_runtime_envelope = None;
        assert_eq!(
            accept_job_result(&ready, &result(binding(&launched))),
            ResultAcceptance::HistoryOnly(vec![BindingMismatch::RuntimeInstance])
        );

        let mut inconsistent = launched.clone();
        let mut other_envelope = match &launched.state {
            JobState::Launched(envelope) => envelope.clone(),
            _ => unreachable!(),
        };
        other_envelope.runtime_instance_id = "other-instance".into();
        inconsistent.state = JobState::Launched(other_envelope);
        assert_eq!(
            accept_job_result(&inconsistent, &result(binding(&launched))),
            ResultAcceptance::HistoryOnly(vec![BindingMismatch::RuntimeInstance])
        );

        let mut wire = serde_json::to_value(&launched).unwrap();
        wire["last_runtime_envelope"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<Job>(wire).is_err());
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
            (Capacity, "reassign"),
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
            Recovery::Wait(WaitKind::RateLimit)
        );
        assert_eq!(FailureClass::Capacity.recovery(), Recovery::Reassign);
    }

    #[test]
    fn shell_serializes_to_the_jobs_table_tags() {
        assert_eq!(serde_json::to_string(&Shell::Bash).unwrap(), "\"bash\"");
        assert_eq!(
            serde_json::to_string(&Shell::PowerShell).unwrap(),
            "\"powershell\""
        );
        assert_eq!(
            serde_json::from_str::<Shell>("\"bash\"").unwrap(),
            Shell::Bash
        );
        assert_eq!(
            serde_json::from_str::<Shell>("\"powershell\"").unwrap(),
            Shell::PowerShell
        );
        assert!(serde_json::from_str::<Shell>("\"power_shell\"").is_err());
    }
}
#[cfg(test)]
#[path = "m2_domain_type_tests/job.rs"]
mod m2_job_wp1_tests;
