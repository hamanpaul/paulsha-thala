use crate::authorization::AgentModel;
use crate::digest::Digest;
use crate::evidence::{EvidenceVerdict, Finding};
use crate::facts::ClaimFacts;
use crate::ids::{BuildId, Seq, TreeId};
use crate::job::{
    accept_job_result, CancelIntent, CancelReason, FailureClass, Job, JobOutcome, JobRef,
    JobResult, JobResultBinding, JobState, LaunchKind, LaunchRecheck, LaunchRecord, RuntimeRecord,
    TerminalRecord, WorkspaceCheckFacts,
};
use crate::resource::{decide_availability, AvailabilityDecision, SubscriptionAvailability};
use crate::skill::{SkillListSnapshot, SkillValidation};
use crate::snapshot::{SnapshotBody, SnapshotKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    Codex,
    Claude,
    Agy,
}

impl HarnessKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySignalKind {
    CliVersion,
    LoginStatus,
    FreeQuota,
    RealJobResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessCommandKind {
    Version,
    LoginStatus,
    FreeQuota,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    LoggedIn,
    LoggedOut,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSupport {
    MaterializedDirectory,
    Unsupported,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryRecord {
    pub harness: HarnessKind,
    pub cli_present: bool,
    pub version: Option<String>,
    pub available_models: Vec<String>,
    pub login: LoginState,
    pub quota_readable: bool,
    pub skill_support: SkillSupport,
    pub signals: BTreeSet<DiscoverySignalKind>,
    pub observed_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_failure_valid_until_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaReading {
    pub weekly_remaining_pct: Option<u8>,
    pub five_hour_exhausted: bool,
    pub rate_limited_retry_after_secs: Option<u64>,
    pub weekly_reset_unix: Option<u64>,
    pub five_hour_reset_unix: Option<u64>,
}

pub fn availability_inputs(
    record: &DiscoveryRecord,
    subscription: &str,
    model: &str,
    quota: Option<&QuotaReading>,
) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: subscription.into(),
        agent_model: AgentModel {
            harness: record.harness.as_str().to_owned(),
            model: model.into(),
        },
        weekly_remaining_pct: quota.and_then(|q| q.weekly_remaining_pct),
        five_hour_exhausted: quota.is_some_and(|q| q.five_hour_exhausted),
        rate_limited_retry_after_secs: quota.and_then(|q| q.rate_limited_retry_after_secs),
        credential_ok: record.cli_present && record.login != LoginState::LoggedOut,
        cli_present: record.cli_present,
        weekly_reset_unix: quota.and_then(|q| q.weekly_reset_unix),
        five_hour_reset_unix: quota.and_then(|q| q.five_hour_reset_unix),
        observed_unix: Some(record.observed_unix),
        valid_until_unix: quota.map(|q| observation_valid_until(record.observed_unix, q)),
    }
}

pub fn merge_discovery(
    prev: Option<&DiscoveryRecord>,
    mut fresh: DiscoveryRecord,
    now_unix: u64,
) -> DiscoveryRecord {
    if fresh.login == LoginState::Unknown {
        if let Some(previous) = prev.filter(|p| {
            p.login == LoginState::LoggedOut
                && p.login_failure_valid_until_unix
                    .is_some_and(|until| until > now_unix)
        }) {
            fresh.login = previous.login;
            fresh.login_failure_valid_until_unix = previous.login_failure_valid_until_unix;
        }
    }
    fresh
}

fn quota_is_failure(value: &SubscriptionAvailability) -> bool {
    value.rate_limited_retry_after_secs.is_some()
        || value.five_hour_exhausted
        || matches!(value.weekly_remaining_pct, Some(pct) if pct < 10)
}

fn quota_is_known(value: &SubscriptionAvailability) -> bool {
    value.weekly_remaining_pct.is_some()
        || value.five_hour_exhausted
        || value.rate_limited_retry_after_secs.is_some()
}

pub fn merge_quota_observation(
    prev: Option<&SubscriptionAvailability>,
    fresh: Option<SubscriptionAvailability>,
    discovery: &DiscoveryRecord,
    now_unix: u64,
) -> Option<SubscriptionAvailability> {
    let mut result = match fresh {
        Some(fresh) if quota_is_known(&fresh) => fresh,
        fresh => {
            let preserved = prev.filter(|p| {
                quota_is_failure(p) && p.valid_until_unix.is_some_and(|until| until > now_unix)
            });
            if let Some(previous) = preserved {
                previous.clone()
            } else {
                fresh?
            }
        }
    };
    result.cli_present = discovery.cli_present;
    result.credential_ok = discovery.cli_present && discovery.login != LoginState::LoggedOut;
    Some(result)
}

pub fn effective_availability(
    stored: &SubscriptionAvailability,
    now_unix: u64,
    login_failure_valid_until_unix: Option<u64>,
) -> SubscriptionAvailability {
    let mut effective = stored.clone();
    if effective
        .valid_until_unix
        .is_some_and(|until| until <= now_unix)
        && quota_is_failure(stored)
    {
        effective.weekly_remaining_pct = None;
        effective.five_hour_exhausted = false;
        effective.rate_limited_retry_after_secs = None;
        effective.weekly_reset_unix = None;
        effective.five_hour_reset_unix = None;
        effective.valid_until_unix = None;
    }
    if effective.cli_present
        && !effective.credential_ok
        && login_failure_valid_until_unix.is_some_and(|until| until <= now_unix)
    {
        effective.credential_ok = true;
    }
    effective
}

pub fn observation_valid_until(observed_unix: u64, quota: &QuotaReading) -> u64 {
    if let Some(retry) = quota.rate_limited_retry_after_secs {
        return observed_unix.saturating_add(retry);
    }
    let reset = [
        if matches!(quota.weekly_remaining_pct, Some(pct) if pct < 10) {
            quota.weekly_reset_unix
        } else {
            None
        },
        if quota.five_hour_exhausted {
            quota.five_hour_reset_unix
        } else {
            None
        },
    ]
    .into_iter()
    .flatten()
    .max();
    reset.unwrap_or_else(|| observed_unix.saturating_add(3600))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureMarker {
    RateLimited,
    WeeklyQuotaLow,
    WeeklyQuotaExhausted,
    FiveHourExhausted,
    CapacityUnavailable,
    AuthRequired,
    SandboxDenied,
    ConfigInvalid,
    ModelUnavailable,
    OptionIgnored,
    OutputUnparseable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessFailureFacts {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub killed_without_terminal: bool,
    pub markers: BTreeSet<FailureMarker>,
}

pub fn classify_failure(f: &HarnessFailureFacts) -> Option<FailureClass> {
    if f.timed_out {
        return Some(FailureClass::Timeout);
    }
    if f.killed_without_terminal {
        return Some(FailureClass::ProcessCrash);
    }
    let order = [
        (FailureMarker::AuthRequired, FailureClass::Auth),
        (FailureMarker::ConfigInvalid, FailureClass::ExecutorConfig),
        (FailureMarker::SandboxDenied, FailureClass::Sandbox),
        (
            FailureMarker::ModelUnavailable,
            FailureClass::ModelUnavailable,
        ),
        (
            FailureMarker::OptionIgnored,
            FailureClass::ContractViolation,
        ),
        (
            FailureMarker::WeeklyQuotaExhausted,
            FailureClass::WeeklyQuotaExhausted,
        ),
        (FailureMarker::WeeklyQuotaLow, FailureClass::WeeklyQuotaLow),
        (
            FailureMarker::FiveHourExhausted,
            FailureClass::ModelUnavailable,
        ),
        (FailureMarker::RateLimited, FailureClass::RateLimited),
        (FailureMarker::CapacityUnavailable, FailureClass::Capacity),
        (
            FailureMarker::OutputUnparseable,
            FailureClass::OutputInvalid,
        ),
    ];
    order
        .iter()
        .find_map(|(marker, class)| f.markers.contains(marker).then_some(*class))
        .or_else(|| {
            (f.exit_code != Some(0) && f.markers.is_empty()).then_some(FailureClass::Unknown)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildInputKind {
    CurrentCandidate,
    ShipCandidate,
    NoCandidate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateRunnerKind {
    CargoTest,
    WorktreeExec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutedArtifact {
    pub path: String,
    pub digest: Digest,
    pub unchanged_after_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildLocationFacts {
    pub input: BuildInputKind,
    pub gate_job: bool,
    pub mutating_job: bool,
    pub measured_with_isolated_git: bool,
    pub cwd_in_worktree: bool,
    pub worktree_fresh_at_launch: bool,
    pub tracked_matches_baseline: bool,
    pub runner: Option<GateRunnerKind>,
    pub executed_artifacts: Option<Vec<ExecutedArtifact>>,
    pub gate_build_succeeded: Option<bool>,
    pub artifacts_verified: Option<bool>,
    pub launch_tree: Option<TreeId>,
    pub head_tree: Option<TreeId>,
}

pub fn actual_build_from_location(f: &BuildLocationFacts) -> Option<BuildId> {
    if !f.measured_with_isolated_git || !f.cwd_in_worktree || !f.worktree_fresh_at_launch {
        return None;
    }
    let tree = f.launch_tree.as_ref()?;
    if !f.mutating_job && (!f.tracked_matches_baseline || f.head_tree.as_ref() != Some(tree)) {
        return None;
    }
    if f.gate_job {
        if f.runner.is_none()
            || f.executed_artifacts.is_none()
            || f.artifacts_verified != Some(true)
        {
            return None;
        }
        let artifacts = f.executed_artifacts.as_ref()?;
        match f.runner? {
            GateRunnerKind::CargoTest => {
                f.gate_build_succeeded?;
                if f.gate_build_succeeded == Some(true) && artifacts.is_empty() {
                    return None;
                }
                if f.gate_build_succeeded == Some(false) && !artifacts.is_empty() {
                    return None;
                }
                if artifacts
                    .iter()
                    .any(|a| !path_within("target", &a.path) || !a.unchanged_after_run)
                {
                    return None;
                }
            }
            GateRunnerKind::WorktreeExec => {
                if artifacts.len() != 1 || !artifacts[0].unchanged_after_run {
                    return None;
                }
                if !path_within(".", &artifacts[0].path) {
                    return None;
                }
            }
        }
    } else if f.runner.is_some()
        || f.executed_artifacts.is_some()
        || f.gate_build_succeeded.is_some()
        || f.artifacts_verified.is_some()
    {
        return None;
    }
    match f.input {
        BuildInputKind::CurrentCandidate => Some(BuildId(Digest::of(&("git-tree", tree)))),
        BuildInputKind::ShipCandidate => Some(BuildId::of_integration_tree(tree)),
        BuildInputKind::NoCandidate => None,
    }
}

pub fn path_within(root: &str, path: &str) -> bool {
    let has_drive_prefix = |value: &str| {
        value
            .as_bytes()
            .get(0..2)
            .is_some_and(|prefix| prefix[0].is_ascii_alphabetic() && prefix[1] == b':')
    };
    if root.is_empty()
        || path.is_empty()
        || path.contains('\\')
        || path.split('/').any(|p| p == "..")
    {
        return false;
    }
    let root_is_absolute = root.starts_with('/');
    let root = root.trim_end_matches('/');
    let path_is_drive = has_drive_prefix(path);
    if path == root {
        return true;
    }
    if root_is_absolute {
        return path.starts_with('/')
            && !path_is_drive
            && (root.is_empty()
                || path
                    .strip_prefix(root)
                    .is_some_and(|suffix| suffix.starts_with('/')));
    }
    if has_drive_prefix(root) {
        return path_is_drive
            && root[..1].eq_ignore_ascii_case(&path[..1])
            && path
                .strip_prefix(root)
                .is_some_and(|suffix| suffix.starts_with('/'));
    }
    if path.starts_with('/') || path_is_drive {
        return false;
    }
    if root == "." {
        return true;
    }
    path.strip_prefix(root)
        .is_some_and(|suffix| suffix.starts_with('/'))
}

pub fn gate_verdict_from_exit(exit: Option<i32>, findings: Vec<Finding>) -> EvidenceVerdict {
    if exit == Some(0) {
        EvidenceVerdict::Pass
    } else {
        EvidenceVerdict::Fail { findings }
    }
}

pub fn workspace_violation(
    launch: &LaunchRecord,
    check: Option<&WorkspaceCheckFacts>,
    registered_worktrees: &BTreeSet<String>,
) -> Option<FailureClass> {
    let Some(check) = check else {
        return (launch.persona == crate::persona::Persona::Builder)
            .then_some(FailureClass::BranchMutation);
    };
    if !check.gitdir_entry_intact {
        return Some(FailureClass::BranchMutation);
    }
    if launch.persona == crate::persona::Persona::Builder {
        if check.head_branch != check.registered_branch
            || check.head_commit != launch.launch_commit
            || check.worktrees_after.iter().any(|path| {
                !launch.worktrees_before.contains(path) && !registered_worktrees.contains(path)
            })
        {
            return Some(FailureClass::BranchMutation);
        }
        if check.seed_digests_after != launch.seed_digests {
            return Some(FailureClass::InputMutation);
        }
    }
    None
}

fn normalized_observed_model(
    selected: &AgentModel,
    observed: &AgentModel,
    aliases: &[(String, String)],
) -> AgentModel {
    if selected == observed
        || (selected.harness == observed.harness
            && aliases
                .iter()
                .any(|(chosen, alias)| chosen == &selected.model && alias == &observed.model))
    {
        selected.clone()
    } else {
        observed.clone()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn job_result_from_terminal(
    launch: &LaunchRecord,
    runtime: &RuntimeRecord,
    terminal: Option<&TerminalRecord>,
    cancel: Option<&CancelIntent>,
    pinned_skills: &SkillListSnapshot,
    required_skills: &BTreeSet<Digest>,
    skill_usage_declared: bool,
    model_aliases: &[(String, String)],
    registered_worktrees: &BTreeSet<String>,
    result_seq: Seq,
) -> JobResult {
    let invalid = || JobOutcome::Failed(FailureClass::OutputInvalid);
    let mut used_skills = Vec::new();
    let mut terminal_exit = None;
    let mut actual_build = None;
    let mut resolved_agent_model = match launch.kind {
        LaunchKind::Gate { .. } => launch.agent_model.clone(),
        LaunchKind::Harness => runtime.resolved_agent_model.clone(),
    };
    let outcome = match terminal {
        None => JobOutcome::Failed(
            if cancel.is_some_and(|c| c.reason == CancelReason::Timeout) {
                FailureClass::Timeout
            } else {
                FailureClass::ProcessCrash
            },
        ),
        Some(t)
            if t.format_version != 1
                || t.job != launch.job
                || runtime.job != launch.job
                || t.runtime_instance_id != launch.runtime_instance_id
                || runtime.envelope.runtime_instance_id != launch.runtime_instance_id
                || t.nonce != launch.nonce
                || runtime.envelope.nonce != launch.nonce =>
        {
            invalid()
        }
        Some(t) => {
            terminal_exit = t.exit_code;
            actual_build = t
                .build_location
                .as_ref()
                .and_then(actual_build_from_location);
            used_skills = t.used_skills.clone();
            if matches!(launch.kind, LaunchKind::Gate { .. })
                && t.build_location
                    .as_ref()
                    .is_some_and(|f| f.gate_build_succeeded == Some(false))
                && t.exit_code == Some(0)
            {
                invalid()
            } else if t.timed_out {
                JobOutcome::Failed(FailureClass::Timeout)
            } else if t.skills_after != launch.materialized_skills {
                JobOutcome::Failed(FailureClass::InputMutation)
            } else if let Some(violation) =
                workspace_violation(launch, t.workspace_check.as_ref(), registered_worktrees)
            {
                JobOutcome::Failed(violation)
            } else if matches!(launch.kind, LaunchKind::Gate { .. }) {
                JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                }
            } else {
                let failure = classify_failure(&HarnessFailureFacts {
                    exit_code: t.exit_code,
                    timed_out: t.timed_out,
                    killed_without_terminal: false,
                    markers: t.failure_markers.clone(),
                });
                if let Some(observed) = &t.observed_agent_model {
                    resolved_agent_model =
                        normalized_observed_model(&launch.agent_model, observed, model_aliases);
                }
                if let Some(failure) = failure {
                    JobOutcome::Failed(failure)
                } else if t.observed_agent_model.is_none()
                    || (!required_skills.is_empty()
                        && (!t.skill_usage_reported
                            || !required_skills
                                .iter()
                                .all(|d| t.used_skills.iter().any(|(_, used)| used == d))))
                {
                    JobOutcome::Failed(FailureClass::ContractViolation)
                } else if t.used_skills.iter().any(|(name, digest)| {
                    !launch
                        .materialized_skills
                        .contains(&(name.clone(), *digest))
                        || !pinned_skills.entries.iter().any(|entry| {
                            entry.name == *name
                                && entry.digest == *digest
                                && entry.validation == SkillValidation::Valid
                        })
                }) || (!t.skill_usage_reported && !t.used_skills.is_empty())
                    || (!skill_usage_declared && t.skill_usage_reported)
                {
                    invalid()
                } else {
                    JobOutcome::Completed {
                        payload: t.payload.clone().unwrap_or(serde_json::Value::Null),
                    }
                }
            }
        }
    };
    JobResult {
        binding: JobResultBinding {
            job: launch.job.clone(),
            stage_contract_digest: launch.stage_contract_digest,
            input_manifest_digest: launch.input_manifest_digest,
            runtime_instance_id: runtime.envelope.runtime_instance_id.clone(),
            resolved_agent_model,
            actual_build,
        },
        outcome,
        used_skills,
        result_seq,
        terminal_exit,
    }
}

pub fn harvest_acceptance(job: &Job, result: &JobResult) -> crate::job::ResultAcceptance {
    let accepted = accept_job_result(job, result);
    match accepted {
        crate::job::ResultAcceptance::Applied if !job.current => {
            crate::job::ResultAcceptance::HistoryOnly(vec![])
        }
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn launch_recheck_for(
    job: &Job,
    facts: &ClaimFacts,
    reservation_open: bool,
    materialization_verified: bool,
    skill_support: SkillSupport,
    dispatch_enabled: bool,
    skill_usage_reporting: bool,
    now_unix: u64,
) -> LaunchRecheck {
    let gate = job.agent_model == AgentModel::local_gate();
    let latest_auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    let job_current = job.current
        && job.state == JobState::Ready
        && !facts.jobs.iter().any(|candidate| {
            candidate.stage == job.stage && candidate.r#ref.attempt > job.r#ref.attempt
        });
    let authorization_applies = facts.claim.closure.is_none()
        && (gate || latest_auth.allowed_agent_models.contains(&job.agent_model));
    let list = facts
        .adopted_skill_list
        .as_ref()
        .filter(|list| list.list_digest() == job.input.skill_list_digest)
        .or_else(|| {
            facts
                .snapshots
                .get(&SnapshotKind::SkillList)
                .and_then(|snapshot| match &snapshot.body {
                    SnapshotBody::SkillList(list)
                        if list.list_digest() == job.input.skill_list_digest =>
                    {
                        Some(list)
                    }
                    _ => None,
                })
        });
    let skill_required = !job.input.required_skill_digests.is_empty();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness.as_str() == job.agent_model.harness),
            _ => None,
        });
    let availability = facts
        .resources
        .subscriptions
        .iter()
        .find(|value| value.agent_model == job.agent_model)
        .map(|value| {
            effective_availability(
                value,
                now_unix,
                discovery.and_then(|record| record.login_failure_valid_until_unix),
            )
        });
    let eligible = if gate {
        true
    } else {
        dispatch_enabled
            && discovery.is_some_and(|d| {
                d.cli_present
                    && (d.login != LoginState::LoggedOut
                        || d.login_failure_valid_until_unix
                            .is_some_and(|until| until <= now_unix))
                    && d.available_models.contains(&job.agent_model.model)
            })
            && (!skill_required
                || (skill_support == SkillSupport::MaterializedDirectory && skill_usage_reporting))
            && availability.as_ref().is_some_and(|value| {
                matches!(
                    decide_availability(value),
                    AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown
                )
            })
    };
    LaunchRecheck {
        job_current,
        authorization_applies,
        agent_model_eligible: eligible,
        reservation_valid: reservation_open,
        pinned_snapshots_present: list.is_some() && materialization_verified,
    }
}

/// Returns the availability snapshot to persist after a real job reports a quota or login failure.
/// `observed_unix` is the harvest time; `quota_reading` supplies provider retry/reset values. Auth
/// also requires the caller to persist LoggedOut and its expiry in the DiscoveryRecord snapshot.
pub fn quota_after_job(
    prev: &SubscriptionAvailability,
    outcome: &JobOutcome,
    markers: &BTreeSet<FailureMarker>,
    observed_unix: u64,
    quota_reading: Option<&QuotaReading>,
) -> Option<SubscriptionAvailability> {
    let mut updated = prev.clone();
    match outcome {
        JobOutcome::Completed { .. } => return None,
        JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted) => {
            updated.weekly_remaining_pct = Some(0);
            updated.weekly_reset_unix = quota_reading.and_then(|reading| reading.weekly_reset_unix);
            updated.observed_unix = Some(observed_unix);
            updated.valid_until_unix = Some(
                quota_reading
                    .map(|reading| observation_valid_until(observed_unix, reading))
                    .unwrap_or_else(|| observed_unix.saturating_add(3600)),
            );
        }
        JobOutcome::Failed(FailureClass::WeeklyQuotaLow) => {
            updated.weekly_remaining_pct = Some(9);
            updated.weekly_reset_unix = quota_reading.and_then(|reading| reading.weekly_reset_unix);
            updated.observed_unix = Some(observed_unix);
            updated.valid_until_unix = Some(
                quota_reading
                    .map(|reading| observation_valid_until(observed_unix, reading))
                    .unwrap_or_else(|| observed_unix.saturating_add(3600)),
            );
        }
        JobOutcome::Failed(FailureClass::RateLimited)
            if markers.contains(&FailureMarker::RateLimited) =>
        {
            let retry_after = quota_reading
                .and_then(|reading| reading.rate_limited_retry_after_secs)
                .unwrap_or(3600);
            updated.rate_limited_retry_after_secs = Some(retry_after);
            updated.observed_unix = Some(observed_unix);
            updated.valid_until_unix = Some(observed_unix.saturating_add(retry_after));
        }
        JobOutcome::Failed(FailureClass::ModelUnavailable)
            if markers.contains(&FailureMarker::FiveHourExhausted) =>
        {
            updated.five_hour_exhausted = true;
            updated.five_hour_reset_unix =
                quota_reading.and_then(|reading| reading.five_hour_reset_unix);
            updated.observed_unix = Some(observed_unix);
            updated.valid_until_unix = Some(
                quota_reading
                    .map(|reading| observation_valid_until(observed_unix, reading))
                    .unwrap_or_else(|| observed_unix.saturating_add(3600)),
            );
        }
        JobOutcome::Failed(FailureClass::Auth) => {
            updated.credential_ok = false;
            updated.observed_unix = Some(observed_unix);
        }
        _ => return None,
    }
    if updated == *prev {
        None
    } else {
        Some(updated)
    }
}

/// `Timeout` means the caller has already selected the timed-out current jobs using its clock;
/// this pure selector has no clock input and returns every current launched job for that reason.
pub fn cancel_targets(facts: &ClaimFacts, reason: CancelReason) -> Vec<JobRef> {
    let latest_auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    let mut targets = facts
        .jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Launched(_)))
        .filter(|job| match reason {
            CancelReason::ClaimRejected => matches!(
                facts.claim.closure,
                Some(crate::closure::Closure::Reject { .. })
            ),
            CancelReason::Timeout => job.current,
            CancelReason::AuthorizationTightened => {
                job.agent_model != AgentModel::local_gate()
                    && latest_auth.cancel_running_on_tighten
                    && !latest_auth.allowed_agent_models.contains(&job.agent_model)
            }
            CancelReason::StaleAttempt => !job.current,
        })
        .map(|job| job.r#ref.clone())
        .collect::<Vec<_>>();
    targets.sort();
    targets
}
