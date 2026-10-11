use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use thala_domain::agent::{
    DiscoveryRecord, DiscoverySignalKind, FailureMarker, HarnessCommandKind, HarnessKind,
    LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::job::LaunchRecord;
use thala_domain::resource::SubscriptionAvailability;

use crate::agents::{
    adapter_for, harness_table_free_commands_valid, AgentError, CommandOutcome, CommandRunPort,
    HarnessCommandTable,
};

static ACTIVE_HARNESSES: std::sync::OnceLock<(Mutex<BTreeSet<HarnessKind>>, std::sync::Condvar)> =
    std::sync::OnceLock::new();
static ACTIVE_WORKERS: std::sync::OnceLock<(Mutex<usize>, std::sync::Condvar)> =
    std::sync::OnceLock::new();

struct DiscoveryTask {
    table: HarnessCommandTable,
    executable: Option<String>,
}

/// Queue one discovery pass per harness. The caller receives the channel immediately and can
/// continue its daemon tick while a bounded number of workers run the free commands.
pub fn queue_discovery(
    tables: Vec<HarnessCommandTable>,
    executables: BTreeMap<HarnessKind, String>,
    environment: BTreeMap<String, String>,
    credential_source_home: String,
    concurrency: u32,
) -> Receiver<DiscoveryRecord> {
    let environment = minimal_discovery_environment(environment);
    let (task_sender, task_receiver) = mpsc::channel::<DiscoveryTask>();
    let (result_sender, result_receiver) = mpsc::channel::<DiscoveryRecord>();
    let mut seen = BTreeSet::new();
    let mut task_count = 0usize;
    for table in tables {
        if !seen.insert(table.harness) {
            continue;
        }
        let executable = executables.get(&table.harness).cloned();
        if task_sender
            .send(DiscoveryTask { table, executable })
            .is_ok()
        {
            task_count += 1;
        }
    }
    drop(task_sender);
    if task_count == 0 {
        drop(result_sender);
        return result_receiver;
    }

    let worker_count = (concurrency.max(1) as usize).min(task_count);
    let task_receiver = Arc::new(Mutex::new(task_receiver));
    for index in 0..worker_count {
        let task_receiver = Arc::clone(&task_receiver);
        let result_sender = result_sender.clone();
        let environment = environment.clone();
        let credential_source_home = credential_source_home.clone();
        let _ = thread::Builder::new()
            .name(format!("thala-discovery-{index}"))
            .spawn(move || loop {
                let task = {
                    let receiver = match task_receiver.lock() {
                        Ok(receiver) => receiver,
                        Err(_) => return,
                    };
                    receiver.recv()
                };
                let Ok(task) = task else {
                    return;
                };
                let _harness_permit = HarnessPermit::acquire(task.table.harness);
                let _worker_permit = WorkerPermit::acquire(concurrency.max(1) as usize);
                let Some(adapter) = adapter_for(task.table.harness, false) else {
                    let _ = result_sender.send(empty_discovery(task.table.harness));
                    continue;
                };
                let runner = ScopedCommandRunner::new(
                    task.table.harness,
                    task.table.executable_env.clone(),
                    task.executable,
                    task.table
                        .commands
                        .values()
                        .cloned()
                        .collect::<BTreeSet<_>>(),
                    environment.clone(),
                    credential_source_home.clone(),
                );
                let record = adapter.discover(&task.table, &runner);
                let _ = result_sender.send(record);
            });
    }
    drop(result_sender);
    result_receiver
}

struct ScopedCommandRunner {
    #[cfg(feature = "test-support")]
    harness: HarnessKind,
    executable_env: String,
    executable: Option<String>,
    allowed_commands: BTreeSet<Vec<String>>,
    environment: BTreeMap<String, String>,
    credential_source_home: String,
}

struct HarnessPermit {
    harness: HarnessKind,
}

struct WorkerPermit;

impl WorkerPermit {
    fn acquire(limit: usize) -> Self {
        let (active, available) =
            ACTIVE_WORKERS.get_or_init(|| (Mutex::new(0), std::sync::Condvar::new()));
        let mut active = active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *active >= limit {
            active = available
                .wait(active)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *active += 1;
        Self
    }
}

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        let (active, available) =
            ACTIVE_WORKERS.get_or_init(|| (Mutex::new(0), std::sync::Condvar::new()));
        let mut active = active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = active.saturating_sub(1);
        available.notify_one();
    }
}

impl HarnessPermit {
    fn acquire(harness: HarnessKind) -> Self {
        let (active, available) = ACTIVE_HARNESSES
            .get_or_init(|| (Mutex::new(BTreeSet::new()), std::sync::Condvar::new()));
        let mut active = active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while active.contains(&harness) {
            active = available
                .wait(active)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        active.insert(harness);
        Self { harness }
    }
}

impl Drop for HarnessPermit {
    fn drop(&mut self) {
        let (active, available) = ACTIVE_HARNESSES
            .get_or_init(|| (Mutex::new(BTreeSet::new()), std::sync::Condvar::new()));
        let mut active = active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        active.remove(&self.harness);
        available.notify_one();
    }
}

impl ScopedCommandRunner {
    fn new(
        harness: HarnessKind,
        executable_env: String,
        executable: Option<String>,
        allowed_commands: BTreeSet<Vec<String>>,
        environment: BTreeMap<String, String>,
        credential_source_home: String,
    ) -> Self {
        #[cfg(not(feature = "test-support"))]
        let _ = harness;
        Self {
            #[cfg(feature = "test-support")]
            harness,
            executable_env,
            executable,
            allowed_commands,
            environment,
            credential_source_home,
        }
    }
}

impl CommandRunPort for ScopedCommandRunner {
    fn run(
        &self,
        program: &str,
        argv: &[String],
        _environment: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> CommandOutcome {
        if program != self.executable_env || !self.allowed_commands.contains(argv) {
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: b"discovery command is outside the harness table".to_vec(),
                not_found: false,
            };
        }
        let Some(executable) = self.executable.as_deref() else {
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                not_found: true,
            };
        };
        let mut environment = self.environment.clone();
        environment.insert("HOME".into(), self.credential_source_home.clone());
        #[cfg(windows)]
        environment.insert("USERPROFILE".into(), self.credential_source_home.clone());
        #[cfg(feature = "test-support")]
        if environment.contains_key("THALA_FAKE_AS") {
            environment.insert("THALA_FAKE_AS".into(), harness_name(self.harness).into());
        }
        ().run(executable, argv, &environment, timeout_secs)
    }
}

/// The valid-until boundary is inclusive: a failure observation is due at `valid_until_unix`.
pub fn rediscovery_due(
    discoveries: &[DiscoveryRecord],
    quotas: &[SubscriptionAvailability],
    now_unix: u64,
) -> Vec<HarnessKind> {
    let mut due = BTreeSet::new();
    for discovery in discoveries {
        if discovery.login == LoginState::LoggedOut
            && discovery
                .login_failure_valid_until_unix
                .is_some_and(|until| until <= now_unix)
        {
            due.insert(discovery.harness);
        }
    }
    for quota in quotas {
        let failed = quota.rate_limited_retry_after_secs.is_some()
            || quota.five_hour_exhausted
            || matches!(quota.weekly_remaining_pct, Some(pct) if pct < 10);
        if failed
            && quota
                .valid_until_unix
                .is_some_and(|until| until <= now_unix)
        {
            if let Some(harness) = parse_harness_name(&quota.agent_model.harness) {
                due.insert(harness);
            }
        }
    }
    due.into_iter().collect()
}

/// A missing snapshot, future timestamp, or age equal to the configured maximum is stale.
pub fn launch_reread_required(
    snapshot: Option<&SubscriptionAvailability>,
    now_unix: u64,
    launch_quota_max_age_secs: u64,
) -> bool {
    let Some(observed_unix) = snapshot.and_then(|value| value.observed_unix) else {
        return true;
    };
    now_unix < observed_unix || now_unix.saturating_sub(observed_unix) >= launch_quota_max_age_secs
}

/// Required skills are eligible only when delivery and usage reporting are both proven.
pub fn agent_model_eligible(
    table: &HarnessCommandTable,
    discovery: &DiscoveryRecord,
    has_required_skills: bool,
    gate_job: bool,
) -> bool {
    if !table.dispatch_enabled {
        return false;
    }
    gate_job
        || !has_required_skills
        || (discovery.skill_support == SkillSupport::MaterializedDirectory
            && table.skill_usage_reporting)
}

pub(crate) fn discover_for_harness(
    harness: HarnessKind,
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
    parse_login: fn(&[u8]) -> Option<LoginState>,
) -> DiscoveryRecord {
    if table.harness != harness || !harness_table_free_commands_valid(table) {
        return empty_discovery(harness);
    }

    let mut record = DiscoveryRecord {
        harness,
        cli_present: table.commands.contains_key(&HarnessCommandKind::Version),
        version: None,
        available_models: table.models.clone(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: table.skill_support,
        signals: BTreeSet::new(),
        observed_unix: now_unix(),
        login_failure_valid_until_unix: None,
    };

    for kind in [
        HarnessCommandKind::Version,
        HarnessCommandKind::LoginStatus,
        HarnessCommandKind::FreeQuota,
    ] {
        let Some(argv) = table.commands.get(&kind) else {
            continue;
        };
        let outcome = runner.run(&table.executable_env, argv, &BTreeMap::new(), 10);
        if outcome.not_found {
            record.cli_present = false;
            record.version = None;
            record.login = LoginState::Unknown;
            record.signals.clear();
            break;
        }
        if outcome.exit_code != Some(0) {
            continue;
        }
        match kind {
            HarnessCommandKind::Version => {
                let version = String::from_utf8_lossy(&outcome.stdout).trim().to_owned();
                if !version.is_empty() {
                    record.version = Some(version);
                    record.signals.insert(DiscoverySignalKind::CliVersion);
                }
            }
            HarnessCommandKind::LoginStatus => {
                if let Some(login) = parse_login(&outcome.stdout) {
                    record.login = login;
                    record.signals.insert(DiscoverySignalKind::LoginStatus);
                }
            }
            HarnessCommandKind::FreeQuota => {
                // DiscoveryRecord has no QuotaReading field. Until the table contract carries a
                // parsed quota snapshot, this signal remains unreadable rather than guessed.
                record.quota_readable = false;
            }
        }
    }
    record.observed_unix = now_unix();
    record
}

pub(crate) fn expand_launch_argv(
    launch: &LaunchRecord,
    prompt_file: &str,
) -> Result<Vec<String>, AgentError> {
    let model = launch.agent_model.model.as_str();
    let worktree = launch.worktree_path.as_deref().unwrap_or(&launch.job_home);
    let prompt = if launch
        .argv
        .iter()
        .any(|argument| argument.contains("{prompt}"))
    {
        let bytes = read_small(prompt_file)
            .map_err(|_| AgentError::UnsupportedOption("prompt file could not be read".into()))?;
        Some(
            String::from_utf8(bytes).map_err(|_| {
                AgentError::UnsupportedOption("prompt file is not valid UTF-8".into())
            })?,
        )
    } else {
        None
    };
    let prompt = prompt.as_deref().unwrap_or_default();
    let replacements = [
        ("{model}", model),
        ("{prompt}", prompt),
        ("{home}", launch.job_home.as_str()),
        ("{worktree}", worktree),
        ("{skills}", launch.skill_mount.as_str()),
        ("{payload}", "payload.json"),
    ];
    launch
        .argv
        .iter()
        .map(|argument| {
            let mut result = argument.clone();
            for (placeholder, value) in replacements {
                result = result.replace(placeholder, value);
            }
            if let Some(start) = result.find('{') {
                let placeholder = result[start..]
                    .split('}')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                return Err(AgentError::UnknownPlaceholder(placeholder));
            }
            Ok(result)
        })
        .collect()
}

pub(crate) fn collect_for_harness(
    harness: HarnessKind,
    identity_pointer: Option<&str>,
    stdout_path: &str,
    stderr_path: &str,
    payload_path: &str,
) -> crate::agents::CollectedFacts {
    let stdout = read_small(stdout_path).unwrap_or_default();
    let stderr = read_small(stderr_path).unwrap_or_default();
    let payload = read_small(payload_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let mut failure_markers = parse_failure_markers(harness, &stdout, &stderr);
    let rate_limit_retry_after_secs = parse_retry_after(&stdout);
    let used_skills = payload
        .as_ref()
        .and_then(|value| value.get("used_skills"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let name = entry.get("name")?.as_str()?.to_owned();
            let digest = serde_json::from_value::<Digest>(entry.get("digest")?.clone()).ok()?;
            Some((name, digest))
        })
        .collect();
    let skill_usage_reported = payload
        .as_ref()
        .and_then(|value| value.get("skill_usage_reported"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let observed_agent_model =
        identity_pointer.and_then(|pointer| model_from_native_stdout(harness, pointer, &stdout));
    if stdout.is_empty() && stderr.is_empty() && payload.is_none() {
        failure_markers.insert(FailureMarker::OutputUnparseable);
    }
    crate::agents::CollectedFacts {
        observed_agent_model,
        payload,
        failure_markers,
        used_skills,
        skill_usage_reported,
        rate_limit_retry_after_secs,
    }
}

fn model_from_native_stdout(
    harness: HarnessKind,
    identity_pointer: &str,
    stdout: &[u8],
) -> Option<AgentModel> {
    let (event_type, pointer) = identity_pointer
        .split_once(':')
        .map_or((None, identity_pointer), |(event, pointer)| {
            (Some(event), pointer)
        });
    let model = stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|event| {
            event_type.map_or(true, |kind| {
                event.get("type").and_then(serde_json::Value::as_str) == Some(kind)
            })
        })
        .find_map(|event| {
            let value = event.pointer(pointer)?;
            value.as_str().map(str::to_owned).or_else(|| {
                let object = value.as_object()?;
                (object.len() == 1)
                    .then(|| object.keys().next().cloned())
                    .flatten()
            })
        })?;
    Some(AgentModel {
        harness: harness_name(harness).into(),
        model,
    })
}

fn parse_failure_markers(
    harness: HarnessKind,
    stdout: &[u8],
    stderr: &[u8],
) -> BTreeSet<FailureMarker> {
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    )
    .to_ascii_lowercase();
    let mut failures = BTreeSet::new();
    for (needle, marker) in [
        ("rate limited", FailureMarker::RateLimited),
        ("rate limit exceeded", FailureMarker::RateLimited),
        ("rate_limit_exceeded", FailureMarker::RateLimited),
        ("sandbox panic", FailureMarker::SandboxDenied),
        (
            "weekly quota exhausted",
            FailureMarker::WeeklyQuotaExhausted,
        ),
        ("weekly quota low", FailureMarker::WeeklyQuotaLow),
        (
            "five-hour quota exhausted",
            FailureMarker::FiveHourExhausted,
        ),
        (
            "five hour quota exhausted",
            FailureMarker::FiveHourExhausted,
        ),
        ("auth required", FailureMarker::AuthRequired),
        ("authentication required", FailureMarker::AuthRequired),
        ("sandbox denied", FailureMarker::SandboxDenied),
        ("config invalid", FailureMarker::ConfigInvalid),
        ("model unavailable", FailureMarker::ModelUnavailable),
        ("output unparseable", FailureMarker::OutputUnparseable),
        ("capacity unavailable", FailureMarker::CapacityUnavailable),
    ] {
        if combined.contains(needle) {
            failures.insert(marker);
        }
    }
    match harness {
        HarnessKind::Codex if combined.contains("400") => {
            failures.insert(FailureMarker::ConfigInvalid);
        }
        HarnessKind::Agy if combined.contains("403") => {
            failures.insert(FailureMarker::AuthRequired);
        }
        _ => {}
    }
    if harness == HarnessKind::Claude {
        for event in parse_json_lines(stdout) {
            if event.get("type").and_then(serde_json::Value::as_str) != Some("rate_limit_event") {
                continue;
            }
            let status = event
                .pointer("/rate_limit_info/status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !status.is_empty() && !matches!(status.as_str(), "allowed" | "allowed_warning") {
                failures.insert(FailureMarker::RateLimited);
            }
        }
    }
    failures
}

fn parse_retry_after(stdout: &[u8]) -> Option<u64> {
    let now = now_unix();
    parse_json_lines(stdout)
        .into_iter()
        .filter(|event| {
            event.get("type").and_then(serde_json::Value::as_str) == Some("rate_limit_event")
        })
        .filter_map(|event| {
            let resets_at = event
                .pointer("/rate_limit_info/resetsAt")
                .and_then(json_number_as_u64)?;
            Some(resets_at.saturating_sub(now))
        })
        .min()
}

fn json_number_as_u64(value: &serde_json::Value) -> Option<u64> {
    value.as_u64()
}

fn parse_json_lines(bytes: &[u8]) -> Vec<serde_json::Value> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

fn read_small(path: &str) -> std::io::Result<Vec<u8>> {
    crate::envelope_io::read_limited_nofollow(Path::new(path), 4 * 1024 * 1024)
}

fn minimal_discovery_environment(
    environment: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut filtered = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    for (key, value) in environment {
        let normalized = key.to_ascii_lowercase();
        let canonical = match normalized.as_str() {
            "path" => Some("PATH".to_owned()),
            "systemroot" => Some("SystemRoot".to_owned()),
            "temp" => Some("TEMP".to_owned()),
            #[cfg(feature = "test-support")]
            _ if normalized.starts_with("thala_fake_") => Some(normalized.to_ascii_uppercase()),
            _ => None,
        };
        let Some(canonical) = canonical else {
            continue;
        };
        if ambiguous.contains(&canonical) {
            continue;
        }
        if filtered.insert(canonical.clone(), value).is_some() {
            filtered.remove(&canonical);
            ambiguous.insert(canonical);
        }
    }
    filtered
}

fn empty_discovery(harness: HarnessKind) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        cli_present: false,
        version: None,
        available_models: Vec::new(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: now_unix(),
        login_failure_valid_until_unix: None,
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn parse_harness_name(value: &str) -> Option<HarnessKind> {
    match value {
        "codex" => Some(HarnessKind::Codex),
        "claude" => Some(HarnessKind::Claude),
        "agy" => Some(HarnessKind::Agy),
        _ => None,
    }
}

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s11_12_scoped_runner_rejects_argv_outside_the_table() {
        let runner = ScopedCommandRunner::new(
            HarnessKind::Codex,
            "THALA_CODEX_BIN".into(),
            None,
            BTreeSet::from([vec!["--version".into()]]),
            BTreeMap::new(),
            "unused-home".into(),
        );
        let outcome = runner.run("THALA_CODEX_BIN", &["--help".into()], &BTreeMap::new(), 1);

        assert_eq!(outcome.exit_code, None);
        assert!(!outcome.not_found);
        assert_eq!(
            outcome.stderr,
            b"discovery command is outside the harness table"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_environment_drops_case_insensitive_duplicate_keys() {
        let filtered = minimal_discovery_environment(BTreeMap::from([
            ("PATH".into(), "first-path".into()),
            ("Path".into(), "second-path".into()),
            ("SYSTEMROOT".into(), "first-root".into()),
            ("SystemRoot".into(), "second-root".into()),
            ("TEMP".into(), "temp".into()),
            ("THALA_FAKE_SCENARIO".into(), "scenario.json".into()),
        ]));

        assert!(!filtered.contains_key("PATH"));
        assert!(!filtered.contains_key("SystemRoot"));
        assert_eq!(filtered.get("TEMP").map(String::as_str), Some("temp"));
        assert_eq!(
            filtered.get("THALA_FAKE_SCENARIO").map(String::as_str),
            Some("scenario.json")
        );
    }
}
