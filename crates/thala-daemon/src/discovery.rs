use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[cfg(windows)]
use std::fs::File;
use std::fs::{self, OpenOptions};
#[cfg(not(windows))]
use std::io::Write;
use std::io::{self, BufRead, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thala_domain::agent::{
    ApiProfileRecord, DiscoveryRecord, DiscoverySignalKind, FailureMarker, HarnessCommandKind,
    HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::job::LaunchRecord;
use thala_domain::resource::SubscriptionAvailability;

use crate::agents::{
    adapter_for, harness_table_free_commands_valid, AgentError, CommandOutcome, CommandRunPort,
    HarnessCommandTable,
};

static DISCOVERY_POOL: OnceLock<Result<Arc<DiscoveryPool>, String>> = OnceLock::new();
const HARNESS_JSONL_LINE_LIMIT: usize = 16 * 1024 * 1024;
static DISCOVERY_HOME_SEQUENCE: AtomicU64 = AtomicU64::new(0);
// Diagnostics accompany the existing DiscoveryRecord without extending its wire/store contract.
// Keep the record itself as the key so an old completion cannot borrow another pass's error.
static DISCOVERY_COMMAND_DIAGNOSTICS: Mutex<VecDeque<(DiscoveryRecord, String)>> =
    Mutex::new(VecDeque::new());
type FreeQuotaGroups = Vec<(Vec<String>, Vec<thala_domain::resource::QuotaWindowRecord>)>;
static FREE_QUOTA_RESULTS: Mutex<VecDeque<(DiscoveryRecord, FreeQuotaGroups)>> =
    Mutex::new(VecDeque::new());
// (job_tmp_root, harness, 查詢時刻, 結果, 是否永久停止查詢)
type FreeQuotaCacheEntry = (String, HarnessKind, Instant, FreeQuotaGroups, bool);
static FREE_QUOTA_CACHE: Mutex<Vec<FreeQuotaCacheEntry>> = Mutex::new(Vec::new());
const FREE_QUOTA_MIN_INTERVAL: Duration = Duration::from_secs(300);

/// 讀取與盤點紀錄對應的免費額度觀測；每項是一組的模型與該組的觀測。
pub fn free_quota_windows(record: &DiscoveryRecord) -> FreeQuotaGroups {
    FREE_QUOTA_RESULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .find(|(key, _)| key == record)
        .map(|(_, value)| value.clone())
        .unwrap_or_default()
}

fn prepare_free_quota_request(task: &DiscoveryTask, home: &Path) -> Option<Vec<u8>> {
    if task.table.harness != HarnessKind::Copilot
        || !task
            .table
            .commands
            .contains_key(&HarnessCommandKind::FreeQuota)
    {
        return None;
    }
    let token = fs::read(home.join("copilot/token")).ok()?;
    let token = match token.strip_suffix(b"\n") {
        Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
        None => &token,
    };
    if token.is_empty()
        || token
            .iter()
            .any(|b| !(0x21..=0x7e).contains(b) || *b == b'"' || *b == b'\\')
    {
        return None;
    }
    let mut request = format!(
        "url = \"{}\"\nheader = \"Authorization: token ",
        crate::agents::copilot::COPILOT_QUOTA_URL
    )
    .into_bytes();
    request.extend_from_slice(token);
    request.extend_from_slice(b"\"\nheader = \"Accept: application/json\"\n");
    Some(request)
}

fn query_free_quota(
    task_root: &str,
    harness: HarnessKind,
    request: Option<Vec<u8>>,
    runner: &ScopedCommandRunner,
    models: &[String],
) -> FreeQuotaGroups {
    {
        // 外部命令執行期間不得持有快取鎖。
        let cache = FREE_QUOTA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, at, groups, stopped)) = cache
            .iter()
            .find(|(root, kind, _, _, _)| root == task_root && *kind == harness)
        {
            if *stopped {
                return Vec::new();
            }
            if at.elapsed() < FREE_QUOTA_MIN_INTERVAL {
                return groups.clone();
            }
        }
    }
    let mut stopped = false;
    let groups = match (harness, request) {
        (HarnessKind::Copilot, Some(input)) => {
            let argv = [
                "-q",
                "--silent",
                "--fail",
                "--proto",
                "=https",
                "--connect-timeout",
                "5",
                "--max-time",
                "8",
                "--max-filesize",
                "1048576",
                "--config",
                "-",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
            let executable = crate::agents::copilot::quota_curl(&runner.toolchain_executables);
            let outcome = run_discovery_process_as_with_input(
                executable,
                &argv,
                &runner.environment,
                10,
                runner.discovery_uid,
                Some(input),
            );
            let windows = if outcome.exit_code == Some(0) {
                crate::agents::copilot::parse_free_quota(&outcome.stdout, now_unix())
            } else {
                Vec::new()
            };
            if windows.is_empty() {
                eprintln!("免費額度查詢失敗：copilot 結束碼 {:?}", outcome.exit_code);
                Vec::new()
            } else {
                vec![(models.to_vec(), windows)]
            }
        }
        (HarnessKind::Agy, _) if runner.free_quota_ready => {
            let argv = crate::agents::agy::AGY_USAGE_ARGV
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let outcome = runner.run(&runner.executable_env, &argv, &BTreeMap::new(), 10);
            let parsed = (outcome.exit_code == Some(0))
                .then(|| crate::agents::agy::parse_free_quota(&outcome.stdout, now_unix(), models))
                .flatten();
            if outcome.exit_code == Some(0) && parsed.is_none() {
                stopped = true;
            }
            let groups = parsed.unwrap_or_default();
            if groups.is_empty() {
                eprintln!("免費額度查詢失敗：agy 結束碼 {:?}", outcome.exit_code);
            }
            groups
        }
        _ => {
            eprintln!("免費額度查詢失敗：未執行");
            Vec::new()
        }
    };
    let mut cache = FREE_QUOTA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(root, kind, _, _, _)| root != task_root || *kind != harness);
    cache.push((
        task_root.to_owned(),
        harness,
        Instant::now(),
        groups.clone(),
        stopped,
    ));
    groups
}

#[cfg(windows)]
static NEXT_DISCOVERY_JOB_OBJECT: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
type DiscoveryChild = (
    std::os::windows::io::OwnedHandle,
    u32,
    Option<File>,
    Option<File>,
);
#[cfg(not(windows))]
type DiscoveryChild = std::process::Child;

trait DiscoveryReaderPort: Read + Send {
    #[cfg(target_os = "linux")]
    fn raw_fd(&self) -> std::os::fd::RawFd;
}

#[cfg(target_os = "linux")]
impl<T: Read + Send + std::os::fd::AsRawFd> DiscoveryReaderPort for T {
    fn raw_fd(&self) -> std::os::fd::RawFd {
        std::os::fd::AsRawFd::as_raw_fd(self)
    }
}

#[cfg(not(target_os = "linux"))]
impl<T: Read + Send> DiscoveryReaderPort for T {}

type DiscoveryReader = Box<dyn DiscoveryReaderPort>;

struct DiscoveryTask {
    table: HarnessCommandTable,
    executable: Option<String>,
    environment: BTreeMap<String, String>,
    credential_cache_dir: String,
    job_tmp_root: String,
    discovery_uid: Option<(u32, u32)>,
    credentials_required: bool,
    api_profiles: Vec<ApiProfileRecord>,
    toolchain_executables: BTreeMap<String, String>,
}

struct PoolState {
    pending: VecDeque<DiscoveryTask>,
    subscribers: BTreeMap<HarnessKind, Vec<mpsc::Sender<DiscoveryRecord>>>,
    running: BTreeSet<HarnessKind>,
    stopped: bool,
}

struct DiscoveryPool {
    state: Mutex<PoolState>,
    available: Condvar,
    worker_count: usize,
}

/// Queue one discovery pass per harness. The caller receives the channel immediately and can
/// continue its daemon tick while a bounded number of workers run the free commands. The first
/// request fixes the process-wide worker count; later requests reuse that pool even if their
/// configured concurrency differs.
#[allow(clippy::too_many_arguments)] // Keep the existing runner inputs explicit at the queue boundary.
pub fn queue_discovery(
    tables: Vec<HarnessCommandTable>,
    executables: BTreeMap<HarnessKind, String>,
    environment: BTreeMap<String, String>,
    credential_source_home: String,
    api_profiles: Vec<ApiProfileRecord>,
    state_dir: String,
    toolchain_executables: BTreeMap<String, String>,
    concurrency: u32,
) -> Receiver<DiscoveryRecord> {
    let harnesses = tables
        .iter()
        .map(|table| table.harness)
        .collect::<BTreeSet<_>>();
    match try_queue_discovery(
        tables,
        executables,
        environment,
        credential_source_home,
        api_profiles,
        state_dir,
        toolchain_executables,
        concurrency,
    ) {
        Ok(receiver) => receiver,
        Err(_) => {
            // Compatibility path for callers that cannot report a refusal: an empty record reads as
            // "no harness", so callers that must tell the two apart use `try_queue_discovery`.
            let (result_sender, result_receiver) = mpsc::channel::<DiscoveryRecord>();
            for harness in harnesses {
                let _ = result_sender.send(empty_discovery(harness));
            }
            result_receiver
        }
    }
}

/// Queue one discovery pass per harness. When the discovery environment or the worker pool cannot be
/// built, nothing is queued and the error text is returned, so the caller never mistakes a refused
/// pass for an empty observation.
#[allow(clippy::too_many_arguments)] // Queue context mirrors the caller's runtime configuration.
pub fn try_queue_discovery(
    tables: Vec<HarnessCommandTable>,
    executables: BTreeMap<HarnessKind, String>,
    environment: BTreeMap<String, String>,
    credential_source_home: String,
    api_profiles: Vec<ApiProfileRecord>,
    state_dir: String,
    toolchain_executables: BTreeMap<String, String>,
    concurrency: u32,
) -> Result<Receiver<DiscoveryRecord>, String> {
    let job_tmp_root = Path::new(&state_dir).join("tmp");
    try_queue_discovery_with_cache(
        tables,
        executables,
        environment,
        credential_source_home,
        job_tmp_root.to_string_lossy().into_owned(),
        None,
        api_profiles,
        state_dir,
        toolchain_executables,
        concurrency,
    )
}

/// Queue discovery with the daemon's tmpfs credential cache and disposable per-pass HOME.
#[allow(clippy::too_many_arguments)] // frozen public queue contract; callers supply daemon paths separately.
pub fn try_queue_discovery_with_cache(
    tables: Vec<HarnessCommandTable>,
    executables: BTreeMap<HarnessKind, String>,
    environment: BTreeMap<String, String>,
    credential_cache_dir: String,
    job_tmp_root: String,
    discovery_uid: Option<(u32, u32)>,
    api_profiles: Vec<ApiProfileRecord>,
    state_dir: String,
    toolchain_executables: BTreeMap<String, String>,
    concurrency: u32,
) -> Result<Receiver<DiscoveryRecord>, String> {
    queue_discovery_with_cache(
        tables,
        executables,
        environment,
        credential_cache_dir,
        job_tmp_root,
        discovery_uid,
        false,
        api_profiles,
        state_dir,
        toolchain_executables,
        concurrency,
    )
}

/// Queue daemon discovery with an explicit deployment policy. Local discovery keeps M3 login
/// semantics; container login requires the declared files in this pass's copied HOME.
pub fn try_queue_discovery_for_config(
    config: &crate::config::DaemonConfig,
    tables: Vec<HarnessCommandTable>,
) -> Result<Receiver<DiscoveryRecord>, String> {
    queue_discovery_with_cache(
        tables,
        config.harness_executables.clone(),
        config.inherited_env.clone(),
        config.paths.credential_cache_dir.clone(),
        config.paths.job_tmp_root.clone(),
        config.discovery_uid,
        config.deployment == crate::config::DeploymentKind::Container,
        config.api_profiles.clone(),
        config.paths.state_dir.clone(),
        config.toolchain_executables.clone(),
        config.discovery_concurrency,
    )
}

#[allow(clippy::too_many_arguments)]
fn queue_discovery_with_cache(
    tables: Vec<HarnessCommandTable>,
    executables: BTreeMap<HarnessKind, String>,
    environment: BTreeMap<String, String>,
    credential_cache_dir: String,
    job_tmp_root: String,
    discovery_uid: Option<(u32, u32)>,
    credentials_required: bool,
    api_profiles: Vec<ApiProfileRecord>,
    state_dir: String,
    toolchain_executables: BTreeMap<String, String>,
    concurrency: u32,
) -> Result<Receiver<DiscoveryRecord>, String> {
    let (result_sender, result_receiver) = mpsc::channel::<DiscoveryRecord>();
    let mut seen = BTreeSet::new();
    let unique_tables = tables
        .into_iter()
        .filter(|table| seen.insert(table.harness))
        .collect::<Vec<_>>();
    if unique_tables.is_empty() {
        drop(result_sender);
        return Ok(result_receiver);
    }
    let environment = build_discovery_environment(
        environment,
        &toolchain_executables,
        &credential_cache_dir,
        &state_dir,
    )
    .map_err(|error| format!("盤點環境建構失敗：{error}"))?;
    let pool = discovery_pool(concurrency.max(1) as usize)
        .map_err(|error| format!("盤點工作池啟動失敗：{error}"))?;
    let mut state = pool
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for table in unique_tables {
        let harness = table.harness;
        if let Some(subscribers) = state.subscribers.get_mut(&harness) {
            subscribers.push(result_sender.clone());
            continue;
        }
        state
            .subscribers
            .insert(harness, vec![result_sender.clone()]);
        state.pending.push_back(DiscoveryTask {
            executable: executables.get(&harness).cloned(),
            table,
            environment: environment.clone(),
            credential_cache_dir: credential_cache_dir.clone(),
            job_tmp_root: job_tmp_root.clone(),
            discovery_uid,
            credentials_required,
            api_profiles: api_profiles.clone(),
            toolchain_executables: toolchain_executables.clone(),
        });
    }
    pool.available.notify_all();
    drop(state);
    drop(result_sender);
    Ok(result_receiver)
}

struct ScopedCommandRunner {
    #[cfg(feature = "test-support")]
    harness: HarnessKind,
    executable_env: String,
    executable: Option<String>,
    allowed_commands: BTreeSet<Vec<String>>,
    environment: BTreeMap<String, String>,
    discovery_home: String,
    discovery_uid: Option<(u32, u32)>,
    toolchain_executables: BTreeMap<String, String>,
    /// agy 的免費額度查詢條件（宣告且私有 HOME 有登入檔）成立時為 true。
    free_quota_ready: bool,
    outcomes: Mutex<BTreeMap<Vec<String>, CommandOutcome>>,
}

impl ScopedCommandRunner {
    #[allow(clippy::too_many_arguments)] // values originate in one DiscoveryTask; keeping fields explicit aids command auditing.
    fn new(
        harness: HarnessKind,
        executable_env: String,
        executable: Option<String>,
        allowed_commands: BTreeSet<Vec<String>>,
        environment: BTreeMap<String, String>,
        discovery_home: String,
        discovery_uid: Option<(u32, u32)>,
        toolchain_executables: BTreeMap<String, String>,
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
            discovery_home,
            discovery_uid,
            toolchain_executables,
            free_quota_ready: false,
            outcomes: Mutex::new(BTreeMap::new()),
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
        let outcome = self.run_checked(program, argv, timeout_secs);
        self.outcomes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                argv.to_vec(),
                CommandOutcome {
                    exit_code: outcome.exit_code,
                    stdout: Vec::new(),
                    stderr: outcome.stderr.clone(),
                    not_found: outcome.not_found,
                },
            );
        outcome
    }
}

impl ScopedCommandRunner {
    fn run_checked(&self, program: &str, argv: &[String], timeout_secs: u64) -> CommandOutcome {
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
        if let Some(interpreter) = missing_shim_interpreter(executable, &self.toolchain_executables)
        {
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: format!("missing shim interpreter: {interpreter}").into_bytes(),
                not_found: true,
            };
        }
        let mut environment = self.environment.clone();
        environment.insert("HOME".into(), self.discovery_home.clone());
        environment.insert("USERPROFILE".into(), self.discovery_home.clone());
        #[cfg(windows)]
        {
            let app_data = Path::new(&self.discovery_home).join("AppData");
            environment.insert(
                "APPDATA".into(),
                app_data.join("Roaming").to_string_lossy().into_owned(),
            );
            environment.insert(
                "LOCALAPPDATA".into(),
                app_data.join("Local").to_string_lossy().into_owned(),
            );
        }
        #[cfg(feature = "test-support")]
        if environment.contains_key("THALA_FAKE_AS") {
            environment.insert("THALA_FAKE_AS".into(), harness_name(self.harness).into());
        }
        run_discovery_process_as(
            executable,
            argv,
            &environment,
            timeout_secs,
            self.discovery_uid,
        )
    }
}

impl DiscoveryPool {
    fn start(worker_count: usize) -> Result<Arc<Self>, String> {
        let pool = Arc::new(Self {
            state: Mutex::new(PoolState {
                pending: VecDeque::new(),
                subscribers: BTreeMap::new(),
                running: BTreeSet::new(),
                stopped: false,
            }),
            available: Condvar::new(),
            worker_count,
        });
        for index in 0..worker_count {
            let worker_pool = Arc::clone(&pool);
            if let Err(error) = thread::Builder::new()
                .name(format!("thala-discovery-{index}"))
                .spawn(move || discovery_worker(worker_pool))
            {
                let mut state = pool
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.stopped = true;
                pool.available.notify_all();
                return Err(error.to_string());
            }
        }
        Ok(pool)
    }
}

fn discovery_pool(worker_count: usize) -> Result<Arc<DiscoveryPool>, String> {
    DISCOVERY_POOL
        .get_or_init(|| DiscoveryPool::start(worker_count))
        .clone()
}

fn discovery_worker(pool: Arc<DiscoveryPool>) {
    loop {
        let task = {
            let mut state = pool
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if state.stopped {
                    return;
                }
                let available = state.running.len() < pool.worker_count;
                let position = available.then(|| {
                    state
                        .pending
                        .iter()
                        .position(|task| !state.running.contains(&task.table.harness))
                });
                if let Some(Some(position)) = position {
                    let task = state.pending.remove(position).unwrap();
                    state.running.insert(task.table.harness);
                    break task;
                }
                state = pool
                    .available
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let harness = task.table.harness;
        let record = run_discovery_task(task);
        let subscribers = {
            let mut state = pool
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.running.remove(&harness);
            let subscribers = state.subscribers.remove(&harness).unwrap_or_default();
            pool.available.notify_all();
            subscribers
        };
        for subscriber in subscribers {
            let _ = subscriber.send(record.clone());
        }
    }
}

fn run_discovery_task(task: DiscoveryTask) -> DiscoveryRecord {
    let Some(adapter) = adapter_for(task.table.harness, false, &task.table) else {
        return empty_discovery(task.table.harness);
    };
    let temporary_home = match prepare_discovery_home(&task) {
        Ok(home) => home,
        Err(error) => {
            eprintln!("discovery temporary HOME setup failed: {error}");
            let record = empty_discovery(task.table.harness);
            remember_command_diagnostics(
                &record,
                format!(
                    "harness={} HOME setup failed: {error}; {}; job_tmp_root={}",
                    harness_name(record.harness),
                    discovery_identity(task.discovery_uid),
                    task.job_tmp_root
                ),
            );
            return record;
        }
    };
    let quota_declared = task
        .table
        .commands
        .contains_key(&HarnessCommandKind::FreeQuota);
    let quota_request = prepare_free_quota_request(&task, &temporary_home);
    let copied_files = discovery_copied_files(&task);
    let secrets = discovery_credential_values(&temporary_home, &copied_files);
    let runner = ScopedCommandRunner::new(
        task.table.harness,
        task.table.executable_env.clone(),
        task.executable.clone(),
        task.table
            .commands
            .iter()
            .map(|(kind, argv)| {
                if task.table.harness == HarnessKind::Agy && *kind == HarnessCommandKind::FreeQuota
                {
                    // 宣告值不是可執行的 argv；允許清單改收實際的用量查詢。
                    crate::agents::agy::AGY_USAGE_ARGV
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                } else {
                    argv.clone()
                }
            })
            .collect(),
        task.environment.clone(),
        temporary_home.to_string_lossy().into_owned(),
        task.discovery_uid,
        task.toolchain_executables.clone(),
    );
    let runner = ScopedCommandRunner {
        free_quota_ready: task.table.harness == HarnessKind::Agy
            && quota_declared
            && task.table.credential_files.iter().all(|file| {
                fs::symlink_metadata(temporary_home.join(file))
                    .is_ok_and(|metadata| metadata.is_file())
            }),
        ..runner
    };
    let api_profiles: &[ApiProfileRecord] = if task.table.harness == HarnessKind::Pi {
        &task.api_profiles
    } else {
        &[]
    };
    let credentials_missing = task.credentials_required
        && !task.table.credential_files.is_empty()
        && task.table.credential_files.iter().any(|file| {
            !fs::symlink_metadata(temporary_home.join(file))
                .is_ok_and(|metadata| metadata.is_file())
        });
    let mut result = adapter.discover(&task.table, &runner, api_profiles, &temporary_home);
    if result.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled) {
        result.available_models.clear();
    }
    if credentials_missing
        && matches!(result.harness, HarnessKind::Codex | HarnessKind::Claude)
        && result.cli_present
        && result.signals.contains(&DiscoverySignalKind::CliVersion)
    {
        // A completed version command proves the environment works. Missing declared
        // credentials are a completed negative login observation, even when the harness's
        // login command exits without parseable output. Bind this to the copied generation.
        result.login = LoginState::LoggedOut;
        result.signals.insert(DiscoverySignalKind::LoginStatus);
        result.login_failure_valid_until_unix = Some(result.observed_unix.saturating_add(3600));
    }
    if quota_declared && result.cli_present && result.unavailable_reason.is_none() {
        let windows = query_free_quota(
            &task.job_tmp_root,
            result.harness,
            quota_request,
            &runner,
            &result.available_models,
        );
        if !windows.is_empty() {
            result.quota_readable = true;
            result.signals.insert(DiscoverySignalKind::FreeQuota);
        }
        let mut results = FREE_QUOTA_RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        results.retain(|(key, _)| key != &result);
        results.push_back((result.clone(), windows));
        while results.len() > 64 {
            results.pop_front();
        }
    }
    let outcomes = runner
        .outcomes
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut diagnostics = Vec::new();
    for (kind, label, signal) in [
        (
            HarnessCommandKind::Version,
            "version",
            DiscoverySignalKind::CliVersion,
        ),
        (
            HarnessCommandKind::LoginStatus,
            "login_status",
            DiscoverySignalKind::LoginStatus,
        ),
    ] {
        let Some(outcome) = task
            .table
            .commands
            .get(&kind)
            .and_then(|argv| outcomes.get(argv))
        else {
            continue;
        };
        if (outcome.exit_code == Some(0)
            || result.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled))
            && result.signals.contains(&signal)
        {
            continue;
        }
        let mut stderr = String::from_utf8_lossy(&outcome.stderr).into_owned();
        for secret in &secrets {
            stderr = stderr.replace(secret, "<redacted>");
        }
        let stderr = stderr.chars().take(400).collect::<String>();
        let exit = outcome.exit_code.map_or_else(
            || "none (unfinished or signalled)".into(),
            |code| code.to_string(),
        );
        diagnostics.push(format!(
            "harness={} {label} exit_code={exit} not_found={} stderr={stderr:?}; {}; HOME={}; parent={}",
            harness_name(result.harness), outcome.not_found, discovery_identity(task.discovery_uid),
            temporary_home.display(), discovery_parent_detail(&temporary_home)
        ));
    }
    remember_command_diagnostics(&result, diagnostics.join("; "));
    let _ = fs::remove_dir_all(&temporary_home);
    result
}

/// Bounded, credential-redacted diagnostics for this exact free-command observation.
/// The daemon puts them in its existing doctor detail and refresh error fields.
pub fn command_diagnostics(record: &DiscoveryRecord) -> Option<String> {
    DISCOVERY_COMMAND_DIAGNOSTICS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .rev()
        .find(|(observed, _)| observed == record)
        .map(|(_, detail)| detail.clone())
}

fn remember_command_diagnostics(record: &DiscoveryRecord, detail: String) {
    let mut diagnostics = DISCOVERY_COMMAND_DIAGNOSTICS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // Latest observation wins when identical records complete within the same clock second.
    diagnostics.retain(|(observed, _)| observed != record);
    if !detail.is_empty() {
        diagnostics.push_back((record.clone(), detail));
    }
    while diagnostics.len() > 64 {
        diagnostics.pop_front();
    }
}

fn discovery_identity(owner: Option<(u32, u32)>) -> String {
    #[cfg(unix)]
    {
        let (uid, gid) = owner.unwrap_or_else(crate::platform::unix::current_uid_gid);
        format!("uid={uid} gid={gid}")
    }
    #[cfg(not(unix))]
    {
        let _ = owner;
        "uid=process gid=process".into()
    }
}

fn discovery_parent_detail(home: &Path) -> String {
    let Some(parent) = home.parent() else {
        return "absent".into();
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match fs::metadata(parent) {
            Ok(metadata) => format!(
                "{} uid={} gid={} mode={:04o}",
                parent.display(),
                metadata.uid(),
                metadata.gid(),
                metadata.mode() & 0o7777
            ),
            Err(error) => format!("{}: {error}", parent.display()),
        }
    }
    #[cfg(not(unix))]
    parent.display().to_string()
}

fn discovery_credential_values(home: &Path, files: &[String]) -> Vec<String> {
    fn strings(value: &serde_json::Value, secrets: &mut Vec<String>) {
        match value {
            serde_json::Value::String(value) if !value.is_empty() => secrets.push(value.clone()),
            serde_json::Value::Array(values) => {
                values.iter().for_each(|value| strings(value, secrets))
            }
            serde_json::Value::Object(values) => {
                values.values().for_each(|value| strings(value, secrets))
            }
            _ => {}
        }
    }
    let mut secrets = Vec::new();
    for file in files {
        if let Ok(bytes) =
            crate::envelope_io::read_limited_nofollow(&home.join(file), 4 * 1024 * 1024)
        {
            if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                strings(&json, &mut secrets);
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if !text.is_empty() {
                secrets.push(text);
            }
        }
    }
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
    secrets
}

/// Harness 出貨表的憑證，再加上 pi 每個 profile 的 key 檔。缺檔由複製端略過。
fn discovery_copied_files(task: &DiscoveryTask) -> Vec<String> {
    let mut files = task.table.credential_files.clone();
    if task.table.harness != HarnessKind::Pi {
        return files;
    }
    for profile in &task.api_profiles {
        if files.iter().any(|file| file == &profile.key_file)
            || !safe_credential_relative(&profile.key_file)
        {
            continue;
        }
        files.push(profile.key_file.clone());
    }
    files
}

fn safe_credential_relative(value: &str) -> bool {
    let path = Path::new(value);
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn prepare_discovery_home(task: &DiscoveryTask) -> io::Result<PathBuf> {
    let root = Path::new(&task.job_tmp_root);
    fs::create_dir_all(root)?;
    for _ in 0..1024 {
        let sequence = DISCOVERY_HOME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let home = root.join(format!("discovery-{sequence}"));
        match fs::create_dir(&home) {
            Ok(()) => {
                let result = set_private_discovery_home_mode(&home)
                    .and_then(|()| {
                        crate::cred::copy_cached_files(
                            Path::new(&task.credential_cache_dir),
                            &home,
                            &discovery_copied_files(task),
                        )
                    })
                    .and_then(|()| set_discovery_home_owner(&home, task.discovery_uid));
                match result {
                    Ok(()) => return Ok(home),
                    Err(error) => {
                        let _ = fs::remove_dir_all(&home);
                        return Err(error);
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate temporary discovery HOME",
    ))
}

#[cfg(unix)]
fn set_private_discovery_home_mode(home: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(home)?.permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(home, permissions)
}

#[cfg(not(unix))]
fn set_private_discovery_home_mode(_home: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_discovery_home_owner(home: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
    let Some((uid, gid)) = owner else {
        return Ok(());
    };
    crate::platform::unix::set_owner(home, uid, gid)?;
    let mut pending = vec![home.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "temporary discovery HOME must not contain symlinks",
                ));
            }
            crate::platform::unix::set_owner(&entry.path(), uid, gid)?;
            if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_discovery_home_owner(_home: &Path, _owner: Option<(u32, u32)>) -> io::Result<()> {
    Ok(())
}

/// Remove only real stale per-discovery directories at daemon startup.
pub fn clear_stale_temporary_homes(job_tmp_root: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(job_tmp_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let metadata = fs::symlink_metadata(entry.path())?;
        if name.to_string_lossy().starts_with("discovery-") && metadata.file_type().is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn build_discovery_environment(
    inherited_environment: BTreeMap<String, String>,
    toolchain_executables: &BTreeMap<String, String>,
    _credential_cache_dir: &str,
    state_dir: &str,
) -> io::Result<BTreeMap<String, String>> {
    #[cfg(not(windows))]
    let _ = state_dir;
    let mut environment = minimal_discovery_environment(inherited_environment);
    let mut path_entries = Vec::new();
    for (name, executable) in toolchain_executables {
        let path = Path::new(executable).canonicalize().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("toolchain executable {name:?} cannot be canonicalized"),
            )
        })?;
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("toolchain executable {name:?} has no parent"),
            )
        })?;
        push_unique_canonical_path(&mut path_entries, parent.to_path_buf());
    }
    #[cfg(unix)]
    for path in [PathBuf::from("/usr/bin"), PathBuf::from("/bin")] {
        if let Ok(path) = path.canonicalize() {
            push_unique_canonical_path(&mut path_entries, path);
        }
    }
    #[cfg(windows)]
    {
        let system_root = environment
            .get("SystemRoot")
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SystemRoot is missing"))?;
        let system32 = PathBuf::from(&system_root).join("System32");
        push_unique_canonical_path(
            &mut path_entries,
            system32.canonicalize().unwrap_or(system32.clone()),
        );
        environment.insert("windir".into(), system_root.clone());
        environment.insert(
            "COMSPEC".into(),
            PathBuf::from(&system_root)
                .join("System32")
                .join("cmd.exe")
                .to_string_lossy()
                .into_owned(),
        );
        environment.insert("PATHEXT".into(), ".COM;.EXE;.BAT;.CMD".into());
        let temporary = Path::new(state_dir).join("tmp");
        fs::create_dir_all(&temporary)?;
        environment.insert("TEMP".into(), temporary.to_string_lossy().into_owned());
        environment.insert("TMP".into(), temporary.to_string_lossy().into_owned());
        environment.insert(
            "APPDATA".into(),
            Path::new(_credential_cache_dir)
                .join("AppData")
                .join("Roaming")
                .to_string_lossy()
                .into_owned(),
        );
        environment.insert(
            "LOCALAPPDATA".into(),
            Path::new(_credential_cache_dir)
                .join("AppData")
                .join("Local")
                .to_string_lossy()
                .into_owned(),
        );
    }
    #[cfg(windows)]
    let path_separator = ";";
    #[cfg(not(windows))]
    let path_separator = ":";
    let path = path_entries
        .iter()
        .map(|entry| entry.to_string_lossy())
        .collect::<Vec<_>>()
        .join(path_separator);
    environment.insert("PATH".into(), path);
    Ok(environment)
}

#[derive(Debug, PartialEq, Eq)]
struct NormalizedSkillPath {
    drive: Option<char>,
    is_rooted: bool,
    components: Vec<String>,
}

fn strip_verbatim_prefix(value: &str) -> &str {
    if let Some(rest) = value
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| value.strip_prefix("//?/UNC/"))
    {
        rest
    } else if let Some(rest) = value
        .strip_prefix(r"\\?\")
        .or_else(|| value.strip_prefix("//?/"))
    {
        rest
    } else {
        value
    }
}

fn parse_normalized_skill_path(raw: &str) -> NormalizedSkillPath {
    let s = strip_verbatim_prefix(raw);
    let bytes = s.as_bytes();
    let (drive, remainder) =
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            (Some((bytes[0] as char).to_ascii_uppercase()), &s[2..])
        } else if bytes.len() >= 3
            && (bytes[0] == b'/' || bytes[0] == b'\\')
            && bytes[1].is_ascii_alphabetic()
            && (bytes[2] == b'/' || bytes[2] == b'\\')
        {
            (Some((bytes[1] as char).to_ascii_uppercase()), &s[2..])
        } else {
            (None, s)
        };
    let is_rooted = remainder.starts_with('/') || remainder.starts_with('\\');
    let mut components = Vec::new();
    for part in remainder.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            components.pop();
        } else {
            components.push(part.to_owned());
        }
    }
    NormalizedSkillPath {
        drive,
        is_rooted,
        components,
    }
}

fn normalized_skill_paths_match(
    candidate: &NormalizedSkillPath,
    target: &NormalizedSkillPath,
) -> bool {
    if candidate.is_rooted != target.is_rooted {
        return false;
    }
    if let (Some(cand_drive), Some(target_drive)) = (candidate.drive, target.drive) {
        if cand_drive != target_drive {
            return false;
        }
    }
    if candidate.components.len() != target.components.len() {
        return false;
    }
    let case_insensitive = cfg!(windows) || candidate.drive.is_some() || target.drive.is_some();
    for (c, t) in candidate.components.iter().zip(target.components.iter()) {
        if case_insensitive {
            if !c.eq_ignore_ascii_case(t) {
                return false;
            }
        } else if c != t {
            return false;
        }
    }
    true
}

/// Prefer completed harness events that prove a read of a materialized SKILL.md over payload
/// self-report. The bool indicates whether the observation is complete. `None` means the stream
/// could not be observed; only a complete empty observation proves no materialized skill was read.
///
/// Production reads the harness log through [`mechanically_observed_skills_from_path`]. This
/// in-memory entry exists for unit tests that already hold a bounded buffer.
#[cfg(test)]
pub(crate) fn mechanically_observed_skills(
    harness: HarnessKind,
    stdout: &[u8],
    skill_mount: &Path,
    materialized_skills: &[(String, Digest)],
) -> Option<(Vec<(String, Digest)>, bool)> {
    if !matches!(harness, HarnessKind::Codex | HarnessKind::Claude) {
        return None;
    }
    let targets = skill_observation_targets(skill_mount, materialized_skills);
    let mut observed = BTreeSet::new();
    let mut claude_reads = BTreeMap::new();
    let mut observed_stream = false;
    let mut unparsed_command = false;
    for line in stdout.split(|byte| *byte == b'\n') {
        if !observe_skill_line(
            harness,
            line,
            &targets,
            &mut observed,
            &mut claude_reads,
            &mut observed_stream,
            &mut unparsed_command,
            None,
        ) {
            return None;
        }
    }
    finish_skill_observation(
        materialized_skills,
        &observed,
        observed_stream,
        unparsed_command,
    )
}

/// A syntactically valid arbitrary JSON value is not evidence that the harness stream was
/// observed. Only its documented event envelopes authorize an empty mechanical observation to
/// override the payload self-report.
fn is_codex_stream_event(event: &serde_json::Value) -> bool {
    matches!(
        event.get("type").and_then(serde_json::Value::as_str),
        Some(
            "thread.started"
                | "turn.started"
                | "turn.completed"
                | "item.started"
                | "item.completed"
                | "command_execution"
                | "error"
        )
    )
}

fn is_claude_stream_event(event: &serde_json::Value) -> bool {
    matches!(
        event.get("type").and_then(serde_json::Value::as_str),
        Some("assistant" | "user" | "system" | "result")
    )
}

fn completed_codex_command(event: &serde_json::Value) -> Option<&str> {
    let item = match event.get("type").and_then(serde_json::Value::as_str) {
        Some("command_execution") => event,
        Some("item.completed") => event.get("item")?,
        _ => return None,
    };
    (item.get("type").and_then(serde_json::Value::as_str) == Some("command_execution"))
        .then_some(())?;
    let exit_code = item.get("exit_code").and_then(serde_json::Value::as_i64);
    let status = item.get("status").and_then(serde_json::Value::as_str);
    if exit_code != Some(0) || status.is_some_and(|status| status != "completed") {
        return None;
    }
    item.get("command").and_then(serde_json::Value::as_str)
}

pub(crate) fn mechanically_observed_skills_from_path(
    harness: HarnessKind,
    stdout_path: &Path,
    skill_mount: &Path,
    materialized_skills: &[(String, Digest)],
    cwd: Option<&Path>,
) -> Option<(Vec<(String, Digest)>, bool)> {
    if !matches!(harness, HarnessKind::Codex | HarnessKind::Claude) {
        return None;
    }
    let targets = skill_observation_targets(skill_mount, materialized_skills);
    let file = open_protocol_stream(stdout_path).ok()?;
    let mut reader = io::BufReader::new(file);
    let mut line = Vec::new();
    let mut observed = BTreeSet::new();
    let mut claude_reads = BTreeMap::new();
    let mut observed_stream = false;
    let mut unparsed_command = false;
    loop {
        line.clear();
        match read_bounded_line(&mut reader, &mut line, HARNESS_JSONL_LINE_LIMIT) {
            Ok(false) => break,
            Ok(true) => {
                let body = line.strip_suffix(b"\n").unwrap_or(line.as_slice());
                let body = body.strip_suffix(b"\r").unwrap_or(body);
                if !observe_skill_line(
                    harness,
                    body,
                    &targets,
                    &mut observed,
                    &mut claude_reads,
                    &mut observed_stream,
                    &mut unparsed_command,
                    cwd,
                ) {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    finish_skill_observation(
        materialized_skills,
        &observed,
        observed_stream,
        unparsed_command,
    )
}

fn skill_observation_targets(
    skill_mount: &Path,
    materialized_skills: &[(String, Digest)],
) -> Vec<(PathBuf, String, Digest)> {
    materialized_skills
        .iter()
        .map(|(name, digest)| {
            (
                skill_mount.join(name).join("SKILL.md"),
                name.clone(),
                *digest,
            )
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn observe_skill_line(
    harness: HarnessKind,
    line: &[u8],
    targets: &[(PathBuf, String, Digest)],
    observed: &mut BTreeSet<String>,
    claude_reads: &mut BTreeMap<String, BTreeSet<String>>,
    observed_stream: &mut bool,
    unparsed_command: &mut bool,
    cwd: Option<&Path>,
) -> bool {
    if line.is_empty() {
        return true;
    }
    let Ok(event) = serde_json::from_slice::<serde_json::Value>(line) else {
        return true;
    };
    let cwd = event
        .pointer("/item/cwd")
        .or_else(|| event.get("cwd"))
        .and_then(serde_json::Value::as_str)
        .map(Path::new)
        .or(cwd);
    match harness {
        HarnessKind::Codex => {
            *observed_stream |= is_codex_stream_event(&event);
            if let Some(command) = completed_codex_command(&event) {
                observed.extend(command_skill_reads(command, targets, cwd, unparsed_command));
            }
        }
        HarnessKind::Claude => {
            *observed_stream |= is_claude_stream_event(&event);
            record_claude_read_requests(&event, targets, claude_reads, cwd, unparsed_command);
            record_completed_claude_reads(&event, claude_reads, observed);
        }
        HarnessKind::Agy | HarnessKind::Pi | HarnessKind::Copilot => return false,
    }
    true
}

fn finish_skill_observation(
    materialized_skills: &[(String, Digest)],
    observed: &BTreeSet<String>,
    observed_stream: bool,
    unparsed_command: bool,
) -> Option<(Vec<(String, Digest)>, bool)> {
    if unparsed_command {
        eprintln!("skill usage mechanical observation is incomplete: unparsed command");
    }
    (observed_stream && (!unparsed_command || !observed.is_empty())).then(|| {
        let skills = materialized_skills
            .iter()
            .filter(|(name, _)| observed.contains(name))
            .cloned()
            .collect();
        (skills, !unparsed_command)
    })
}

fn skill_read_matches(candidate: &str, target: &Path, cwd: Option<&Path>) -> Option<bool> {
    let parsed_candidate = parse_normalized_skill_path(candidate);
    let parsed_target = parse_normalized_skill_path(&target.to_string_lossy());
    if parsed_candidate.is_rooted && normalized_skill_paths_match(&parsed_candidate, &parsed_target)
    {
        return Some(true);
    }
    let candidate_path = Path::new(candidate);
    // A rooted path without a drive ("/skills/x") is not `is_absolute()` on Windows, but it is
    // not cwd-relative either: resolve it as-is, exactly like an absolute path on Unix.
    let resolved = if candidate_path.is_absolute() || parsed_candidate.is_rooted {
        candidate_path.to_path_buf()
    } else {
        let cwd = cwd.filter(|cwd| cwd.is_absolute())?;
        cwd.join(candidate_path)
    };
    match (fs::canonicalize(resolved), fs::canonicalize(target)) {
        (Ok(left), Ok(right)) => Some(left == right),
        _ if parsed_candidate.is_rooted => Some(false),
        _ => None,
    }
}

/// 指令讀取的 skill。解析不了的指令不能證明沒有讀取，所以標記觀察不完整。
fn command_skill_reads(
    command: &str,
    targets: &[(PathBuf, String, Digest)],
    cwd: Option<&Path>,
    incomplete: &mut bool,
) -> BTreeSet<String> {
    let Some(paths) = shell_command_read_paths(command, 0) else {
        *incomplete = true;
        return BTreeSet::new();
    };
    paths
        .iter()
        .flat_map(|path| path_skill_reads(path, targets, cwd, incomplete))
        .collect()
}

fn path_skill_reads(
    path: &str,
    targets: &[(PathBuf, String, Digest)],
    cwd: Option<&Path>,
    incomplete: &mut bool,
) -> BTreeSet<String> {
    let mut skills = BTreeSet::new();
    for (target, name, _) in targets {
        match skill_read_matches(path, target, cwd) {
            Some(true) => {
                skills.insert(name.clone());
            }
            None => *incomplete = true,
            Some(false) => {}
        }
    }
    skills
}

fn record_claude_read_requests(
    event: &serde_json::Value,
    targets: &[(PathBuf, String, Digest)],
    reads: &mut BTreeMap<String, BTreeSet<String>>,
    cwd: Option<&Path>,
    incomplete: &mut bool,
) {
    for content in event
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let text = |pointer: &str| content.pointer(pointer).and_then(serde_json::Value::as_str);
        if text("/type") != Some("tool_use") {
            continue;
        }
        let skills = match (
            text("/name"),
            text("/input/file_path"),
            text("/input/command"),
        ) {
            (Some("Read"), Some(path), _) => path_skill_reads(path, targets, cwd, incomplete),
            (Some("Bash"), _, Some(command)) => {
                command_skill_reads(command, targets, cwd, incomplete)
            }
            _ => continue,
        };
        if let Some(id) = text("/id") {
            reads.insert(id.to_owned(), skills);
        }
    }
}

fn record_completed_claude_reads(
    event: &serde_json::Value,
    reads: &BTreeMap<String, BTreeSet<String>>,
    observed: &mut BTreeSet<String>,
) {
    let content = event
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    for result in content {
        if result.get("type").and_then(serde_json::Value::as_str) != Some("tool_result")
            || result.get("is_error").and_then(serde_json::Value::as_bool) == Some(true)
        {
            continue;
        }
        if let Some(skills) = result
            .get("tool_use_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| reads.get(id))
        {
            observed.extend(skills.iter().cloned());
        }
    }
}

/// Some(empty) proves no read in this grammar; None means the command cannot be resolved.
/// Never equate a successful event envelope with a completely understood command.
fn shell_command_read_paths(command: &str, depth: u8) -> Option<Vec<String>> {
    if depth > 2 {
        return None;
    }
    let arguments = shell_words(command)?;
    let Some(program) = arguments.first() else {
        return Some(Vec::new());
    };
    let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let program = program
        .strip_suffix(".exe")
        .or_else(|| program.strip_suffix(".EXE"))
        .unwrap_or(program);
    let args = arguments[1..]
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if program.eq_ignore_ascii_case("sh")
        || program.eq_ignore_ascii_case("bash")
        || program.eq_ignore_ascii_case("dash")
        || program.eq_ignore_ascii_case("zsh")
    {
        return match args.as_slice() {
            ["-c" | "-lc", inner] | ["-l", "-c", inner] => {
                shell_command_read_paths(inner, depth + 1)
            }
            _ => None,
        };
    }
    if (program.eq_ignore_ascii_case("cat")
        || program.eq_ignore_ascii_case("head")
        || program.eq_ignore_ascii_case("tail")
        || program.eq_ignore_ascii_case("sed"))
        && args
            .iter()
            .take_while(|arg| **arg != "--")
            .any(|arg| matches!(*arg, "--help" | "--version"))
    {
        return Some(Vec::new());
    }
    let files = |args: &[&str]| {
        if args.iter().any(|path| path.starts_with('-')) {
            None
        } else {
            Some(args.iter().map(|path| (*path).to_owned()).collect())
        }
    };
    if program.eq_ignore_ascii_case("cat") {
        let mut start = 0;
        while args
            .get(start)
            .is_some_and(|arg| matches!(*arg, "-n" | "-b" | "-s"))
        {
            start += 1;
        }
        if args.get(start) == Some(&"--") {
            start += 1;
        }
        files(&args[start..])
    } else if program.eq_ignore_ascii_case("head") || program.eq_ignore_ascii_case("tail") {
        match args.as_slice() {
            ["-n" | "-c", count, rest @ ..] => match count.parse::<u64>() {
                Ok(0) => Some(Vec::new()),
                Ok(_) => files(rest),
                Err(_) => None,
            },
            ["--", rest @ ..] => files(rest),
            _ => files(&args),
        }
    } else if program.eq_ignore_ascii_case("sed") {
        match args.as_slice() {
            ["-n", range, rest @ ..] if positive_print_range(range) => files(rest),
            ["-n", "0p", ..] => Some(Vec::new()),
            _ => None,
        }
    } else if matches!(
        program.to_ascii_lowercase().as_str(),
        "echo" | "printf" | "pwd" | "ls" | "true" | "false"
    ) {
        Some(Vec::new())
    } else {
        None
    }
}

/// Tokenize only literal shell words. Quoted shell payloads are parsed again after unwrapping;
/// expansions, pipelines and control flow remain unknown rather than guessed as zero reads.
fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    word.push(c);
                }
            }
            Some('"') => match c {
                '"' => quote = None,
                '$' | '`' => return None,
                '\\' => {
                    let escaped = chars.next()?;
                    if !matches!(escaped, '$' | '`' | '"' | '\\') {
                        word.push('\\');
                    }
                    word.push(escaped);
                }
                _ => word.push(c),
            },
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    started = true;
                }
                ';' | '|' | '&' | '<' | '>' | '$' | '`' | '(' | ')' | '*' | '?' | '[' | '~'
                | '#' | '\n' | '\r' => return None,
                '\\' => {
                    let escaped = chars.next()?;
                    if !matches!(escaped, ' ' | '\t' | '\'' | '"' | '\\' | '$' | '`') {
                        word.push('\\');
                    }
                    word.push(escaped);
                    started = true;
                }
                c if c.is_whitespace() => {
                    if started {
                        words.push(std::mem::take(&mut word));
                        started = false;
                    }
                }
                _ => {
                    word.push(c);
                    started = true;
                }
            },
            _ => unreachable!(),
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        words.push(word);
    }
    Some(words)
}

fn positive_print_range(range: &str) -> bool {
    let Some(range) = range.strip_suffix('p') else {
        return false;
    };
    let mut values = range.split(',');
    let Some(first) = values.next().and_then(|value| value.parse::<u64>().ok()) else {
        return false;
    };
    let last = values.next().map(|value| value.parse::<u64>());
    first > 0
        && values.next().is_none()
        && last.map_or(true, |last| last.is_ok_and(|last| last >= first))
}

fn push_unique_canonical_path(paths: &mut Vec<PathBuf>, candidate: PathBuf) {
    #[cfg(windows)]
    let candidate =
        crate::config::canonical_windows_path_for_display(&candidate).unwrap_or(candidate);
    let normalized = normalize_path_for_comparison(&candidate);
    if !paths
        .iter()
        .any(|path| normalize_path_for_comparison(path) == normalized)
    {
        paths.push(candidate);
    }
}

fn normalize_path_for_comparison(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy().to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

fn missing_shim_interpreter(
    executable: &str,
    toolchain_executables: &BTreeMap<String, String>,
) -> Option<String> {
    let path = Path::new(executable);
    #[cfg(unix)]
    {
        let mut shim = fs::File::open(path).ok()?;
        let mut prefix = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        while prefix.len() < 512 {
            if shim.read(&mut byte).ok()? == 0 {
                break;
            }
            prefix.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        let line = std::str::from_utf8(&prefix).ok()?;
        let interpreter = line
            .strip_prefix("#!/usr/bin/env ")?
            .split_whitespace()
            .next()?;
        if toolchain_contains(toolchain_executables, interpreter) {
            return None;
        }
        Some(interpreter.to_owned())
    }
    #[cfg(windows)]
    {
        if !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("cmd"))
        {
            return None;
        }
        let content = fs::read_to_string(path).ok()?.to_ascii_lowercase();
        let interpreter = if content.contains("node.exe") || content.contains("_prog=node") {
            "node"
        } else {
            return None;
        };
        if toolchain_contains(toolchain_executables, interpreter) {
            None
        } else {
            Some(interpreter.into())
        }
    }
}

fn toolchain_contains(toolchain_executables: &BTreeMap<String, String>, name: &str) -> bool {
    toolchain_executables.values().any(|path| {
        Path::new(path)
            .canonicalize()
            .ok()
            .and_then(|path| path.file_stem().map(|stem| stem.to_os_string()))
            .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case(name))
    })
}

#[cfg(test)]
thread_local! {
    // Per-thread injection keeps parallel discovery tests isolated, including during panic.
    static TEST_DISCOVERY_CLOCK: std::cell::RefCell<Option<(Instant, Arc<AtomicU64>)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, target_os = "linux"))]
fn fake_parent_was_replaced(
    fake_parent_pid: u32,
    read_child_status: impl FnOnce() -> io::Result<String>,
) -> io::Result<bool> {
    let status = read_child_status()?;
    let child_parent_pid = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u32>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "child status has no PPid"))?;
    Ok(child_parent_pid != fake_parent_pid)
}

fn run_discovery_process_as(
    executable: &str,
    argv: &[String],
    environment: &BTreeMap<String, String>,
    timeout_secs: u64,
    discovery_uid: Option<(u32, u32)>,
) -> CommandOutcome {
    #[cfg(test)]
    let now = || {
        TEST_DISCOVERY_CLOCK.with(|clock| {
            clock
                .borrow()
                .as_ref()
                .map_or_else(Instant::now, |(start, elapsed)| {
                    *start + Duration::from_millis(elapsed.load(Ordering::SeqCst))
                })
        })
    };
    #[cfg(not(test))]
    let now = Instant::now;
    run_discovery_process_as_with_clock(
        executable,
        argv,
        environment,
        timeout_secs,
        discovery_uid,
        now,
    )
}

// Keep all command/pipe deadline checks on the same monotonic clock. Tests can advance it
// independently of process and test-thread scheduling; cleanup still uses real watchdogs.
fn run_discovery_process_as_with_clock(
    executable: &str,
    argv: &[String],
    environment: &BTreeMap<String, String>,
    timeout_secs: u64,
    discovery_uid: Option<(u32, u32)>,
    now: impl Fn() -> Instant,
) -> CommandOutcome {
    run_discovery_process_inner(
        executable,
        argv,
        environment,
        timeout_secs,
        discovery_uid,
        now,
        None,
    )
}

fn run_discovery_process_as_with_input(
    executable: &str,
    argv: &[String],
    environment: &BTreeMap<String, String>,
    timeout_secs: u64,
    discovery_uid: Option<(u32, u32)>,
    input: Option<Vec<u8>>,
) -> CommandOutcome {
    run_discovery_process_inner(
        executable,
        argv,
        environment,
        timeout_secs,
        discovery_uid,
        Instant::now,
        input,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_discovery_process_inner(
    executable: &str,
    argv: &[String],
    environment: &BTreeMap<String, String>,
    timeout_secs: u64,
    discovery_uid: Option<(u32, u32)>,
    now: impl Fn() -> Instant,
    input: Option<Vec<u8>>,
) -> CommandOutcome {
    #[cfg(windows)]
    if input.is_some() {
        return CommandOutcome {
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            not_found: true,
        };
    }
    let deadline = now() + Duration::from_secs(timeout_secs.max(1));
    #[cfg(windows)]
    let (program, process_argv) = match windows_command_program(executable, argv, environment) {
        Ok(command) => command,
        Err(error) => {
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: error.to_string().into_bytes(),
                not_found: false,
            }
        }
    };
    #[cfg(not(windows))]
    let (program, process_argv) = (executable.to_owned(), argv.to_vec());

    #[cfg(windows)]
    let discovery_job = match create_discovery_job_object() {
        Ok(job) => job,
        Err(error) => {
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: error.to_string().into_bytes(),
                not_found: false,
            }
        }
    };

    #[cfg(windows)]
    let mut child = match crate::platform::windows_job::spawn_discovery_process(
        &program,
        &process_argv,
        environment,
        &discovery_job,
    ) {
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

    #[cfg(not(windows))]
    let mut command = Command::new(program);
    #[cfg(not(windows))]
    command
        .args(process_argv)
        .env_clear()
        .envs(environment)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        if let Some((uid, gid)) = discovery_uid {
            command.uid(uid).gid(gid);
        }
    }
    #[cfg(not(unix))]
    let _ = discovery_uid;
    #[cfg(not(windows))]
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
    #[cfg(not(windows))]
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    #[cfg(windows)]
    let process_id = child.1;
    #[cfg(not(windows))]
    let process_id = child.id();
    let stdout = take_discovery_stdout(&mut child);
    let stderr = take_discovery_stderr(&mut child);
    #[cfg(target_os = "linux")]
    let pipe_ids = match discovery_pipe_ids(stdout.as_ref(), stderr.as_ref()) {
        Ok(pipe_ids) => pipe_ids,
        Err(error) => {
            terminate_discovery_process(&mut child, process_id, environment, &[]);
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: error.to_string().into_bytes(),
                not_found: false,
            };
        }
    };
    let (stdout_sender, stdout_receiver) = mpsc::sync_channel(1);
    let (stderr_sender, stderr_receiver) = mpsc::sync_channel(1);
    let stdout_reader = thread::Builder::new()
        .name("thala-out-reader".into())
        .spawn(move || {
            let mut stdout = stdout;
            let _ = stdout_sender.send(read_pipe(&mut stdout));
        });
    let stderr_reader = thread::Builder::new()
        .name("thala-err-reader".into())
        .spawn(move || {
            let mut stderr = stderr;
            let _ = stderr_sender.send(read_pipe(&mut stderr));
        });
    let (stdout_reader, stderr_reader) = match (stdout_reader, stderr_reader) {
        (Ok(stdout_reader), Ok(stderr_reader)) => (stdout_reader, stderr_reader),
        (stdout_reader, stderr_reader) => {
            terminate_discovery_process(
                &mut child,
                process_id,
                environment,
                #[cfg(windows)]
                Some(&discovery_job),
                #[cfg(target_os = "linux")]
                &pipe_ids,
            );
            if let Ok(reader) = stdout_reader {
                let _ = reader.join();
            }
            if let Ok(reader) = stderr_reader {
                let _ = reader.join();
            }
            return CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: b"failed to start discovery output reader".to_vec(),
                not_found: false,
            };
        }
    };
    #[cfg(not(windows))]
    let wait_for_exit = crate::platform::child_exit_waiter(&child);
    #[cfg(windows)]
    let wait_for_exit = thread::sleep;
    let mut exit_code = None;
    let mut exited = false;
    let mut timed_out = false;
    loop {
        match try_wait_discovery_child(&mut child) {
            Ok(Some(status)) => {
                exit_code = status;
                exited = true;
                break;
            }
            Ok(None) if now() < deadline => {
                wait_for_exit(Duration::from_millis(10));
            }
            Ok(None) => {
                timed_out = true;
                break;
            }
            Err(_) => {
                timed_out = true;
                break;
            }
        }
    }
    let mut stdout = None;
    let mut stderr = None;
    while now() < deadline && (stdout.is_none() || stderr.is_none()) {
        let remaining = deadline.saturating_duration_since(now());
        // 每輪最多阻塞一次。只剩 stderr 時也等通知，避免在期限內空轉。
        let wait = remaining.min(Duration::from_millis(20));
        let stderr_wait = if stdout.is_some() {
            wait
        } else {
            Duration::ZERO
        };
        if stdout.is_none() {
            if let Ok(bytes) = stdout_receiver.recv_timeout(wait) {
                stdout = Some(bytes);
            }
        }
        if stderr.is_none() {
            if let Ok(bytes) = stderr_receiver.recv_timeout(stderr_wait) {
                stderr = Some(bytes);
            }
        }
    }
    if stdout.is_none() || stderr.is_none() {
        timed_out = true;
    }
    if timed_out {
        terminate_discovery_process(
            &mut child,
            process_id,
            environment,
            #[cfg(windows)]
            Some(&discovery_job),
            #[cfg(target_os = "linux")]
            &pipe_ids,
        );
        if !exited {
            let cleanup_deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < cleanup_deadline {
                match try_wait_discovery_child(&mut child) {
                    Ok(Some(_)) => break,
                    Ok(None) => thread::sleep(Duration::from_millis(10)),
                    Err(_) => break,
                }
            }
        }
        if stdout.is_none() {
            stdout = stdout_receiver
                .recv_timeout(Duration::from_millis(500))
                .ok();
        }
        if stderr.is_none() {
            stderr = stderr_receiver
                .recv_timeout(Duration::from_millis(500))
                .ok();
        }
        for _ in 0..3 {
            if stdout.is_some() && stderr.is_some() {
                break;
            }
            terminate_discovery_process(
                &mut child,
                process_id,
                environment,
                #[cfg(windows)]
                Some(&discovery_job),
                #[cfg(target_os = "linux")]
                &pipe_ids,
            );
            if stdout.is_none() {
                stdout = stdout_receiver
                    .recv_timeout(Duration::from_millis(100))
                    .ok();
            }
            if stderr.is_none() {
                stderr = stderr_receiver
                    .recv_timeout(Duration::from_millis(100))
                    .ok();
            }
        }
    }
    if stdout.is_some() {
        let _ = stdout_reader.join();
    }
    if stderr.is_some() {
        let _ = stderr_reader.join();
    }
    CommandOutcome {
        exit_code: if timed_out { None } else { exit_code },
        stdout: stdout.unwrap_or_default(),
        stderr: stderr.unwrap_or_default(),
        not_found: false,
    }
}

fn take_discovery_stdout(child: &mut DiscoveryChild) -> DiscoveryReader {
    #[cfg(windows)]
    {
        Box::new(child.2.take().expect("piped stdout"))
    }
    #[cfg(not(windows))]
    {
        Box::new(child.stdout.take().expect("piped stdout"))
    }
}

fn take_discovery_stderr(child: &mut DiscoveryChild) -> DiscoveryReader {
    #[cfg(windows)]
    {
        Box::new(child.3.take().expect("piped stderr"))
    }
    #[cfg(not(windows))]
    {
        Box::new(child.stderr.take().expect("piped stderr"))
    }
}

fn try_wait_discovery_child(child: &mut DiscoveryChild) -> io::Result<Option<Option<i32>>> {
    #[cfg(windows)]
    {
        crate::platform::windows_job::try_wait_discovery_process(&child.0)
    }
    #[cfg(not(windows))]
    {
        child
            .try_wait()
            .map(|status| status.map(|status| status.code()))
    }
}

fn kill_discovery_child(child: &mut DiscoveryChild) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::platform::windows_job::terminate_discovery_process(&child.0)
    }
    #[cfg(not(windows))]
    {
        child.kill()
    }
}

fn terminate_discovery_process(
    child: &mut DiscoveryChild,
    process_id: u32,
    environment: &BTreeMap<String, String>,
    #[cfg(windows)] job: Option<&std::os::windows::io::OwnedHandle>,
    #[cfg(target_os = "linux")] pipe_ids: &[u64],
) {
    #[cfg(unix)]
    {
        let _ = environment;
        let executable = ["/bin/kill", "/usr/bin/kill"]
            .into_iter()
            .find(|path| Path::new(path).is_file());
        if let Some(executable) = executable {
            let group = format!("-{process_id}");
            let mut command = Command::new(executable);
            command
                .args(["-KILL", "--", group.as_str()])
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            run_bounded_cleanup(&mut command);
        }
        #[cfg(target_os = "linux")]
        terminate_pipe_holders(pipe_ids);
    }
    #[cfg(windows)]
    {
        let job_terminated = job.is_some_and(|job| {
            crate::platform::windows_job::terminate_job_object(job, 0xE000_0002).is_ok()
        });
        if !job_terminated {
            if let Some(system_root) = environment.get("SystemRoot") {
                let taskkill = Path::new(system_root).join("System32").join("taskkill.exe");
                let process_id = process_id.to_string();
                let mut command = Command::new(taskkill);
                command
                    .args(["/T", "/F", "/PID", process_id.as_str()])
                    .env_clear()
                    .env("SystemRoot", system_root)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                run_bounded_cleanup(&mut command);
            }
        }
    }
    let _ = kill_discovery_child(child);
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        match try_wait_discovery_child(child) {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) => thread::sleep(Duration::from_millis(5)),
        }
    }
}

#[cfg(target_os = "linux")]
fn discovery_pipe_ids(
    stdout: &dyn DiscoveryReaderPort,
    stderr: &dyn DiscoveryReaderPort,
) -> io::Result<Vec<u64>> {
    use std::os::unix::fs::MetadataExt;

    [stdout.raw_fd(), stderr.raw_fd()]
        .into_iter()
        .map(|descriptor| {
            fs::metadata(format!("/proc/self/fd/{descriptor}")).map(|metadata| metadata.ino())
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn pipe_holder_processes(pipe_ids: &[u64]) -> Vec<u32> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::fs::MetadataExt;

    if pipe_ids.is_empty() {
        return Vec::new();
    }
    let own_process = std::process::id();
    let mut holders = BTreeSet::new();
    let Ok(processes) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    for process in processes.filter_map(Result::ok) {
        let Ok(process_id) = process.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if process_id == own_process {
            continue;
        }
        let Ok(descriptors) = fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        let holds_pipe = descriptors.filter_map(Result::ok).any(|descriptor| {
            fs::metadata(descriptor.path()).is_ok_and(|metadata| {
                metadata.file_type().is_fifo() && pipe_ids.contains(&metadata.ino())
            })
        });
        if holds_pipe {
            holders.insert(process_id);
        }
    }
    holders.into_iter().collect()
}

#[cfg(target_os = "linux")]
fn terminate_pipe_holders(pipe_ids: &[u64]) {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let process_ids = pipe_holder_processes(pipe_ids);
        if process_ids.is_empty() {
            return;
        }
        if let Some(executable) = ["/bin/kill", "/usr/bin/kill"]
            .into_iter()
            .find(|path| Path::new(path).is_file())
        {
            let mut command = Command::new(executable);
            command
                .arg("-KILL")
                .arg("--")
                .args(process_ids.iter().map(u32::to_string))
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            run_bounded_cleanup(&mut command);
        }
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn create_discovery_job_object() -> io::Result<std::os::windows::io::OwnedHandle> {
    let sequence = NEXT_DISCOVERY_JOB_OBJECT.fetch_add(1, Ordering::Relaxed);
    let name = format!(r"Local\thala-discovery-{}-{sequence}", std::process::id());
    crate::platform::windows_job::create_named_job_object(&name)
}

fn run_bounded_cleanup(command: &mut Command) {
    let Ok(mut cleanup) = command.spawn() else {
        return;
    };
    let deadline = Instant::now() + Duration::from_millis(250);
    let wait = crate::platform::child_exit_waiter(&cleanup);
    loop {
        if cleanup.try_wait().ok().flatten().is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = cleanup.kill();
            let _ = cleanup.try_wait();
            return;
        }
        wait(Duration::from_millis(5));
    }
}

#[cfg(windows)]
fn windows_command_program(
    executable: &str,
    argv: &[String],
    environment: &BTreeMap<String, String>,
) -> io::Result<(String, Vec<String>)> {
    let is_cmd_shim = Path::new(executable).extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    });
    if !is_cmd_shim {
        return Ok((executable.to_owned(), argv.to_vec()));
    }
    if std::iter::once(executable)
        .chain(argv.iter().map(String::as_str))
        .any(contains_cmd_metacharacter)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cmd shim path or argument contains a cmd.exe metacharacter",
        ));
    }
    let mut command = format!("\"\"{executable}\"");
    if !argv.is_empty() {
        command.push(' ');
        command.push_str(&argv.join(" "));
    }
    command.push('"');
    let system_root = environment.get("SystemRoot").cloned().unwrap_or_default();
    Ok((
        Path::new(&system_root)
            .join("System32")
            .join("cmd.exe")
            .to_string_lossy()
            .into_owned(),
        vec!["/d".into(), "/s".into(), "/c".into(), command],
    ))
}

#[cfg(windows)]
fn contains_cmd_metacharacter(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(
            character,
            '&' | '|' | '<' | '>' | '^' | '%' | '!' | '(' | ')' | '"' | '\r' | '\n'
        )
    })
}

fn read_pipe(reader: &mut impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = reader.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes);
    bytes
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
    if discovery.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled) {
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
    parse_login: fn(&CommandOutcome) -> Option<LoginState>,
) -> DiscoveryRecord {
    if table.harness != harness || !harness_table_free_commands_valid(table) {
        return empty_discovery(harness);
    }

    let mut record = DiscoveryRecord {
        harness,
        unavailable_reason: None,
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

    for kind in [HarnessCommandKind::Version, HarnessCommandKind::LoginStatus] {
        let Some(argv) = table.commands.get(&kind) else {
            continue;
        };
        let outcome = runner.run(&table.executable_env, argv, &BTreeMap::new(), 10);
        if outcome.not_found {
            record.cli_present = false;
            record.version = None;
            record.login = LoginState::Unknown;
            record.signals.clear();
            // A completed executable lookup proves absence. Keep its free-command source so
            // callers can distinguish this fact from an unknown timeout or HOME setup failure.
            record.signals.insert(DiscoverySignalKind::CliVersion);
            break;
        }
        match kind {
            HarnessCommandKind::Version => {
                if outcome.exit_code != Some(0) {
                    continue;
                }
                let version = String::from_utf8_lossy(&outcome.stdout).trim().to_owned();
                if !version.is_empty() {
                    record.version = Some(version);
                    record.signals.insert(DiscoverySignalKind::CliVersion);
                }
            }
            HarnessCommandKind::LoginStatus => {
                if let Some(login) = parse_login(&outcome) {
                    record.login = login;
                    record.signals.insert(DiscoverySignalKind::LoginStatus);
                }
            }
            // 宣告值不是可執行的 argv；額度只由 query_free_quota 查詢。
            HarnessCommandKind::FreeQuota => {}
        }
    }
    record.observed_unix = now_unix();
    record.login_failure_valid_until_unix =
        (record.login == LoginState::LoggedOut).then(|| record.observed_unix.saturating_add(3600));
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
        if !Path::new(prompt_file).is_absolute() {
            return Err(AgentError::UnsupportedOption(
                "prompt file path must be absolute".into(),
            ));
        }
        prompt_file.to_owned()
    } else {
        String::new()
    };
    let payload = Path::new(&launch.job_home)
        .join("payload.json")
        .to_string_lossy()
        .into_owned();
    let replacements = [
        ("{model}", model),
        ("{prompt}", prompt.as_str()),
        ("{home}", launch.job_home.as_str()),
        ("{worktree}", worktree),
        ("{skills}", launch.skill_mount.as_str()),
        ("{payload}", payload.as_str()),
    ];
    crate::agents::expand_argv_templates(&launch.argv, &replacements)
}

pub(crate) fn collect_for_harness(
    harness: HarnessKind,
    identity_pointer: Option<&str>,
    markers: &[(String, FailureMarker)],
    model_aliases: &[(String, String)],
    stdout_path: &str,
    stderr_path: &str,
    payload_path: &str,
) -> crate::agents::CollectedFacts {
    let (stdout_facts, stdout_read_ok) = scan_protocol_stdout(
        Path::new(stdout_path),
        harness,
        identity_pointer,
        markers,
        now_unix(),
    );
    let stderr = read_small(stderr_path).unwrap_or_default();
    let mut payload = read_small(payload_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let mut failure_markers = stdout_facts.failure_markers.clone();
    failure_markers.extend(parse_failure_markers(harness, &[], &stderr, markers));
    let rate_limit_retry_after_secs = stdout_facts.rate_limit_retry_after_secs;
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
    crate::agents::strip_skill_reporting_keys(&mut payload);
    let observed_agent_model = if stdout_facts.copilot_malformed_event {
        None
    } else {
        identity_pointer
            .filter(|_| stdout_read_ok)
            .and_then(|pointer| {
                observed_model_from_protocol(
                    harness,
                    pointer,
                    &stdout_facts,
                    stdout_path,
                    payload_path,
                )
            })
            .map(|observed| normalize_observed_model(observed, model_aliases))
    };
    if stdout_facts.copilot_malformed_event
        || (!stdout_facts.output_nonempty && stderr.is_empty() && payload.is_none())
    {
        failure_markers.insert(FailureMarker::OutputUnparseable);
    }
    crate::agents::CollectedFacts {
        observed_agent_model,
        payload,
        failure_markers,
        used_skills,
        skill_usage_reported,
        rate_limit_retry_after_secs,
        quota_windows: Vec::new(),
    }
}

#[derive(Default)]
struct ProtocolFacts {
    output_nonempty: bool,
    codex_thread_ids: BTreeSet<String>,
    claude_model: Option<String>,
    claude_main_event_seen: bool,
    claude_identity_invalid: bool,
    generic_model: Option<String>,
    pi_model: Option<String>,
    pi_assistant_seen: bool,
    pi_identity_invalid: bool,
    copilot_model: Option<String>,
    copilot_response_seen: bool,
    copilot_identity_invalid: bool,
    copilot_malformed_event: bool,
    failure_markers: BTreeSet<FailureMarker>,
    rate_limit_retry_after_secs: Option<u64>,
}

fn scan_protocol_stdout(
    path: &Path,
    harness: HarnessKind,
    identity_pointer: Option<&str>,
    markers: &[(String, FailureMarker)],
    now: u64,
) -> (ProtocolFacts, bool) {
    let mut facts = ProtocolFacts::default();
    let file = match open_protocol_stream(path) {
        Ok(file) => file,
        Err(_) => return (facts, false),
    };
    let mut reader = io::BufReader::new(file);
    let mut line = Vec::new();
    loop {
        match read_bounded_line(&mut reader, &mut line, HARNESS_JSONL_LINE_LIMIT) {
            Ok(false) => return (facts, true),
            Ok(true) => {}
            Err(_) => {
                facts.output_nonempty |= !line.is_empty();
                return (facts, false);
            }
        }
        facts.output_nonempty |= !line.is_empty();
        if let Ok(event) = serde_json::from_slice::<serde_json::Value>(&line) {
            record_protocol_event(&mut facts, harness, identity_pointer, &event, markers, now);
        } else if harness == HarnessKind::Copilot {
            let starts_like_json = line
                .iter()
                .copied()
                .find(|byte| !byte.is_ascii_whitespace())
                .is_some_and(|byte| matches!(byte, b'{' | b'['));
            if starts_like_json {
                facts.copilot_malformed_event = true;
            } else {
                // 非 JSON 的 stdout 是診斷文字（fake 的 `429 rate limit`）。回答在 JSON 事件裡，不在這裡掃。
                record_copilot_plain_diagnostic(&mut facts, &line, markers);
            }
        }
        line.clear();
    }
}

fn open_protocol_stream(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let file = options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if file.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "runtime input is a reparse point",
            ));
        }
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "harness stdout is not a regular file",
            ));
        }
        Ok(file)
    }
    #[cfg(not(windows))]
    {
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "harness stdout is not a regular file",
            ));
        }
        Ok(file)
    }
}

fn record_protocol_event(
    facts: &mut ProtocolFacts,
    harness: HarnessKind,
    identity_pointer: Option<&str>,
    event: &serde_json::Value,
    markers: &[(String, FailureMarker)],
    now: u64,
) {
    record_event_failure_markers(harness, event, markers, &mut facts.failure_markers);
    if rate_limit_event_is_blocking(event) {
        facts.failure_markers.insert(FailureMarker::RateLimited);
        let retry_after = retry_after_for_blocking_event(event, now);
        facts.rate_limit_retry_after_secs = facts
            .rate_limit_retry_after_secs
            .into_iter()
            .chain(retry_after)
            .max();
    }

    match harness {
        HarnessKind::Codex => {
            if event.get("type").and_then(serde_json::Value::as_str) == Some("thread.started") {
                if let Some(thread_id) = event.get("thread_id").and_then(serde_json::Value::as_str)
                {
                    facts.codex_thread_ids.insert(thread_id.to_owned());
                }
            }
        }
        HarnessKind::Claude => {
            if event.get("type").and_then(serde_json::Value::as_str) == Some("assistant")
                && event
                    .get("parent_tool_use_id")
                    .map_or(true, serde_json::Value::is_null)
            {
                facts.claude_main_event_seen = true;
                let Some(candidate) = event.pointer("/message/model").and_then(|v| v.as_str())
                else {
                    facts.claude_identity_invalid = true;
                    return;
                };
                if facts
                    .claude_model
                    .as_deref()
                    .is_some_and(|previous| previous != candidate)
                {
                    facts.claude_identity_invalid = true;
                } else {
                    facts.claude_model = Some(candidate.to_owned());
                }
            }
        }
        // M5（WP11）：實際模型只來自回答事件。session.start 是宣告，不能單獨成立，
        // 也不能讓第一筆符合的宣告蓋過後續回答（I-CP3／C5）。
        HarnessKind::Copilot => {
            record_copilot_answer_identity(facts, identity_pointer, event);
        }
        HarnessKind::Agy => {
            if facts.generic_model.is_none() {
                facts.generic_model =
                    identity_pointer.and_then(|pointer| generic_model_from_event(event, pointer));
            }
        }
        HarnessKind::Pi => {
            let Some(message) = pi_assistant_message_end(event) else {
                return;
            };
            facts.pi_assistant_seen = true;
            let Some(candidate) = crate::agents::pi::observed_model_of_message(message) else {
                facts.pi_identity_invalid = true;
                return;
            };
            if facts
                .pi_model
                .as_deref()
                .is_some_and(|previous| previous != candidate)
            {
                facts.pi_identity_invalid = true;
            } else {
                facts.pi_model = Some(candidate);
            }
        }
    }
}

/// pi JSON mode：`message_end` 事件中 role＝assistant 的完成訊息是權威的模型與 usage 來源。
fn pi_assistant_message_end(event: &serde_json::Value) -> Option<&serde_json::Value> {
    if event.get("type").and_then(serde_json::Value::as_str) != Some("message_end") {
        return None;
    }
    let message = event.get("message")?;
    (message.get("role").and_then(serde_json::Value::as_str) == Some("assistant"))
        .then_some(message)
}

/// 記錄 copilot 回答模型。`session.start` 只宣告所選模型，略過。
/// 每一則回答都必須帶模型且全部一致；缺模型或中途改模型則整段拒收。
fn record_copilot_answer_identity(
    facts: &mut ProtocolFacts,
    identity_pointer: Option<&str>,
    event: &serde_json::Value,
) {
    let event_type = event.get("type").and_then(serde_json::Value::as_str);
    if !copilot_answer_event(identity_pointer, event_type) {
        return;
    }
    facts.copilot_response_seen = true;
    let Some(candidate) = copilot_answer_candidate(identity_pointer, event) else {
        facts.copilot_identity_invalid = true;
        return;
    };
    if facts
        .copilot_model
        .as_deref()
        .is_some_and(|previous| previous != candidate)
    {
        facts.copilot_identity_invalid = true;
    } else if facts.copilot_model.is_none() {
        facts.copilot_model = Some(candidate);
    }
}

fn copilot_answer_event(identity_pointer: Option<&str>, event_type: Option<&str>) -> bool {
    let Some(event_type) = event_type else {
        return false;
    };
    if event_type == "session.start" {
        return false;
    }
    match identity_pointer.and_then(|pointer| pointer.split_once(':').map(|(kind, _)| kind)) {
        // 覆寫指標指向其他事件時，只核對那個事件；session 宣告仍不算回答。
        Some(pointed) if pointed != "session.start" && pointed != "assistant.message" => {
            event_type == pointed
        }
        _ => event_type == "assistant.message",
    }
}

fn copilot_answer_candidate(
    identity_pointer: Option<&str>,
    event: &serde_json::Value,
) -> Option<String> {
    if event.get("type").and_then(serde_json::Value::as_str) == Some("assistant.message") {
        return crate::agents::copilot::observed_model_from_event(event, identity_pointer);
    }
    let pointer = identity_pointer?;
    generic_model_from_event(event, pointer)
        .map(|model| model.trim().to_owned())
        .filter(|model| !model.is_empty())
}

fn generic_model_from_event(event: &serde_json::Value, identity_pointer: &str) -> Option<String> {
    let (event_type, pointer) = identity_pointer
        .split_once(':')
        .map_or((None, identity_pointer), |(event, pointer)| {
            (Some(event), pointer)
        });
    if event_type
        .is_some_and(|kind| event.get("type").and_then(serde_json::Value::as_str) != Some(kind))
    {
        return None;
    }
    let value = event.pointer(pointer)?;
    value.as_str().map(str::to_owned).or_else(|| {
        let object = value.as_object()?;
        (object.len() == 1)
            .then(|| object.keys().next().cloned())
            .flatten()
    })
}

fn observed_model_from_protocol(
    harness: HarnessKind,
    identity_pointer: &str,
    facts: &ProtocolFacts,
    stdout_path: &str,
    payload_path: &str,
) -> Option<AgentModel> {
    let model = match harness {
        HarnessKind::Codex => {
            if identity_pointer != "codex-rollout:turn_context.payload.model"
                || facts.codex_thread_ids.len() != 1
            {
                return None;
            }
            let thread_id = facts.codex_thread_ids.iter().next()?;
            return model_from_codex_rollout_thread(thread_id, stdout_path, payload_path);
        }
        HarnessKind::Claude => {
            if identity_pointer != "assistant:/message/model"
                || !facts.claude_main_event_seen
                || facts.claude_identity_invalid
            {
                return None;
            }
            facts.claude_model.clone()?
        }
        HarnessKind::Agy => facts.generic_model.clone()?,
        HarnessKind::Copilot => {
            // 沒有回答、回答缺模型，或回答彼此衝突：不可觀測，不得沿用 session 宣告。
            if !facts.copilot_response_seen || facts.copilot_identity_invalid {
                return None;
            }
            facts.copilot_model.clone()?
        }
        HarnessKind::Pi => {
            if identity_pointer != crate::agents::pi::PI_IDENTITY_POINTER
                || !facts.pi_assistant_seen
                || facts.pi_identity_invalid
            {
                return None;
            }
            facts.pi_model.clone()?
        }
    };
    Some(AgentModel {
        harness: harness_name(harness).into(),
        model,
    })
}

fn model_from_codex_rollout_thread(
    thread_id: &str,
    stdout_path: &str,
    payload_path: &str,
) -> Option<AgentModel> {
    let path = codex_rollout_path(thread_id, stdout_path, payload_path)?;
    let model = model_from_rollout_lines(&path)?;
    Some(AgentModel {
        harness: "codex".into(),
        model,
    })
}

/// 找該 job 的 codex rollout：必須恰好一個檔案；CODEX_HOME 取自 launch.json。
pub(crate) fn codex_rollout_path(
    thread_id: &str,
    stdout_path: &str,
    payload_path: &str,
) -> Option<PathBuf> {
    let job_home = Path::new(payload_path).parent()?;
    let runtime_dir = Path::new(stdout_path).parent()?;
    let launch_path = runtime_dir.join("launch.json");
    let launch: serde_json::Value =
        serde_json::from_slice(&read_small(launch_path.to_string_lossy().as_ref()).ok()?).ok()?;
    let launch_environment = launch.get("env")?.as_object()?;
    let codex_home = match launch_environment
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("CODEX_HOME"))
    {
        Some((_, serde_json::Value::String(value))) if !value.is_empty() => PathBuf::from(value),
        Some(_) => return None,
        None => job_home.join(".codex"),
    };
    let sessions = codex_home.join("sessions");
    let mut matching = Vec::new();
    collect_rollout_paths(&sessions, thread_id, &mut matching).ok()?;
    if matching.len() != 1 {
        return None;
    }
    matching.pop()
}

fn model_from_rollout_lines(path: &Path) -> Option<String> {
    let file = open_protocol_stream(path).ok()?;
    let mut reader = io::BufReader::new(file);
    let mut line = Vec::new();
    let mut model: Option<String> = None;
    loop {
        line.clear();
        if !read_bounded_line(&mut reader, &mut line, HARNESS_JSONL_LINE_LIMIT).ok()? {
            break;
        }
        let Ok(event) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        if event.get("type").and_then(serde_json::Value::as_str) != Some("turn_context") {
            continue;
        }
        let candidate = event.pointer("/payload/model")?.as_str()?.to_owned();
        if model
            .as_deref()
            .is_some_and(|previous| previous != candidate)
        {
            return None;
        }
        model = Some(candidate);
    }
    model
}

fn read_bounded_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    limit: usize,
) -> io::Result<bool> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(!line.is_empty());
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let length = newline.map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(length) > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSONL line exceeds 16 MiB",
            ));
        }
        line.extend_from_slice(&available[..length]);
        reader.consume(length);
        if newline.is_some() {
            return Ok(true);
        }
    }
}

fn collect_rollout_paths(
    directory: &Path,
    thread_id: &str,
    matching: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let suffix = format!("-{thread_id}.jsonl");
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_rollout_paths(&entry.path(), thread_id, matching)?;
        } else if file_type.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(&suffix) {
                matching.push(entry.path());
            }
        }
    }
    Ok(())
}

fn normalize_observed_model(observed: AgentModel, aliases: &[(String, String)]) -> AgentModel {
    let selected = aliases
        .iter()
        .find(|(_, alias)| alias == &observed.model)
        .map(|(selected, _)| selected.clone())
        .unwrap_or(observed.model);
    AgentModel {
        model: selected,
        ..observed
    }
}

fn parse_failure_markers(
    harness: HarnessKind,
    stdout: &[u8],
    stderr: &[u8],
    markers: &[(String, FailureMarker)],
) -> BTreeSet<FailureMarker> {
    let diagnostic = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    let mut failures = BTreeSet::new();
    for (needle, marker) in markers {
        if diagnostic_marker_matches(&diagnostic, needle) {
            failures.insert(*marker);
        }
    }
    for event in parse_json_lines(stdout) {
        record_event_failure_markers(harness, &event, markers, &mut failures);
    }
    failures
}

fn record_event_failure_markers(
    harness: HarnessKind,
    event: &serde_json::Value,
    markers: &[(String, FailureMarker)],
    failures: &mut BTreeSet<FailureMarker>,
) {
    if rate_limit_event_is_blocking(event) {
        failures.insert(FailureMarker::RateLimited);
    }
    for error_text in structured_error_texts(harness, event) {
        let diagnostic = error_text.to_ascii_lowercase();
        for (needle, marker) in markers {
            if diagnostic_marker_matches(&diagnostic, needle) {
                failures.insert(*marker);
            }
        }
    }
}

fn structured_error_texts(harness: HarnessKind, event: &serde_json::Value) -> Vec<String> {
    match harness {
        HarnessKind::Codex => {
            if event.get("type").and_then(serde_json::Value::as_str) == Some("turn.failed") {
                return event
                    .pointer("/error/message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .into_iter()
                    .collect();
            }
            let item = event.get("item");
            if event.get("type").and_then(serde_json::Value::as_str) != Some("item.completed")
                || item
                    .and_then(|item| item.get("type"))
                    .and_then(serde_json::Value::as_str)
                    != Some("error")
            {
                return Vec::new();
            }
            item.into_iter()
                .flat_map(|item| [item.get("message"), item.pointer("/error/code")])
                .flatten()
                .filter_map(json_value_as_error_text)
                .collect()
        }
        HarnessKind::Claude => {
            if event.get("type").and_then(serde_json::Value::as_str) != Some("result")
                || event.get("is_error").and_then(serde_json::Value::as_bool) != Some(true)
            {
                return Vec::new();
            }
            [
                event.get("api_error_status"),
                event.get("stop_reason"),
                event.get("terminal_reason"),
                event.get("result"),
            ]
            .into_iter()
            .flatten()
            .filter_map(json_value_as_error_text)
            .collect()
        }
        HarnessKind::Agy => {
            if event.get("event").and_then(serde_json::Value::as_str) != Some("result")
                || event
                    .pointer("/result/status")
                    .and_then(serde_json::Value::as_str)
                    != Some("ERROR")
            {
                return Vec::new();
            }
            event
                .pointer("/result/error")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .into_iter()
                .collect()
        }
        // 只取錯誤／警告事件的訊息。回答內文與 task summary 提到 429 不是限流。
        HarnessKind::Copilot => copilot_diagnostic_error_texts(event),
        HarnessKind::Pi => pi_assistant_message_end(event)
            .filter(|message| {
                message
                    .get("stopReason")
                    .and_then(serde_json::Value::as_str)
                    == Some("error")
            })
            .and_then(|message| message.get("errorMessage"))
            .and_then(json_value_as_error_text)
            .into_iter()
            .collect(),
    }
}

fn record_copilot_plain_diagnostic(
    facts: &mut ProtocolFacts,
    line: &[u8],
    markers: &[(String, FailureMarker)],
) {
    let diagnostic = String::from_utf8_lossy(line).to_ascii_lowercase();
    if diagnostic.trim().is_empty() {
        return;
    }
    for (needle, marker) in markers {
        if diagnostic_marker_matches(&diagnostic, needle) {
            facts.failure_markers.insert(*marker);
        }
    }
}

fn copilot_diagnostic_event(kind: &str) -> bool {
    kind == "error" || kind.ends_with(".error") || kind.ends_with(".warning")
}

fn copilot_diagnostic_error_texts(event: &serde_json::Value) -> Vec<String> {
    let Some(kind) = event.get("type").and_then(serde_json::Value::as_str) else {
        return Vec::new();
    };
    if !copilot_diagnostic_event(kind) {
        return Vec::new();
    }
    [
        event.get("message"),
        event.get("error"),
        event.pointer("/error/message"),
        event.pointer("/data/message"),
        event.pointer("/data/error"),
        event.pointer("/data/error/message"),
        event.pointer("/data/errorMessage"),
        event.get("errorMessage"),
    ]
    .into_iter()
    .flatten()
    .filter_map(json_value_as_error_text)
    .collect()
}

fn json_value_as_error_text(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_i64().map(|number| number.to_string()))
}

fn diagnostic_marker_matches(diagnostic: &str, marker: &str) -> bool {
    let marker = marker.to_ascii_lowercase();
    if marker.is_empty() {
        return false;
    }
    if marker.chars().all(|character| character.is_ascii_digit()) {
        return diagnostic.match_indices(&marker).any(|(start, _)| {
            let end = start + marker.len();
            !diagnostic[..start]
                .chars()
                .next_back()
                .is_some_and(|character| character.is_ascii_alphanumeric())
                && !diagnostic[end..]
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_ascii_alphanumeric())
        });
    }
    diagnostic.contains(&marker)
}

fn rate_limit_event_is_blocking(event: &serde_json::Value) -> bool {
    if event.get("type").and_then(serde_json::Value::as_str) != Some("rate_limit_event") {
        return false;
    }
    let status = event
        .pointer("/rate_limit_info/status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    !status.is_empty() && !matches!(status.as_str(), "allowed" | "allowed_warning")
}

#[cfg(test)]
fn parse_retry_after_at(stdout: &[u8], now: u64) -> Option<u64> {
    parse_json_lines(stdout)
        .into_iter()
        .filter(rate_limit_event_is_blocking)
        .filter_map(|event| retry_after_for_blocking_event(&event, now))
        .max()
}

fn retry_after_for_blocking_event(event: &serde_json::Value, now: u64) -> Option<u64> {
    let info = event.get("rate_limit_info")?;
    let mut exhausted_resets = info
        .get("unifiedWindows")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flat_map(serde_json::Map::iter)
        .filter_map(|(_, window)| {
            let utilization = window.get("utilization")?.as_f64()?;
            (utilization >= 1.0)
                .then(|| window.get("resetsAt").and_then(json_number_as_u64))
                .flatten()
        })
        .collect::<Vec<_>>();
    if let Some(resets_at) = exhausted_resets.drain(..).max() {
        return Some(resets_at.saturating_sub(now));
    }

    let rate_limit_type = info
        .get("rateLimitType")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let matching_window = match rate_limit_type {
        "five_hour" => info.pointer("/unifiedWindows/five_hour/resetsAt"),
        "seven_day" => info.pointer("/unifiedWindows/seven_day/resetsAt"),
        _ => None,
    }
    .and_then(json_number_as_u64);
    let resets_at =
        matching_window.or_else(|| info.get("resetsAt").and_then(json_number_as_u64))?;
    Some(resets_at.saturating_sub(now))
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

pub(crate) fn read_small(path: &str) -> std::io::Result<Vec<u8>> {
    crate::envelope_io::read_limited_nofollow(Path::new(path), 4 * 1024 * 1024)
}

fn minimal_discovery_environment(
    configured_environment: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut filtered = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    let mut seen = BTreeMap::<String, String>::new();
    // Preserve caller-configured machine and application keys. Only per-job managed keys are
    // removed here; raw ambient variables must be filtered by the caller before this boundary.
    for (key, value) in configured_environment {
        let normalized = key.to_ascii_lowercase();
        #[cfg(feature = "test-support")]
        if normalized.starts_with("thala_fake_") {
            let canonical = normalized.to_ascii_uppercase();
            filtered.entry(canonical).or_insert(value);
            continue;
        }
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            continue;
        }
        let canonical = match normalized.as_str() {
            "path" => Some("PATH".to_owned()),
            "systemroot" => Some("SystemRoot".to_owned()),
            "temp" => Some("TEMP".to_owned()),
            "home" | "userprofile" | "windir" | "comspec" | "pathext" | "tmp" | "appdata"
            | "localappdata" => None,
            _ => Some(key.clone()),
        };
        let Some(canonical) = canonical else {
            continue;
        };
        if ambiguous.contains(&normalized) {
            continue;
        }
        if let Some(previous) = seen.remove(&normalized) {
            filtered.remove(&previous);
            ambiguous.insert(normalized);
            continue;
        }
        filtered.insert(canonical.clone(), value);
        seen.insert(normalized, canonical);
    }
    filtered
}

pub(crate) fn empty_discovery(harness: HarnessKind) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        unavailable_reason: None,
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

pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn parse_harness_name(value: &str) -> Option<HarnessKind> {
    match value {
        "codex" => Some(HarnessKind::Codex),
        "claude" => Some(HarnessKind::Claude),
        "agy" => Some(HarnessKind::Agy),
        "pi" => Some(HarnessKind::Pi),
        "copilot" => Some(HarnessKind::Copilot),
        _ => None,
    }
}

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 以 `/bin/sh` 寫出可執行檔，測試行程自己不持有寫入描述元，避免 ETXTBSY（#101）。
    #[cfg(unix)]
    fn write_executable_without_write_fd(path: &Path, content: &str) {
        use std::os::unix::fs::PermissionsExt;
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
                "write-executable",
            ])
            .arg(path)
            .arg(content)
            .env_clear()
            .status()
            .expect("spawn executable writer");
        assert!(status.success(), "write executable: {status}");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod executable");
    }

    #[cfg(unix)]
    static FREE_QUOTA_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(unix)]
    const FREE_QUOTA_WAIT: &str =
        "i=0; while [ ! -e \"$W\" ] && [ $i -lt 60 ]; do sleep 0.1; i=$((i+1)); done\n";

    #[cfg(unix)]
    fn free_quota_agy_task(
        root: &Path,
        job_tmp: &str,
        executable: &Path,
        with_credentials: bool,
    ) -> DiscoveryTask {
        let cache = root.join("agy-cache");
        if with_credentials {
            fs::create_dir_all(cache.join(".gemini/antigravity-cli")).unwrap();
            fs::write(
                cache.join(".gemini/antigravity-cli/antigravity-oauth-token"),
                b"synthetic-login",
            )
            .unwrap();
        }
        let mut table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/agy.json"
        ))
        .unwrap();
        table.models = ["gemini-4-neon-high", "claude-opus-5-5"]
            .map(String::from)
            .to_vec();
        table.commands.insert(
            HarnessCommandKind::FreeQuota,
            vec![crate::agents::agy::AGY_USAGE_COMMAND.into()],
        );
        DiscoveryTask {
            table,
            executable: Some(executable.to_string_lossy().into_owned()),
            environment: BTreeMap::new(),
            credential_cache_dir: cache.to_string_lossy().into_owned(),
            job_tmp_root: job_tmp.to_owned(),
            discovery_uid: None,
            credentials_required: false,
            api_profiles: Vec::new(),
            toolchain_executables: BTreeMap::new(),
        }
    }

    #[cfg(unix)]
    fn free_quota_agy_script(root: &Path, body: &str) -> std::path::PathBuf {
        let path = root.join(format!(
            "agy-{}",
            DISCOVERY_HOME_SEQUENCE.fetch_add(1, Ordering::SeqCst)
        ));
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'agy 1.0'; exit 0; fi\necho x >> '{}/agy-calls'\n{}",
            root.display(),
            body
        );
        write_executable_without_write_fd(&path, &script);
        path
    }

    #[cfg(unix)]
    fn free_quota_agy_calls(root: &Path) -> usize {
        fs::read_to_string(root.join("agy-calls")).map_or(0, |text| text.lines().count())
    }

    #[cfg(unix)]
    fn free_quota_cache_age(job_tmp: &str, harness: HarnessKind) {
        let mut cache = FREE_QUOTA_CACHE.lock().unwrap();
        for entry in cache
            .iter_mut()
            .filter(|(root, kind, _, _, _)| root == job_tmp && *kind == harness)
        {
            entry.2 = Instant::now() - Duration::from_secs(301);
        }
    }

    #[cfg(unix)]
    #[test]
    fn free_quota_agy_and_copilot_queries_do_not_share_the_cache_lock() {
        let _guard = FREE_QUOTA_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let wait_dir = dir.display().to_string();
        let fixture = include_str!("../tests/fixtures/agy-usage.json");
        fs::write(dir.join("usage.json"), fixture).unwrap();
        fs::write(
            dir.join("copilot-response.json"),
            include_bytes!("../tests/fixtures/copilot-quota-user.json"),
        )
        .unwrap();
        let agy = free_quota_agy_script(
            dir,
            &format!(
                "W='{wait_dir}/copilot-started'\ntouch '{wait_dir}/agy-started'\n{FREE_QUOTA_WAIT}cat '{wait_dir}/usage.json'\n"
            ),
        );
        let curl = dir.join("curl-fake");
        write_executable_without_write_fd(
            &curl,
            &format!(
                "#!/bin/sh\nW='{wait_dir}/agy-started'\ntouch '{wait_dir}/copilot-started'\ncat >/dev/null\n{FREE_QUOTA_WAIT}cat '{wait_dir}/copilot-response.json'\n"
            ),
        );
        let copilot = dir.join("copilot-fake");
        write_executable_without_write_fd(&copilot, "#!/bin/sh\necho 'copilot 1.0'\n");

        let agy_tmp = dir.join("agy-tmp").to_string_lossy().into_owned();
        let copilot_tmp = dir.join("copilot-tmp").to_string_lossy().into_owned();
        let agy_task = free_quota_agy_task(dir, &agy_tmp, &agy, true);
        let cache = dir.join("copilot-cache");
        fs::create_dir_all(cache.join("copilot")).unwrap();
        fs::write(cache.join("copilot/token"), "synthetic-token\n").unwrap();
        let mut table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/copilot.json"
        ))
        .unwrap();
        table.commands.insert(
            HarnessCommandKind::FreeQuota,
            vec![crate::agents::copilot::COPILOT_QUOTA_URL.into()],
        );
        let copilot_task = DiscoveryTask {
            table,
            executable: Some(copilot.to_string_lossy().into_owned()),
            environment: BTreeMap::new(),
            credential_cache_dir: cache.to_string_lossy().into_owned(),
            job_tmp_root: copilot_tmp,
            discovery_uid: None,
            credentials_required: false,
            api_profiles: Vec::new(),
            toolchain_executables: BTreeMap::from([(
                crate::agents::copilot::QUOTA_CURL_TOOL.to_owned(),
                curl.to_string_lossy().into_owned(),
            )]),
        };
        let a = thread::spawn(move || run_discovery_task(agy_task));
        let b = thread::spawn(move || run_discovery_task(copilot_task));
        let (a, b) = (a.join().unwrap(), b.join().unwrap());
        assert!(a.quota_readable && b.quota_readable, "{a:?} {b:?}");
        let groups = free_quota_windows(&a);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, vec!["gemini-4-neon-high"]);
        assert_eq!(groups[1].0, vec!["claude-opus-5-5"]);
        assert_eq!(free_quota_windows(&b).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn free_quota_agy_failure_retries_after_interval_and_usage_cost_stops() {
        let _guard = FREE_QUOTA_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let job_tmp = dir.join("tmp").to_string_lossy().into_owned();
        let failing = free_quota_agy_script(dir, "echo '{}'\nexit 1\n");
        let first = run_discovery_task(free_quota_agy_task(dir, &job_tmp, &failing, true));
        assert!(!first.quota_readable);
        assert_eq!(free_quota_agy_calls(dir), 1);
        run_discovery_task(free_quota_agy_task(dir, &job_tmp, &failing, true));
        assert_eq!(free_quota_agy_calls(dir), 1);
        free_quota_cache_age(&job_tmp, HarnessKind::Agy);
        run_discovery_task(free_quota_agy_task(dir, &job_tmp, &failing, true));
        assert_eq!(free_quota_agy_calls(dir), 2);

        let costly = free_quota_agy_script(
            dir,
            &format!(
                "sed 's/\"num_turns\":0/\"num_turns\":1/' '{}/usage.json'\n",
                dir.display()
            ),
        );
        fs::write(
            dir.join("usage.json"),
            include_str!("../tests/fixtures/agy-usage.json"),
        )
        .unwrap();
        free_quota_cache_age(&job_tmp, HarnessKind::Agy);
        let record = run_discovery_task(free_quota_agy_task(dir, &job_tmp, &costly, true));
        assert!(!record.quota_readable);
        assert_eq!(free_quota_agy_calls(dir), 3);
        free_quota_cache_age(&job_tmp, HarnessKind::Agy);
        run_discovery_task(free_quota_agy_task(dir, &job_tmp, &costly, true));
        assert_eq!(free_quota_agy_calls(dir), 3);

        // 登入檔缺漏時不執行。
        let other = dir.join("other-tmp").to_string_lossy().into_owned();
        let record = run_discovery_task(free_quota_agy_task(
            &dir.join("nocred"),
            &other,
            &failing,
            false,
        ));
        assert!(!record.quota_readable);
        assert_eq!(free_quota_agy_calls(dir), 3);
    }

    /// N-9: a copilot rate-limit or low-quota snapshot must be rediscovered at `valid_until`.
    #[test]
    fn copilot_rate_limit_expiry_schedules_rediscovery() {
        let rate_limited = SubscriptionAvailability {
            subscription: "copilot".into(),
            agent_model: AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            },
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: Some(30),
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(100),
            valid_until_unix: Some(130),
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        assert!(
            rediscovery_due(&[], std::slice::from_ref(&rate_limited), 129).is_empty(),
            "copilot rate limit stays quiet until valid_until"
        );
        assert_eq!(
            rediscovery_due(&[], std::slice::from_ref(&rate_limited), 130),
            vec![HarnessKind::Copilot]
        );

        let mut weekly_low = rate_limited.clone();
        weekly_low.rate_limited_retry_after_secs = None;
        weekly_low.weekly_remaining_pct = Some(9);
        assert_eq!(
            rediscovery_due(&[], std::slice::from_ref(&weekly_low), 130),
            vec![HarnessKind::Copilot]
        );

        let mut healthy = rate_limited.clone();
        healthy.rate_limited_retry_after_secs = None;
        healthy.weekly_remaining_pct = Some(50);
        assert!(
            rediscovery_due(&[], std::slice::from_ref(&healthy), 130).is_empty(),
            "a healthy copilot quota must not force rediscovery at valid_until"
        );

        let mut unknown = rate_limited;
        unknown.agent_model.harness = "not-a-harness".into();
        assert!(
            rediscovery_due(&[], std::slice::from_ref(&unknown), 130).is_empty(),
            "an unrecognized harness name stays out of rediscovery"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn inherited_pipe_parent_probe_propagates_proc_permission_denied() {
        let result = fake_parent_was_replaced(41, || {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated /proc status access denial",
            ))
        });
        assert_eq!(
            result
                .expect_err("a /proc read failure must remain a diagnostic error")
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    use std::time::{Duration, Instant};

    /// m3-wp7-r12-rulings (f)(3): `{payload}` expands to the absolute path of the job home's payload.json.
    #[test]
    fn m3_wp7_r12_payload_placeholder_expands_to_absolute_job_home_payload() {
        use thala_domain::digest::Digest;
        use thala_domain::ids::{ClaimId, JobId, StageId};
        use thala_domain::job::{JobIsolation, JobRef, LaunchKind, Shell};
        use thala_domain::persona::Persona;

        // A fixed absolute path: the expansion is textual, and this module must not read the environment.
        let job_home = if cfg!(windows) {
            Path::new(r"C:\r12-payload-job-home").to_path_buf()
        } else {
            Path::new("/r12-payload-job-home").to_path_buf()
        };
        assert!(job_home.is_absolute());
        let launch = LaunchRecord {
            format_version: 1,
            job: JobRef {
                job: JobId::from("r12-payload-job"),
                attempt: 1,
            },
            claim: ClaimId::from("r12-payload-claim"),
            stage: StageId::from("r12-payload-stage"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            },
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: Digest::of(&"stage-contract"),
            input_manifest_digest: Digest::of(&"input-manifest"),
            skill_list_digest: Digest::of(&"skill-list"),
            materialized_skills: Vec::new(),
            skill_mount: "unused-skill-mount".into(),
            runtime_instance_id: "ri-r12-payload".into(),
            nonce: "r12-payload-nonce".into(),
            isolation: JobIsolation::SameUidOptIn,
            worktree_path: None,
            job_home: job_home.to_string_lossy().into_owned(),
            argv: vec!["--payload".into(), "{payload}".into()],
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };
        let argv = expand_launch_argv(&launch, "unused-prompt.md").unwrap();
        let expected = job_home.join("payload.json").to_string_lossy().into_owned();
        assert_eq!(argv, vec!["--payload".to_owned(), expected]);
        assert!(Path::new(&argv[1]).is_absolute());
    }

    #[test]
    fn s11_12_scoped_runner_rejects_argv_outside_the_table() {
        let runner = ScopedCommandRunner::new(
            HarnessKind::Codex,
            "THALA_CODEX_BIN".into(),
            None,
            BTreeSet::from([vec!["--version".into()]]),
            BTreeMap::new(),
            "unused-home".into(),
            None,
            BTreeMap::new(),
        );
        let outcome = runner.run("THALA_CODEX_BIN", &["--help".into()], &BTreeMap::new(), 1);

        assert_eq!(outcome.exit_code, None);
        assert!(!outcome.not_found);
        assert_eq!(
            outcome.stderr,
            b"discovery command is outside the harness table"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_discovery_keeps_both_outputs_and_nonzero_status() {
        let outcome = run_discovery_process_as(
            "/bin/sh",
            &[
                "-c".into(),
                "printf version; exec 1>&-; printf diagnostic >&2; exit 17".into(),
            ],
            &BTreeMap::new(),
            5,
            None,
        );
        assert_eq!(outcome.exit_code, Some(17));
        assert!(!outcome.not_found);
        assert_eq!(outcome.stdout, b"version");
        assert_eq!(outcome.stderr, b"diagnostic");
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_cmd_shim_with_spaces_executes_version_query() {
        let directory = tempfile::tempdir().unwrap();
        let tools = directory.path().join("tools with spaces");
        fs::create_dir_all(&tools).unwrap();
        let shim = tools.join("codex.cmd");
        fs::write(
            &shim,
            "@echo off\r\necho codex shim version 1.2.3\r\nexit /b 0\r\n",
        )
        .unwrap();
        let environment = BTreeMap::from([("SystemRoot".into(), r"C:\Windows".into())]);

        let outcome = run_discovery_process_as(
            &shim.to_string_lossy(),
            &["--version".into()],
            &environment,
            5,
            None,
        );

        assert_eq!(
            outcome.exit_code,
            Some(0),
            "shim stderr: {}",
            String::from_utf8_lossy(&outcome.stderr)
        );
        assert!(String::from_utf8_lossy(&outcome.stdout).contains("codex shim version 1.2.3"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_cmd_shim_rejects_shell_metacharacters() {
        let environment = BTreeMap::from([("SystemRoot".into(), r"C:\Windows".into())]);

        for (executable, arguments) in [
            (r"C:\Tools\codex&shim.cmd", vec!["--version".into()]),
            (r"C:\Tools\codex.cmd", vec!["--version|whoami".into()]),
        ] {
            assert_eq!(
                windows_command_program(executable, &arguments, &environment)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_cmd_program_path_uses_backslashes_only() {
        let environment = BTreeMap::from([("SystemRoot".into(), r"C:\Windows".into())]);
        let (program, _arguments) =
            windows_command_program(r"C:\Tools\codex.cmd", &["--version".into()], &environment)
                .unwrap();

        assert_eq!(program, r"C:\Windows\System32\cmd.exe");
        assert!(!program.contains('/'), "cmd.exe path was {program}");
    }

    #[test]
    fn s9_6_collect_strips_skill_reporting_keys_so_plan_payload_still_adopts() {
        use thala_domain::digest::Digest;
        use thala_domain::plan::Plan;

        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("job-home");
        let plan: Plan = thala_testkit::builders::ClaimFactsBuilder::new("claim-skill-keys")
            .build()
            .plan
            .expect("fixture plan");
        let mut value = serde_json::to_value(&plan).unwrap();
        let object = value.as_object_mut().expect("plan serializes as an object");
        object.insert(
            "used_skills".into(),
            serde_json::json!([{
                "name": "preflight-ci",
                "digest": serde_json::to_value(Digest([7; 32])).unwrap(),
            }]),
        );
        object.insert("skill_usage_reported".into(), serde_json::json!(true));
        let payload = serde_json::to_vec(&value).unwrap();
        // Without the strip, `deny_unknown_fields` would reject this payload as a Plan.
        assert!(serde_json::from_slice::<Plan>(&payload).is_err());
        let (stdout_path, stderr_path, payload_path) =
            write_collection_fixture(directory.path(), &home, b"", &payload);

        let collected = collect_for_harness(
            HarnessKind::Claude,
            None,
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(
            collected.used_skills,
            vec![("preflight-ci".to_owned(), Digest([7; 32]))]
        );
        assert!(collected.skill_usage_reported);
        let remaining = collected.payload.expect("payload is kept");
        assert!(remaining.get("used_skills").is_none());
        assert!(remaining.get("skill_usage_reported").is_none());
        let adopted: Plan = serde_json::from_value(remaining).expect("plan adopts");
        assert_eq!(adopted, plan);

        let mut non_object = Some(serde_json::json!([1, 2]));
        crate::agents::strip_skill_reporting_keys(&mut non_object);
        assert_eq!(non_object, Some(serde_json::json!([1, 2])));
    }

    #[test]
    fn c5_codex_identity_uses_one_thread_bound_rollout_and_ignores_payload_model() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("job-home");
        let sessions = home.join(".codex/sessions/2026/10/12");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("rollout-test-wp8-thread-1.jsonl");
        fs::write(
            &rollout,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n"
            ),
        )
        .unwrap();
        let stdout = b"{\"type\":\"thread.started\",\"thread_id\":\"wp8-thread-1\"}\n";
        let payload =
            b"{\"observed_agent_model\":{\"harness\":\"codex\",\"model\":\"payload-spoof\"}}";
        let (stdout_path, stderr_path, payload_path) =
            write_collection_fixture(directory.path(), &home, stdout, payload);

        let collected = collect_for_harness(
            HarnessKind::Codex,
            Some("codex-rollout:turn_context.payload.model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(
            collected.observed_agent_model,
            Some(thala_domain::authorization::AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            })
        );

        fs::write(
            &rollout,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-astra\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n"
            ),
        )
        .unwrap();
        assert_eq!(
            collect_for_harness(
                HarnessKind::Codex,
                Some("codex-rollout:turn_context.payload.model"),
                &[],
                &[],
                &stdout_path,
                &stderr_path,
                &payload_path,
            )
            .observed_agent_model,
            None,
            "conflicting rollout model identity must fail closed"
        );

        fs::write(
            &rollout,
            b"{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n",
        )
        .unwrap();
        let duplicate = sessions.join("rollout-duplicate-wp8-thread-1.jsonl");
        fs::write(&duplicate, fs::read(&rollout).unwrap()).unwrap();
        assert_eq!(
            collect_for_harness(
                HarnessKind::Codex,
                Some("codex-rollout:turn_context.payload.model"),
                &[],
                &[],
                &stdout_path,
                &stderr_path,
                &payload_path,
            )
            .observed_agent_model,
            None,
            "multiple matching rollout files must fail closed"
        );
        fs::remove_file(&duplicate).unwrap();

        let missing_thread_id = b"{\"type\":\"thread.started\"}\n";
        fs::write(&stdout_path, missing_thread_id).unwrap();
        assert_eq!(
            collect_for_harness(
                HarnessKind::Codex,
                Some("codex-rollout:turn_context.payload.model"),
                &[],
                &[],
                &stdout_path,
                &stderr_path,
                &payload_path,
            )
            .observed_agent_model,
            None,
            "thread.started without an id must fail closed"
        );
        fs::write(&stdout_path, stdout).unwrap();

        fs::remove_file(&rollout).unwrap();
        assert_eq!(
            collect_for_harness(
                HarnessKind::Codex,
                Some("codex-rollout:turn_context.payload.model"),
                &[],
                &[],
                &stdout_path,
                &stderr_path,
                &payload_path,
            )
            .observed_agent_model,
            None,
            "a missing rollout must not fall back to the payload"
        );
    }

    #[test]
    fn c5_claude_identity_ignores_subagent_and_rejects_conflicting_main_models() {
        let stdout = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"configured\"}\n",
            "{\"type\":\"assistant\",\"parent_tool_use_id\":\"toolu_child\",\"message\":{\"model\":\"claude-sonnet-4-6\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"model\":\"claude-haiku-5-5\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"model\":\"claude-sonnet-4-6\"}}\n"
        );
        let directory = tempfile::tempdir().unwrap();
        let (stdout_path, stderr_path, payload_path) =
            write_collection_fixture(directory.path(), directory.path(), stdout.as_bytes(), b"{}");

        let collected = collect_for_harness(
            HarnessKind::Claude,
            Some("assistant:/message/model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(collected.observed_agent_model, None);
    }

    #[test]
    fn c5_copilot_malformed_json_fails_closed_but_plain_rate_limit_stays_classified() {
        let directory = tempfile::tempdir().unwrap();
        let identity_pointer = Some(crate::agents::copilot::COPILOT_IDENTITY_POINTER);
        let markers = [("rate limit".to_owned(), FailureMarker::RateLimited)];
        let collect = |stdout: &[u8]| {
            let (stdout_path, stderr_path, payload_path) =
                write_collection_fixture(directory.path(), directory.path(), stdout, b"{}");
            collect_for_harness(
                HarnessKind::Copilot,
                identity_pointer,
                &markers,
                &[],
                &stdout_path,
                &stderr_path,
                &payload_path,
            )
        };

        let valid_then_truncated = collect(
            concat!(
                "{\"type\":\"assistant.message\",\"data\":{\"model\":\"mai-code-1.1-flash\"}}\n",
                "{\"type\":\"assistant.message\",\"data\":{\"model\":\"other\"\n",
            )
            .as_bytes(),
        );
        assert_eq!(valid_then_truncated.observed_agent_model, None);
        assert!(valid_then_truncated
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        let plain_rate_limit = collect(b"429 rate limit\n");
        assert!(plain_rate_limit
            .failure_markers
            .contains(&FailureMarker::RateLimited));
        assert!(!plain_rate_limit
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        let malformed_only = collect(b"  {\n");
        assert_eq!(malformed_only.observed_agent_model, None);
        assert!(malformed_only
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
    }

    #[test]
    fn c5_observed_model_alias_normalizes_to_the_declared_model() {
        let observed = AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-observed-alias".into(),
        };
        let aliases = vec![(
            "claude-haiku-5-5".to_owned(),
            "claude-haiku-observed-alias".to_owned(),
        )];

        let normalized = normalize_observed_model(observed, &aliases);

        assert_eq!(normalized.model, "claude-haiku-5-5");
        assert_ne!(normalized.model, "claude-haiku-observed-alias");
    }

    fn padded_json_line(total_len: usize, prefix: &[u8], suffix: &[u8]) -> Vec<u8> {
        assert!(total_len >= prefix.len() + suffix.len());
        let padding_len = total_len - prefix.len() - suffix.len();
        let mut line = Vec::with_capacity(total_len);
        line.extend_from_slice(prefix);
        line.resize(line.len() + padding_len, b'x');
        line.extend_from_slice(suffix);
        line
    }

    #[test]
    fn c5_codex_rollout_streams_launch_home_with_a_per_line_limit() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        let job_home = directory.path().join("job-home");
        let codex_home = directory.path().join("configured-codex-home");
        let rollout_dir = codex_home.join("sessions/2026/10/12");
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(&job_home).unwrap();
        fs::create_dir_all(&rollout_dir).unwrap();
        fs::write(
            runtime.join("launch.json"),
            serde_json::json!({
                "env": {"CODEX_HOME": codex_home.to_string_lossy()}
            })
            .to_string(),
        )
        .unwrap();
        let rollout = rollout_dir.join("rollout-test-large-thread.jsonl");
        let mut contents = b"{\"type\":\"note\",\"text\":\"".to_vec();
        contents.extend(std::iter::repeat_n(b'x', 5 * 1024 * 1024));
        contents.extend_from_slice(
            b"\"}\n{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n",
        );
        fs::write(&rollout, contents).unwrap();
        let stdout = b"{\"type\":\"thread.started\",\"thread_id\":\"large-thread\"}\n";
        let (stdout_path, stderr_path, payload_path) =
            write_collection_fixture(&runtime, &job_home, stdout, b"{}");

        let collected = collect_for_harness(
            HarnessKind::Codex,
            Some("codex-rollout:turn_context.payload.model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(
            collected.observed_agent_model,
            Some(AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            })
        );

        const LINE_LIMIT: usize = 16 * 1024 * 1024;
        let turn_context_prefix =
            br#"{"type":"turn_context","payload":{"model":"gpt-6-luna","padding":""#;
        let turn_context_suffix = b"\"}}";
        fs::write(
            &rollout,
            padded_json_line(LINE_LIMIT + 1, turn_context_prefix, turn_context_suffix),
        )
        .unwrap();
        let oversized_line = collect_for_harness(
            HarnessKind::Codex,
            Some("codex-rollout:turn_context.payload.model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(oversized_line.observed_agent_model, None);

        fs::write(
            &rollout,
            padded_json_line(LINE_LIMIT - 1, turn_context_prefix, turn_context_suffix),
        )
        .unwrap();
        let within_limit = collect_for_harness(
            HarnessKind::Codex,
            Some("codex-rollout:turn_context.payload.model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(
            within_limit.observed_agent_model,
            Some(AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            })
        );
    }

    #[test]
    fn c5_claude_stdout_jsonl_line_limit_rejects_over_and_accepts_under_limit() {
        const LINE_LIMIT: usize = 16 * 1024 * 1024;
        let directory = tempfile::tempdir().unwrap();
        let (stdout_path, stderr_path, payload_path) =
            write_collection_fixture(directory.path(), directory.path(), b"", b"{}");
        let stdout = Path::new(&stdout_path);
        let assistant_prefix = br#"{"type":"assistant","parent_tool_use_id":null,"message":{"model":"claude-haiku-5-5","padding":""#;
        let assistant_suffix = b"\"}}";

        fs::write(
            stdout,
            padded_json_line(LINE_LIMIT + 1, assistant_prefix, assistant_suffix),
        )
        .unwrap();
        let oversized = collect_for_harness(
            HarnessKind::Claude,
            Some("assistant:/message/model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(oversized.observed_agent_model, None);

        fs::write(
            stdout,
            padded_json_line(LINE_LIMIT - 1, assistant_prefix, assistant_suffix),
        )
        .unwrap();
        let within_limit = collect_for_harness(
            HarnessKind::Claude,
            Some("assistant:/message/model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert_eq!(
            within_limit.observed_agent_model,
            Some(AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            })
        );
    }

    #[test]
    fn b0auth_real_harness_failure_markers() {
        use thala_domain::agent::{classify_failure, HarnessFailureFacts};
        use thala_domain::job::FailureClass;
        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        let codex = &tables
            .iter()
            .find(|t| t.harness == HarnessKind::Codex)
            .unwrap()
            .markers;
        let claude = &tables
            .iter()
            .find(|t| t.harness == HarnessKind::Claude)
            .unwrap()
            .markers;
        let messages = [
            "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.",
            "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again.",
            "Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again.",
            "Your access token could not be refreshed because you have since logged out or signed in to another account. Please sign in again.",
            "Your access token could not be refreshed. Please log out and sign in again.",
        ];
        for message in messages {
            let event =
                serde_json::json!({"type":"turn.failed","error":{"message":message}}).to_string();
            let markers = parse_failure_markers(HarnessKind::Codex, event.as_bytes(), b"", codex);
            assert!(markers.contains(&FailureMarker::AuthRequired));
            assert_eq!(
                classify_failure(&HarnessFailureFacts {
                    exit_code: Some(1),
                    timed_out: false,
                    killed_without_terminal: false,
                    markers
                }),
                Some(FailureClass::Auth)
            );
            assert!(
                parse_failure_markers(HarnessKind::Codex, b"", message.as_bytes(), codex)
                    .contains(&FailureMarker::AuthRequired)
            );
        }
        for event in [
            serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":messages[0]}}),
            serde_json::json!({"type":"item.completed","item":{"type":"command_execution","aggregated_output":messages[0]}}),
            serde_json::json!({"type":"error","message":messages[0]}),
        ] {
            assert!(!parse_failure_markers(
                HarnessKind::Codex,
                event.to_string().as_bytes(),
                b"",
                codex
            )
            .contains(&FailureMarker::AuthRequired));
        }
        assert!(parse_failure_markers(
            HarnessKind::Codex,
            br#"{"type":"turn.completed"}"#,
            b"",
            codex
        )
        .is_empty());
        for status in [serde_json::json!(401), serde_json::json!("401")] {
            let event =
                serde_json::json!({"type":"result","is_error":true,"api_error_status":status});
            assert!(parse_failure_markers(
                HarnessKind::Claude,
                event.to_string().as_bytes(),
                b"",
                claude
            )
            .contains(&FailureMarker::AuthRequired));
        }
        for event in [
            serde_json::json!({"type":"result","is_error":false,"api_error_status":401}),
            serde_json::json!({"type":"assistant","message":{"content":"401"}}),
            serde_json::json!({"type":"result","is_error":true,"result":"4010"}),
        ] {
            assert!(!parse_failure_markers(
                HarnessKind::Claude,
                event.to_string().as_bytes(),
                b"",
                claude
            )
            .contains(&FailureMarker::AuthRequired));
        }
        // turn.failed 的其他既有 marker 也會依原有規則分類，這是預期的行為擴充。
        assert!(parse_failure_markers(
            HarnessKind::Codex,
            br#"{"type":"turn.failed","error":{"message":"rate_limit_exceeded"}}"#,
            b"",
            codex
        )
        .contains(&FailureMarker::RateLimited));
    }

    #[test]
    fn s7_6_success_content_does_not_trigger_failure_markers() {
        let markers = [
            (
                "authentication required".into(),
                FailureMarker::AuthRequired,
            ),
            ("400".into(), FailureMarker::ConfigInvalid),
        ];
        let claude = parse_failure_markers(
            HarnessKind::Claude,
            b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"authentication required\"}]}}",
            b"",
            &markers,
        );
        assert!(!claude.contains(&FailureMarker::AuthRequired));

        let codex = parse_failure_markers(
            HarnessKind::Codex,
            b"{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1400}}",
            b"",
            &markers,
        );
        assert!(!codex.contains(&FailureMarker::ConfigInvalid));

        let codex_error = parse_failure_markers(
            HarnessKind::Codex,
            b"{\"type\":\"item.completed\",\"item\":{\"type\":\"error\",\"message\":\"HTTP 400\"}}",
            b"",
            &markers,
        );
        assert!(codex_error.contains(&FailureMarker::ConfigInvalid));

        let claude_error = parse_failure_markers(
            HarnessKind::Claude,
            b"{\"type\":\"result\",\"is_error\":true,\"api_error_status\":\"authentication required\"}",
            b"",
            &markers,
        );
        assert!(claude_error.contains(&FailureMarker::AuthRequired));

        let claude_success = parse_failure_markers(
            HarnessKind::Claude,
            b"{\"type\":\"result\",\"is_error\":false,\"api_error_status\":\"authentication required\"}",
            b"",
            &markers,
        );
        assert!(!claude_success.contains(&FailureMarker::AuthRequired));

        assert!(parse_failure_markers(
            HarnessKind::Claude,
            b"",
            b"authentication required",
            &markers
        )
        .contains(&FailureMarker::AuthRequired));
        assert!(
            parse_failure_markers(HarnessKind::Codex, b"", b"HTTP 400", &markers)
                .contains(&FailureMarker::ConfigInvalid)
        );
        assert!(
            !parse_failure_markers(HarnessKind::Codex, b"", b"HTTP 1400", &markers)
                .contains(&FailureMarker::ConfigInvalid)
        );
    }

    #[test]
    fn c5_retry_after_uses_only_exhausted_windows_from_blocking_events() {
        let now = now_unix();
        let stdout = [
            serde_json::json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":now.saturating_sub(1)}}),
            serde_json::json!({"type":"rate_limit_event","rate_limit_info":{"status":"blocked","resetsAt":now + 40,"unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":now + 40},"seven_day":{"utilization":1.0,"resetsAt":now + 120}}}}),
        ]
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let directory = tempfile::tempdir().unwrap();
        let (stdout_path, stderr_path, payload_path) =
            write_collection_fixture(directory.path(), directory.path(), stdout.as_bytes(), b"{}");

        let collected = collect_for_harness(
            HarnessKind::Claude,
            Some("assistant:/message/model"),
            &[],
            &[],
            &stdout_path,
            &stderr_path,
            &payload_path,
        );
        assert!(collected
            .failure_markers
            .contains(&FailureMarker::RateLimited));
        // collect_for_harness reads the wall clock again after `now` was taken, so a second
        // boundary in between makes it one second shorter; parse_retry_after_at below is exact.
        assert!(matches!(
            collected.rate_limit_retry_after_secs,
            Some(119..=120)
        ));
        assert_eq!(parse_retry_after_at(stdout.as_bytes(), now), Some(120));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn discovery_fake_exception_keys_survive_case_insensitive_duplicates() {
        let filtered = minimal_discovery_environment(BTreeMap::from([
            ("THALA_FAKE_SCENARIO".into(), "scenario-upper.json".into()),
            ("thala_fake_scenario".into(), "scenario-lower.json".into()),
        ]));
        assert_eq!(
            filtered.get("THALA_FAKE_SCENARIO").map(String::as_str),
            Some("scenario-upper.json")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_discovery_environment_uses_only_toolchain_and_system_path_entries() {
        let directory = tempfile::tempdir().unwrap();
        let toolchain_dir = directory.path().join("tools");
        fs::create_dir_all(&toolchain_dir).unwrap();
        let interpreter = toolchain_dir.join("fake-interp");
        fs::write(&interpreter, b"fake").unwrap();
        let credential_home = directory.path().join("credential-home");
        fs::create_dir_all(&credential_home).unwrap();
        let state_dir = directory.path().join("state");
        let environment = build_discovery_environment(
            BTreeMap::from([("PATH".into(), "poisoned-inherited-path".into())]),
            &BTreeMap::from([(
                "fake-interp".into(),
                interpreter.to_string_lossy().into_owned(),
            )]),
            &credential_home.to_string_lossy(),
            &state_dir.to_string_lossy(),
        )
        .unwrap();
        let path = environment.get("PATH").unwrap();
        let entries = path
            .split(':')
            .map(Path::new)
            .map(|entry| entry.canonicalize().unwrap())
            .collect::<Vec<_>>();
        assert!(entries.contains(&toolchain_dir.canonicalize().unwrap()));
        assert!(entries.contains(&PathBuf::from("/usr/bin").canonicalize().unwrap()));
        assert!(entries.contains(&PathBuf::from("/bin").canonicalize().unwrap()));
        assert!(!path.contains("poisoned-inherited-path"));
        assert!(!environment.contains_key("HOME"));
        assert!(!environment.contains_key("USERPROFILE"));
    }

    #[test]
    fn s9_6_mechanical_skill_usage_from_harness_events() {
        let materialized = vec![
            ("periodic-skill".to_owned(), Digest::of(&"periodic")),
            ("other".to_owned(), Digest::of(&"other")),
        ];
        let codex = br#"{"type":"item.completed","item":{"type":"command_execution","command":"cat /skills/periodic-skill/SKILL.md","exit_code":0}}"#;
        let claude = br##"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"read-1","name":"Read","input":{"file_path":"/skills/other/SKILL.md"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read-1","content":"# skill"}]}}"##;

        assert_eq!(
            mechanically_observed_skills(
                HarnessKind::Codex,
                codex,
                Path::new("/skills"),
                &materialized
            ),
            Some((
                vec![("periodic-skill".to_owned(), Digest::of(&"periodic"))],
                true
            ))
        );
        assert_eq!(
            mechanically_observed_skills(
                HarnessKind::Claude,
                claude,
                Path::new("/skills"),
                &materialized
            ),
            Some((vec![("other".to_owned(), Digest::of(&"other"))], true))
        );
        assert_eq!(mechanically_observed_skills(
            HarnessKind::Codex,
            br#"{"type":"item.completed","item":{"type":"command_execution","command":"cat --help /skills/periodic-skill/SKILL.md","exit_code":0}}"#,
            Path::new("/skills"),
            &materialized
        ), Some((Vec::new(), true)));
        assert_eq!(
            mechanically_observed_skills(
                HarnessKind::Codex,
                br#"{"ordinary":"json"}"#,
                Path::new("/skills"),
                &materialized
            ),
            None
        );
        assert_eq!(mechanically_observed_skills(
            HarnessKind::Claude,
            br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"read-failed","name":"Read","input":{"file_path":"/skills/other/SKILL.md"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read-failed","is_error":true,"content":"permission denied"}]}}"#,
            Path::new("/skills"),
            &materialized
        ), Some((Vec::new(), true)));
    }

    #[test]
    fn s9_6_mechanical_skill_usage_rejects_non_reads_and_failed_completion() {
        let skills = vec![("required".into(), Digest::of(&"required"))];
        for (command, exit_code, status) in [
            ("cat --version /skills/required/SKILL.md", 0, "completed"),
            ("cat /skills/required/SKILL.md", 1, "completed"),
            ("head -n 0 /skills/required/SKILL.md", 0, "completed"),
            ("sed -n '0p' /skills/required/SKILL.md", 0, "completed"),
            ("cat /skills/required/SKILL.md", 0, "failed"),
        ] {
            let event = serde_json::to_vec(&serde_json::json!({
                "type": "item.completed", "item": {"type": "command_execution",
                "command": command, "exit_code": exit_code, "status": status}
            }))
            .unwrap();
            assert_eq!(
                mechanically_observed_skills(
                    HarnessKind::Codex,
                    &event,
                    Path::new("/skills"),
                    &skills
                ),
                Some((vec![], true)),
                "{command}, {exit_code}, {status}"
            );
        }
        assert_eq!(mechanically_observed_skills(HarnessKind::Codex,
            br#"{"type":"item.completed","item":{"type":"command_execution","command":"cat /skills/required/SKILL.md || true","exit_code":0}}"#,
            Path::new("/skills"), &skills), None, "unresolved shell control flow is not proof of zero reads");
    }

    /// Claude 也會用 Bash 讀 SKILL.md，不能把它當成沒有讀取（#123）。
    #[test]
    fn claude_bash_reads_count_as_skill_usage() {
        let skills = vec![
            ("a".to_owned(), Digest::of(&"a")),
            ("b".to_owned(), Digest::of(&"b")),
        ];
        let observe = |commands: &[(&str, bool)]| {
            let stream = commands
                .iter()
                .enumerate()
                .map(|(id, (command, is_error))| {
                    format!(
                        "{}\n{}\n",
                        serde_json::json!({"type": "assistant", "message": {"content": [
                            {"type": "text", "text": "讀取 skill"},
                            {"type": "tool_use", "id": id.to_string(), "name": "Bash",
                                "input": {"command": command, "description": "讀取"}}]}}),
                        serde_json::json!({"type": "user", "message": {"content": [
                            {"type": "tool_result", "tool_use_id": id.to_string(),
                                "is_error": is_error, "content": "# skill"}]}}),
                    )
                })
                .collect::<String>();
            mechanically_observed_skills(
                HarnessKind::Claude,
                stream.as_bytes(),
                Path::new("/skills"),
                &skills,
            )
        };
        let (a, b) = ("/skills/a/SKILL.md", "/skills/b/SKILL.md");
        assert_eq!(
            observe(&[(&format!("cat {a} {b}"), false)]),
            Some((skills.clone(), true))
        );
        assert_eq!(
            observe(&[
                (&format!("sed -n 1,60p {b}"), false),
                ("cargo test | tail -5", false)
            ]),
            Some((vec![skills[1].clone()], false)),
            "其他解析不了的指令不影響已確認的讀取"
        );
        assert_eq!(
            observe(&[(&format!("cat {a}"), true), ("ls", false)]),
            Some((Vec::new(), true)),
            "失敗的讀取不算"
        );
        assert_eq!(
            observe(&[(&format!("cat {a} | head -80"), false)]),
            None,
            "解析不了的指令不能證明沒有讀取，須保留 job 的回報"
        );
    }

    #[test]
    fn s9_6_mechanical_skill_usage_windows_paths_and_casing() {
        let skills = vec![("periodic-skill".to_owned(), Digest::of(&"periodic"))];
        for command in [
            r"cat C:\skills\periodic-skill\SKILL.md",
            r#"cat "C:\skills\periodic-skill\SKILL.md""#,
            r"cat 'C:\skills\periodic-skill\SKILL.md'",
            r"cat c:/skills/periodic-skill/SKILL.md",
            r"cat C:/skills/periodic-skill/skill.md",
            r"cat /c/skills/periodic-skill/SKILL.md",
            r"cat \skills\periodic-skill\SKILL.md",
            r"cat /skills/periodic-skill/SKILL.md",
            r"C:\tools\cat.exe C:\skills\periodic-skill\SKILL.md",
            r"head -n 5 C:\skills\periodic-skill\SKILL.md",
            r"sed -n '1,5p' C:\skills\periodic-skill\SKILL.md",
        ] {
            let event = serde_json::to_vec(&serde_json::json!({
                "type": "item.completed", "item": {
                    "type": "command_execution", "command": command,
                    "exit_code": 0, "status": "completed"
                }
            }))
            .unwrap();
            assert_eq!(
                mechanically_observed_skills(
                    HarnessKind::Codex,
                    &event,
                    Path::new(r"C:\skills"),
                    &skills
                ),
                Some((skills.clone(), true)),
                "{command} with C:\\skills"
            );
            assert_eq!(
                mechanically_observed_skills(
                    HarnessKind::Codex,
                    &event,
                    Path::new("/skills"),
                    &skills
                ),
                Some((skills.clone(), true)),
                "{command} with /skills"
            );
        }

        for path in [
            r"C:\skills\periodic-skill\SKILL.md",
            r"c:/skills/periodic-skill/SKILL.md",
            r"C:/skills/periodic-skill/skill.md",
            r"/c/skills/periodic-skill/SKILL.md",
            r"\skills\periodic-skill\SKILL.md",
            r"/skills/periodic-skill/SKILL.md",
            r"\\?\C:\skills\periodic-skill\SKILL.md",
        ] {
            let claude = format!(
                r##"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"read-1","name":"Read","input":{{"file_path":{}}}}}]}}}}
{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"read-1","content":"# skill"}}]}}}}"##,
                serde_json::to_string(path).unwrap()
            );
            assert_eq!(
                mechanically_observed_skills(
                    HarnessKind::Claude,
                    claude.as_bytes(),
                    Path::new(r"C:\skills"),
                    &skills
                ),
                Some((skills.clone(), true)),
                "claude Read {path} with C:\\skills"
            );
            assert_eq!(
                mechanically_observed_skills(
                    HarnessKind::Claude,
                    claude.as_bytes(),
                    Path::new("/skills"),
                    &skills
                ),
                Some((skills.clone(), true)),
                "claude Read {path} with /skills"
            );
        }
    }

    #[test]
    fn s9_6_relative_suffix_is_not_proof_of_materialized_skill_read() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("skills/periodic-skill/SKILL.md");
        let other = directory.path().join("worktree/periodic-skill/SKILL.md");
        for path in [&target, &other] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, path.to_string_lossy().as_bytes()).unwrap();
        }
        let event = serde_json::to_vec(&serde_json::json!({
            "type":"item.completed", "item":{"type":"command_execution",
            "command":"cat periodic-skill/SKILL.md", "cwd": other.parent().unwrap().parent().unwrap(),
            "exit_code":0,"status":"completed"}
        })).unwrap();
        let skills = vec![("periodic-skill".to_owned(), Digest::of(&"periodic"))];
        let result = mechanically_observed_skills(
            HarnessKind::Codex,
            &event,
            target.parent().unwrap().parent().unwrap(),
            &skills,
        );
        assert_eq!(result, Some((Vec::new(), true)));
    }

    #[test]
    fn s9_6_relative_skill_read_is_not_judged_unused() {
        let directory = tempfile::tempdir().unwrap();
        let mount = directory.path().join("skills");
        fs::create_dir_all(mount.join("periodic-skill")).unwrap();
        fs::write(mount.join("periodic-skill/SKILL.md"), b"skill").unwrap();
        let skills = vec![("periodic-skill".to_owned(), Digest::of(&"periodic"))];
        let event = serde_json::to_vec(&serde_json::json!({
            "type":"item.completed", "item":{"type":"command_execution",
            "command":"cat periodic-skill/SKILL.md", "cwd":mount,
            "exit_code":0,"status":"completed"}
        }))
        .unwrap();
        assert_eq!(
            mechanically_observed_skills(HarnessKind::Codex, &event, &mount, &skills),
            Some((skills.clone(), true))
        );
        let log = directory.path().join("stdout.log");
        fs::write(&log, &event).unwrap();
        assert_eq!(
            mechanically_observed_skills_from_path(
                HarnessKind::Codex,
                &log,
                &mount,
                &skills,
                Some(&mount)
            ),
            Some((skills, true))
        );
        let unknown = serde_json::to_vec(&serde_json::json!({
            "type":"item.completed", "item":{"type":"command_execution",
            "command":"cat periodic-skill/SKILL.md", "exit_code":0,"status":"completed"}
        }))
        .unwrap();
        assert_eq!(
            mechanically_observed_skills(HarnessKind::Codex, &unknown, &mount, &[]),
            Some((Vec::new(), true))
        );
        let skills = vec![("periodic-skill".to_owned(), Digest::of(&"periodic"))];
        assert_eq!(
            mechanically_observed_skills(HarnessKind::Codex, &unknown, &mount, &skills),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn s9_6_symlink_skill_read_is_not_judged_unused() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let mount = directory.path().join("skills");
        let skill = mount.join("periodic-skill");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), b"# skill").unwrap();
        let alias = directory.path().join("alias");
        symlink(&skill, &alias).unwrap();
        let command = format!("cat {}/SKILL.md", alias.display());
        let event = serde_json::to_vec(&serde_json::json!({
            "type": "item.completed",
            "item": {
                "type": "command_execution",
                "command": command,
                "exit_code": 0,
                "status": "completed"
            }
        }))
        .unwrap();
        let skills = vec![("periodic-skill".to_owned(), Digest::of(&"periodic"))];
        assert_eq!(
            mechanically_observed_skills(HarnessKind::Codex, &event, &mount, &skills),
            Some((skills, true))
        );
    }

    #[cfg(unix)]
    #[test]
    fn s11_12_isolated_discovery_missing_credentials_complete_login_observation() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let owner = fs::metadata(directory.path()).unwrap();
        let cache = directory.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let executable = directory.path().join("free-discovery");
        fs::write(
            &executable,
            b"#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture-version; exit 0; fi\nexit 23\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": crate::config::runtime_paths_from(directory.path(), directory.path()),
            "repo_dir": directory.path(), "harness_tables": [], "persona_uids": {},
            "core_uid": null, "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60, "job_timeout_secs": {}, "gate_timeout_secs": 60,
            "straggler_grace_secs": 1, "kill_grace_secs": 1, "retention_secs": 60,
            "tick_interval_ms": 10, "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {}
        }))
        .unwrap();
        config.paths.credential_cache_dir = cache.to_string_lossy().into_owned();
        config.paths.job_tmp_root = directory.path().join("tmp").to_string_lossy().into_owned();
        // Exercise the real UID/home/process path using only this test's identity, even
        // in Local mode: deployment policy must not be inferred from discovery_uid.
        config.discovery_uid = Some((owner.uid(), owner.gid()));
        for harness in ["codex", "claude"] {
            let mut table = crate::agents::load_harness_command_table(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("harness")
                    .join(format!("{harness}.json")),
            )
            .unwrap();
            // Also cover a partially supplied source: every declared file is required.
            table.credential_files.push("required-extra.json".into());
            for (isolated, supplied, complete, expected) in [
                (true, false, false, LoginState::LoggedOut),
                (true, true, false, LoginState::LoggedOut),
                (true, true, true, LoginState::Unknown),
                (false, false, false, LoginState::Unknown),
                (false, true, true, LoginState::Unknown),
            ] {
                let credential = cache.join(&table.credential_files[0]);
                if supplied {
                    fs::create_dir_all(credential.parent().unwrap()).unwrap();
                    fs::write(&credential, b"fixture credential").unwrap();
                } else if credential.exists() {
                    fs::remove_file(&credential).unwrap();
                }
                let extra = cache.join("required-extra.json");
                if complete {
                    fs::write(&extra, b"extra credential").unwrap();
                } else if extra.exists() {
                    fs::remove_file(&extra).unwrap();
                }
                config.deployment = if isolated {
                    crate::config::DeploymentKind::Container
                } else {
                    crate::config::DeploymentKind::Local
                };
                config
                    .harness_executables
                    .insert(table.harness, executable.to_string_lossy().into_owned());
                let record = try_queue_discovery_for_config(&config, vec![table.clone()])
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                assert!(record.cli_present);
                assert_eq!(record.version.as_deref(), Some("fixture-version"));
                assert_eq!(
                    record.login, expected,
                    "{harness}, isolated={isolated}, supplied={supplied}"
                );
                assert_eq!(
                    record.signals.contains(&DiscoverySignalKind::LoginStatus),
                    expected == LoginState::LoggedOut
                );
                if expected == LoginState::LoggedOut {
                    assert!(
                        !thala_domain::agent::availability_inputs(
                            &record,
                            harness,
                            &table.models[0],
                            None
                        )
                        .credential_ok
                    );
                    assert!(record.login_failure_valid_until_unix.is_some());
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn s11_12_discovery_temp_home_removed_after_task() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let temporary_root = directory.path().join("tmp");
        let cache = directory.path().join("cache");
        let environment_log = directory.path().join("discovery-environment.log");
        let executable = directory.path().join("free-discovery");
        fs::create_dir_all(cache.join(".codex")).unwrap();
        fs::write(cache.join(".codex/auth.json"), b"cached credential").unwrap();
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nprintf '%s|%s\\n' \"$HOME\" \"$USERPROFILE\" > '{}'\ntest -d \"$HOME\"\n",
                environment_log.to_string_lossy()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&executable, permissions).unwrap();
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let task = DiscoveryTask {
            table: table.clone(),
            executable: Some(executable.to_string_lossy().into_owned()),
            environment: BTreeMap::new(),
            credential_cache_dir: cache.to_string_lossy().into_owned(),
            job_tmp_root: temporary_root.to_string_lossy().into_owned(),
            discovery_uid: None,
            credentials_required: false,
            api_profiles: Vec::new(),
            toolchain_executables: BTreeMap::new(),
        };

        let record = run_discovery_task(task);
        assert!(record.cli_present);
        let observed = fs::read_to_string(&environment_log).unwrap();
        let (home, userprofile) = observed.trim_end().split_once('|').unwrap();
        assert_eq!(home, userprofile);
        assert!(home.contains("/tmp/discovery-"));
        assert!(!Path::new(home).exists());
        assert!(fs::read_dir(&temporary_root).unwrap().next().is_none());

        let failed_cache = directory.path().join("failed-cache");
        fs::create_dir_all(failed_cache.join(".codex")).unwrap();
        symlink(
            directory.path().join("outside-credential"),
            failed_cache.join(".codex/auth.json"),
        )
        .unwrap();
        let failed = run_discovery_task(DiscoveryTask {
            table,
            executable: Some(executable.to_string_lossy().into_owned()),
            environment: BTreeMap::new(),
            credential_cache_dir: failed_cache.to_string_lossy().into_owned(),
            job_tmp_root: temporary_root.to_string_lossy().into_owned(),
            discovery_uid: None,
            credentials_required: false,
            api_profiles: Vec::new(),
            toolchain_executables: BTreeMap::new(),
        });
        assert!(!failed.cli_present);
        assert!(fs::read_dir(&temporary_root).unwrap().next().is_none());

        // This represents a daemon killed between temporary HOME creation and task cleanup.
        let stale = temporary_root.join("discovery-7");
        let retained = temporary_root.join("job-7");
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&retained).unwrap();
        fs::write(stale.join("credential"), b"secret").unwrap();

        clear_stale_temporary_homes(&temporary_root).unwrap();

        assert!(!stale.exists());
        assert!(retained.is_dir());
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn linux_discovery_missing_shim_interpreter_marks_cli_absent_with_detail() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let shim = directory.path().join("codex");
        fs::write(&shim, b"#!/usr/bin/env fake-interp\n").unwrap();
        let mut permissions = fs::metadata(&shim).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&shim, permissions).unwrap();
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let runner = ScopedCommandRunner::new(
            HarnessKind::Codex,
            table.executable_env.clone(),
            Some(shim.to_string_lossy().into_owned()),
            table.commands.values().cloned().collect(),
            BTreeMap::new(),
            directory.path().to_string_lossy().into_owned(),
            None,
            BTreeMap::new(),
        );
        let outcome = runner.run(
            &table.executable_env,
            table.commands.get(&HarnessCommandKind::Version).unwrap(),
            &BTreeMap::new(),
            1,
        );
        assert!(outcome.not_found);
        assert_eq!(outcome.exit_code, None);
        assert_eq!(outcome.stderr, b"missing shim interpreter: fake-interp");

        let record = adapter_for(HarnessKind::Codex, false, &table)
            .unwrap()
            .discover(&table, &runner, &[], Path::new(""));
        assert!(!record.cli_present);
        assert_eq!(record.login, LoginState::Unknown);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_discovery_shebang_probe_stops_at_newline_or_512_bytes() {
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::Duration;

        fn assert_probe_finishes_before_eof(bytes: Vec<u8>) {
            let directory = tempfile::tempdir().unwrap();
            let shim = directory.path().join("codex-pipe");
            let status = Command::new("/usr/bin/mkfifo")
                .env_clear()
                .arg(&shim)
                .status()
                .unwrap();
            assert!(status.success());

            let (writer_ready, writer_ready_rx) = mpsc::channel();
            let (release_writer, release_writer_rx) = mpsc::channel();
            let writer_path = shim.clone();
            let writer = thread::spawn(move || {
                let mut pipe = OpenOptions::new().write(true).open(writer_path).unwrap();
                pipe.write_all(&bytes).unwrap();
                writer_ready.send(()).unwrap();
                release_writer_rx.recv().unwrap();
            });

            let (probe_done, probe_done_rx) = mpsc::channel();
            let probe_path = shim.to_string_lossy().into_owned();
            let probe = thread::spawn(move || {
                let result = missing_shim_interpreter(&probe_path, &BTreeMap::new());
                probe_done.send(result).unwrap();
            });
            writer_ready_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            let finished_before_eof = probe_done_rx.recv_timeout(Duration::from_millis(500)).ok();
            release_writer.send(()).unwrap();
            let eventual = finished_before_eof
                .clone()
                .or_else(|| probe_done_rx.recv_timeout(Duration::from_secs(5)).ok())
                .unwrap();
            writer.join().unwrap();
            probe.join().unwrap();

            assert!(
                finished_before_eof.is_some(),
                "shebang inspection waited for EOF instead of stopping at the line boundary"
            );
            assert_eq!(eventual.as_deref(), Some("missing"));
        }

        assert_probe_finishes_before_eof(b"#!/usr/bin/env missing\ntrailing content".to_vec());
        let mut unterminated = b"#!/usr/bin/env missing".to_vec();
        unterminated.resize(512, b' ');
        assert_probe_finishes_before_eof(unterminated);
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn linux_discovery_rejects_versioned_tool_alias_missing_from_path() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let shim = directory.path().join("codex");
        let versioned_interpreter = directory.path().join("node-wp8-v22");
        fs::write(&shim, b"#!/usr/bin/env node-wp8\n").unwrap();
        fs::write(&versioned_interpreter, b"fake interpreter").unwrap();
        let mut permissions = fs::metadata(&shim).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&shim, permissions).unwrap();
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let runner = ScopedCommandRunner::new(
            HarnessKind::Codex,
            table.executable_env.clone(),
            Some(shim.to_string_lossy().into_owned()),
            table.commands.values().cloned().collect(),
            BTreeMap::new(),
            directory.path().to_string_lossy().into_owned(),
            None,
            BTreeMap::from([(
                "node-wp8".into(),
                versioned_interpreter.to_string_lossy().into_owned(),
            )]),
        );

        let outcome = runner.run(
            &table.executable_env,
            table.commands.get(&HarnessCommandKind::Version).unwrap(),
            &BTreeMap::new(),
            1,
        );
        assert!(outcome.not_found);
        assert_eq!(outcome.stderr, b"missing shim interpreter: node-wp8");
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn linux_c5_fake_harness_rollout_is_thread_bound_and_fail_closed() {
        let directory = tempfile::tempdir().unwrap();
        let job_home = directory.path().join("job-home");
        let codex_home = job_home.join(".codex");
        fs::create_dir_all(&job_home).unwrap();
        fs::create_dir_all(&codex_home).unwrap();
        fs::write(
            directory.path().join("launch.json"),
            serde_json::json!({
                "env": {"CODEX_HOME": codex_home.to_string_lossy()}
            })
            .to_string(),
        )
        .unwrap();
        let scenario_path = directory.path().join("scenario.json");
        let payload_path = job_home.join("payload.json");
        fs::write(
            &payload_path,
            br#"{"observed_agent_model":{"harness":"codex","model":"payload-spoof"}}"#,
        )
        .unwrap();
        let current = Path::new("/proc/self/exe").canonicalize().unwrap();
        let fake = current
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("thala-fake-harness");
        assert!(fake.is_file(), "fake harness binary is missing");
        let environment = BTreeMap::from([
            ("HOME".into(), job_home.to_string_lossy().into_owned()),
            (
                "USERPROFILE".into(),
                job_home.to_string_lossy().into_owned(),
            ),
            (
                "CODEX_HOME".into(),
                codex_home.to_string_lossy().into_owned(),
            ),
            ("THALA_FAKE_AS".into(), "codex".into()),
            (
                "THALA_FAKE_SCENARIO".into(),
                scenario_path.to_string_lossy().into_owned(),
            ),
        ]);
        let argv = [
            "exec",
            "--json",
            "-m",
            "gpt-6-luna",
            "--skip-git-repo-check",
            "fixture prompt",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let run = |scenario: serde_json::Value| {
            fs::write(&scenario_path, scenario.to_string()).unwrap();
            let outcome =
                run_discovery_process_as(&fake.to_string_lossy(), &argv, &environment, 5, None);
            assert_eq!(
                outcome.exit_code,
                Some(0),
                "fake harness failed: {outcome:?}"
            );
            let stdout_path = directory.path().join("stdout.jsonl");
            let stderr_path = directory.path().join("stderr.log");
            fs::write(&stdout_path, &outcome.stdout).unwrap();
            fs::write(&stderr_path, &outcome.stderr).unwrap();
            collect_for_harness(
                HarnessKind::Codex,
                Some("codex-rollout:turn_context.payload.model"),
                &[],
                &[],
                &stdout_path.to_string_lossy(),
                &stderr_path.to_string_lossy(),
                &payload_path.to_string_lossy(),
            )
        };

        let observed = run(serde_json::json!({
            "codex_thread_id":"wp8-fake-thread",
            "codex_rollout_models":["gpt-6-luna"],
            "paid_call":false
        }));
        assert_eq!(
            observed
                .observed_agent_model
                .as_ref()
                .map(|model| model.model.as_str()),
            Some("gpt-6-luna")
        );

        let conflicting = run(serde_json::json!({
            "codex_thread_id":"wp8-fake-thread",
            "codex_rollout_models":["gpt-6-astra","gpt-6-luna"],
            "paid_call":false
        }));
        assert_eq!(conflicting.observed_agent_model, None);

        let duplicate = run(serde_json::json!({
            "codex_thread_id":"wp8-fake-thread",
            "codex_rollout_models":["gpt-6-luna"],
            "codex_rollout_duplicate":true,
            "paid_call":false
        }));
        assert_eq!(duplicate.observed_agent_model, None);

        fs::remove_dir_all(job_home.join(".codex/sessions")).unwrap();
        let missing = run(serde_json::json!({
            "codex_thread_id":"wp8-fake-thread",
            "codex_rollout_missing":true,
            "paid_call":false
        }));
        assert_eq!(missing.observed_agent_model, None);
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn linux_discovery_timeout_bounds_pipe_readers_after_parent_exits() {
        /// Every exit path (assertion, panic, watchdog) releases the inherited-pipe holder and
        /// joins the runner, so no pipe holder or runner thread outlives this test.
        struct ReleaseAndJoin {
            release_path: PathBuf,
            clock: Arc<AtomicU64>,
            runner: Option<thread::JoinHandle<()>>,
        }
        impl ReleaseAndJoin {
            fn finish(mut self) -> thread::Result<()> {
                self.release();
                self.runner.take().map_or(Ok(()), thread::JoinHandle::join)
            }
            fn release(&self) {
                // Expire any still-running command deadline, then free the pipe holder.
                self.clock.store(u64::from(u32::MAX), Ordering::SeqCst);
                let _ = fs::write(&self.release_path, b"release");
            }
        }
        impl Drop for ReleaseAndJoin {
            fn drop(&mut self) {
                if let Some(runner) = self.runner.take() {
                    self.release();
                    let _ = runner.join();
                }
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let current = Path::new("/proc/self/exe").canonicalize().unwrap();
        let fake = current
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("thala-fake-harness");
        assert!(
            fake.is_file(),
            "fake harness binary is missing: {}",
            fake.display()
        );
        let scenario_path = directory.path().join("scenario.json");
        let child_pid_path = directory.path().join("inherited-pipe-child.pid");
        let marker_directory = directory.path().join("discovery-markers");
        let release_path = directory.path().join("release-inherited-pipe-child");
        // The fake harness names its discovery marker `<harness>-<command>-<pid>.started`;
        // the name appears atomically, so the fake parent PID is known without a wrapper
        // script (a freshly written executable risks ETXTBSY) or a partially written file.
        fs::write(
            &scenario_path,
            serde_json::json!({
                "spawn_inherited_pipe_child_secs": 300,
                "inherited_pipe_child_pid_file": child_pid_path,
                "inherited_pipe_child_release_file": release_path,
                "discovery_marker_dir": marker_directory
            })
            .to_string(),
        )
        .unwrap();
        let environment = BTreeMap::from([
            ("THALA_FAKE_AS".into(), "codex".into()),
            (
                "THALA_FAKE_SCENARIO".into(),
                scenario_path.to_string_lossy().into_owned(),
            ),
        ]);
        let configured_timeout = Duration::from_secs(1);
        let started = Instant::now();
        let clock = Arc::new(AtomicU64::new(0));
        let runner_clock = clock.clone();
        let runner = ScopedCommandRunner::new(
            HarnessKind::Codex,
            "THALA_CODEX_BIN".into(),
            Some(fake.to_string_lossy().into_owned()),
            BTreeSet::from([vec!["--version".into()]]),
            environment,
            directory.path().join("home").to_string_lossy().into_owned(),
            None,
            BTreeMap::new(),
        );
        let (sender, receiver) = mpsc::channel();
        let runner_thread = thread::spawn(move || {
            struct ResetClock;
            impl Drop for ResetClock {
                fn drop(&mut self) {
                    TEST_DISCOVERY_CLOCK.with(|clock| {
                        clock.replace(None);
                    });
                }
            }
            TEST_DISCOVERY_CLOCK.with(|clock| {
                clock.replace(Some((started, runner_clock)));
            });
            let _reset = ResetClock;
            let outcome = runner.run(
                "THALA_CODEX_BIN",
                &["--version".into()],
                &BTreeMap::new(),
                configured_timeout.as_secs(),
            );
            let _ = sender.send(outcome);
        });
        let cleanup = ReleaseAndJoin {
            release_path: release_path.clone(),
            clock: clock.clone(),
            runner: Some(runner_thread),
        };

        // `fs::write` creates the PID file before writing it: an empty or partial PID is
        // still pending, not an error. Only real I/O errors (for example /proc access) fail.
        let read_pid = |path: &Path| -> io::Result<Option<u32>> {
            match fs::read_to_string(path) {
                Ok(text) => Ok(text.trim().parse::<u32>().ok()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        };
        let fake_parent_pid = || -> io::Result<Option<u32>> {
            let entries = match fs::read_dir(&marker_directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            for entry in entries {
                let name = entry?.file_name();
                let pid = name
                    .to_str()
                    .and_then(|name| name.strip_suffix(".started"))
                    .and_then(|stem| stem.rsplit('-').next())
                    .and_then(|pid| pid.parse::<u32>().ok());
                if pid.is_some() {
                    return Ok(pid);
                }
            }
            Ok(None)
        };
        let parent_has_exited = || -> io::Result<bool> {
            let Some(child_pid) = read_pid(&child_pid_path)? else {
                return Ok(false);
            };
            let Some(fake_parent_pid) = fake_parent_pid()? else {
                return Ok(false);
            };
            fake_parent_was_replaced(fake_parent_pid, || {
                fs::read_to_string(format!("/proc/{child_pid}/status"))
            })
        };
        // Bounded wait for the event "fake parent exited while its child holds the pipes".
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut pipe_child_started = false;
        while Instant::now() < deadline {
            match parent_has_exited() {
                Ok(true) => {
                    pipe_child_started = true;
                    break;
                }
                Ok(false) => thread::sleep(Duration::from_millis(10)),
                Err(error) => panic!("could not verify inherited-pipe parent exit: {error}"),
            }
        }
        assert!(
            pipe_child_started,
            "fake parent did not exit leaving an inherited-pipe child within 30 s: child pid {:?}, markers {:?}",
            fs::read_to_string(&child_pid_path).ok(),
            fs::read_dir(&marker_directory)
                .map(|entries| entries.flatten().map(|entry| entry.file_name()).collect::<Vec<_>>())
                .ok()
        );
        // Advance exactly to the configured deadline, then require timeout before releasing
        // the pipe holder. A fixed 10-second deadline cannot expire on this clock: it either
        // hits the watchdog or returns success after release, both of which fail this test.
        // The real 30-second watchdog bounds scheduling/cleanup only, not the deadline oracle.
        clock.store(configured_timeout.as_millis() as u64, Ordering::SeqCst);
        let finished = receiver.recv_timeout(Duration::from_secs(30));
        cleanup.finish().unwrap();
        let outcome = finished.unwrap_or_else(|error| {
            panic!("discovery did not time out at {configured_timeout:?} before pipe-holder release: {error}")
        });
        assert_eq!(outcome.exit_code, None, "command must time out");
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn linux_discovery_timeout_kills_setsid_pipe_holders_and_reclaims_readers() {
        fn process_is_running(pid: u32) -> bool {
            let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return false;
            };
            stat.rsplit_once(") ")
                .and_then(|(_, fields)| fields.chars().next())
                .is_some_and(|state| state != 'Z' && state != 'X')
        }

        fn reader_thread_count() -> usize {
            fs::read_dir("/proc/self/task")
                .unwrap()
                .filter_map(Result::ok)
                .filter(|task| {
                    fs::read_to_string(task.path().join("comm")).is_ok_and(|name| {
                        name.trim() == "thala-out-reader" || name.trim() == "thala-err-reader"
                    })
                })
                .count()
        }

        fn wait_until(deadline: Instant, mut condition: impl FnMut() -> bool) -> bool {
            while Instant::now() < deadline {
                if condition() {
                    return true;
                }
                thread::sleep(Duration::from_millis(10));
            }
            condition()
        }

        fn kill_test_process(pid: u32) {
            let mut cleanup = Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                if cleanup.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let _ = cleanup.kill();
            let _ = cleanup.try_wait();
        }

        let directory = tempfile::tempdir().unwrap();
        let mut process_was_stopped = true;
        let mut readers_were_reclaimed = true;
        for attempt in 0..2 {
            let pid_path = directory.path().join(format!("detached-{attempt}.pid"));
            let environment = BTreeMap::from([(
                "THALA_TEST_CHILD_PID_FILE".into(),
                pid_path.to_string_lossy().into_owned(),
            )]);
            let argv = [
                "-c".into(),
                "/usr/bin/setsid /bin/sh -c 'echo $$ > \"$THALA_TEST_CHILD_PID_FILE\"; exec /bin/sleep 30' & exit 0".into(),
            ];
            let outcome = run_discovery_process_as("/bin/sh", &argv, &environment, 1, None);
            assert_eq!(outcome.exit_code, None, "the inherited pipe must time out");

            let pid_deadline = Instant::now() + Duration::from_secs(1);
            while !pid_path.is_file() && Instant::now() < pid_deadline {
                thread::sleep(Duration::from_millis(10));
            }
            let pid = fs::read_to_string(&pid_path)
                .expect("detached helper must publish its pid")
                .trim()
                .parse::<u32>()
                .unwrap();
            let stopped = wait_until(Instant::now() + Duration::from_millis(500), || {
                !process_is_running(pid)
            });
            let readers = wait_until(Instant::now() + Duration::from_millis(500), || {
                reader_thread_count() == 0
            });
            process_was_stopped &= stopped;
            readers_were_reclaimed &= readers;
            if !stopped {
                kill_test_process(pid);
            }
            let _ = wait_until(Instant::now() + Duration::from_millis(500), || {
                reader_thread_count() == 0
            });
        }

        assert!(
            process_was_stopped,
            "timed-out discovery left a new-session descendant running"
        );
        assert!(
            readers_were_reclaimed,
            "timed-out discovery left output-reader threads behind"
        );
    }

    #[cfg(all(windows, feature = "test-support"))]
    #[test]
    fn windows_discovery_timeout_terminates_immediate_job_descendant_and_joins_readers() {
        fn tasklist_reports_process(pid: u32) -> bool {
            let mut command = Command::new(r"C:\Windows\System32\tasklist.exe");
            command
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .env_clear()
                .env("SystemRoot", r"C:\Windows")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let Ok(mut child) = command.spawn() else {
                return false;
            };
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.try_wait();
                        return false;
                    }
                }
            }
            let Ok(output) = child.wait_with_output() else {
                return false;
            };
            String::from_utf8_lossy(&output.stdout).contains(&format!(",\"{pid}\","))
        }

        fn wait_for_process_exit(pid: u32) -> bool {
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                if !tasklist_reports_process(pid) {
                    return true;
                }
                thread::sleep(Duration::from_millis(20));
            }
            !tasklist_reports_process(pid)
        }

        let directory = tempfile::tempdir().unwrap();
        let current = crate::platform::windows_job::current_executable_path().unwrap();
        let fake = current
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("thala-fake-harness.exe");
        assert!(
            fake.is_file(),
            "fake harness binary is missing: {}",
            fake.display()
        );
        let scenario_path = directory.path().join("scenario.json");
        let child_pid_path = directory.path().join("inherited-pipe-child.pid");
        let release_path = directory.path().join("release-inherited-pipe-child");
        fs::write(
            &scenario_path,
            serde_json::json!({
                "spawn_inherited_pipe_child_secs": 30,
                "inherited_pipe_child_immediately": true,
                "inherited_pipe_child_pid_file": child_pid_path,
                "inherited_pipe_child_release_file": release_path
            })
            .to_string(),
        )
        .unwrap();
        let environment = BTreeMap::from([
            ("THALA_FAKE_AS".into(), "codex".into()),
            (
                "THALA_FAKE_SCENARIO".into(),
                scenario_path.to_string_lossy().into_owned(),
            ),
        ]);
        let outcome = run_discovery_process_as(
            &fake.to_string_lossy(),
            &["--version".into()],
            &environment,
            1,
            None,
        );
        assert_eq!(outcome.exit_code, None, "the inherited pipe must time out");
        assert!(
            String::from_utf8_lossy(&outcome.stdout).contains("codex fake 0.1.0"),
            "the output reader must reach EOF and return captured stdout within the cleanup bound"
        );
        let pid = fs::read_to_string(&child_pid_path)
            .expect("fake harness must publish its descendant pid")
            .trim()
            .parse::<u32>()
            .unwrap();
        let stopped_by_runner = wait_for_process_exit(pid);
        if !stopped_by_runner {
            fs::write(&release_path, b"release").unwrap();
            let _ = wait_for_process_exit(pid);
        }
        assert!(
            stopped_by_runner,
            "timed-out discovery left a Job Object descendant running after its parent exited"
        );
    }

    fn write_collection_fixture(
        root: &Path,
        job_home: &Path,
        stdout: &[u8],
        payload: &[u8],
    ) -> (String, String, String) {
        fs::create_dir_all(root).unwrap();
        fs::create_dir_all(job_home).unwrap();
        let launch_path = root.join("launch.json");
        if !launch_path.exists() {
            fs::write(launch_path, br#"{"env":{}}"#).unwrap();
        }
        let stdout_path = root.join("stdout.log");
        let stderr_path = root.join("stderr.log");
        let payload_path = job_home.join("payload.json");
        fs::write(&stdout_path, stdout).unwrap();
        fs::write(&stderr_path, b"").unwrap();
        fs::write(&payload_path, payload).unwrap();
        (
            stdout_path.to_string_lossy().into_owned(),
            stderr_path.to_string_lossy().into_owned(),
            payload_path.to_string_lossy().into_owned(),
        )
    }

    #[cfg(all(windows, feature = "test-support"))]
    #[test]
    fn windows_discovery_environment_drops_case_insensitive_duplicate_keys() {
        let filtered = minimal_discovery_environment(BTreeMap::from([
            ("PATH".into(), "first-path".into()),
            ("Path".into(), "second-path".into()),
            ("SYSTEMROOT".into(), "first-root".into()),
            ("SystemRoot".into(), "second-root".into()),
            ("TEMP".into(), "temp".into()),
            ("THALA_FAKE_SCENARIO".into(), "scenario.json".into()),
            (
                "thala_fake_scenario".into(),
                "duplicate-scenario.json".into(),
            ),
        ]));

        assert!(!filtered.contains_key("PATH"));
        assert!(!filtered.contains_key("SystemRoot"));
        assert_eq!(filtered.get("TEMP").map(String::as_str), Some("temp"));
        assert_eq!(
            filtered.get("THALA_FAKE_SCENARIO").map(String::as_str),
            Some("scenario.json")
        );
    }

    #[cfg(all(windows, feature = "test-support"))]
    #[test]
    fn windows_discovery_environment_contains_minimal_job_paths_and_fake_keys() {
        let directory = tempfile::tempdir().unwrap();
        let credential_home = directory.path().join("credential-home");
        let state_dir = directory.path().join("state");
        let system_root = directory.path().join("windows");
        fs::create_dir_all(&credential_home).unwrap();
        fs::create_dir_all(&system_root).unwrap();
        let toolchain = directory.path().join("node/node.exe");
        fs::create_dir_all(toolchain.parent().unwrap()).unwrap();
        fs::write(&toolchain, b"fake").unwrap();
        let environment = build_discovery_environment(
            BTreeMap::from([
                ("PATH".into(), "poisoned-inherited-path".into()),
                (
                    "SystemRoot".into(),
                    system_root.to_string_lossy().into_owned(),
                ),
                ("THALA_FAKE_SCENARIO".into(), "scenario.json".into()),
                ("thala_fake_scenario".into(), "duplicate.json".into()),
            ]),
            &BTreeMap::from([("node".into(), toolchain.to_string_lossy().into_owned())]),
            &credential_home.to_string_lossy(),
            &state_dir.to_string_lossy(),
        )
        .unwrap();
        let path = environment.get("PATH").unwrap();
        assert!(!path.contains("poisoned-inherited-path"));
        assert!(environment.contains_key("TEMP"));
        assert_eq!(environment.get("TEMP"), environment.get("TMP"));
        assert_eq!(environment.get("HOME"), environment.get("USERPROFILE"));
        assert_eq!(
            environment.get("THALA_FAKE_SCENARIO").map(String::as_str),
            Some("scenario.json")
        );
        assert!(environment
            .get("TEMP")
            .unwrap()
            .starts_with(&state_dir.to_string_lossy().to_string()));
        assert!(environment
            .get("APPDATA")
            .unwrap()
            .starts_with(&credential_home.to_string_lossy().to_string()));
        assert!(environment
            .get("LOCALAPPDATA")
            .unwrap()
            .starts_with(&credential_home.to_string_lossy().to_string()));
        assert!(!environment.get("APPDATA").unwrap().contains('/'));
        assert!(!environment.get("LOCALAPPDATA").unwrap().contains('/'));
    }

    #[cfg(all(windows, feature = "test-support"))]
    #[test]
    fn windows_discovery_environment_preserves_machine_and_configured_keys_with_display_paths() {
        let directory = tempfile::tempdir().unwrap();
        let credential_home = directory.path().join("credential-home");
        let state_dir = directory.path().join("state");
        let system_root = directory.path().join("Windows");
        let system32 = system_root.join("System32");
        let toolchain_dir = directory.path().join("toolchain");
        let node = toolchain_dir.join("node.exe");
        fs::create_dir_all(&credential_home).unwrap();
        fs::create_dir_all(&system32).unwrap();
        fs::create_dir_all(&toolchain_dir).unwrap();
        fs::write(&node, b"fixture").unwrap();

        let machine = [
            ("SystemDrive", "machine-drive"),
            ("ProgramFiles", "machine-program-files"),
            ("ProgramFiles(x86)", "machine-program-files-x86"),
            ("ProgramW6432", "machine-program-w6432"),
            ("ProgramData", "machine-program-data"),
            ("CommonProgramFiles", "machine-common-files"),
            ("CommonProgramFiles(x86)", "machine-common-files-x86"),
            ("CommonProgramW6432", "machine-common-w6432"),
            ("AllUsersProfile", "machine-all-users-profile"),
            ("PROCESSOR_ARCHITECTURE", "machine-architecture"),
            ("NUMBER_OF_PROCESSORS", "machine-processors"),
            ("OS", "machine-os"),
        ];
        let mut inherited = machine
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>();
        inherited.insert("PATH".into(), "poisoned-inherited-path".into());
        inherited.insert(
            "SystemRoot".into(),
            system_root.to_string_lossy().into_owned(),
        );
        inherited.insert("CARGO_TARGET_DIR".into(), "configured-target-cache".into());
        let environment = build_discovery_environment(
            inherited,
            &BTreeMap::from([("node".into(), node.to_string_lossy().into_owned())]),
            &credential_home.to_string_lossy(),
            &state_dir.to_string_lossy(),
        )
        .unwrap();

        for (key, value) in machine {
            assert_eq!(environment.get(key).map(String::as_str), Some(value));
        }
        assert_eq!(
            environment.get("CARGO_TARGET_DIR").map(String::as_str),
            Some("configured-target-cache")
        );
        assert!(!environment["PATH"].contains("poisoned-inherited-path"));
        let entries = environment["PATH"].split(';').collect::<Vec<_>>();
        let expected_toolchain = crate::config::canonical_windows_path_for_display(
            &toolchain_dir.canonicalize().unwrap(),
        )
        .unwrap();
        assert_eq!(
            entries.first().copied(),
            Some(expected_toolchain.to_string_lossy().as_ref())
        );
        assert!(entries.iter().all(|entry| !entry.starts_with(r"\\?\")));
    }
}
