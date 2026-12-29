pub mod agy;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod pi;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(feature = "test-support")]
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thala_domain::agent::{
    ApiProfileRecord, DiscoveryRecord, FailureMarker, HarnessCommandKind, HarnessKind, SkillSupport,
};
#[cfg(feature = "test-support")]
use thala_domain::agent::{DiscoverySignalKind, LoginState};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::job::LaunchRecord;
use thala_domain::persona::Persona;
use thala_domain::scheduling::SchedulingPolicyRecord;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectedFacts {
    pub observed_agent_model: Option<AgentModel>,
    pub payload: Option<serde_json::Value>,
    pub failure_markers: BTreeSet<FailureMarker>,
    pub used_skills: Vec<(String, Digest)>,
    pub skill_usage_reported: bool,
    /// Parsed retry-after from the adapter; the wrapper persists this value unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_retry_after_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_windows: Vec<thala_domain::resource::QuotaWindowRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentError {
    UnsupportedOption(String),
    SkillDeliveryUnsupported,
    UnknownPlaceholder(String),
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedOption(value) => write!(formatter, "unsupported option: {value}"),
            Self::SkillDeliveryUnsupported => formatter.write_str("skill delivery unsupported"),
            Self::UnknownPlaceholder(value) => write!(formatter, "unknown placeholder: {value}"),
        }
    }
}

impl std::error::Error for AgentError {}

impl dyn AgentPort {
    pub fn discover(
        &self,
        table: &HarnessCommandTable,
        runner: &dyn CommandRunPort,
        profiles: &[ApiProfileRecord],
        credential_home: &Path,
    ) -> DiscoveryRecord {
        self.discover_profiles(table, runner, profiles, credential_home)
    }
}

/// Adapter boundary: translates a harness protocol and never schedules workflow work.
pub trait AgentPort {
    fn harness(&self) -> HarnessKind;
    fn discover_profiles(
        &self,
        table: &HarnessCommandTable,
        runner: &dyn CommandRunPort,
        api_profiles: &[ApiProfileRecord],
        credential_home: &Path,
    ) -> DiscoveryRecord;
    fn launch_argv(
        &self,
        launch: &LaunchRecord,
        prompt_file: &str,
    ) -> Result<Vec<String>, AgentError>;
    fn inspect(&self, _runtime_dir: &str) -> Option<serde_json::Value> {
        None
    }
    fn collect(&self, stdout_path: &str, stderr_path: &str, payload_path: &str) -> CollectedFacts;
    fn cancel(&self, _runtime_dir: &str) {}
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessCommandTable {
    pub harness: HarnessKind,
    pub subscription: String,
    pub executable_env: String,
    pub commands: BTreeMap<HarnessCommandKind, Vec<String>>,
    pub markers: Vec<(String, FailureMarker)>,
    pub models: Vec<String>,
    pub model_aliases: Vec<(String, String)>,
    pub launch_argv: Vec<String>,
    pub identity_pointer: Option<String>,
    pub skill_support: SkillSupport,
    pub skill_usage_reporting: bool,
    pub credential_files: Vec<String>,
    #[serde(default)]
    pub env_passthrough: Vec<String>,
    pub dispatch_enabled: bool,
    /// Job config files declared by the shipped table. Absent JSON stays valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_files: Vec<HarnessConfigFileRecord>,
}

fn scheduling_harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Claude => "claude",
        HarnessKind::Codex => "codex",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

pub fn adapter_supported_models(tables: &[HarnessCommandTable]) -> Vec<AgentModel> {
    let mut models: Vec<_> = tables
        .iter()
        .flat_map(|table| {
            table.models.iter().map(move |model| AgentModel {
                harness: scheduling_harness_name(table.harness).into(),
                model: model.clone(),
            })
        })
        .collect();
    models.sort_unstable();
    models.dedup();
    models
}

pub fn dispatch_disabled_harnesses(tables: &[HarnessCommandTable]) -> Vec<String> {
    let mut harnesses: Vec<_> = tables
        .iter()
        .filter(|table| !table.dispatch_enabled)
        .map(|table| scheduling_harness_name(table.harness).to_owned())
        .collect();
    harnesses.sort_unstable();
    harnesses.dedup();
    harnesses
}

/// 策略模型未列於 adapter 的支援宣告。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulingExclusionKind {
    UnsupportedModel,
}

/// 計算指定角色的策略候選，並回報未宣告支援的模型。
pub fn scheduling_candidates(
    policy: &SchedulingPolicyRecord,
    tables: &[HarnessCommandTable],
    persona: Persona,
) -> (Vec<AgentModel>, Vec<(AgentModel, SchedulingExclusionKind)>) {
    let mut candidates = Vec::new();
    let mut excluded = Vec::new();
    for model in policy
        .models
        .iter()
        .filter(|model| model.personas.contains(&persona))
    {
        let supported = tables.iter().any(|table| {
            let harness = match table.harness {
                HarnessKind::Claude => "claude",
                HarnessKind::Codex => "codex",
                HarnessKind::Agy => "agy",
                HarnessKind::Pi => "pi",
                HarnessKind::Copilot => "copilot",
            };
            model.agent_model.harness == harness && table.models.contains(&model.agent_model.model)
        });
        if supported {
            candidates.push(model.agent_model.clone());
        } else {
            excluded.push((
                model.agent_model.clone(),
                SchedulingExclusionKind::UnsupportedModel,
            ));
        }
    }
    (candidates, excluded)
}

/// M5（規格 §4.12；S-31）出貨表 additive：job 設定檔。daemon 以 root 寫入 root 擁有、0444 的檔案，
/// 置於租約 UID 無法替換的 root 擁有目錄，並以 env_pointer 指定的環境變數讓 harness 讀取；
/// env_pointer 與檔內鍵名以 SP1 結論為準。內容不得含 secret、不得引用 host 設定。
/// WP1 只交付型別；`HarnessCommandTable.config_files` 與寫入歸 WP10。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConfigFileRecord {
    pub path: String, // 設定根目錄下相對路徑；禁止絕對路徑、".."
    pub contents: String,
    #[serde(default)]
    pub env_pointer: Option<String>, // 指向設定根目錄的環境變數名（SP1）
    #[serde(default)]
    pub deployments: Vec<crate::config::DeploymentKind>, // 空＝所有部署；codex 列 Local 與 Container
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandOutcome {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub not_found: bool,
}

pub trait CommandRunPort {
    fn run(
        &self,
        program: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> CommandOutcome;
}

pub fn load_harness_command_table(path: impl AsRef<Path>) -> io::Result<HarnessCommandTable> {
    let table: HarnessCommandTable = serde_json::from_reader(io::BufReader::new(File::open(path)?))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !harness_table_free_commands_valid(&table) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "harness command table failed static checks",
        ));
    }
    Ok(table)
}

pub fn load_harness_command_tables(
    directory: impl AsRef<Path>,
) -> io::Result<Vec<HarnessCommandTable>> {
    let mut paths = std::fs::read_dir(directory.as_ref())?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
                && path.is_file()
        })
        .collect::<Vec<_>>();
    paths.sort_by_key(|path| {
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let order = match name {
            "codex" => 0,
            "claude" => 1,
            "agy" => 2,
            "pi" => 3,
            _ => 4,
        };
        (order, name.to_owned())
    });

    let mut tables = Vec::with_capacity(paths.len());
    for path in paths {
        let file_name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid harness filename")
            })?;
        let expected = match file_name {
            "codex" => HarnessKind::Codex,
            "claude" => HarnessKind::Claude,
            "agy" => HarnessKind::Agy,
            "pi" => HarnessKind::Pi,
            "copilot" => HarnessKind::Copilot,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown harness filename: {file_name}"),
                ));
            }
        };
        let table = load_harness_command_table(&path)?;
        if table.harness != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("harness filename {file_name} does not match table identity"),
            ));
        }
        tables.push(table);
    }
    Ok(tables)
}

/// Validate the safe, non-prompt command surface before a table can be loaded.
pub fn harness_table_free_commands_valid(table: &HarnessCommandTable) -> bool {
    const ALLOWED_PLACEHOLDERS: [&str; 7] = [
        "{model}",
        "{prompt}",
        "{home}",
        "{worktree}",
        "{skills}",
        "{payload}",
        "{provider}",
    ];
    if table.launch_argv.is_empty()
        || !table
            .launch_argv
            .iter()
            .any(|part| part.contains("{model}"))
        // `{provider}` 只對 pi 合法（I-AG2）；展開責任在 launch.rs，此處只做靜態合法性。
        || (table.harness != HarnessKind::Pi
            && table
                .launch_argv
                .iter()
                .any(|part| part.contains("{provider}")))
        || (table.dispatch_enabled
            && table.harness != HarnessKind::Copilot
            && table
                .launch_argv
                .iter()
                .any(|part| part.contains("{prompt}")))
        || (table.harness == HarnessKind::Copilot
            && table.dispatch_enabled
            && table.identity_pointer.is_none())
        || (table.harness == HarnessKind::Copilot
            && !copilot_prompt_placement_valid(&table.launch_argv))
        || table.launch_argv.iter().any(|part| {
            let mut rest = part.as_str();
            while let Some(open) = rest.find('{') {
                rest = &rest[open..];
                let Some(close) = rest.find('}') else {
                    return true;
                };
                if !ALLOWED_PLACEHOLDERS.contains(&&rest[..=close]) {
                    return true;
                }
                rest = &rest[close + 1..];
            }
            false
        })
    {
        return false;
    }

    let launch_tokens = table
        .launch_argv
        .iter()
        .filter(|part| !part.contains('{'))
        .cloned()
        .collect::<BTreeSet<_>>();
    for kind in [
        HarnessCommandKind::Version,
        HarnessCommandKind::LoginStatus,
        HarnessCommandKind::FreeQuota,
    ] {
        let Some(argv) = table.commands.get(&kind) else {
            continue;
        };
        if !known_free_command_argv(table.harness, kind, argv)
            || argv.is_empty()
            || argv.iter().any(|part| part.contains('{'))
        {
            return false;
        }
        if argv.iter().any(|part| launch_tokens.contains(part)) {
            return false;
        }
    }
    config_files_valid(&table.config_files)
        && !table
            .credential_files
            .iter()
            .any(|path| credential_file_is_jev(path))
}

fn credential_file_is_jev(path: &str) -> bool {
    let mut normalized = Vec::new();
    for component in path.split(['/', '\\']) {
        match component {
            "" | "." => {}
            ".." => {
                if normalized.last().is_some_and(|previous| *previous != "..") {
                    normalized.pop();
                } else {
                    normalized.push("..");
                }
            }
            component => normalized.push(component),
        }
    }
    normalized.first() == Some(&"jev") && normalized.len() > 1
}

/// Fail closed on job config declarations. Paths stay relative to one config
/// root; `env_pointer` must not collide with keys
/// `container_job_environment_for_table` already sets.
fn config_files_valid(files: &[HarnessConfigFileRecord]) -> bool {
    let mut seen_paths = BTreeSet::new();
    let mut seen_pointer: Option<&str> = None;
    for file in files {
        if !config_file_path_valid(&file.path)
            || file.contents.is_empty()
            || !seen_paths.insert(file.path.as_str())
        {
            return false;
        }
        if let Some(name) = file.env_pointer.as_deref() {
            if !config_env_pointer_valid(name) {
                return false;
            }
            if let Some(previous) = seen_pointer {
                if previous != name {
                    return false;
                }
            } else {
                seen_pointer = Some(name);
            }
        }
    }
    true
}

fn config_file_path_valid(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\0')
        || path.contains('\n')
        || path.contains('\r')
        || path_contains_drive_designator(path)
    {
        return false;
    }
    !path.split(['/', '\\']).any(|component| component == "..")
}

fn path_contains_drive_designator(path: &str) -> bool {
    path.as_bytes()
        .windows(2)
        .any(|pair| pair[0].is_ascii_alphabetic() && pair[1] == b':')
}

fn config_env_pointer_valid(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !first.is_ascii_uppercase()
        || !characters.all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
    {
        return false;
    }
    if name.starts_with("THALA_")
        || name.starts_with("XDG_")
        || name.starts_with("GIT_")
        || matches!(
            name,
            "HOME" | "PATH" | "TMPDIR" | "USER" | "LOGNAME" | "CARGO_HOME" | "RUSTUP_HOME"
        )
    {
        return false;
    }
    true
}

/// I-CP2: Copilot must open its argv with `-p {prompt}` and carry `{prompt}` nowhere else.
fn copilot_prompt_placement_valid(launch_argv: &[String]) -> bool {
    let occurrences = launch_argv
        .iter()
        .map(|part| part.matches("{prompt}").count())
        .sum::<usize>();
    occurrences == 1
        && launch_argv.len() >= 2
        && launch_argv[0] == "-p"
        && launch_argv[1] == "{prompt}"
}

fn known_free_command_argv(
    harness: HarnessKind,
    kind: HarnessCommandKind,
    argv: &[String],
) -> bool {
    // This is a closed set: a newly evidenced free command must update this table and its
    // command-table regression test together; editing JSON alone cannot authorize a spawn.
    let expected: &[&str] = match (harness, kind) {
        (HarnessKind::Pi, HarnessCommandKind::Version) => &["--version"],
        (HarnessKind::Pi, _) => return false,
        (HarnessKind::Copilot, HarnessCommandKind::Version) => &["--version"],
        (HarnessKind::Copilot, HarnessCommandKind::FreeQuota) => &[copilot::COPILOT_QUOTA_URL],
        (HarnessKind::Copilot, _) => return false,
        (_, HarnessCommandKind::Version) => &["--version"],
        (HarnessKind::Codex, HarnessCommandKind::LoginStatus) => &["login", "status"],
        (HarnessKind::Claude, HarnessCommandKind::LoginStatus) => &["auth", "status"],
        (HarnessKind::Agy, HarnessCommandKind::FreeQuota) => &[agy::AGY_USAGE_COMMAND],
        (HarnessKind::Agy, HarnessCommandKind::LoginStatus)
        | (_, HarnessCommandKind::FreeQuota) => return false,
    };
    argv.len() == expected.len()
        && argv
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual == expected)
}

pub(crate) fn expand_argv_templates(
    argv: &[String],
    replacements: &[(&str, &str)],
) -> Result<Vec<String>, AgentError> {
    argv.iter()
        .map(|template| expand_argv_template(template, replacements))
        .collect()
}

fn expand_argv_template(
    template: &str,
    replacements: &[(&str, &str)],
) -> Result<String, AgentError> {
    let mut expanded = String::with_capacity(template.len());
    let mut remaining = template;
    while let Some(open) = remaining.find('{') {
        expanded.push_str(&remaining[..open]);
        let tail = &remaining[open..];
        let Some(close) = tail.find('}') else {
            return Err(AgentError::UnknownPlaceholder(tail.to_owned()));
        };
        let placeholder = &tail[..=close];
        let Some((_, value)) = replacements
            .iter()
            .find(|(candidate, _)| *candidate == placeholder)
        else {
            return Err(AgentError::UnknownPlaceholder(placeholder.to_owned()));
        };
        expanded.push_str(value);
        remaining = &tail[close + 1..];
    }
    expanded.push_str(remaining);
    Ok(expanded)
}

/// 移除已由 collect 讀取的 skill 回報鍵（`used_skills`、`skill_usage_reported`）。
/// 這兩鍵是 Thala 與 harness 之間的回報通道，不屬於 planner／builder 的輸出契約；
/// 保留時 `deny_unknown_fields` 的型別（如 `Plan`）採納會失敗。
pub(crate) fn strip_skill_reporting_keys(payload: &mut Option<serde_json::Value>) {
    if let Some(object) = payload.as_mut().and_then(serde_json::Value::as_object_mut) {
        object.remove("used_skills");
        object.remove("skill_usage_reported");
    }
}

#[derive(Clone)]
#[cfg(feature = "test-support")]
struct FakeAgentAdapter(HarnessCommandTable);

struct HarnessAdapter {
    table: HarnessCommandTable,
}

pub fn adapter_for(
    harness: HarnessKind,
    fake_harness: bool,
    table: &HarnessCommandTable,
) -> Option<Box<dyn AgentPort>> {
    if table.harness != harness || !harness_table_free_commands_valid(table) {
        return None;
    }
    #[cfg(feature = "test-support")]
    if fake_harness {
        return Some(Box::new(FakeAgentAdapter(table.clone())));
    }
    let _ = fake_harness;
    Some(Box::new(HarnessAdapter {
        table: table.clone(),
    }))
}

impl AgentPort for HarnessAdapter {
    fn harness(&self) -> HarnessKind {
        self.table.harness
    }

    fn discover_profiles(
        &self,
        table: &HarnessCommandTable,
        runner: &dyn CommandRunPort,
        api_profiles: &[ApiProfileRecord],
        credential_home: &Path,
    ) -> DiscoveryRecord {
        if table != &self.table {
            return crate::discovery::empty_discovery(self.table.harness);
        }
        match self.table.harness {
            HarnessKind::Codex => codex::discover(table, runner),
            HarnessKind::Claude => claude::discover(table, runner),
            HarnessKind::Agy => agy::discover(table, runner),
            HarnessKind::Pi => pi::discover(table, runner, api_profiles, credential_home),
            HarnessKind::Copilot => copilot::discover(table, runner),
        }
    }

    fn launch_argv(
        &self,
        launch: &LaunchRecord,
        prompt_file: &str,
    ) -> Result<Vec<String>, AgentError> {
        match self.table.harness {
            HarnessKind::Codex => codex::launch_argv(launch, prompt_file),
            HarnessKind::Claude => claude::launch_argv(launch, prompt_file),
            HarnessKind::Agy => agy::launch_argv(launch, prompt_file),
            HarnessKind::Pi => pi::launch_argv(launch, prompt_file),
            HarnessKind::Copilot => copilot::launch_argv(launch, prompt_file),
        }
    }

    fn collect(&self, stdout_path: &str, stderr_path: &str, payload_path: &str) -> CollectedFacts {
        let collected = match self.table.harness {
            HarnessKind::Codex => codex::collect(
                self.table.identity_pointer.as_deref(),
                &self.table.markers,
                &self.table.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            ),
            HarnessKind::Claude => claude::collect(
                self.table.identity_pointer.as_deref(),
                &self.table.markers,
                &self.table.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            ),
            HarnessKind::Agy => agy::collect(
                self.table.identity_pointer.as_deref(),
                &self.table.markers,
                &self.table.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            ),
            HarnessKind::Pi => pi::collect(
                self.table.identity_pointer.as_deref(),
                &self.table.markers,
                &self.table.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            ),
            HarnessKind::Copilot => copilot::collect(
                self.table.identity_pointer.as_deref(),
                &self.table.markers,
                &self.table.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            ),
        };
        collected
    }
}

#[cfg(feature = "test-support")]
impl AgentPort for FakeAgentAdapter {
    fn harness(&self) -> HarnessKind {
        self.0.harness
    }

    fn discover_profiles(
        &self,
        table: &HarnessCommandTable,
        runner: &dyn CommandRunPort,
        api_profiles: &[ApiProfileRecord],
        credential_home: &Path,
    ) -> DiscoveryRecord {
        if table != &self.0 {
            return crate::discovery::empty_discovery(self.0.harness);
        }
        if table.harness == HarnessKind::Pi {
            return pi::discover(table, runner, api_profiles, credential_home);
        }
        if table.harness == HarnessKind::Copilot {
            return copilot::discover(table, runner);
        }
        let _ = (api_profiles, credential_home);
        let mut signals = BTreeSet::new();
        let mut version = None;
        let mut cli_present = true;
        let mut login = LoginState::Unknown;
        for (kind, signal) in [
            (HarnessCommandKind::Version, DiscoverySignalKind::CliVersion),
            (
                HarnessCommandKind::LoginStatus,
                DiscoverySignalKind::LoginStatus,
            ),
        ] {
            let Some(argv) = table.commands.get(&kind) else {
                continue;
            };
            let outcome = runner.run(&table.executable_env, argv, &BTreeMap::new(), 10);
            if outcome.not_found {
                cli_present = false;
                continue;
            }
            if outcome.exit_code != Some(0) {
                continue;
            }
            signals.insert(signal);
            let output = String::from_utf8_lossy(&outcome.stdout);
            match kind {
                HarnessCommandKind::Version => version = Some(output.trim().to_owned()),
                HarnessCommandKind::LoginStatus => {
                    let normalized = output.to_ascii_lowercase();
                    if normalized.contains("logged in")
                        || normalized.contains("\"loggedin\": true")
                        || normalized.contains("loggedin=true")
                    {
                        login = LoginState::LoggedIn;
                    } else if normalized.contains("not logged in")
                        || normalized.contains("logged out")
                        || normalized.contains("\"loggedin\": false")
                    {
                        login = LoginState::LoggedOut;
                    }
                }
                HarnessCommandKind::FreeQuota => {}
            }
        }
        DiscoveryRecord {
            harness: table.harness,
            unavailable_reason: None,
            cli_present,
            version,
            available_models: table.models.clone(),
            login,
            quota_readable: false,
            skill_support: table.skill_support,
            signals,
            observed_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs()),
            login_failure_valid_until_unix: None,
        }
    }

    fn launch_argv(
        &self,
        launch: &LaunchRecord,
        prompt_file: &str,
    ) -> Result<Vec<String>, AgentError> {
        if self.0.harness == HarnessKind::Copilot {
            return copilot::launch_argv(launch, prompt_file);
        }
        let model = launch.agent_model.model.as_str();
        let worktree = launch.worktree_path.as_deref().unwrap_or(&launch.job_home);
        let replacements = [
            ("{model}", model),
            ("{prompt}", prompt_file),
            ("{home}", launch.job_home.as_str()),
            ("{worktree}", worktree),
            ("{skills}", launch.skill_mount.as_str()),
            ("{payload}", "payload.json"),
        ];
        expand_argv_templates(&launch.argv, &replacements)
    }

    fn collect(&self, stdout_path: &str, stderr_path: &str, payload_path: &str) -> CollectedFacts {
        if self.0.harness == HarnessKind::Pi {
            return pi::collect(
                self.0.identity_pointer.as_deref(),
                &self.0.markers,
                &self.0.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            );
        }
        if self.0.harness == HarnessKind::Copilot {
            return copilot::collect(
                self.0.identity_pointer.as_deref(),
                &self.0.markers,
                &self.0.model_aliases,
                stdout_path,
                stderr_path,
                payload_path,
            );
        }
        let stdout = read_small(stdout_path).unwrap_or_default();
        let stderr = read_small(stderr_path).unwrap_or_default();
        let payload_bytes = read_small(payload_path).ok();
        let mut payload = payload_bytes
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok());
        let mut failure_markers = BTreeSet::new();
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
        .to_ascii_lowercase();
        for (needle, marker) in [
            ("rate limited", FailureMarker::RateLimited),
            ("rate_limit", FailureMarker::RateLimited),
            ("auth required", FailureMarker::AuthRequired),
            ("sandbox denied", FailureMarker::SandboxDenied),
            ("config invalid", FailureMarker::ConfigInvalid),
            ("model unavailable", FailureMarker::ModelUnavailable),
            ("output unparseable", FailureMarker::OutputUnparseable),
        ] {
            if combined.contains(needle) {
                failure_markers.insert(marker);
            }
        }
        let rate_limit_retry_after_secs = payload
            .as_ref()
            .and_then(|value| value.get("rate_limit_retry_after_secs"))
            .and_then(serde_json::Value::as_u64);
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
        let observed_agent_model = stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
            .find(|event| {
                event.get("type").and_then(serde_json::Value::as_str) == Some("agent_model")
            })
            .and_then(|event| event.get("agent_model").cloned())
            .and_then(|model| serde_json::from_value::<AgentModel>(model).ok());
        strip_skill_reporting_keys(&mut payload);
        CollectedFacts {
            observed_agent_model,
            payload,
            failure_markers,
            used_skills,
            skill_usage_reported,
            rate_limit_retry_after_secs,
            quota_windows: Vec::new(),
        }
    }
}

impl CommandRunPort for () {
    fn run(
        &self,
        program: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> CommandOutcome {
        let mut command = Command::new(program);
        command
            .args(argv)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return CommandOutcome {
                    exit_code: None,
                    stdout: Vec::new(),
                    stderr: error.to_string().into_bytes(),
                    not_found: error.kind() == io::ErrorKind::NotFound,
                }
            }
        };
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let out_reader = thread::spawn(move || read_pipe(&mut stdout));
        let err_reader = thread::spawn(move || read_pipe(&mut stderr));
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        let exit_code = crate::platform::wait_for_child(&mut child, deadline, |_| Ok(()))
            .ok()
            .and_then(|(status, _)| status?.code());
        CommandOutcome {
            exit_code,
            stdout: out_reader.join().unwrap_or_default(),
            stderr: err_reader.join().unwrap_or_default(),
            not_found: false,
        }
    }
}

fn read_pipe(reader: &mut impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = reader.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes);
    bytes
}

#[cfg(feature = "test-support")]
fn read_small(path: &str) -> io::Result<Vec<u8>> {
    crate::envelope_io::read_limited_nofollow(Path::new(path), 4 * 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped_table(name: &str) -> HarnessCommandTable {
        load_harness_command_table(format!(
            "{}/harness/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn harness_table_paths_keep_priority_and_first_unknown_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["copilot", "agy", "claude", "pi", "codex"] {
            let file = format!("{name}.json");
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("harness")
                    .join(&file),
                root.join(&file),
            )
            .unwrap();
        }
        std::fs::write(root.join("skip.JSON"), "").unwrap();
        std::fs::create_dir(root.join("abc.json")).unwrap();
        let kinds = load_harness_command_tables(root)
            .unwrap()
            .into_iter()
            .map(|table| table.harness)
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                HarnessKind::Codex,
                HarnessKind::Claude,
                HarnessKind::Agy,
                HarnessKind::Pi,
                HarnessKind::Copilot
            ]
        );
        for name in ["z", "a"] {
            std::fs::write(root.join(format!("{name}.json")), "").unwrap();
        }
        assert_eq!(
            load_harness_command_tables(root).unwrap_err().to_string(),
            "unknown harness filename: a"
        );
        // 已知名稱的內容錯誤仍在未知名稱之前。
        std::fs::copy(root.join("codex.json"), root.join("pi.json")).unwrap();
        assert_eq!(
            load_harness_command_tables(root).unwrap_err().to_string(),
            "harness filename pi does not match table identity"
        );
    }

    #[test]
    fn scheduling_adapter_declarations_include_disabled_models() {
        let tables: Vec<_> = ["claude", "codex", "agy", "copilot", "pi"]
            .iter()
            .map(|name| shipped_table(name))
            .collect();
        let supported = adapter_supported_models(&tables);
        assert!(supported.iter().all(|model| model.harness != "pi"));
        assert!(supported.iter().any(|model| model.harness == "codex"));
        let disabled = dispatch_disabled_harnesses(&tables);
        for table in &tables {
            assert_eq!(
                disabled.contains(&scheduling_harness_name(table.harness).to_owned()),
                !table.dispatch_enabled
            );
        }
    }

    #[test]
    fn scheduling_candidates_intersect_shipped_support_and_roles() {
        let policy = thala_domain::scheduling::SchedulingPolicyRecord::parse(include_str!(
            "../../../../config/scheduling.json"
        ))
        .unwrap();
        let mut tables: Vec<_> = ["claude", "codex", "agy", "copilot", "pi"]
            .iter()
            .map(|name| shipped_table(name))
            .collect();
        tables
            .iter_mut()
            .for_each(|table| table.dispatch_enabled = false);
        let original = tables.clone();
        let (candidates, excluded) = scheduling_candidates(&policy, &tables, Persona::Planner);
        let names: BTreeSet<_> = candidates
            .iter()
            .map(|model| model.model.as_str())
            .collect();
        assert_eq!(names, BTreeSet::from(["claude-opus-5-5", "gpt-6.1-sol"]));
        assert!(excluded.is_empty());
        let (builders, excluded) = scheduling_candidates(&policy, &tables, Persona::Builder);
        assert!(builders.iter().all(|model| model.harness != "pi"));
        assert_eq!(
            excluded
                .iter()
                .filter(|(model, reason)| model.harness == "pi"
                    && *reason == SchedulingExclusionKind::UnsupportedModel)
                .count(),
            2
        );
        assert_eq!(tables, original);
        tables
            .iter_mut()
            .find(|table| table.harness == HarnessKind::Claude)
            .unwrap()
            .models
            .clear();
        let (candidates, excluded) = scheduling_candidates(&policy, &tables, Persona::Planner);
        assert!(candidates.iter().all(|model| model.harness != "claude"));
        assert!(excluded
            .iter()
            .any(|(model, reason)| model.model == "claude-opus-5-5"
                && *reason == SchedulingExclusionKind::UnsupportedModel));
    }

    fn pi_argv_with_provider(provider: &str) -> Vec<String> {
        [
            "--mode",
            "json",
            "--provider",
            provider,
            "--model",
            "{model}",
            "--no-session",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn provider_placeholder_is_legal_for_pi_launch_argv() {
        let mut pi = shipped_table("pi");
        pi.launch_argv = pi_argv_with_provider("{provider}");
        assert!(harness_table_free_commands_valid(&pi));
    }

    #[test]
    fn provider_placeholder_is_rejected_for_non_pi_launch_argv() {
        for name in ["codex", "claude", "agy"] {
            let mut table = shipped_table(name);
            table.launch_argv.push("{provider}".to_owned());
            assert!(
                !harness_table_free_commands_valid(&table),
                "{name} accepted the pi-only {{provider}} placeholder"
            );
        }
    }

    #[test]
    fn provider_placeholder_is_rejected_in_free_commands() {
        let mut pi = shipped_table("pi");
        pi.commands
            .insert(HarnessCommandKind::Version, vec!["{provider}".to_owned()]);
        assert!(!harness_table_free_commands_valid(&pi));
    }

    #[test]
    fn shipped_pi_launch_argv_uses_provider_placeholder() {
        let pi = shipped_table("pi");
        assert_eq!(pi.launch_argv, pi_argv_with_provider("{provider}"));
        assert!(harness_table_free_commands_valid(&pi));
    }

    #[test]
    fn unresolved_provider_placeholder_fails_closed_in_shared_expander() {
        let argv = vec!["--provider".to_owned(), "{provider}".to_owned()];
        let error = expand_argv_templates(&argv, &[("{model}", "m")]).unwrap_err();
        assert!(
            matches!(error, AgentError::UnknownPlaceholder(ref placeholder) if placeholder == "{provider}"),
            "unexpected error: {error:?}"
        );
    }

    fn config_file(path: &str, env_pointer: Option<&str>) -> HarnessConfigFileRecord {
        HarnessConfigFileRecord {
            path: path.to_owned(),
            contents: "[features]\nplugins = false\n".to_owned(),
            env_pointer: env_pointer.map(str::to_owned),
            deployments: Vec::new(),
        }
    }

    /// Shipped JSON omits `config_files`. Loading must keep working, and every
    /// non-codex table stays empty so a required field would fail this test.
    #[test]
    fn m5_config_files_default_empty_and_shipped_tables_still_load() {
        let tables = load_harness_command_tables(format!("{}/harness", env!("CARGO_MANIFEST_DIR")))
            .expect("shipped harness tables must load when config_files is absent");
        let names = tables
            .iter()
            .map(|table| table.harness)
            .collect::<BTreeSet<_>>();
        for required in [
            HarnessKind::Codex,
            HarnessKind::Claude,
            HarnessKind::Agy,
            HarnessKind::Pi,
        ] {
            assert!(
                names.contains(&required),
                "missing shipped table {required:?}"
            );
        }
        for table in &tables {
            if table.harness != HarnessKind::Codex {
                assert!(
                    table.config_files.is_empty(),
                    "{:?} config_files must default to empty",
                    table.harness
                );
            }
        }
    }

    #[test]
    fn m5_config_files_reject_absolute_parent_or_duplicate_path() {
        let mut table = shipped_table("codex");
        for path in ["/etc/x", "a/../b"] {
            table.config_files = vec![config_file(path, None)];
            assert!(
                !harness_table_free_commands_valid(&table),
                "accepted unsafe config path {path}"
            );
        }
        table.config_files = vec![
            config_file("config.toml", None),
            config_file("config.toml", None),
        ];
        assert!(!harness_table_free_commands_valid(&table));
    }

    #[test]
    fn m5_wp14_harness_table_rejects_jev_credential_files() {
        let mut table = shipped_table("codex");
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("codex.json");

        for credential_file in ["jev/key", "./jev/key", "other/../jev/key", r".\jev\key"] {
            table.credential_files = vec![credential_file.to_owned()];
            std::fs::write(&path, serde_json::to_vec(&table).unwrap()).unwrap();
            let error = load_harness_command_table(&path).unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidData,
                "{credential_file}"
            );
        }
    }

    #[test]
    fn m5_config_files_env_pointer_must_be_safe_and_consistent() {
        let mut table = shipped_table("codex");
        for name in ["THALA_X", "HOME"] {
            table.config_files = vec![config_file("config.toml", Some(name))];
            assert!(
                !harness_table_free_commands_valid(&table),
                "accepted reserved env pointer {name}"
            );
        }
        table.config_files = vec![
            config_file("config.toml", Some("CODEX_HOME")),
            config_file("requirements.toml", Some("OTHER_HOME")),
        ];
        assert!(!harness_table_free_commands_valid(&table));
        table.config_files = vec![config_file("config.toml", Some("CODEX_HOME"))];
        assert!(harness_table_free_commands_valid(&table));
    }
}
