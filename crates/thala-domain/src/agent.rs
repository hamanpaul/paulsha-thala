use crate::authorization::AgentModel;
use crate::budget::{BudgetUnitKind, Units};
use crate::digest::Digest;
use crate::evidence::{EvidenceVerdict, Finding};
use crate::facts::ClaimFacts;
use crate::ids::{BuildId, Seq, TreeId};
use crate::job::{
    accept_job_result, CancelIntent, CancelReason, FailureClass, Job, JobIsolation, JobOutcome,
    JobRef, JobResult, JobResultBinding, JobState, LaunchKind, LaunchRecheck, LaunchRecord,
    RuntimeRecord, TerminalRecord, WorkspaceCheckFacts,
};
use crate::plan::Stage;
use crate::resource::{decide_availability, AvailabilityDecision, SubscriptionAvailability};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub use crate::job::{
    capacity_neutral_facts, dispatch_capacity_ok, launch_capacity_ok, ready_binding_eq,
    reconcile_pending_ready, stage_dispatch_holds, DispatchHoldReason, PendingReadyOutcome,
    SlotUsage,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    Codex,
    Claude,
    Agy,
    Pi,
    Copilot, // M5 additive（m5-owner-3）
}

impl HarnessKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
            Self::Pi => "pi",
            Self::Copilot => "copilot",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiEndpointKind {
    AzureOpenAi,
    LiteLlm,
    /// Anthropic Messages API（pi 的 `--provider anthropic`；m4-wp14-vendor-rulings）。
    Anthropic,
    GoogleVertex, // M5 additive（m5-owner-3：pi 跑 gemini-4-argon）
}

/// pi 的 API profile；不含任何 secret。`key_file` 是憑證來源目錄下的相對路徑。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiProfileRecord {
    pub profile: String,
    pub endpoint: ApiEndpointKind,
    pub base_url: String,
    pub models: Vec<String>,
    pub key_file: String,
    pub unit_kind: BudgetUnitKind,
    pub reserve_units_per_job: Units,
    pub budget_version: u32,
    /// M5 additive：非 secret 的 provider 環境變數（project、location 等）；鍵必須在 provider_env_allowed(endpoint) 內，
    /// 白名單內容以 SP2 結論為準；值不得含換行。key 一律走 key_file。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub provider_env: std::collections::BTreeMap<String, String>,
}

/// pi 的 `--provider` 值；None＝此端點 pi 不支援（設定載入拒絕）。
pub fn pi_provider_flag(endpoint: ApiEndpointKind) -> Option<&'static str> {
    match endpoint {
        ApiEndpointKind::Anthropic => Some("anthropic"),
        // SP2：已離線複核 image lock 的 pi-ai／pi-coding-agent 1.3.0（2026-10-26）。
        // 原始套件快照、integrity 綁定與 F-VTX1／F-VTX5 見 daemon tests/fixtures/pi-1.3.0。
        ApiEndpointKind::GoogleVertex => Some("google-vertex"),
        ApiEndpointKind::AzureOpenAi | ApiEndpointKind::LiteLlm => None,
    }
}

/// `provider_env` 的非 secret 鍵白名單；Vertex key 由 key file 提供，project／location 由 owner 設定。
pub fn provider_env_allowed(endpoint: ApiEndpointKind) -> &'static [&'static str] {
    match endpoint {
        ApiEndpointKind::AzureOpenAi | ApiEndpointKind::LiteLlm | ApiEndpointKind::Anthropic => &[],
        ApiEndpointKind::GoogleVertex => &["GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_LOCATION"],
    }
}

/// 依選定 model 找唯一 profile；同一 model 出現在兩個以上 profile → None（設定載入時即拒絕）。
pub fn api_profile_for_model<'a>(
    profiles: &'a [ApiProfileRecord],
    model: &str,
) -> Option<&'a ApiProfileRecord> {
    let mut matching = profiles
        .iter()
        .filter(|profile| profile.models.iter().any(|candidate| candidate == model));
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

/// 驗證 pi API profile 的名稱、provider 與非 secret 環境設定；錯誤不包含設定值。
pub fn api_profiles_config_error(profiles: &[ApiProfileRecord]) -> Option<String> {
    let mut profile_names = BTreeSet::new();

    for profile in profiles {
        if !profile_names.insert(profile.profile.as_str()) {
            return Some("duplicate API profile name".into());
        }
        if pi_provider_flag(profile.endpoint).is_none() {
            return Some("unsupported pi API profile provider".into());
        }

        let allowed_keys = provider_env_allowed(profile.endpoint);
        for (key, value) in &profile.provider_env {
            if !allowed_keys.contains(&key.as_str()) {
                return Some("provider_env key is not allowed for this provider".into());
            }
            if value.is_empty()
                || value
                    .chars()
                    .any(|character| matches!(character, '\n' | '\r' | '\0'))
            {
                return Some("provider_env value is empty or contains a control character".into());
            }
        }

        if profile
            .models
            .iter()
            .any(|model| api_profile_for_model(profiles, model).is_none())
        {
            return Some("API model is assigned to multiple profiles".into());
        }
    }

    None
}

/// pi 的登入狀態純判定；不讀 key 內容、不連網。
/// profile 合法條件：profile 名稱、base URL 與 key 路徑非空，model 清單及每個 model 名稱非空，
/// 單位為 KiloTokens，reserve 為正，且 budget version 存在（大於 0）。
pub fn api_profile_login_state(profile: &ApiProfileRecord, key_file_present: bool) -> LoginState {
    let valid = !profile.profile.trim().is_empty()
        && !profile.base_url.trim().is_empty()
        && !profile.models.is_empty()
        && profile.models.iter().all(|model| !model.trim().is_empty())
        && !profile.key_file.trim().is_empty()
        && profile.unit_kind == BudgetUnitKind::KiloTokens
        && profile.reserve_units_per_job.0 > 0
        && profile.budget_version > 0;
    if !valid {
        LoginState::Unknown
    } else if key_file_present {
        LoginState::LoggedIn
    } else {
        LoginState::LoggedOut
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSupport {
    MaterializedDirectory,
    Unsupported,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReasonKind {
    OwnerDisabled,
    NotInstalled,
    LoginRequired,
    Other,
}

/// A gate stage has one or more outputs and every output is gate evidence.
pub fn is_gate_stage(stage: &Stage) -> bool {
    !stage.outputs.is_empty()
        && stage
            .outputs
            .iter()
            .all(|output| matches!(output, crate::plan::StageOutput::Evidence { .. }))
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<UnavailableReasonKind>,
}

pub fn supports_login_required(harness: HarnessKind) -> bool {
    matches!(
        harness,
        HarnessKind::Codex | HarnessKind::Claude | HarnessKind::Agy | HarnessKind::Copilot
    )
}

pub fn is_login_required(record: &DiscoveryRecord) -> bool {
    record.unavailable_reason == Some(UnavailableReasonKind::LoginRequired)
}

pub fn mark_login_required(record: &mut DiscoveryRecord, now: u64) {
    if !supports_login_required(record.harness) {
        return;
    }
    record.login = LoginState::LoggedOut;
    record.login_failure_valid_until_unix = None;
    record.observed_unix = now;
    if record.unavailable_reason != Some(UnavailableReasonKind::OwnerDisabled) {
        record.unavailable_reason = Some(UnavailableReasonKind::LoginRequired);
    }
}

pub fn preserve_login_required(
    previous: Option<&DiscoveryRecord>,
    merged: &mut DiscoveryRecord,
    cleared: bool,
) {
    if !cleared
        && previous.is_some_and(is_login_required)
        && merged.unavailable_reason != Some(UnavailableReasonKind::OwnerDisabled)
    {
        merged.login = LoginState::LoggedOut;
        merged.unavailable_reason = Some(UnavailableReasonKind::LoginRequired);
        merged.login_failure_valid_until_unix = None;
    }
}

pub fn login_required_doctor_entries(
    records: &[DiscoveryRecord],
) -> Vec<crate::projection::DoctorEntry> {
    records.iter().filter(|record| is_login_required(record)).map(|record| crate::projection::DoctorEntry {
        kind: crate::projection::DoctorKind::AgentUnavailable,
        claim: None,
        job: None,
        detail: format!("{}：真實 job 認證失敗，已停止派給此訂閱；請重新登入並執行 sync-creds（Local：更新憑證來源），憑證內容更新後自動解除；daemon 重啟也會解除，下一次失敗再標記", record.harness.as_str()),
    }).collect()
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
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

pub fn merge_discovery(
    prev: Option<&DiscoveryRecord>,
    mut fresh: DiscoveryRecord,
    now_unix: u64,
) -> DiscoveryRecord {
    if fresh.login == LoginState::LoggedOut
        && fresh
            .login_failure_valid_until_unix
            .is_some_and(|until| until <= now_unix)
    {
        fresh.login = LoginState::Unknown;
        fresh.login_failure_valid_until_unix = None;
    }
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
    let discovery_failed = !fresh.cli_present
        || fresh.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled)
        || (fresh.version.is_none() && !fresh.signals.contains(&DiscoverySignalKind::CliVersion));
    if fresh.login == LoginState::Unknown
        && !discovery_failed
        && prev
            .filter(|previous| {
                previous.harness == fresh.harness
                    && previous.login == LoginState::LoggedIn
                    && previous
                        .signals
                        .contains(&DiscoverySignalKind::RealJobResult)
            })
            .is_some()
    {
        fresh.login = LoginState::LoggedIn;
        fresh.signals.insert(DiscoverySignalKind::RealJobResult);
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
    if !f.measured_with_isolated_git
        || !f.cwd_in_worktree
        || !f.worktree_fresh_at_launch
        || (f.gate_job && f.mutating_job)
    {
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
        BuildInputKind::CurrentCandidate => Some(BuildId::of_integration_tree(tree)),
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
        return (launch.persona == crate::persona::Persona::Builder
            && launch.worktree_path.is_some())
        .then_some(FailureClass::BranchMutation);
    };
    if launch.persona == crate::persona::Persona::Builder
        && (check.head_branch != check.registered_branch
            || check.head_commit.is_none()
            || !check.head_descends_from_launch)
    {
        return Some(FailureClass::BranchMutation);
    }
    if check
        .worktrees_after
        .iter()
        .any(|path| !launch.worktrees_before.contains(path) && !registered_worktrees.contains(path))
    {
        return Some(FailureClass::BranchMutation);
    }
    if check.seed_digests_after != launch.seed_digests {
        return Some(FailureClass::InputMutation);
    }
    None
}

fn build_facts_match_launch(launch: &LaunchRecord, facts: &BuildLocationFacts) -> bool {
    let is_gate = matches!(launch.kind, LaunchKind::Gate { .. });
    let mutating = !is_gate && launch.persona == crate::persona::Persona::Builder;
    if facts.gate_job != is_gate || facts.mutating_job != mutating {
        return false;
    }
    match &launch.kind {
        LaunchKind::Gate { runner, .. } => facts.runner == *runner,
        LaunchKind::Harness => facts.runner.is_none(),
    }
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

/// Whether the terminal's observed model is the selected model or its exact same-harness alias.
pub fn c5_model_matches(
    selected: &AgentModel,
    observed: &AgentModel,
    aliases: &[(String, String)],
) -> bool {
    normalized_observed_model(selected, observed, aliases) == *selected
}

#[allow(clippy::too_many_arguments)]
pub fn job_result_from_terminal(
    launch: &LaunchRecord,
    runtime: &RuntimeRecord,
    terminal: Option<&TerminalRecord>,
    cancel: Option<&CancelIntent>,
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
            let build_facts_mismatch = t
                .build_location
                .as_ref()
                .is_some_and(|facts| !build_facts_match_launch(launch, facts));
            used_skills = t.used_skills.clone();
            actual_build = if build_facts_mismatch {
                None
            } else {
                t.build_location
                    .as_ref()
                    .and_then(actual_build_from_location)
            };
            if (launch.worktree_path.is_some() && t.workspace_check.is_none())
                || (matches!(launch.kind, LaunchKind::Gate { .. })
                    && t.build_location
                        .as_ref()
                        .is_some_and(|facts| facts.gate_build_succeeded == Some(false))
                    && t.exit_code == Some(0))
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
            } else if build_facts_mismatch {
                JobOutcome::Failed(FailureClass::ContractViolation)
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
                    || (skill_usage_declared && !t.skill_usage_reported)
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

/// 最新 AgentCapability snapshot 中該 harness 的 discovery 為 `owner_disabled` 時回 true。
/// 停用是一等狀態（§9.5 第 4 點）：next_step 選模與 launch recheck 共用此判定，
/// 該 harness 的所有 model 一律不可用，且不算失敗、不進 fallback 的 skipped。
pub fn harness_owner_disabled(facts: &ClaimFacts, harness: &str) -> bool {
    facts
        .snapshots
        .get(&crate::snapshot::SnapshotKind::AgentCapability)
        .is_some_and(|snapshot| match &snapshot.body {
            crate::snapshot::SnapshotBody::AgentCapability { discovered, .. } => {
                discovered.iter().any(|record| {
                    record.harness.as_str() == harness
                        && record.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled)
                })
            }
            _ => false,
        })
}

/// 授權是否允許該 job：模型在名單內（或是 local gate），而且 UidSeparated 或授權有 same_uid_opt_in。
pub fn authorization_permits(
    auth: &crate::authorization::Authorization,
    job: &Job,
    isolation: JobIsolation,
) -> bool {
    (job.agent_model == AgentModel::local_gate()
        || auth.allowed_agent_models.contains(&job.agent_model))
        && (isolation == JobIsolation::UidSeparated || auth.same_uid_opt_in)
}

#[allow(clippy::too_many_arguments)]
pub fn launch_recheck_for(
    job: &Job,
    facts: &ClaimFacts,
    reservation_open: bool,
    materialization_verified: bool,
    skill_support: SkillSupport,
    isolation: JobIsolation,
    dispatch_enabled: bool,
    skill_usage_reporting: bool,
    now_unix: u64,
) -> LaunchRecheck {
    let gate = job.agent_model == AgentModel::local_gate();
    let latest_auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    let has_other_unconfirmed_job = facts.jobs.iter().any(|candidate| {
        if candidate.stage != job.stage || candidate.r#ref == job.r#ref {
            return false;
        }
        match &candidate.state {
            JobState::Launched(envelope) => {
                !facts.exited_process_trees.contains(&candidate.r#ref)
                    && !matches!(
                        crate::job::liveness(envelope, &facts.current_runtime_instance_id),
                        crate::job::Liveness::Impossible(_)
                    )
            }
            JobState::Ready => facts.launch_pending_jobs.contains(&candidate.r#ref),
            JobState::Terminal { .. } => false,
        }
    });
    let launch_not_pending = !facts.launch_pending_jobs.contains(&job.r#ref);
    let job_current = job.current
        && job.state == JobState::Ready
        && launch_not_pending
        && !has_other_unconfirmed_job
        && !facts.jobs.iter().any(|candidate| {
            candidate.stage == job.stage && candidate.r#ref.attempt > job.r#ref.attempt
        });
    let plan_review_authorized = crate::next_step::plan_review::plan_for_stage(facts, &job.stage)
        .map_or(true, |(plan, planner)| {
            crate::next_step::plan_review::plan_for_job(facts, job).is_some()
                && crate::next_step::plan_review::latest_output(facts)
                    .is_some_and(|(latest, _)| latest == plan)
                && crate::next_step::plan_review::independent(
                    facts,
                    &planner.agent_model,
                    &job.agent_model,
                )
        });
    let authorization_applies = plan_review_authorized
        && facts.claim.closure.is_none()
        && authorization_permits(latest_auth, job, isolation)
        && !latest_auth.expired_at(now_unix);
    let skill_required = !job.input.required_skill_digests.is_empty();
    let stored_availability = facts
        .resources
        .subscriptions
        .iter()
        .find(|value| value.agent_model == job.agent_model)
        .cloned();
    let discovery_snapshot = facts
        .snapshots
        .get(&crate::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            crate::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness.as_str() == job.agent_model.harness)
                .cloned(),
            _ => None,
        });
    let login_failure_expired = discovery_snapshot.as_ref().is_some_and(|record| {
        record.login == LoginState::LoggedOut
            && record
                .login_failure_valid_until_unix
                .is_some_and(|until| until <= now_unix)
    });
    let discovery = discovery_snapshot.map(|record| merge_discovery(None, record, now_unix));
    let availability = stored_availability
        .or_else(|| {
            discovery.as_ref().map(|record| {
                availability_inputs(
                    record,
                    record.harness.as_str(),
                    &job.agent_model.model,
                    None,
                )
            })
        })
        .map(|mut value| {
            if login_failure_expired {
                if let Some(record) = &discovery {
                    value.cli_present = record.cli_present;
                    value.credential_ok =
                        record.cli_present && record.login != LoginState::LoggedOut;
                }
            }
            effective_availability(&value, now_unix)
        });
    let quota_eligible = match availability.as_ref() {
        Some(value) => matches!(
            decide_availability(value),
            AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown
        ),
        None => true,
    };
    let skill_eligible = !skill_required
        || (skill_support == SkillSupport::MaterializedDirectory && skill_usage_reporting);
    let eligible = if gate {
        true
    } else {
        dispatch_enabled
            && skill_eligible
            && quota_eligible
            && !harness_owner_disabled(facts, &job.agent_model.harness)
    };
    LaunchRecheck {
        job_current,
        authorization_applies,
        agent_model_eligible: eligible,
        reservation_valid: reservation_open,
        // The caller resolves `job.input.skill_list_digest` with load_skill_list_by_digest and
        // passes true only after both that lookup and materialization verification succeed.
        pinned_snapshots_present: materialization_verified,
    }
}

/// Returns quota fields implied by a real job result. `observed_unix` anchors a finite validity
/// window for every failure observation. DiscoveryRecord remains authoritative for CLI and
/// credential state; callers may replace quota fields with a fresh free-quota reading.
pub fn quota_after_job(
    prev: &SubscriptionAvailability,
    outcome: &JobOutcome,
    markers: &BTreeSet<FailureMarker>,
    observed_unix: u64,
    retry_after_secs: Option<u64>,
) -> Option<SubscriptionAvailability> {
    let mut updated = prev.clone();
    updated.weekly_remaining_pct = None;
    updated.five_hour_exhausted = false;
    updated.rate_limited_retry_after_secs = None;
    match outcome {
        JobOutcome::Completed { .. } => return None,
        JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted) => {
            updated.weekly_remaining_pct = Some(0);
        }
        JobOutcome::Failed(FailureClass::WeeklyQuotaLow) => {
            updated.weekly_remaining_pct = Some(9);
        }
        JobOutcome::Failed(FailureClass::RateLimited)
            if markers.contains(&FailureMarker::RateLimited) =>
        {
            updated.rate_limited_retry_after_secs = Some(retry_after_secs.unwrap_or(3600));
        }
        JobOutcome::Failed(FailureClass::ModelUnavailable)
            if markers.contains(&FailureMarker::FiveHourExhausted) =>
        {
            updated.five_hour_exhausted = true;
        }
        _ => return None,
    }
    updated.observed_unix = Some(observed_unix);
    updated.weekly_reset_unix = updated
        .weekly_reset_unix
        .filter(|reset| *reset > observed_unix);
    updated.five_hour_reset_unix = updated
        .five_hour_reset_unix
        .filter(|reset| *reset > observed_unix);
    let quota = QuotaReading {
        weekly_remaining_pct: updated.weekly_remaining_pct,
        five_hour_exhausted: updated.five_hour_exhausted,
        rate_limited_retry_after_secs: updated.rate_limited_retry_after_secs,
        weekly_reset_unix: updated.weekly_reset_unix,
        five_hour_reset_unix: updated.five_hour_reset_unix,
    };
    updated.valid_until_unix = Some(observation_valid_until(observed_unix, &quota));
    if updated == *prev {
        None
    } else {
        Some(updated)
    }
}

/// 取消判定與 `launching_frozen_revision` 共用的兩份授權：
/// 甲＝本 claim 預留時凍結的版本（或其後最近一次明確修訂），乙＝最近一次父 claim 修訂。
/// 清單為空或找不到預留序號時回 None。
fn freeze_basis<'a>(
    facts: &'a ClaimFacts,
    job: &Job,
) -> Option<(
    Option<&'a crate::facts::AuthorizationRevisionRecord>,
    Option<&'a crate::facts::AuthorizationRevisionRecord>,
)> {
    use crate::facts::AuthorizationRevisionSourceKind as Source;
    let reserved = crate::job::reserved_seq(facts, job)?;
    let revisions = &facts.authorization_revisions;
    if revisions.is_empty() {
        return None;
    }
    let frozen = revisions
        .iter()
        .filter(|record| match record.source {
            Source::Explicit => true,
            Source::Automatic => record.seq <= reserved,
            Source::Parent => false,
        })
        .max_by_key(|record| record.seq);
    let parent = revisions
        .iter()
        .filter(|record| record.source == Source::Parent)
        .max_by_key(|record| record.seq);
    Some((frozen, parent))
}

/// 最新授權要求取消時，再核對預留時凍結的版本（或其後最近一次明確修訂）與最近的父版本是否也要求取消；
/// 清單為空或找不到預留序號時只看最新授權，回 true。
fn tightened_since_freeze(
    facts: &ClaimFacts,
    job: &Job,
    requests: &dyn Fn(&crate::authorization::Authorization) -> bool,
) -> bool {
    let Some((frozen, parent)) = freeze_basis(facts, job) else {
        return true;
    };
    let mut basis = frozen.into_iter().chain(parent).peekable();
    basis.peek().is_none() || basis.any(|record| requests(&record.authorization))
}

/// current Ready 且 launch pending 的 job：若最新授權較凍結版本新，而凍結版本（及父版本）仍允許它，
/// 回凍結版本，讓 Core 以該版本重新推導綁定，避免自動還原取代啟動中的 job。其他情形回 None。
pub fn launching_frozen_revision<'a>(
    facts: &'a ClaimFacts,
    job: &Job,
    isolation: JobIsolation,
) -> Option<&'a crate::facts::AuthorizationRevisionRecord> {
    if !job.current
        || job.state != JobState::Ready
        || !facts.launch_pending_jobs.contains(&job.r#ref)
    {
        return None;
    }
    let (frozen, parent) = freeze_basis(facts, job)?;
    let frozen = frozen?;
    (frozen.authorization.version < facts.authorization_latest_version
        && parent
            .into_iter()
            .chain([frozen])
            .all(|record| authorization_permits(&record.authorization, job, isolation)))
    .then_some(frozen)
}

/// `Timeout` has no targets here because this pure selector has no clock or `launched_unix` input;
/// the caller must select expired jobs before invoking timeout cancellation.
pub fn cancel_targets(
    facts: &ClaimFacts,
    reason: CancelReason,
    isolation: JobIsolation,
) -> Vec<JobRef> {
    if reason == CancelReason::Timeout {
        // The domain facts carry neither a clock nor launched_unix. The daemon must select jobs
        // whose deadline elapsed before it asks the domain to filter other cancellation reasons.
        return Vec::new();
    }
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
            CancelReason::Timeout => false,
            CancelReason::AuthorizationTightened => {
                let requests = |auth: &crate::authorization::Authorization| {
                    auth.cancel_running_on_tighten && !authorization_permits(auth, job, isolation)
                };
                requests(latest_auth) && tightened_since_freeze(facts, job, &requests)
            }
            CancelReason::StaleAttempt => !job.current,
        })
        .map(|job| job.r#ref.clone())
        .collect::<Vec<_>>();
    targets.sort_unstable();
    targets
}

#[cfg(test)]
mod m5_agent_tests {
    use super::*;

    fn discovery_record(
        login: LoginState,
        signals: BTreeSet<DiscoverySignalKind>,
    ) -> DiscoveryRecord {
        DiscoveryRecord {
            harness: HarnessKind::Copilot,
            unavailable_reason: None,
            cli_present: true,
            version: Some("1.0.92".into()),
            available_models: vec!["mai-code-1.1-flash".into()],
            login,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals,
            observed_unix: 1,
            login_failure_valid_until_unix: None,
        }
    }

    #[test]
    fn m5_real_job_login_and_signal_survive_unknown_discovery() {
        let previous = discovery_record(
            LoginState::LoggedIn,
            BTreeSet::from([DiscoverySignalKind::RealJobResult]),
        );
        let fresh = discovery_record(LoginState::Unknown, BTreeSet::new());

        let merged = merge_discovery(Some(&previous), fresh, 600);

        assert_eq!(merged.login, LoginState::LoggedIn);
        assert!(merged.signals.contains(&DiscoverySignalKind::RealJobResult));
    }

    #[test]
    fn m5_real_job_login_is_downgraded_when_cli_disappears() {
        let previous = discovery_record(
            LoginState::LoggedIn,
            BTreeSet::from([DiscoverySignalKind::RealJobResult]),
        );
        let mut fresh = discovery_record(LoginState::Unknown, BTreeSet::new());
        fresh.cli_present = false;
        fresh.version = None;
        fresh.available_models.clear();

        let merged = merge_discovery(Some(&previous), fresh, 600);

        assert_eq!(merged.login, LoginState::Unknown);
        assert!(!merged.signals.contains(&DiscoverySignalKind::RealJobResult));
    }

    #[test]
    fn m5_real_job_login_is_downgraded_when_version_probe_fails() {
        let previous = discovery_record(
            LoginState::LoggedIn,
            BTreeSet::from([DiscoverySignalKind::RealJobResult]),
        );
        let mut fresh = discovery_record(LoginState::Unknown, BTreeSet::new());
        fresh.version = None;
        fresh.signals.clear();

        let merged = merge_discovery(Some(&previous), fresh, 600);

        assert_eq!(merged.login, LoginState::Unknown);
        assert!(!merged.signals.contains(&DiscoverySignalKind::RealJobResult));
    }

    #[test]
    fn m5_real_job_login_is_downgraded_when_owner_disables_harness() {
        let previous = discovery_record(
            LoginState::LoggedIn,
            BTreeSet::from([DiscoverySignalKind::RealJobResult]),
        );
        let mut fresh = discovery_record(LoginState::Unknown, BTreeSet::new());
        fresh.unavailable_reason = Some(UnavailableReasonKind::OwnerDisabled);

        let merged = merge_discovery(Some(&previous), fresh, 600);

        assert_eq!(merged.login, LoginState::Unknown);
        assert!(!merged.signals.contains(&DiscoverySignalKind::RealJobResult));
    }

    fn profile(name: &str, endpoint: ApiEndpointKind, models: &[&str]) -> ApiProfileRecord {
        ApiProfileRecord {
            profile: name.into(),
            endpoint,
            base_url: "https://example.invalid".into(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            key_file: format!("pi/{name}"),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn m5_copilot_and_vertex_variants_serialize_snake_case() {
        assert_eq!(
            serde_json::to_value(HarnessKind::Copilot).unwrap(),
            "copilot"
        );
        assert_eq!(
            serde_json::to_value(ApiEndpointKind::GoogleVertex).unwrap(),
            "google_vertex"
        );
        assert_eq!(HarnessKind::Copilot.as_str(), "copilot");
    }

    #[test]
    fn m5_provider_env_is_additive_and_digest_neutral() {
        let record = profile("vertex", ApiEndpointKind::Anthropic, &["m"]);
        let json = serde_json::to_value(&record).unwrap();
        assert!(
            json.get("provider_env").is_none(),
            "空 provider_env 不序列化"
        );
        assert_eq!(
            serde_json::from_value::<ApiProfileRecord>(json).unwrap(),
            record
        );
    }

    #[test]
    fn m5_pi_provider_flag_and_env_allowlist_follow_sp2() {
        assert_eq!(
            pi_provider_flag(ApiEndpointKind::Anthropic),
            Some("anthropic")
        );
        assert_eq!(pi_provider_flag(ApiEndpointKind::AzureOpenAi), None);
        assert_eq!(pi_provider_flag(ApiEndpointKind::LiteLlm), None);
        assert_eq!(
            pi_provider_flag(ApiEndpointKind::GoogleVertex),
            Some("google-vertex")
        );
        for endpoint in [
            ApiEndpointKind::AzureOpenAi,
            ApiEndpointKind::LiteLlm,
            ApiEndpointKind::Anthropic,
        ] {
            assert!(provider_env_allowed(endpoint).is_empty());
        }
        assert_eq!(
            provider_env_allowed(ApiEndpointKind::GoogleVertex),
            ["GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_LOCATION"]
        );
    }

    #[test]
    fn m5_api_profiles_config_error_rejects_duplicate_models() {
        let profiles = vec![
            profile("vertex", ApiEndpointKind::GoogleVertex, &["shared-model"]),
            profile("anthropic", ApiEndpointKind::Anthropic, &["shared-model"]),
        ];

        assert!(api_profiles_config_error(&profiles).is_some());
    }

    #[test]
    fn m5_api_profiles_config_error_rejects_unsupported_pi_provider() {
        let profiles = vec![profile("local", ApiEndpointKind::LiteLlm, &["model"])];

        assert!(api_profiles_config_error(&profiles).is_some());
    }

    #[test]
    fn m5_api_profiles_config_error_rejects_provider_env_key_outside_allowlist() {
        let mut vertex = profile("vertex", ApiEndpointKind::GoogleVertex, &["gemini-4-argon"]);
        vertex
            .provider_env
            .insert("FOO".into(), "private-value".into());

        let error = api_profiles_config_error(&[vertex]).expect("拒絕不在白名單的鍵");
        assert!(!error.contains("private-value"));
    }

    #[test]
    fn m5_api_profiles_config_error_rejects_empty_newline_and_nul_values() {
        for value in ["", "line1\nline2", "line1\rline2", "nul\0value"] {
            let mut vertex = profile("vertex", ApiEndpointKind::GoogleVertex, &["gemini-4-argon"]);
            vertex
                .provider_env
                .insert("GOOGLE_CLOUD_PROJECT".into(), value.into());

            let error = api_profiles_config_error(&[vertex]).expect("拒絕空值或控制字元");
            if !value.is_empty() {
                assert!(!error.contains(value));
            }
        }
    }

    #[test]
    fn m5_api_profiles_config_error_rejects_duplicate_profile_names() {
        let profiles = vec![
            profile("shared", ApiEndpointKind::GoogleVertex, &["gemini-4-argon"]),
            profile("shared", ApiEndpointKind::Anthropic, &["claude-haiku-5-5"]),
        ];

        assert!(api_profiles_config_error(&profiles).is_some());
    }

    #[test]
    fn m5_api_profiles_config_error_accepts_distinct_anthropic_and_vertex_profiles() {
        let mut vertex = profile("vertex", ApiEndpointKind::GoogleVertex, &["gemini-4-argon"]);
        vertex
            .provider_env
            .insert("GOOGLE_CLOUD_PROJECT".into(), "trial-project".into());
        vertex
            .provider_env
            .insert("GOOGLE_CLOUD_LOCATION".into(), "us-central1".into());
        let profiles = vec![
            profile(
                "anthropic",
                ApiEndpointKind::Anthropic,
                &["claude-haiku-5-5"],
            ),
            vertex,
        ];

        assert_eq!(api_profiles_config_error(&profiles), None);
    }

    #[test]
    fn m5_api_profile_for_model_requires_unique_profile() {
        let profiles = vec![
            profile("vertex", ApiEndpointKind::GoogleVertex, &["gemini-4-argon"]),
            profile(
                "anthropic",
                ApiEndpointKind::Anthropic,
                &["claude-haiku-5-5", "shared"],
            ),
            profile("other", ApiEndpointKind::Anthropic, &["shared"]),
        ];
        assert_eq!(
            api_profile_for_model(&profiles, "gemini-4-argon").map(|p| p.profile.as_str()),
            Some("vertex")
        );
        assert_eq!(api_profile_for_model(&profiles, "shared"), None);
        assert_eq!(api_profile_for_model(&profiles, "missing"), None);
    }
}

#[cfg(test)]
mod login_required_tests {
    use super::*;
    use crate::projection::DoctorKind;

    fn record(harness: HarnessKind, login: LoginState) -> DiscoveryRecord {
        DiscoveryRecord {
            harness,
            cli_present: true,
            version: Some("1".into()),
            available_models: vec!["model".into()],
            login,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: 1,
            login_failure_valid_until_unix: None,
            unavailable_reason: None,
        }
    }

    #[test]
    fn login_required_contract() {
        for harness in [
            HarnessKind::Codex,
            HarnessKind::Claude,
            HarnessKind::Agy,
            HarnessKind::Copilot,
            HarnessKind::Pi,
        ] {
            assert_eq!(
                supports_login_required(harness),
                matches!(
                    harness,
                    HarnessKind::Codex
                        | HarnessKind::Claude
                        | HarnessKind::Agy
                        | HarnessKind::Copilot
                )
            );
            let mut item = record(harness, LoginState::LoggedIn);
            let before = item.clone();
            mark_login_required(&mut item, 42);
            if !supports_login_required(harness) {
                assert_eq!(item, before);
                continue;
            }
            assert!(is_login_required(&item));
            assert_eq!(
                (
                    item.login,
                    item.login_failure_valid_until_unix,
                    item.observed_unix
                ),
                (LoginState::LoggedOut, None, 42)
            );
            for now in [0, 42, u64::MAX] {
                assert_eq!(
                    merge_discovery(None, item.clone(), now).login,
                    LoginState::LoggedOut
                );
            }
            for login in [
                LoginState::LoggedIn,
                LoginState::Unknown,
                LoginState::LoggedOut,
            ] {
                let mut fresh = record(harness, login);
                fresh.login_failure_valid_until_unix = Some(100);
                let original = fresh.clone();
                preserve_login_required(Some(&item), &mut fresh, false);
                assert!(is_login_required(&fresh));
                assert_eq!(
                    (fresh.login, fresh.login_failure_valid_until_unix),
                    (LoginState::LoggedOut, None)
                );
                assert_eq!(
                    (
                        &fresh.version,
                        &fresh.available_models,
                        &fresh.signals,
                        fresh.observed_unix
                    ),
                    (
                        &original.version,
                        &original.available_models,
                        &original.signals,
                        original.observed_unix
                    )
                );
                let mut cleared = original.clone();
                preserve_login_required(Some(&item), &mut cleared, true);
                assert_eq!(cleared, original);
                assert_eq!(
                    merge_discovery(Some(&item), cleared.clone(), 200),
                    merge_discovery(None, cleared, 200)
                );
            }
            let entries = login_required_doctor_entries(&[item.clone()]);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].kind, DoctorKind::AgentUnavailable);
            assert!(entries[0].claim.is_none() && entries[0].job.is_none());
            assert!(entries[0].detail.contains(harness.as_str()));
            assert!(
                !entries[0].detail.starts_with("error:")
                    && !entries[0].detail.starts_with("warning:")
            );
            let mut disabled = record(harness, LoginState::Unknown);
            disabled.unavailable_reason = Some(UnavailableReasonKind::OwnerDisabled);
            preserve_login_required(Some(&item), &mut disabled, false);
            assert_eq!(
                disabled.unavailable_reason,
                Some(UnavailableReasonKind::OwnerDisabled)
            );
            mark_login_required(&mut disabled, 43);
            assert_eq!(
                (
                    disabled.unavailable_reason,
                    disabled.login,
                    disabled.login_failure_valid_until_unix
                ),
                (
                    Some(UnavailableReasonKind::OwnerDisabled),
                    LoginState::LoggedOut,
                    None
                )
            );
        }
        let mut ordinary = record(HarnessKind::Agy, LoginState::LoggedOut);
        ordinary.login_failure_valid_until_unix = Some(3600);
        assert!(login_required_doctor_entries(&[ordinary.clone()]).is_empty());
        let mut fresh = record(HarnessKind::Agy, LoginState::LoggedIn);
        let original = fresh.clone();
        preserve_login_required(Some(&ordinary), &mut fresh, false);
        assert_eq!(fresh, original);
        assert_eq!(
            merge_discovery(None, ordinary, 3601).login,
            LoginState::Unknown
        );
    }
}
