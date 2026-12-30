use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thala_daemon::config::{
    load_runtime_config as load_config, resolve_harness_executables, DaemonConfig,
};
use thala_daemon::platform::ProcessTreePort;
use thala_domain::digest::Digest;
use thala_domain::job::{JobIsolation, RuntimeInstanceSource};
use thala_domain::projection::{
    MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};
use thala_store::facts::{
    load_launched_jobs_awaiting_exit, load_launched_jobs_without_exit, load_runtime_instance,
};
use thala_store::write::record_runtime_instance;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrustMode {
    UidSeparated,
    SameUidOptIn,
    Observe,
}

#[derive(Debug, Clone, Copy)]
struct DaemonDeadlines {
    runtime_record_timeout: Duration,
    core_restart_window: Duration,
    core_restart_initial_backoff: Duration,
    core_restart_max_backoff: Duration,
    loop_interval: Duration,
}

impl DaemonDeadlines {
    fn production(tick_interval_ms: u64) -> Self {
        Self {
            runtime_record_timeout: Duration::from_secs(10),
            core_restart_window: Duration::from_secs(30),
            core_restart_initial_backoff: Duration::from_secs(1),
            core_restart_max_backoff: Duration::from_secs(60),
            loop_interval: Duration::from_millis(tick_interval_ms.max(10)),
        }
    }

    fn for_config(config: &DaemonConfig) -> io::Result<Self> {
        let deadlines = Self::production(config.tick_interval_ms);
        #[cfg(feature = "test-support")]
        let deadlines = {
            let mut deadlines = deadlines;
            deadlines.runtime_record_timeout = test_deadline(
                "THALA_TEST_RUNTIME_JSON_TIMEOUT_MS",
                deadlines.runtime_record_timeout,
            )?;
            deadlines.core_restart_window = test_deadline(
                "THALA_TEST_CORE_RESTART_WINDOW_MS",
                deadlines.core_restart_window,
            )?;
            deadlines.core_restart_initial_backoff = test_deadline(
                "THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS",
                deadlines.core_restart_initial_backoff,
            )?;
            deadlines.core_restart_max_backoff = test_deadline(
                "THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS",
                deadlines.core_restart_max_backoff,
            )?;
            deadlines.loop_interval = test_deadline(
                "THALA_TEST_DAEMON_TICK_INTERVAL_MS",
                deadlines.loop_interval,
            )?;
            if deadlines.core_restart_max_backoff < deadlines.core_restart_initial_backoff {
                return Err(invalid_input(
                    "test Core restart max backoff must be at least its initial backoff",
                ));
            }
            deadlines
        };
        Ok(deadlines)
    }
}

#[cfg(feature = "test-support")]
fn test_deadline(name: &str, production: Duration) -> io::Result<Duration> {
    match std::env::var(name) {
        Ok(value) => {
            let millis = value.parse::<u64>().map_err(|_| {
                invalid_input(format!(
                    "{name} must be a positive integer number of milliseconds"
                ))
            })?;
            if millis == 0 {
                return Err(invalid_input(format!("{name} must be greater than zero")));
            }
            Ok(Duration::from_millis(millis))
        }
        Err(std::env::VarError::NotPresent) => Ok(production),
        Err(error) => Err(invalid_input(format!("cannot read {name}: {error}"))),
    }
}

impl TrustMode {
    fn isolation(self) -> Option<JobIsolation> {
        match self {
            Self::UidSeparated => Some(JobIsolation::UidSeparated),
            Self::SameUidOptIn => Some(JobIsolation::SameUidOptIn),
            Self::Observe => None,
        }
    }

    fn argument(self) -> &'static str {
        match self {
            Self::UidSeparated => "uid_separated",
            Self::SameUidOptIn => "same_uid_opt_in",
            Self::Observe => "observe",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build: Option<thala_domain::ids::BuildId>,
    pid: u32,
    process_start_time: u64,
    nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_group_id: Option<u64>,
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct DaemonReady {
    #[serde(skip_serializing_if = "Option::is_none")]
    monitor_wire: Option<u32>,
    runtime_instance_id: String,
    daemon_pid: u32,
    daemon_start_unix: u64,
    monitor_endpoint: String,
    isolation: Option<JobIsolation>,
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--build-info") {
        print_build_info();
        return ExitCode::SUCCESS;
    }
    if let Err(error) = arm_crash_point_from_environment() {
        eprintln!("daemon error: {error}");
        return ExitCode::FAILURE;
    }
    #[cfg(feature = "test-support")]
    if let Some(path) = std::env::var_os("THALA_TEST_FORGE_CLOCK") {
        thala_daemon::github::set_test_forge_clock(PathBuf::from(path));
    }
    #[cfg(feature = "test-support")]
    if let Err(error) = arm_pause_from_environment() {
        eprintln!("daemon error: {error}");
        return ExitCode::FAILURE;
    }
    #[cfg(feature = "test-support")]
    if let Err(error) = thala_daemon::release::arm_pause(
        std::env::var("THALA_TEST_RELEASE_PAUSE").ok(),
        std::env::var_os("THALA_TEST_RELEASE_PAUSE_DIR").map(PathBuf::from),
    ) {
        eprintln!("daemon error: {error}");
        return ExitCode::FAILURE;
    }
    // §10.5 第 7 點：panic 只印位置與訊息字串；daemon 本體不產生 core dump、不可被附加。
    thala_daemon::judgment_provider::install_panic_hook();
    let result = match std::env::args().nth(1).as_deref() {
        Some("job-wrapper") => run_wrapper_command(),
        _ => thala_daemon::judgment_provider::harden_process().and_then(|()| run_daemon()),
    };
    let code = match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("daemon error: {error}");
            ExitCode::FAILURE
        }
    };
    thala_daemon::retention::finish_log_file();
    code
}

#[cfg(feature = "test-support")]
#[used]
static THALA_TEST_SUPPORT_BUILD_MARKER: &[u8; 24] = b"THALA_TEST_SUPPORT_BUILD";

fn print_build_info() {
    let build_flavor = if cfg!(feature = "test-support") {
        "test_support"
    } else {
        "release"
    };
    let source_tree = option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown");
    let schema_contract = serde_json::json!({
        "range": thala_daemon::release::daemon_schema_range(),
        "migration_target": thala_store::migrate::MIGRATIONS.last()
            .expect("至少需要一個正式 migration").0,
    });
    #[cfg(feature = "test-support")]
    let info = serde_json::json!({
        "build_flavor": build_flavor,
        "source_tree": source_tree,
        "schema_contract": schema_contract,
        "daemon_protocol": thala_daemon::release::DAEMON_PROTOCOL,
        "monitor_wire": thala_daemon::release::MONITOR_WIRE,
        "build_marker": std::str::from_utf8(THALA_TEST_SUPPORT_BUILD_MARKER)
            .expect("build marker is valid UTF-8"),
    });
    #[cfg(not(feature = "test-support"))]
    let info = serde_json::json!({
        "build_flavor": build_flavor,
        "source_tree": source_tree,
        "schema_contract": schema_contract,
        "daemon_protocol": thala_daemon::release::DAEMON_PROTOCOL,
        "monitor_wire": thala_daemon::release::MONITOR_WIRE,
    });
    println!("{info}");
}

fn run_wrapper_command() -> io::Result<()> {
    let args = std::env::args().skip(2).collect::<Vec<_>>();
    let mut launch = None;
    let mut config = None;
    let mut nonce = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--launch" | "--config" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| invalid_input("option value missing"))?;
                if args[index] == "--launch" {
                    launch = Some(PathBuf::from(value));
                } else {
                    config = Some(PathBuf::from(value));
                }
                index += 2;
            }
            value if value.starts_with("--thala-nonce=") => {
                nonce = Some(value.trim_start_matches("--thala-nonce=").to_owned());
                index += 1;
            }
            _ => return Err(invalid_input("unknown job-wrapper argument")),
        }
    }
    let launch = launch.ok_or_else(|| invalid_input("--launch is required"))?;
    let config_path = config.ok_or_else(|| invalid_input("--config is required"))?;
    if nonce.is_none() {
        return Err(invalid_input("--thala-nonce is required"));
    }
    let settings = load_config(config_path)?;
    let mut process_args = vec!["job-wrapper".to_owned()];
    process_args.extend(args);
    thala_daemon::wrapper::run_wrapper(launch, &settings, &process_args)?;
    Ok(())
}

fn validate_local_core_uid(config: &DaemonConfig, root: bool) -> io::Result<()> {
    if config.deployment == thala_daemon::config::DeploymentKind::Local
        && root
        && !config.persona_uids.is_empty()
        && config.core_uid.is_none()
    {
        return Err(invalid_data(
            "Local 部署以 root 執行且設定 persona_uids 時必須設定 core_uid",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn needs_startup_uid_exclusivity(config: &DaemonConfig, root: bool) -> bool {
    config.deployment == thala_daemon::config::DeploymentKind::Local
        && config.seeds_builtin_release()
        && root
        && config.core_uid.is_some()
        && !config.persona_uids.is_empty()
}

#[cfg(target_os = "linux")]
fn startup_uid_exclusivity_result(
    result: io::Result<thala_daemon::deployment::ExclusivityVerdict>,
) -> Result<(), (thala_domain::projection::DoctorEntry, io::Error)> {
    use thala_daemon::deployment::{ExclusivityVerdict, InventorySourceKind};
    let source_name = |source| match source {
        InventorySourceKind::Nss => "帳號",
        InventorySourceKind::InstallRecords => "安裝紀錄",
        InventorySourceKind::Containers => "容器對映",
        InventorySourceKind::Processes => "程序",
        InventorySourceKind::FileOwners => "擁有根目錄",
    };
    let mut details = Vec::new();
    match result {
        Ok(ExclusivityVerdict::Exclusive) => return Ok(()),
        Ok(verdict) => {
            let (collisions, unproven) = match verdict {
                ExclusivityVerdict::Collision {
                    collisions,
                    unproven,
                } => (collisions, unproven),
                ExclusivityVerdict::Unproven { unproven } => (Vec::new(), unproven),
                ExclusivityVerdict::Exclusive => unreachable!(),
            };
            for source in [
                InventorySourceKind::Nss,
                InventorySourceKind::InstallRecords,
                InventorySourceKind::Containers,
                InventorySourceKind::Processes,
                InventorySourceKind::FileOwners,
            ] {
                let labels: Vec<_> = collisions
                    .iter()
                    .filter(|item| item.source == source)
                    .take(5)
                    .map(|item| item.resource.label.as_str())
                    .collect();
                if !labels.is_empty() {
                    details.push(format!(
                        "{}碰撞：{}",
                        source_name(source),
                        labels.join("、")
                    ));
                }
            }
            for item in unproven {
                details.push(format!(
                    "{}未證明：{:?}",
                    source_name(item.source),
                    item.reason
                ));
            }
        }
        Err(error) => details.push(format!("設定錯誤：{error}")),
    }
    let detail = format!("UID 專屬性：{}", details.join("；"));
    let error = io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{detail}；須改用同 UID 設定並由非 root 帳號啟動"),
    );
    let entry = thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::UidSeparationUnavailable,
        claim: None,
        job: None,
        detail,
    };
    Err((entry, error))
}

fn run_daemon() -> io::Result<()> {
    let config_path = config_path_from_args()?;
    let mut config = load_config(&config_path)?;
    config.watch_repos(&config_path)?;
    config.run_dir = std::env::var_os("THALA_RUN_DIR");
    #[cfg(unix)]
    let root = thala_daemon::platform::unix::is_root();
    #[cfg(not(unix))]
    let root = false;
    validate_local_core_uid(&config, root)?;
    if let Some(log_file) = log_file_from_args() {
        thala_daemon::retention::install_log_file(&log_file, config.log_file_max_bytes)?;
    }
    config.paths.monitor_endpoint = normalize_monitor_endpoint(
        &config.paths.state_dir,
        &config.paths.monitor_endpoint,
        cfg!(windows),
    );
    let environment = process_environment();
    let executables = resolve_harness_executables(&config.harness_tables, &environment)?;
    let mut config = DaemonConfig {
        harness_executables: executables,
        ..config
    };
    let runtime_instance_id_present =
        std::env::var_os("THALA_RUNTIME_INSTANCE_ID").is_some_and(|value| !value.is_empty());
    let mut startup_doctor_entries = Vec::new();
    #[cfg(all(target_os = "linux", feature = "test-support"))]
    let docker_probe_targets = if config.deployment == thala_daemon::config::DeploymentKind::Local
        && config.seeds_builtin_release()
    {
        std::env::var_os("THALA_TEST_DOCKER_PROBE_TARGETS")
    } else {
        None
    };
    if let Err(error) = thala_daemon::container::preflight(
        &config,
        runtime_instance_id_present,
        #[cfg(all(target_os = "linux", feature = "test-support"))]
        docker_probe_targets,
    ) {
        startup_doctor_entries.push(thala_domain::projection::DoctorEntry {
            kind: thala_domain::projection::DoctorKind::UidSeparationUnavailable,
            claim: None,
            job: None,
            detail: format!("container preflight failed: {error}"),
        });
        let state = Path::new(&config.paths.state_dir);
        // Preflight precedes volume initialization. Report into an existing safe state
        // directory, without creating a missing container mount or following a symlink.
        if (config.deployment != thala_daemon::config::DeploymentKind::Container
            || fs::symlink_metadata(state).is_ok_and(|metadata| metadata.file_type().is_dir()))
            && ensure_state_directory(state).is_ok()
        {
            if let Err(write_error) = write_daemon_doctor(
                &config.paths.state_dir,
                startup_doctor_entries,
                thala_daemon::container::doctor_entry(),
            ) {
                eprintln!("container preflight doctor write failed: {write_error}");
            }
        }
        return Err(error);
    }
    #[cfg(target_os = "linux")]
    if needs_startup_uid_exclusivity(&config, root) {
        let result =
            thala_daemon::deployment::inventory::judge_configured_startup(&config, &config_path);
        if let Err((entry, error)) = startup_uid_exclusivity_result(result) {
            startup_doctor_entries.push(entry);
            if ensure_state_directory(Path::new(&config.paths.state_dir)).is_ok() {
                if let Err(write_error) = write_daemon_doctor(
                    &config.paths.state_dir,
                    startup_doctor_entries,
                    thala_daemon::container::doctor_entry(),
                ) {
                    eprintln!("UID 專屬性 doctor 寫入失敗：{write_error}");
                }
            }
            return Err(error);
        }
    }
    let deadlines = DaemonDeadlines::for_config(&config)?;

    // The M1-M3 daemon singleton lock is the first persistent lock: reject a second daemon before
    // it can enter startup classification. Volume identity deliberately ignores this and the
    // daemon's other runtime files while checking whether an unmarked volume has content.
    #[cfg(target_os = "linux")]
    thala_daemon::layout::prepare_local_state_directory(&config)?;
    ensure_state_directory(Path::new(&config.paths.state_dir))?;
    let _lock = acquire_daemon_lock(Path::new(&config.paths.state_dir))?;
    let _identity_locks = thala_daemon::volume::acquire_identity_locks(&config)?;
    let volume_verdict = thala_daemon::volume::check_identity(&config).inspect_err(|error| {
        let entry = thala_domain::projection::DoctorEntry {
            kind: thala_domain::projection::DoctorKind::UidSeparationUnavailable,
            claim: None,
            job: None,
            detail: format!("volume identity check failed: {error}"),
        };
        if let Err(write_error) = write_daemon_doctor(&config.paths.state_dir, [entry], None) {
            eprintln!("volume identity doctor write failed: {write_error}");
        }
    })?;
    thala_daemon::layout::ensure_missing(&config)?;
    let _runtime_lock = acquire_runtime_lock(Path::new(&config.paths.runtime_root))?;
    let ready_cleanup_path = Path::new(&config.paths.state_dir).join("daemon-ready.json");
    #[cfg(unix)]
    thala_daemon::platform::unix::install_daemon_shutdown_handlers(&ready_cleanup_path)?;
    #[cfg(windows)]
    thala_daemon::platform::windows::install_daemon_shutdown_handler(&ready_cleanup_path)?;
    let (trust_mode, isolation_ready) = trust_mode(&config)?;
    if trust_mode == TrustMode::Observe {
        eprintln!("{} warn 多 UID 未啟用，未派工", unix_now());
    }
    let allow_missing_database = matches!(
        &volume_verdict,
        thala_domain::release::VolumeSetVerdict::FreshInit
            | thala_domain::release::VolumeSetVerdict::ResumeInit { .. }
    );
    check_database_ownership(&config, trust_mode, allow_missing_database)?;
    let local_core_executable = if !config.seeds_builtin_release() {
        Some(
            std::env::current_exe()?
                .parent()
                .ok_or_else(|| invalid_data("daemon executable has no parent"))?
                .join("thala-core"),
        )
    } else {
        None
    };
    thala_daemon::db::open_or_init(
        &config,
        &config_path,
        &volume_verdict,
        local_core_executable.as_deref(),
        &environment,
    )?;
    check_database_ownership(&config, trust_mode, false)?;
    let schema_range = thala_daemon::release::daemon_schema_range();
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &schema_range,
        true,
    )
    .map_err(store_io)?;
    ensure_db_sidecar_ownership(&config, trust_mode)?;
    thala_daemon::release::startup(&config, &connection)?;
    thala_daemon::cred::sync_config(&config)?;
    thala_daemon::discovery::clear_stale_temporary_homes(Path::new(&config.paths.job_tmp_root))?;
    startup_doctor_entries.extend(thala_daemon::uid_lease::reconcile(&connection, &config)?);
    thala_daemon::gates::load(&connection)?;
    let (instance_source, epoch) = runtime_epoch()?;
    let previous = load_runtime_instance(&connection).map_err(store_io)?;
    let mut runtime_instance = previous.clone();
    let mut launch_enabled = isolation_ready;
    let mut isolated_orphans = Vec::new();
    if previous.as_ref().map_or(true, |record| {
        record.source != instance_source || record.epoch != epoch
    }) {
        if previous.is_some()
            && !old_instance_jobs_exited(&config, &connection, &epoch, &mut startup_doctor_entries)?
        {
            launch_enabled = false;
            eprintln!(
                "{} warn 舊 runtime process 尚未確認結束，保留原 runtime instance",
                unix_now()
            );
        } else {
            runtime_instance = Some(
                record_runtime_instance(&connection, instance_source, &epoch, unix_now())
                    .map_err(store_io)?,
            );
        }
    }
    let mut runtime_instance =
        runtime_instance.ok_or_else(|| invalid_data("runtime instance is unavailable"))?;
    let epoch_gate_closed =
        runtime_instance.source != instance_source || runtime_instance.epoch != epoch;

    startup_doctor_entries.extend(thala_daemon::worktree::worktree_reconcile(
        &config,
        &connection,
        unix_now(),
    ));

    rediscover_uncollected_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        epoch_gate_closed,
        &mut startup_doctor_entries,
    )?;
    rediscover_orphan_runtime_directories(
        &config,
        &connection,
        &mut isolated_orphans,
        &mut startup_doctor_entries,
    )?;
    #[cfg(unix)]
    let startup_process_tree =
        thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
    #[cfg(windows)]
    let startup_process_tree =
        thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &mut startup_doctor_entries,
        &startup_process_tree,
    )?;
    // Queue WP5 before the monitor; its I/O and store waits stay off the launch loop.
    let mut periodic_discovery = PeriodicDiscovery::start(&config)?;
    let mut discovery_doctor = Vec::new();
    startup_doctor_entries.extend(thala_daemon::github::doctor_entries(
        &connection,
        &config,
        unix_now(),
    ));
    if let Some(entry) = config.same_uid_doctor_entry(trust_mode.isolation()) {
        startup_doctor_entries.push(entry);
    }
    if let Some(entry) = config.concurrency_limits_doctor_entry() {
        startup_doctor_entries.push(entry);
    }
    startup_doctor_entries.extend(thala_daemon::tier_set::tier_set_doctor_entry(
        &connection,
        &config,
    )?);
    startup_doctor_entries.extend(thala_daemon::tier_set::authorization_tier_gap_entries(
        &connection,
        &config,
    )?);
    // ISO-5：重啟後第一次整檔覆寫就帶入 store 推導的隔離條目（含未裁決事故），
    // 不必等到 git effects 開放的第一輪才重建。
    #[cfg(unix)]
    merge_store_doctor_entries(
        &mut startup_doctor_entries,
        thala_daemon::isolation_run::store_derived_doctor_entries(&connection),
    );
    write_daemon_doctor(
        &config.paths.state_dir,
        startup_doctor_entries,
        thala_daemon::container::doctor_entry(),
    )?;

    let (previous_discoveries, _) =
        thala_store::facts::load_runtime_agent_observations(&connection).map_err(store_io)?;
    let mut discovery_records = previous_discoveries
        .into_iter()
        .map(|record| (record.harness, record))
        .collect::<BTreeMap<_, _>>();
    let mut wrapper_children = Vec::new();

    // M5 WP14-29：shadow worker、judgment 代理與 JEV 金鑰物化全在 root daemon；失敗只記 doctor。
    let judgment_proxy_binary = std::env::current_exe()?
        .parent()
        .ok_or_else(|| invalid_data("daemon executable has no parent"))?
        .join(thala_daemon::judgment_provider::PROXY_BINARY);
    let judgment_runtime = match thala_daemon::judgment_provider::JudgmentRuntimeReceipt::start(
        &config,
        &environment,
        &judgment_proxy_binary,
    ) {
        Ok(runtime) => Some(runtime),
        Err(error) => {
            eprintln!(
                "{} warn judgment runtime 無法啟動：{:?}",
                unix_now(),
                error.kind()
            );
            None
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    let monitor_config = config.clone();
    let monitor_stop = Arc::clone(&stop);
    let mut monitor = Some(
        thread::Builder::new()
            .name("thala-monitor".to_owned())
            .spawn(move || {
                thala_daemon::monitor::m4::api_budget::configure(&monitor_config);
                thala_daemon::monitor::server::serve(
                    &monitor_config.paths.monitor_endpoint,
                    &monitor_config.paths.state_db,
                    &monitor_config.paths.state_dir,
                    &monitor_config.paths.runtime_root,
                    monitor_config.core_uid,
                    monitor_stop,
                )
            })?,
    );
    wait_for_monitor(&config.paths.monitor_endpoint, &mut monitor)?;

    #[cfg(unix)]
    let mut consumer_monitor = if let Some(consumer) = &config.monitor_consumer {
        let consumer_config = config.clone();
        let consumer_stop = Arc::clone(&stop);
        let consumer_record = consumer.clone();
        let mut handle = Some(
            thread::Builder::new()
                .name("thala-monitor-consumer".to_owned())
                .spawn(move || {
                    thala_daemon::monitor::unix::serve_consumer(
                        &consumer_record.endpoint,
                        &consumer_config.paths.state_db,
                        &consumer_config.paths.state_dir,
                        &consumer_config.paths.runtime_root,
                        consumer_config.core_uid,
                        consumer_record.gid,
                        consumer_stop,
                    )
                })?,
        );
        if let Err(error) = wait_for_monitor(&consumer.endpoint, &mut handle) {
            stop.store(true, Ordering::Release);
            if let Some(handle) = handle {
                let _ = handle.join();
            }
            if let Some(handle) = monitor.take() {
                let _ = handle.join();
            }
            return Err(error);
        }
        handle
    } else {
        None
    };

    let mut core_lock_observation = None;
    let mut core = if thala_daemon::release::owns_core(&connection)? {
        None
    } else {
        ensure_core(
            &config,
            &config_path,
            trust_mode,
            &runtime_instance.runtime_instance_id,
            &mut core_lock_observation,
        )?
    };
    let ready = DaemonReady {
        monitor_wire: (config.deployment == thala_daemon::config::DeploymentKind::Container)
            .then_some(thala_daemon::release::MONITOR_WIRE),
        runtime_instance_id: runtime_instance.runtime_instance_id.clone(),
        daemon_pid: std::process::id(),
        daemon_start_unix: unix_now(),
        monitor_endpoint: config.paths.monitor_endpoint.clone(),
        isolation: trust_mode.isolation(),
    };
    let mut ready = thala_daemon::repo_reload::RepoReportRecord {
        status: ready,
        repo_config: config.applied_repos(),
    };
    let ready_path = write_daemon_ready(&config.paths.state_dir, &ready)?;
    thala_daemon::monitor::client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::RuntimeStatus,
        },
    )
    .and_then(|reply| match reply {
        MonitorReply::RuntimeStatus(status)
            if status.runtime_instance_id.as_deref()
                == Some(ready.status.runtime_instance_id.as_str()) =>
        {
            Ok(())
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "monitor ready-file round trip failed",
        )),
    })?;

    let mut fast_death_count = 0_u32;
    let mut core_started_at = core.as_ref().map(|_| std::time::Instant::now());
    let mut core_restarts_exhausted = false;
    let mut next_core_restart_at = None;
    let mut owned_connection = Some(connection);
    let mut repo_report_pending = false;
    loop {
        if shutdown_requested() {
            break;
        }
        if monitor
            .as_ref()
            .is_some_and(thread::JoinHandle::is_finished)
        {
            break;
        }
        if config.reload_repos() {
            if let Some(runtime) = &judgment_runtime {
                runtime.reload_repos(&config, &environment);
            }
            ready.repo_config = config.applied_repos();
            repo_report_pending = true;
        }
        if repo_report_pending {
            // 更新回報失敗仍須照常收取 job。CLI 會看到「待載入」，下輪重試。
            repo_report_pending =
                thala_daemon::envelope_io::write_json_atomic(&ready_path, &ready).is_err();
        }
        let mut runtime_doctor_entries = owned_connection
            .as_ref()
            .map(|connection| thala_daemon::schedule::tick_runtime(connection, &config))
            .unwrap_or_default();
        if !thala_daemon::storage_fault::writes_allowed(&config) {
            thread::sleep(deadlines.loop_interval);
            continue;
        }
        let tick = (|| -> io::Result<()> {
            let release_owns_core = thala_daemon::release::tick(
                &config,
                &config_path,
                &mut owned_connection,
                &mut core,
                trust_mode.argument(),
                &ready.status.runtime_instance_id,
            )?;
            let connection = owned_connection
                .as_ref()
                .ok_or_else(|| invalid_data("daemon maintenance connection missing"))?;
            if !thala_daemon::gates::git_effects_open(connection)? {
                return Ok(());
            }
            let mut doctor_entries = std::mem::take(&mut runtime_doctor_entries);
            if let Some((records, doctor)) = periodic_discovery.poll()? {
                discovery_records = records;
                discovery_doctor = doctor;
            }
            doctor_entries.extend(discovery_doctor.iter().cloned());
            doctor_entries.extend(thala_daemon::release::doctor_entry(connection)?);
            let (observed_source, observed_epoch) = runtime_epoch()?;
            if runtime_instance.source != observed_source
                || runtime_instance.epoch != observed_epoch
            {
                launch_enabled = false;
                if old_instance_jobs_exited(
                    &config,
                    connection,
                    &observed_epoch,
                    &mut doctor_entries,
                )? {
                    runtime_instance = record_runtime_instance(
                        connection,
                        observed_source,
                        &observed_epoch,
                        unix_now(),
                    )
                    .map_err(store_io)?;
                    ready.status.runtime_instance_id = runtime_instance.runtime_instance_id.clone();
                    thala_daemon::envelope_io::write_json_atomic(&ready_path, &ready)?;
                    launch_enabled = isolation_ready;
                }
            } else if !launch_enabled && isolation_ready {
                launch_enabled = true;
            }
            let epoch_gate_closed = runtime_instance.source != observed_source
                || runtime_instance.epoch != observed_epoch;
            doctor_entries.extend(thala_daemon::worktree::worktree_reconcile(
                &config,
                connection,
                unix_now(),
            ));
            rediscover_uncollected_jobs(
                &config,
                connection,
                &runtime_instance.runtime_instance_id,
                epoch_gate_closed,
                &mut doctor_entries,
            )?;
            rediscover_orphan_runtime_directories(
                &config,
                connection,
                &mut isolated_orphans,
                &mut doctor_entries,
            )?;
            #[cfg(unix)]
            let process_tree =
                thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
            #[cfg(windows)]
            let process_tree =
                thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
            thala_daemon::launch::rediscover_ready_jobs(
                &config,
                connection,
                &runtime_instance.runtime_instance_id,
                &mut doctor_entries,
                &process_tree,
            )?;
            reap_wrapper_children(&mut wrapper_children)?;
            if let Some(child) = core.as_mut().filter(|_| !release_owns_core) {
                if child.try_wait()?.is_some() {
                    core = None;
                    let exited_at = std::time::Instant::now();
                    let lifetime = core_started_at
                        .take()
                        .map_or(Duration::ZERO, |started| exited_at.duration_since(started));
                    if lifetime >= deadlines.core_restart_window {
                        fast_death_count = 0;
                    } else {
                        fast_death_count = fast_death_count.saturating_add(1);
                    }
                    if fast_death_count >= 10 {
                        core_restarts_exhausted = true;
                        next_core_restart_at = None;
                        eprintln!("{} error CoreRestartsExhausted", unix_now());
                    } else {
                        let multiplier = 1_u32 << fast_death_count.saturating_sub(1).min(6);
                        let delay = deadlines
                            .core_restart_initial_backoff
                            .saturating_mul(multiplier)
                            .min(deadlines.core_restart_max_backoff);
                        next_core_restart_at = Some(exited_at + delay);
                    }
                }
            }
            if core.is_some() {
                reconcile_core_identity(&config, trust_mode, &mut core_lock_observation)?;
            }
            if core.is_none()
                && !release_owns_core
                && !core_restarts_exhausted
                && next_core_restart_at
                    .map_or(true, |restart_at| std::time::Instant::now() >= restart_at)
            {
                core = ensure_core(
                    &config,
                    &config_path,
                    trust_mode,
                    &ready.status.runtime_instance_id,
                    &mut core_lock_observation,
                )?;
                core_started_at = core.as_ref().map(|_| std::time::Instant::now());
                if core.is_some() {
                    next_core_restart_at = None;
                }
            }
            if core_restarts_exhausted {
                doctor_entries.push(thala_domain::projection::DoctorEntry {
                    kind: thala_domain::projection::DoctorKind::CoreRestartsExhausted,
                    claim: None,
                    job: None,
                    detail: "Core exceeded the restart limit".to_owned(),
                });
            }
            if !launch_enabled {
                // The old runtime identity remains authoritative while the epoch gate is closed.
            } else if let Some(isolation) = trust_mode.isolation() {
                let refresh = thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
                    &config,
                    connection,
                    &runtime_instance.runtime_instance_id,
                    Some(isolation),
                    &discovery_records,
                    &mut doctor_entries,
                    &mut wrapper_children,
                    &process_tree,
                    deadlines.runtime_record_timeout,
                )?;
                periodic_discovery.request(refresh);
            }
            #[cfg(unix)]
            merge_store_doctor_entries(
                &mut doctor_entries,
                thala_daemon::isolation_run::store_derived_doctor_entries(connection),
            );
            doctor_entries.extend(thala_daemon::disk::doctor_entries());
            doctor_entries.extend(thala_daemon::github::doctor_entries(
                connection,
                &config,
                unix_now(),
            ));
            if let Some(entry) = config.same_uid_doctor_entry(trust_mode.isolation()) {
                doctor_entries.push(entry);
            }
            if let Some(entry) = config.concurrency_limits_doctor_entry() {
                doctor_entries.push(entry);
            }
            doctor_entries.extend(thala_daemon::tier_set::tier_set_doctor_entry(
                connection, &config,
            )?);
            doctor_entries.extend(thala_daemon::tier_set::authorization_tier_gap_entries(
                connection, &config,
            )?);
            doctor_entries.extend(
                thala_daemon::core_loop::m5_child_claims::doctor_entries(connection, unix_now())
                    .map_err(io::Error::other)?,
            );
            if let Some(runtime) = judgment_runtime.as_ref() {
                doctor_entries.extend(runtime.doctor_entries());
            }
            write_daemon_doctor(
                &config.paths.state_dir,
                doctor_entries,
                thala_daemon::container::doctor_entry(),
            )?;
            Ok(())
        })();
        thala_daemon::storage_fault::daemon_result(tick, &config)?;
        thread::sleep(deadlines.loop_interval);
    }

    #[cfg(feature = "test-support")]
    wait_for_test_main_shutdown_barrier()?;
    stop.store(true, Ordering::Release);
    if let Some(runtime) = judgment_runtime {
        runtime.shutdown();
    }
    let _ = fs::remove_file(&ready_path);
    notify_core_shutdown(&config, trust_mode, core.as_mut(), deadlines.loop_interval)?;
    if let Some(child) = core.as_mut() {
        let _ = child.wait();
    }
    if let Some(monitor) = monitor {
        monitor
            .join()
            .map_err(|_| io::Error::other("monitor thread panicked"))??;
    }
    #[cfg(unix)]
    if let Some(consumer) = consumer_monitor.take() {
        consumer
            .join()
            .map_err(|_| io::Error::other("consumer monitor thread panicked"))??;
    }
    Ok(())
}

fn shutdown_requested() -> bool {
    #[cfg(unix)]
    {
        thala_daemon::platform::unix::shutdown_requested()
    }
    #[cfg(windows)]
    {
        thala_daemon::platform::windows::shutdown_requested()
    }
}

#[cfg(feature = "test-support")]
fn wait_for_test_main_shutdown_barrier() -> io::Result<()> {
    let Some(release_path) = std::env::var_os("THALA_TEST_HOLD_MAIN_SHUTDOWN") else {
        return Ok(());
    };
    if let Some(marker) = std::env::var_os("THALA_TEST_MAIN_SHUTDOWN_MARKER") {
        fs::write(marker, b"entered")?;
    }
    let release_path = PathBuf::from(release_path);
    while !release_path.exists() {
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Linux shutdown (m3-wp7-r6-rulings, applied by m3-wp7-r11-rulings (c)): the Core is signalled once
/// its identity is known, and shutdown returns only after core.lock is released. A Core that holds
/// the lock without a readable identity is retried on every poll; a second signal still exits at once
/// through the handler installed by `install_daemon_shutdown_handlers`.
#[cfg(unix)]
fn notify_core_shutdown(
    config: &DaemonConfig,
    trust: TrustMode,
    core: Option<&mut std::process::Child>,
    poll: Duration,
) -> io::Result<()> {
    let runtime_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let mut signalled = None;
    if let Some(child) = core {
        thala_daemon::platform::unix::send_sigterm(child.id())?;
        signalled = Some(child.id());
    }
    let mut announced = false;
    loop {
        if probe_core_lock(open_core_lock_file(config, trust)?)? {
            return Ok(());
        }
        if !announced {
            eprintln!(
                "{} info Core lock held at shutdown; waiting for the Core to release it",
                unix_now()
            );
            announced = true;
        }
        if let Ok(identity) = read_process_identity(&runtime_path) {
            if process_identity_alive(&identity) && signalled != Some(identity.pid) {
                thala_daemon::platform::unix::send_sigterm(identity.pid)?;
                signalled = Some(identity.pid);
            }
        }
        thread::sleep(poll);
    }
}

#[cfg(windows)]
fn notify_core_shutdown(
    config: &DaemonConfig,
    _trust: TrustMode,
    core: Option<&mut std::process::Child>,
    _poll: Duration,
) -> io::Result<()> {
    let _ = core;
    thala_daemon::platform::windows::write_core_stop_flag(Path::new(&config.paths.state_dir))
}

#[cfg(unix)]
fn ensure_state_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    match fs::symlink_metadata(path) {
        Ok(metadata) => validate_state_directory(path, &metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(path)?;
            let metadata = fs::symlink_metadata(path)?;
            validate_state_directory(path, &metadata)
        }
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn validate_state_directory(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if !metadata.file_type().is_dir() {
        return Err(permission_denied(format!(
            "state directory {} is not a real directory",
            path.display()
        )));
    }
    let mode = metadata.permissions().mode() & 0o7777;
    if mode & 0o077 != 0 {
        return Err(permission_denied(format!(
            "state directory {} has permissions {mode:04o}; group and other bits must be zero",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_state_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

fn write_daemon_ready(state_dir: &str, ready: &impl Serialize) -> io::Result<PathBuf> {
    let path = Path::new(state_dir).join("daemon-ready.json");
    thala_daemon::envelope_io::write_json_atomic(&path, ready)?;
    Ok(path)
}

/// store 已依整筆內容去重，只需比對本輪原有的條目，保留原有重複項與兩批的順序。
#[cfg(unix)]
fn merge_store_doctor_entries(
    entries: &mut Vec<thala_domain::projection::DoctorEntry>,
    mut derived: Vec<thala_domain::projection::DoctorEntry>,
) {
    if entries.is_empty() {
        *entries = derived;
    } else if !derived.is_empty() {
        let existing: BTreeSet<_> = entries.iter().collect();
        derived.retain(|entry| !existing.contains(entry));
        entries.append(&mut derived);
    }
}

fn write_daemon_doctor(
    state_dir: &str,
    entries: impl Into<Vec<thala_domain::projection::DoctorEntry>>,
    container_entry: Option<thala_domain::projection::DoctorEntry>,
) -> io::Result<()> {
    let mut output = entries.into();
    output.extend(container_entry);
    thala_daemon::envelope_io::write_doctor_entries(Path::new(state_dir), &output)
}

/// The launch loop exchanges only in-memory messages with WP5. Credential synchronization,
/// discovery completion persistence and freshness writes can wait on I/O or SQLite without
/// delaying unrelated launches, monitor service or shutdown. Each channel holds at most one
/// message; requests are retained until accepted and updates are retried with the latest state.
struct PeriodicDiscovery {
    requests: std::sync::mpsc::SyncSender<BTreeSet<thala_domain::agent::HarnessKind>>,
    updates: std::sync::mpsc::Receiver<io::Result<DiscoveryUpdate>>,
    requested: BTreeSet<thala_domain::agent::HarnessKind>,
    _worker: thread::JoinHandle<()>,
}

type DiscoveryUpdate = (
    BTreeMap<thala_domain::agent::HarnessKind, thala_domain::agent::DiscoveryRecord>,
    Vec<thala_domain::projection::DoctorEntry>,
);

impl PeriodicDiscovery {
    fn start(config: &DaemonConfig) -> io::Result<Self> {
        let (requests, requested) = std::sync::mpsc::sync_channel(1);
        let (updates, completed) = std::sync::mpsc::sync_channel(1);
        let config = config.clone();
        let worker = thread::Builder::new()
            .name("thala-periodic-discovery".into())
            .spawn(move || {
                if let Err(error) = run_periodic_discovery(config, requested, &updates) {
                    let _ = updates.send(Err(error));
                }
            })?;
        Ok(Self {
            requests,
            updates: completed,
            requested: BTreeSet::new(),
            _worker: worker,
        })
    }

    fn request(&mut self, harnesses: impl IntoIterator<Item = thala_domain::agent::HarnessKind>) {
        self.requested.extend(harnesses);
        self.flush_requests();
    }

    fn flush_requests(&mut self) {
        if self.requested.is_empty() {
            return;
        }
        if let Err(std::sync::mpsc::TrySendError::Full(requested)) =
            self.requests.try_send(std::mem::take(&mut self.requested))
        {
            self.requested = requested;
        }
    }

    fn poll(&mut self) -> io::Result<Option<DiscoveryUpdate>> {
        self.flush_requests();
        match self.updates.try_recv() {
            Ok(update) => update.map(Some),
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("periodic discovery worker stopped"))
            }
        }
    }
}

fn run_periodic_discovery(
    config: DaemonConfig,
    requests: std::sync::mpsc::Receiver<BTreeSet<thala_domain::agent::HarnessKind>>,
    updates: &std::sync::mpsc::SyncSender<io::Result<DiscoveryUpdate>>,
) -> io::Result<()> {
    let mut records = BTreeMap::new();
    let mut initialized = false;
    let mut receivers = Vec::new();
    let mut completed = VecDeque::new();
    let mut pending = BTreeSet::new();
    let mut errors = BTreeMap::new();
    let mut refusal = None;
    let mut due = config
        .harness_tables
        .iter()
        .map(|table| table.harness)
        .collect::<BTreeSet<_>>();
    let mut retry_delay = Duration::from_millis(250);
    let mut owned_start: Option<u64> = None;
    let mut pass_pending = BTreeSet::new();
    let mut pass_errors = BTreeMap::new();
    loop {
        let result = (|| -> io::Result<()> {
            let database = Path::new(&config.paths.state_db);
            // Register before opening SQLite; declaration order closes the connection before
            // reporting the worker drained. Maintenance is a pause, not a persistence failure.
            let _registration = match thala_daemon::release::register_connection(database) {
                Ok(registration) => registration,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            };
            let connection = thala_store::connection::open_checked(
                database,
                &thala_daemon::cli::current_schema_range(),
                true,
            )
            .map_err(store_io)?;
            #[cfg(feature = "test-support")]
            thala_daemon::release::pause_worker_connection()?;
            if thala_daemon::release::maintenance_requested(database) {
                return Ok(());
            }
            if !initialized {
                let (previous, _) =
                    thala_store::facts::load_runtime_agent_observations(&connection)
                        .map_err(store_io)?;
                records.extend(previous.into_iter().map(|record| (record.harness, record)));
                initialized = true;
            }
            let starting_pass = pass_pending.is_empty() && (!pending.is_empty() || !due.is_empty());
            if starting_pass {
                let started = unix_now();
                if !pending.is_empty() {
                    thala_store::write::begin_refresh_freshness(
                        &connection,
                        thala_domain::release::RefreshKind::AgentDiscovery,
                        started,
                        false,
                    )
                    .map_err(store_io)?;
                    owned_start = Some(started);
                }
            }
            if owned_start.is_none() && pending.is_empty() && !due.is_empty() {
                let started = unix_now();
                if thala_store::write::begin_refresh_freshness(
                    &connection,
                    thala_domain::release::RefreshKind::AgentDiscovery,
                    started,
                    false,
                )
                .map_err(store_io)?
                .is_some()
                {
                    owned_start = Some(started);
                }
            }
            if starting_pass {
                pass_errors.clone_from(&errors);
                pass_pending.extend(pending.iter().copied());
                pass_pending.extend(due.iter().copied());
            }
            while let Some(harness) = due.pop_first() {
                if thala_daemon::release::maintenance_requested(database) {
                    due.insert(harness);
                    return Ok(());
                }
                if pending.contains(&harness) {
                    continue;
                }
                let Some(table) = config
                    .harness_tables
                    .iter()
                    .find(|table| table.harness == harness)
                else {
                    continue;
                };
                match queue_daemon_discovery(&config, vec![table.clone()]) {
                    Ok(receiver) => {
                        thala_daemon::schedule::discovery_queued(harness);
                        pending.insert(harness);
                        receivers.push(receiver);
                        refusal = None;
                    }
                    Err(detail) => {
                        refusal = Some(discovery_unavailable_entry(&detail));
                        if thala_daemon::release::maintenance_requested(database) {
                            due.insert(harness);
                            return Ok(());
                        }
                        if let Err(error) = record_agent_discovery_error(&connection, &detail) {
                            due.insert(harness);
                            return Err(error);
                        }
                    }
                }
            }
            if thala_daemon::release::maintenance_requested(database) {
                return Ok(());
            }
            let persisted = drain_discovery_pass(
                &mut receivers,
                &mut completed,
                &mut pending,
                &mut records,
                &mut errors,
                &connection,
                &config,
                owned_start,
                Some((&mut pass_pending, &mut pass_errors)),
            );
            if pass_pending.is_empty() {
                owned_start = None;
            }
            if thala_daemon::release::maintenance_requested(database) {
                return persisted;
            }
            let pending_before_tick = pending.clone();
            let tick_unix = unix_now();
            due.extend(thala_daemon::schedule::tick(
                &connection,
                &config,
                tick_unix,
                &pending,
            ));
            if pending_before_tick.is_empty() {
                use rusqlite::OptionalExtension;
                let pass_stamp: Option<(i64, Option<String>)> = connection
                    .query_row(
                        "SELECT last_started_unix, last_error FROM refresh_freshness
                         WHERE kind = 'agent_discovery'",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()
                    .map_err(store_io)?;
                if let Some((started, error)) = pass_stamp {
                    if error.as_deref() == Some("agent discovery running")
                        && u64::try_from(started).ok() == Some(tick_unix)
                    {
                        owned_start = Some(tick_unix);
                    }
                }
            }
            persisted
        })();
        let mut doctor = Vec::new();
        let failed = result.is_err();
        if let Err(error) = result {
            eprintln!("periodic discovery deferred; retrying after {retry_delay:?}: {error}");
            doctor.push(discovery_unavailable_entry(&format!(
                "periodic discovery persistence deferred: {error}"
            )));
        }
        for table in &config.harness_tables {
            for file in
                thala_daemon::cred::missing_config_source_files(&config, &table.credential_files)
            {
                doctor.push(thala_domain::projection::DoctorEntry {
                    kind: thala_domain::projection::DoctorKind::CredentialSourceMissing,
                    claim: None,
                    job: None,
                    detail: format!(
                        "credential source file is missing for {}: {file}",
                        harness_name(table.harness)
                    ),
                });
            }
        }
        for record in records.values() {
            if let Some(detail) = thala_daemon::discovery::command_diagnostics(record) {
                doctor.push(discovery_unavailable_entry(&detail));
            }
        }
        for error in errors.values() {
            doctor.push(discovery_unavailable_entry(error));
        }
        if !thala_daemon::skills::skill_generation_complete(Path::new(&config.paths.skills_root)) {
            doctor.push(thala_domain::projection::DoctorEntry {
                kind: thala_domain::projection::DoctorKind::SkillGenerationIncomplete,
                claim: None,
                job: None,
                detail: "current skill generation has no valid complete marker".into(),
            });
        }
        doctor.extend(refusal.iter().cloned());
        if matches!(
            updates.try_send(Ok((records.clone(), doctor))),
            Err(std::sync::mpsc::TrySendError::Disconnected(_))
        ) {
            return Ok(());
        }
        let delay = if failed {
            let delay = retry_delay;
            retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
            delay
        } else {
            retry_delay = Duration::from_millis(250);
            Duration::from_millis(config.tick_interval_ms.max(50))
        };
        let next_attempt = std::time::Instant::now() + delay;
        loop {
            match requests
                .recv_timeout(next_attempt.saturating_duration_since(std::time::Instant::now()))
            {
                // A launch request may have crossed a just-completed update in the other channel.
                // Avoid repeating the same free commands for that already-fresh observation.
                Ok(requested) => due.extend(requested.into_iter().filter(|harness| {
                    records.get(harness).map_or(true, |record| {
                        let now = unix_now();
                        now < record.observed_unix
                            || now - record.observed_unix >= config.launch_quota_max_age_secs
                    })
                })),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
            if !failed || std::time::Instant::now() >= next_attempt {
                break;
            }
        }
    }
}

/// Queue discovery for `tables` through the refusal-aware entry point. `Err` carries the refusal
/// detail; nothing was queued and no availability snapshot is to be written from this pass.
fn queue_daemon_discovery(
    config: &DaemonConfig,
    tables: Vec<thala_daemon::agents::HarnessCommandTable>,
) -> Result<std::sync::mpsc::Receiver<thala_domain::agent::DiscoveryRecord>, String> {
    if config.deployment == thala_daemon::config::DeploymentKind::Container {
        let Some((uid, gid)) = config.discovery_uid else {
            return Err("container discovery requires a dedicated discovery UID".into());
        };
        let overlaps = |other: &(u32, u32)| other.0 == uid || other.1 == gid;
        if uid == 0
            || gid == 0
            || config.core_uid.as_ref().is_some_and(overlaps)
            || config.persona_uids.values().any(overlaps)
            || config.uid_pools.values().flatten().any(overlaps)
            || config.forge_uid.as_ref().is_some_and(overlaps)
            || config.release_probe_uid.as_ref().is_some_and(overlaps)
        {
            return Err(
                "container discovery UID must be non-root and isolated from other principals"
                    .into(),
            );
        }
    }
    thala_daemon::discovery::try_queue_discovery_for_config(config, tables)
}

/// The Doctor entry for a refused discovery pass. The kind and text match the one `thala refresh`
/// writes, so both paths report the same condition.
fn discovery_unavailable_entry(detail: &str) -> thala_domain::projection::DoctorEntry {
    thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::AgentUnavailable,
        claim: None,
        job: None,
        detail: format!("盤點環境不可用：{detail}"),
    }
}

/// A refused queue is an attempted, but unsuccessful, agent refresh.  It must not look fresh
/// merely because no discovery record was persisted; the next completed discovery clears this
/// error in `persist_discovery`.
fn record_agent_discovery_error(connection: &rusqlite::Connection, detail: &str) -> io::Result<()> {
    thala_store::write::record_refresh_freshness(
        connection,
        thala_domain::release::RefreshKind::AgentDiscovery,
        unix_now(),
        Some(detail),
    )
    .map_err(store_io)
}

fn config_path_from_args() -> io::Result<PathBuf> {
    let mut args = std::env::args().skip(1);
    let mut result = None;
    while let Some(arg) = args.next() {
        if arg == "--config" {
            result = args.next().map(PathBuf::from);
            if result.is_none() {
                return Err(invalid_input("--config requires a path"));
            }
        } else if arg == "--log-file" {
            if args.next().is_none() {
                return Err(invalid_input("--log-file requires a path"));
            }
        } else {
            return Err(invalid_input("unknown daemon argument"));
        }
    }
    result
        .or_else(|| std::env::var_os("THALA_CONFIG").map(PathBuf::from))
        .ok_or_else(|| invalid_input("DaemonConfig is required through --config or THALA_CONFIG"))
}

/// `--log-file <path>`（§3.9、§11.3）：stderr 同時寫入該檔，依 `log_file_max_bytes` 輪替成 `.1`。
fn log_file_from_args() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--log-file" {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

fn process_environment() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn acquire_daemon_lock(state_dir: &Path) -> io::Result<File> {
    let path = state_dir.join("daemon.lock");
    let file = open_lock_file(&path)?;
    if !try_lock(&file)? {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "daemon.lock is held by another daemon",
        ));
    }
    Ok(file)
}

/// m3-wp7-r14-rulings: one daemon owns a runtime_root. The lock is taken after daemon.lock and before any
/// runtime_root scan or launch, and the file is held until the process exits, like daemon.lock. The file
/// is never written or read. A missing runtime_root is created with the same call that launch uses.
fn acquire_runtime_lock(runtime_root: &Path) -> io::Result<File> {
    fs::create_dir_all(runtime_root)?;
    let file = open_lock_file(&runtime_root.join("runtime.lock"))?;
    if !try_lock(&file)? {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "runtime_root {} is already used by another daemon (runtime.lock is held)",
                runtime_root.display()
            ),
        ));
    }
    Ok(file)
}

/// Opens a lock file without following a symlink on Unix, so a root daemon never opens (or creates
/// through) a link planted in the state directory; see `open_core_lock_at` for core.lock.
fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

/// Opens core.lock for the daemon's probes and Core spawns. In UID-separated mode the daemon, as root,
/// creates the file, so the same descriptor is re-owned to the Core UID with mode 0600 before any lock
/// attempt (m3-wp7-r11-rulings (b)). The file is never deleted or recreated, and daemon.lock stays
/// daemon-owned. On Unix a symlink at core.lock fails the open, so no other file is re-owned through it.
fn open_core_lock_file(config: &DaemonConfig, trust: TrustMode) -> io::Result<File> {
    let path = Path::new(&config.paths.state_dir).join("core.lock");
    #[cfg(unix)]
    {
        let owner = if trust == TrustMode::UidSeparated {
            Some(
                config
                    .core_uid
                    .ok_or_else(|| invalid_data("core_uid is required in UID-separated mode"))?,
            )
        } else {
            None
        };
        open_core_lock_at(&path, owner)
    }
    #[cfg(not(unix))]
    {
        let _ = trust;
        open_lock_file(&path)
    }
}

/// Opens the core.lock at `path` on Unix. O_NOFOLLOW makes a symlink at `path` fail the open. With an owner
/// (UID-separated mode), the same descriptor must be a regular file before it is re-owned. Any other file
/// type is refused, and its owner and mode are left unchanged.
#[cfg(unix)]
fn open_core_lock_at(path: &Path, owner: Option<(u32, u32)>) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if let Some((uid, gid)) = owner {
        if !file.metadata()?.is_file() {
            eprintln!(
                "{} error core.lock is not a regular file; its owner was not changed",
                unix_now()
            );
            return Err(permission_denied("core.lock is not a regular file"));
        }
        thala_daemon::platform::unix::set_open_file_owner_and_mode(&file, uid, gid, 0o600)?;
    }
    Ok(file)
}

// WP7 ruling m3-wp7-r5 (a) requires File::try_lock, stabilized in Rust 1.89;
// the workspace's declared rust-version remains 1.80 and is outside this package's scope.
#[allow(clippy::incompatible_msrv)]
fn try_lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

fn process_identity_alive(identity: &ProcessIdentity) -> bool {
    process_start_time(identity.pid).is_ok_and(|start| start == identity.process_start_time)
}

fn uid_isolation_ready(config: &DaemonConfig) -> bool {
    #[cfg(target_os = "linux")]
    {
        thala_daemon::platform::unix::is_root()
            && config.core_uid.is_some()
            && !config.persona_uids.is_empty()
            && root_git_layout_valid(config)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = config;
        false
    }
}

/// 信任模式。Container 部署的 UID 隔離不成立時不得退為同 UID（設計 §3.1、D-8），
/// 即使 `same_uid_execution_enabled=true` 也拒絕啟動。
fn trust_mode(config: &DaemonConfig) -> io::Result<(TrustMode, bool)> {
    #[cfg(target_os = "linux")]
    let is_root = thala_daemon::platform::unix::is_root();
    #[cfg(not(target_os = "linux"))]
    let is_root = false;
    resolve_trust_mode(config, uid_isolation_ready(config), is_root)
}

fn resolve_trust_mode(
    config: &DaemonConfig,
    isolation_ready: bool,
    is_root: bool,
) -> io::Result<(TrustMode, bool)> {
    if isolation_ready {
        if config.deployment == thala_daemon::config::DeploymentKind::Local
            && config.seeds_builtin_release()
            && !config.uid_pools.values().any(|pool| !pool.is_empty())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "受管 Local 的 UID 隔離需要逐 job 租約，uid_pools 不可全部為空；請由非 root 帳號以同 UID 設定啟動",
            ));
        }
        return Ok((TrustMode::UidSeparated, true));
    }
    if !config.same_uid_execution_enabled {
        return Ok((TrustMode::Observe, false));
    }
    if config.deployment == thala_daemon::config::DeploymentKind::Container {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "容器部署的 UID 隔離條件不足（需 root、core_uid、persona_uids 與合格的 git 布局），拒絕啟動且不退為同 UID",
        ));
    }
    if is_root {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "同 UID 模式不得以 root 執行；請由非 root 帳號以同 UID 設定啟動",
        ));
    }
    Ok((TrustMode::SameUidOptIn, true))
}

#[cfg(target_os = "linux")]
fn root_git_layout_valid(config: &DaemonConfig) -> bool {
    use std::os::unix::fs::MetadataExt;
    if !config.repos.is_empty() {
        return false;
    }
    let Some((core_uid, _)) = config.core_uid else {
        return false;
    };
    let git = Path::new(&config.repo_dir).join(".git");
    let Ok(git_metadata) = fs::symlink_metadata(&git) else {
        return false;
    };
    if !git_metadata.is_dir() || git_metadata.uid() != core_uid {
        return false;
    }
    ["config", "refs", "worktrees", "hooks", "info", "logs"]
        .iter()
        .all(|relative| {
            fs::symlink_metadata(git.join(relative))
                .is_ok_and(|metadata| metadata.uid() == core_uid && metadata.mode() & 0o022 == 0)
        })
}

fn check_database_ownership(
    config: &DaemonConfig,
    trust: TrustMode,
    allow_missing_database: bool,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let root_config_requires_core_ownership = thala_daemon::platform::unix::is_root()
        && config.core_uid.is_some()
        && !config.persona_uids.is_empty();
    #[cfg(not(target_os = "linux"))]
    let root_config_requires_core_ownership = false;
    if trust != TrustMode::UidSeparated && !root_config_requires_core_ownership {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some((core_uid, core_gid)) = config.core_uid else {
            return Err(invalid_data("core_uid is required in UID-separated mode"));
        };
        let database_metadata = match fs::symlink_metadata(&config.paths.state_db) {
            Ok(metadata) if !metadata.file_type().is_file() => {
                return Err(permission_denied("state database is not a regular file"));
            }
            Ok(metadata) if metadata.uid() != core_uid || metadata.gid() != core_gid => {
                return Err(permission_denied(
                    "state database owner does not match Core UID",
                ));
            }
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound && allow_missing_database => None,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(permission_denied(
                    "state database must be initialized by Core before daemon startup",
                ));
            }
            Err(error) => return Err(error),
        };
        for suffix in ["-wal", "-shm", "-journal"] {
            let path = PathBuf::from(format!("{}{}", config.paths.state_db, suffix));
            match fs::symlink_metadata(&path) {
                Ok(metadata) if !metadata.file_type().is_file() => {
                    return Err(permission_denied(
                        "state database sidecar is not a regular file",
                    ));
                }
                Ok(metadata) if metadata.uid() != core_uid || metadata.gid() != core_gid => {
                    return Err(permission_denied(
                        "state database sidecar owner does not match Core UID",
                    ));
                }
                Ok(_) if database_metadata.is_none() => {
                    return Err(permission_denied(
                        "state database sidecar exists without state database",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (config, allow_missing_database);
        Err(permission_denied(
            "UID-separated mode is unavailable on this platform",
        ))
    }
}

#[cfg(unix)]
fn ensure_db_sidecar_ownership(config: &DaemonConfig, trust: TrustMode) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if trust != TrustMode::UidSeparated {
        return Ok(());
    }
    let (uid, gid) = config
        .core_uid
        .ok_or_else(|| invalid_data("core_uid is required"))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let path = PathBuf::from(format!("{}{}", config.paths.state_db, suffix));
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !metadata.file_type().is_file() {
            return Err(permission_denied(
                "state database sidecar is not a regular file",
            ));
        }
        if metadata.uid() != uid {
            thala_daemon::platform::unix::set_owner(&path, uid, gid)?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_db_sidecar_ownership(_config: &DaemonConfig, _trust: TrustMode) -> io::Result<()> {
    Ok(())
}

/// Test-only pause (m3-wp10 round 15). While the file named by `THALA_TEST_DAEMON_EPOCH_GATE_PAUSE`
/// exists, a gate pass that is blocked holds here before it returns, so a test can move a blocked job
/// to collected before the next pass scans. The pass writes `<path>.entered` when it starts holding.
/// The hold is bounded so a failing test cannot hang the daemon forever.
#[cfg(feature = "test-support")]
fn pause_epoch_gate_before_retry() {
    let Some(path) = std::env::var_os("THALA_TEST_DAEMON_EPOCH_GATE_PAUSE") else {
        return;
    };
    let path = PathBuf::from(path);
    let entered = {
        let mut name = path.clone().into_os_string();
        name.push(".entered");
        PathBuf::from(name)
    };
    let started = std::time::Instant::now();
    while path.exists() && started.elapsed() < Duration::from_secs(30) {
        let _ = fs::write(&entered, b"entered");
        thread::sleep(Duration::from_millis(10));
    }
}

fn runtime_epoch() -> io::Result<(RuntimeInstanceSource, String)> {
    #[cfg(feature = "test-support")]
    if let Some(path) = std::env::var_os("THALA_TEST_RUNTIME_EPOCH_FILE") {
        let epoch = fs::read_to_string(path)?.trim().to_owned();
        if epoch.is_empty() {
            return Err(invalid_data("test runtime epoch file is empty"));
        }
        return Ok((RuntimeInstanceSource::Injected, epoch));
    }
    runtime_epoch_from(
        std::env::var_os("THALA_RUNTIME_INSTANCE_ID"),
        read_boot_epoch,
    )
}

fn runtime_epoch_from(
    injected: Option<OsString>,
    read_boot_epoch: impl FnOnce() -> io::Result<String>,
) -> io::Result<(RuntimeInstanceSource, String)> {
    if let Some(value) = injected {
        let value = value.to_string_lossy().trim().to_owned();
        if value.is_empty() {
            return Err(invalid_input("THALA_RUNTIME_INSTANCE_ID must not be empty"));
        }
        return Ok((RuntimeInstanceSource::Injected, value));
    }
    let epoch = read_boot_epoch()?.trim().to_owned();
    if epoch.is_empty() {
        return Err(invalid_data("boot epoch is empty"));
    }
    Ok((RuntimeInstanceSource::BootEpoch, epoch))
}

fn read_boot_epoch() -> io::Result<String> {
    #[cfg(target_os = "linux")]
    let epoch = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    #[cfg(windows)]
    let epoch = thala_daemon::platform::windows_job::read_boot_id()?.to_string();
    #[cfg(not(any(target_os = "linux", windows)))]
    let epoch = return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "boot epoch is unsupported on this platform",
    ));
    Ok(epoch)
}

/// Epoch gate (§6.1.1 step 4, §6.8). Before a new runtime instance is recorded, every launched job of
/// the previous instance and every Ready job adopted under it must be confirmed absent. Each launched job
/// is probed in turn, and a confirmed-absent one gets its exit row (`runtime_instance_changed`) at once
/// (m3-wp7-r13-rulings (b)). A live or unreadable job keeps the gate closed, but the other jobs are still
/// probed, so a dead job is never held back by another one. The new runtime instance is recorded only
/// after every launched job has its exit row and no Ready job is unconfirmed. A closed gate writes no new
/// id, launches nothing, and is retried on the next tick.
fn old_instance_jobs_exited(
    config: &DaemonConfig,
    connection: &rusqlite::Connection,
    _new_epoch: &str,
    doctor_entries: &mut Vec<thala_domain::projection::DoctorEntry>,
) -> io::Result<bool> {
    use thala_domain::job::{
        inspect_outcome, InspectOutcome, JobRef, JobState, ProcessTreeRef, RuntimeEnvelope,
        RuntimeRecord,
    };
    let current = load_runtime_instance(connection)
        .map_err(store_io)?
        .map(|record| record.runtime_instance_id)
        .unwrap_or_default();
    // m3-wp7-r11-rulings (a): before a new runtime instance is written, the Ready rows are reconciled
    // under the previous instance. A row whose runtime.json names that instance is adopted (table 6-2
    // #8) instead of being abandoned as unlaunched (#12) once the epoch has changed.
    #[cfg(unix)]
    let adoption_tree =
        thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
    #[cfg(windows)]
    let adoption_tree =
        thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
    thala_daemon::launch::rediscover_ready_jobs(
        config,
        connection,
        &current,
        doctor_entries,
        &adoption_tree,
    )?;
    // m3-wp10 round 15: the set is every launched job with no exit row, whether or not Core has
    // collected it. Harvest can move a job that was blocked on an earlier pass to `terminal`
    // (`terminal_collected = 1`) before the next pass. An uncollected-only set would then drop it
    // and open the gate without its exit row.
    let jobs = load_launched_jobs_awaiting_exit(connection).map_err(store_io)?;
    let mut launched_blocked = false;
    for job in jobs {
        let envelope = match &job.state {
            JobState::Launched(envelope) => envelope,
            JobState::Terminal { collected: true } => match job.last_runtime_envelope.as_ref() {
                Some(envelope) => envelope,
                None => {
                    doctor_entries.push(undetermined_job(
                        &job.claim,
                        &job.r#ref,
                        "collected job has no runtime identity during runtime instance change",
                    ));
                    launched_blocked = true;
                    continue;
                }
            },
            JobState::Ready | JobState::Terminal { collected: false } => continue,
        };
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let stored =
            thala_daemon::envelope_io::read_json::<RuntimeRecord>(directory.join("runtime.json"))
                .ok();
        let runtime = if let Some(runtime) = stored {
            runtime
        } else {
            let Ok(launch) = thala_daemon::envelope_io::read_json::<thala_domain::job::LaunchRecord>(
                directory.join("launch.json"),
            ) else {
                // m3-wp10 round 16: a collected job has no tree to probe without its records. Collection
                // already confirmed the tree gone (Harvestable, exit row, or liveness Impossible), so the
                // gate records the exit from the collection state instead of waiting forever.
                if matches!(job.state, JobState::Terminal { collected: true })
                    && envelope.runtime_instance_id == current
                {
                    doctor_entries.push(undetermined_job(
                        &job.claim,
                        &job.r#ref,
                        "collected job's runtime and launch records are missing; exit recorded from collection state",
                    ));
                    thala_daemon::rediscover::record_exit_from_collection(
                        connection,
                        &job.r#ref,
                        &envelope.runtime_instance_id,
                    )?;
                    continue;
                }
                doctor_entries.push(undetermined_job(
                    &job.claim,
                    &job.r#ref,
                    "launch identity is unavailable during runtime instance change",
                ));
                launched_blocked = true;
                continue;
            };
            #[cfg(unix)]
            let process_tree = ProcessTreeRef::ProcessGroup {
                pgid: envelope.process_group_id,
            };
            #[cfg(windows)]
            let process_tree = ProcessTreeRef::JobObject {
                name: thala_daemon::platform::windows::job_object_name(&launch),
            };
            RuntimeRecord {
                format_version: 1,
                job: job.r#ref.clone(),
                envelope: RuntimeEnvelope { ..envelope.clone() },
                resolved_agent_model: job.agent_model.clone(),
                process_tree,
                isolation: launch.isolation,
                launched_unix: 0,
            }
        };
        if runtime.job != job.r#ref
            || runtime.envelope.nonce != envelope.nonce
            || runtime.envelope.runtime_instance_id != envelope.runtime_instance_id
        {
            doctor_entries.push(undetermined_job(
                &job.claim,
                &job.r#ref,
                "runtime identity does not match the launched job during instance change",
            ));
            launched_blocked = true;
            continue;
        }
        if runtime.envelope.runtime_instance_id == current {
            #[cfg(unix)]
            let process_facts =
                thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone())
                    .probe(&runtime);
            #[cfg(windows)]
            let process_facts =
                thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone())
                    .probe(&runtime);
            match inspect_outcome(&process_facts) {
                InspectOutcome::Exited | InspectOutcome::ForeignProcess => {
                    // m3-wp7-r13-rulings (b): a confirmed-absent tree is recorded at once. The caller records
                    // the new instance only when this function returns true, after every row is written.
                    thala_daemon::rediscover::record_confirmed_exit(
                        connection,
                        &job.r#ref,
                        &runtime,
                        InspectOutcome::Exited,
                        "runtime_instance_changed",
                    )
                    .map_err(store_io)?;
                }
                InspectOutcome::Alive | InspectOutcome::Unreadable => {
                    doctor_entries.push(undetermined_job(
                        &job.claim,
                        &job.r#ref,
                        "previous runtime instance has an unconfirmed process tree",
                    ));
                    launched_blocked = true;
                }
            }
        }
    }
    if launched_blocked {
        #[cfg(feature = "test-support")]
        pause_epoch_gate_before_retry();
        return Ok(false);
    }

    // Ready jobs can own a process too when the daemon crashed after spawn but
    // before recording the Launched transition. Include those launch windows
    // in the same epoch gate rather than switching under an uncollected tree.
    let ready_jobs = {
        let mut statement = connection
            .prepare(
                "SELECT job_id, attempt, claim_id, launch_pending_seq IS NOT NULL
             FROM jobs WHERE state = 'ready' ORDER BY job_id, attempt",
            )
            .map_err(store_io)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            })
            .map_err(store_io)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(store_io)?
    };
    for (job, attempt, claim, launch_pending) in ready_jobs {
        let job_ref = JobRef {
            job: thala_domain::ids::JobId::from(job),
            attempt,
        };
        let claim = thala_domain::ids::ClaimId::from(claim);
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job_ref.job, job_ref.attempt));
        if !launch_pending && !directory.exists() {
            continue;
        }
        let launch = thala_daemon::envelope_io::read_json::<thala_domain::job::LaunchRecord>(
            directory.join("launch.json"),
        )
        .ok();
        let runtime =
            thala_daemon::envelope_io::read_json::<RuntimeRecord>(directory.join("runtime.json"))
                .ok();
        let outcome = if let Some(runtime) = runtime.as_ref() {
            if runtime.job != job_ref {
                None
            } else {
                #[cfg(unix)]
                let facts =
                    thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone())
                        .probe(runtime);
                #[cfg(windows)]
                let facts = thala_daemon::platform::windows::process_tree_port(
                    config.inherited_env.clone(),
                )
                .probe(runtime);
                Some(inspect_outcome(&facts))
            }
        } else if let Some(launch) = launch.as_ref().filter(|launch| launch.job == job_ref) {
            #[cfg(unix)]
            let process_tree =
                thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
            #[cfg(windows)]
            let process_tree =
                thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
            process_tree
                .nonce_process_exists(&launch.nonce, launch)
                .map(|exists| {
                    if exists {
                        InspectOutcome::Alive
                    } else {
                        InspectOutcome::Exited
                    }
                })
        } else {
            None
        };
        match outcome {
            Some(InspectOutcome::Exited | InspectOutcome::ForeignProcess) => {}
            Some(InspectOutcome::Alive) | Some(InspectOutcome::Unreadable) | None => {
                doctor_entries.push(undetermined_job(
                    &claim,
                    &job_ref,
                    "Ready launch process is unconfirmed during runtime instance change",
                ));
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn undetermined_job(
    claim: &thala_domain::ids::ClaimId,
    job: &thala_domain::job::JobRef,
    detail: &str,
) -> thala_domain::projection::DoctorEntry {
    thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::JobUndetermined,
        claim: Some(claim.clone()),
        job: Some(job.clone()),
        detail: detail.to_owned(),
    }
}

/// The job reference named by a runtime directory `job-<job id>@<attempt>`.
fn runtime_directory_job(name: &str) -> Option<thala_domain::job::JobRef> {
    let (job, attempt) = name.strip_prefix("job-")?.rsplit_once('@')?;
    Some(thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from(job.to_owned()),
        attempt: attempt.parse().ok()?,
    })
}

fn orphan_runtime_entry(
    job: &thala_domain::job::JobRef,
    detail: &str,
) -> thala_domain::projection::DoctorEntry {
    thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::JobUndetermined,
        claim: None,
        job: Some(job.clone()),
        detail: detail.to_owned(),
    }
}

/// Runtime directories named `job-<id>@<attempt>` that have no jobs row (§6.1.1 step 5; table 6-2 #2
/// and #3). A live or unreadable process tree named by runtime.json keeps the directory for Doctor:
/// nothing is killed or moved. Without runtime.json, launch.json names the nonce to scan
/// (m3-wp7-r13-rulings (a)): a live or unreadable scan keeps the directory, and a confirmed-absent one
/// moves it. A directory with neither file never spawned a wrapper, so it is moved. Neither case writes
/// SQLite. Runs at startup and on every tick.
/// `isolated` keeps the entries of directories moved during this daemon's life, because the doctor
/// snapshot is rewritten on every tick and a moved directory is no longer found by the scan.
fn rediscover_orphan_runtime_directories(
    config: &DaemonConfig,
    connection: &rusqlite::Connection,
    isolated: &mut Vec<thala_domain::projection::DoctorEntry>,
    doctor_entries: &mut Vec<thala_domain::projection::DoctorEntry>,
) -> io::Result<()> {
    use thala_domain::job::{InspectOutcome, RuntimeRecord};

    let entries = match fs::read_dir(&config.paths.runtime_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            doctor_entries.extend(isolated.iter().cloned());
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    let process_tree =
        thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
    #[cfg(windows)]
    let process_tree =
        thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
    for entry in entries {
        let entry = entry?;
        let Some(job) = entry.file_name().to_str().and_then(runtime_directory_job) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let has_row: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .map_err(store_io)?;
        if has_row {
            continue;
        }
        let directory = entry.path();
        let verdict = match thala_daemon::envelope_io::read_json::<RuntimeRecord>(
            directory.join("runtime.json"),
        ) {
            Ok(runtime) if runtime.job != job => Err("runtime.json names another job"),
            Ok(runtime) => {
                match thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime) {
                    InspectOutcome::Exited | InspectOutcome::ForeignProcess => Ok(()),
                    InspectOutcome::Alive => Err("runtime.json names a live process tree"),
                    InspectOutcome::Unreadable => Err("runtime.json process tree is unreadable"),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                orphan_launch_verdict(&process_tree, &job, &directory)
            }
            Err(_) => Err("runtime.json is unreadable"),
        };
        match verdict {
            Ok(()) => {
                match thala_daemon::launch::isolate_orphan_runtime_directory(
                    config, &job, &directory,
                ) {
                    Ok(()) => {
                        eprintln!(
                            "{} warn orphan runtime directory isolated {}@{}",
                            unix_now(),
                            job.job,
                            job.attempt
                        );
                        isolated.push(orphan_runtime_entry(
                            &job,
                            "runtime directory without a jobs row was isolated after its process tree was confirmed absent",
                        ));
                    }
                    Err(error) => doctor_entries.push(orphan_runtime_entry(
                        &job,
                        &format!(
                            "runtime directory without a jobs row could not be isolated: {error}"
                        ),
                    )),
                }
            }
            Err(reason) => doctor_entries.push(orphan_runtime_entry(
                &job,
                &format!("runtime directory without a jobs row is kept: {reason}"),
            )),
        }
    }
    doctor_entries.extend(isolated.iter().cloned());
    Ok(())
}

/// m3-wp7-r13-rulings (a): without runtime.json, the directory is judged by launch.json, which is written
/// before the wrapper is spawned, so its nonce names the wrapper to scan for. Only a confirmed absence
/// lets the directory move. A live match or an unreadable scan keeps it for Doctor, and nothing is killed.
/// Without launch.json the directory never spawned a wrapper.
fn orphan_launch_verdict(
    process_tree: &dyn ProcessTreePort,
    job: &thala_domain::job::JobRef,
    directory: &Path,
) -> Result<(), &'static str> {
    let launch = match thala_daemon::envelope_io::read_json::<thala_domain::job::LaunchRecord>(
        directory.join("launch.json"),
    ) {
        Ok(launch) => launch,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("launch.json is unreadable"),
    };
    if launch.job != *job {
        return Err("launch.json names another job");
    }
    match process_tree.nonce_process_exists(&launch.nonce, &launch) {
        Some(false) => Ok(()),
        Some(true) => Err("launch.json nonce matches a live wrapper process"),
        None => Err("launch.json nonce scan is unreadable"),
    }
}

fn rediscover_uncollected_jobs(
    config: &DaemonConfig,
    connection: &rusqlite::Connection,
    current_instance: &str,
    epoch_gate_closed: bool,
    doctor_entries: &mut Vec<thala_domain::projection::DoctorEntry>,
) -> io::Result<()> {
    use rusqlite::OptionalExtension;
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{
        rediscover_decision, CancelIntent, CancelReason, JobState, JobStateKind, ProcessTreeRef,
        RediscoverFacts, RediscoverOutcome, RuntimeEnvelope, RuntimeRecord, TerminalRecord,
    };

    // m3-wp12b-r6-rulings (b): a collected job (`terminal`, `terminal_collected = 1`) gets the same exit
    // record as an uncollected one, whichever of Core and the daemon comes first. Only its runtime.json
    // is trusted; the launch.json fallback, cancellation, and doctor entries apply to uncollected rows.
    let jobs = load_launched_jobs_without_exit(connection).map_err(store_io)?;
    for job in jobs {
        let collected = matches!(job.state, JobState::Terminal { collected: true });
        let envelope = match &job.state {
            JobState::Launched(envelope) => envelope,
            JobState::Terminal { collected: true } => match job.last_runtime_envelope.as_ref() {
                Some(envelope) => envelope,
                None => continue,
            },
            JobState::Ready | JobState::Terminal { collected: false } => continue,
        };
        let runtime_dir = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let launch_path = runtime_dir.join("launch.json");
        let launch =
            thala_daemon::envelope_io::read_json::<thala_domain::job::LaunchRecord>(&launch_path)
                .ok();
        let runtime_path = runtime_dir.join("runtime.json");
        let runtime = thala_daemon::envelope_io::read_json::<RuntimeRecord>(&runtime_path)
            .ok()
            .filter(|record| {
                record.job == job.r#ref
                    && record.envelope == *envelope
                    && record.resolved_agent_model == job.agent_model
                    && launch.as_ref().map_or(true, |launch| {
                        thala_daemon::launch::validate_runtime_identity(launch, record).is_ok()
                    })
            })
            .or_else(|| {
                if collected {
                    return None;
                }
                let launch = launch.as_ref()?;
                if launch.job != job.r#ref
                    || launch.nonce != envelope.nonce
                    || launch.runtime_instance_id != envelope.runtime_instance_id
                {
                    return None;
                }
                #[cfg(unix)]
                let process_tree = ProcessTreeRef::ProcessGroup {
                    pgid: envelope.process_group_id,
                };
                #[cfg(windows)]
                let process_tree = ProcessTreeRef::JobObject {
                    name: thala_daemon::platform::windows::job_object_name(launch),
                };
                Some(RuntimeRecord {
                    format_version: 1,
                    job: job.r#ref.clone(),
                    envelope: RuntimeEnvelope { ..envelope.clone() },
                    resolved_agent_model: job.agent_model.clone(),
                    process_tree,
                    isolation: launch.isolation,
                    launched_unix: 0,
                })
            });
        if collected && runtime.is_none() {
            // runtime.json is gone or does not match the job: there is no tree to probe, so the row is skipped.
            continue;
        }
        let inspect = runtime.as_ref().map(|record| {
            #[cfg(unix)]
            let process_tree =
                thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
            #[cfg(windows)]
            let process_tree =
                thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
            thala_daemon::rediscover::inspect_runtime(&process_tree, record)
        });

        let cancel_path = runtime_dir.join("cancel.json");
        let cancel_request = if collected {
            None
        } else {
            connection
                .query_row(
                    "SELECT reason_kind, detail, origin FROM job_cancel_requests
                     WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(store_io)?
        };
        if let Some((reason, detail, origin)) = cancel_request {
            let reason = serde_json::from_value::<CancelReason>(serde_json::Value::String(reason))
                .map_err(|error| invalid_data(error.to_string()))?;
            let origin =
                serde_json::from_value::<DecisionOrigin>(serde_json::Value::String(origin))
                    .map_err(|error| invalid_data(error.to_string()))?;
            let intent = CancelIntent {
                job: job.r#ref.clone(),
                reason,
                detail: NonEmptyString::new(&detail)
                    .map_err(|error| invalid_data(error.to_string()))?,
                origin,
            };
            #[cfg(unix)]
            let process_tree =
                thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
            #[cfg(windows)]
            let process_tree =
                thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
            let cancel_result = if let Some(record) = &runtime {
                let table = config.harness_tables.iter().find(|table| {
                    harness_name(table.harness) == record.resolved_agent_model.harness
                });
                let fake_harness = launch.as_ref().is_some_and(|launch| {
                    launch
                        .env
                        .get("THALA_FAKE_AS")
                        .is_some_and(|value| value == &record.resolved_agent_model.harness)
                });
                thala_daemon::cancel::cancel_process_tree(
                    &runtime_dir,
                    record,
                    &intent,
                    table,
                    fake_harness,
                    &process_tree,
                    config.kill_grace_secs,
                )
                .map(|_| ())
            } else if let Some(launch) = &launch {
                thala_daemon::cancel::cancel_unlaunched_by_nonce(
                    &runtime_dir,
                    launch,
                    &intent,
                    &process_tree,
                    config.kill_grace_secs,
                )
            } else {
                Err(thala_daemon::platform::LaunchError::Platform(
                    "durable cancel request has no launch identity".to_owned(),
                ))
            };
            if let Err(error) = cancel_result {
                eprintln!("{} warn job cancel remains pending: {error}", unix_now());
            }
        }

        let terminal_path = runtime_dir.join("terminal.json");
        let terminal_present = terminal_path.exists();
        let terminal_parseable =
            thala_daemon::envelope_io::read_json::<TerminalRecord>(&terminal_path)
                .ok()
                .is_some_and(|terminal| {
                    terminal.job == job.r#ref
                        && terminal.runtime_instance_id == envelope.runtime_instance_id
                        && runtime
                            .as_ref()
                            .is_some_and(|record| terminal.nonce == record.envelope.nonce)
                });
        // A collected job is decided as launched: the process-tree decision does not depend on whether
        // Core has harvested it (`rediscover_decision` returns NoAction for `Terminal`).
        let facts = RediscoverFacts {
            job: job.r#ref.clone(),
            sqlite_state: Some(JobStateKind::Launched),
            runtime_dir_present: runtime_dir.is_dir(),
            launch_present: launch_path.is_file(),
            runtime,
            sqlite_envelope: Some(envelope.clone()),
            terminal_present,
            terminal_parseable,
            inspect,
            nonce_process_found: None,
            current_runtime_instance_id: current_instance.to_owned(),
            cancel_requested: cancel_path.is_file(),
        };
        let outcome = rediscover_decision(&facts);
        if outcome == RediscoverOutcome::KeepForDoctor && !collected {
            eprintln!(
                "{} warn JobUndetermined {}@{}",
                unix_now(),
                job.r#ref.job,
                job.r#ref.attempt
            );
        }
        // For a collected job only a confirmed exit is written; any other outcome is retried silently.
        let writes_exit = matches!(
            outcome,
            RediscoverOutcome::Harvestable
                | RediscoverOutcome::ExitedWithoutTerminal
                | RediscoverOutcome::ConfirmedAbsent
        );
        // m3-wp7-r12-rulings (d): while the epoch gate is closed, a dead launch of the current (previous)
        // instance is left to the gate, which records it as runtime_instance_changed. Recording
        // tree_exited here would fix the reason first, and the gate's row would never take effect.
        let same_instance_runtime = facts
            .runtime
            .as_ref()
            .is_some_and(|record| record.envelope.runtime_instance_id == current_instance);
        let defer_exit_record = epoch_gate_closed
            && same_instance_runtime
            && matches!(
                outcome,
                RediscoverOutcome::Harvestable | RediscoverOutcome::ExitedWithoutTerminal
            );
        if !defer_exit_record && (writes_exit || !collected) {
            thala_daemon::rediscover::record_outcome(
                connection,
                &job.claim,
                &job.r#ref,
                facts.runtime.as_ref(),
                outcome.clone(),
                facts.inspect,
                current_instance,
                doctor_entries,
            )
            .map_err(store_io)?;
        }
        match outcome {
            RediscoverOutcome::Reattach => {}
            RediscoverOutcome::Adopt(_) | RediscoverOutcome::AbandonUnlaunched => {
                // A launched SQLite row cannot be adopted as a Ready job or abandoned.
                eprintln!(
                    "{} warn invalid rediscovery state {}@{}",
                    unix_now(),
                    job.r#ref.job,
                    job.r#ref.attempt
                );
            }
            RediscoverOutcome::Harvestable
            | RediscoverOutcome::ExitedWithoutTerminal
            | RediscoverOutcome::ConfirmedAbsent
            | RediscoverOutcome::KeepForDoctor => {}
            RediscoverOutcome::NoAction => {}
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn drain_discovery(
    receivers: &mut Vec<std::sync::mpsc::Receiver<thala_domain::agent::DiscoveryRecord>>,
    completed: &mut VecDeque<thala_domain::agent::DiscoveryRecord>,
    pending: &mut BTreeSet<thala_domain::agent::HarnessKind>,
    records: &mut BTreeMap<thala_domain::agent::HarnessKind, thala_domain::agent::DiscoveryRecord>,
    errors: &mut BTreeMap<thala_domain::agent::HarnessKind, String>,
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    discovery_started_unix: Option<u64>,
) -> io::Result<()> {
    drain_discovery_pass(
        receivers,
        completed,
        pending,
        records,
        errors,
        connection,
        config,
        discovery_started_unix,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn drain_discovery_pass(
    receivers: &mut Vec<std::sync::mpsc::Receiver<thala_domain::agent::DiscoveryRecord>>,
    completed: &mut VecDeque<thala_domain::agent::DiscoveryRecord>,
    pending: &mut BTreeSet<thala_domain::agent::HarnessKind>,
    records: &mut BTreeMap<thala_domain::agent::HarnessKind, thala_domain::agent::DiscoveryRecord>,
    errors: &mut BTreeMap<thala_domain::agent::HarnessKind, String>,
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    discovery_started_unix: Option<u64>,
    mut pass: Option<(
        &mut BTreeSet<thala_domain::agent::HarnessKind>,
        &mut BTreeMap<thala_domain::agent::HarnessKind, String>,
    )>,
) -> io::Result<()> {
    let mut index = 0;
    while index < receivers.len() {
        match receivers[index].try_recv() {
            Ok(record) => {
                completed.push_back(record);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => index += 1,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                receivers.swap_remove(index);
            }
        }
    }
    while let Some(mut record) = completed.front().cloned() {
        let free_windows = thala_daemon::discovery::free_quota_windows(&record);
        if connection
            .path()
            .is_some_and(|path| thala_daemon::release::maintenance_requested(Path::new(path)))
        {
            break;
        }
        if !thala_daemon::schedule::discovery_is_current(record.harness) {
            pending.remove(&record.harness);
            completed.pop_front();
            continue;
        }
        let (previous, _) =
            thala_store::facts::load_runtime_agent_observations(connection).map_err(store_io)?;
        let mut durable = previous
            .into_iter()
            .map(|record| (record.harness, record))
            .collect::<BTreeMap<_, _>>();
        if config.deployment == thala_daemon::config::DeploymentKind::Container
            && thala_daemon::schedule::credential_source_missing(config, record.harness)
            && record
                .signals
                .contains(&thala_domain::agent::DiscoverySignalKind::CliVersion)
        {
            record.login = thala_domain::agent::LoginState::LoggedOut;
            record
                .signals
                .insert(thala_domain::agent::DiscoverySignalKind::LoginStatus);
            record.login_failure_valid_until_unix = Some(record.observed_unix.saturating_add(3600));
        }
        let (mut merged, refresh_error) =
            merge_daemon_discovery(durable.get(&record.harness), record.clone(), unix_now());
        if refresh_error.is_some()
            && thala_daemon::schedule::credential_source_missing(config, merged.harness)
        {
            merged.login = thala_domain::agent::LoginState::LoggedOut;
            merged.observed_unix = record.observed_unix;
            merged.login_failure_valid_until_unix = Some(record.observed_unix.saturating_add(3600));
            record.login = merged.login;
            record.login_failure_valid_until_unix = merged.login_failure_valid_until_unix;
        }
        if thala_daemon::schedule::credential_revoked(merged.harness) {
            merged.login = thala_domain::agent::LoginState::LoggedOut;
            merged.observed_unix = record.observed_unix;
            merged.login_failure_valid_until_unix = Some(record.observed_unix.saturating_add(3600));
            record.login = merged.login;
            record.login_failure_valid_until_unix = merged.login_failure_valid_until_unix;
        }
        let harness = merged.harness;
        preserve_discovery_login(
            durable.get(&harness),
            &mut merged,
            &mut record,
            thala_daemon::schedule::login_required_cleared(harness),
        );
        if let Some(error) = refresh_error {
            errors.insert(harness, error);
        } else {
            errors.remove(&harness);
        }
        durable.insert(harness, merged);
        if let Some((members, pass_errors)) = pass.as_mut() {
            if members.contains(&harness) {
                if let Some(error) = errors.get(&harness) {
                    pass_errors.insert(harness, error.clone());
                } else {
                    pass_errors.remove(&harness);
                }
            }
        }
        let error = pass
            .as_ref()
            .map_or(&*errors, |(_, pass_errors)| pass_errors)
            .values()
            .next()
            .map(String::as_str);
        for (models, windows) in &free_windows {
            let mut group_record = record.clone();
            group_record.available_models = models.clone();
            thala_store::write::record_free_quota_windows(
                connection,
                &group_record,
                windows,
                unix_now(),
                config.weekly_quota_ttl_secs,
            )
            .map_err(store_io)?;
        }
        persist_discovery(
            &durable,
            connection,
            error,
            pass.as_ref().map_or(pending.len() <= 1, |(members, _)| {
                members.len() == 1 && members.contains(&harness)
            }),
            discovery_started_unix,
        )?;
        // A failed write leaves the completion and pending harness intact for retry.
        // Launch recognizes a completed reread only once its facts are durable.
        records.insert(harness, record);
        pending.remove(&harness);
        completed.pop_front();
        if let Some((members, _)) = pass.as_mut() {
            if members.remove(&harness) && members.is_empty() {
                break;
            }
        }
    }
    Ok(())
}

fn preserve_discovery_login(
    previous: Option<&thala_domain::agent::DiscoveryRecord>,
    merged: &mut thala_domain::agent::DiscoveryRecord,
    record: &mut thala_domain::agent::DiscoveryRecord,
    cleared: bool,
) {
    thala_domain::agent::preserve_login_required(previous, merged, cleared);
    record.login = merged.login;
    record.unavailable_reason = merged.unavailable_reason;
    record.login_failure_valid_until_unix = merged.login_failure_valid_until_unix;
}

fn merge_daemon_discovery(
    previous: Option<&thala_domain::agent::DiscoveryRecord>,
    fresh: thala_domain::agent::DiscoveryRecord,
    now_unix: u64,
) -> (thala_domain::agent::DiscoveryRecord, Option<String>) {
    let refresh_error = discovery_refresh_error(&fresh);
    let merged = if refresh_error.is_some() {
        if let Some(previous) = previous {
            let mut merged = previous.clone();
            if fresh
                .signals
                .contains(&thala_domain::agent::DiscoverySignalKind::CliVersion)
            {
                merged.cli_present = fresh.cli_present;
                merged.version = fresh.version;
            }
            if fresh
                .signals
                .contains(&thala_domain::agent::DiscoverySignalKind::LoginStatus)
            {
                merged.login = fresh.login;
                merged.login_failure_valid_until_unix = fresh.login_failure_valid_until_unix;
            }
            merged
        } else {
            fresh
        }
    } else {
        thala_domain::agent::merge_discovery(previous, fresh, now_unix)
    };
    (merged, refresh_error)
}

fn persist_discovery(
    records: &BTreeMap<thala_domain::agent::HarnessKind, thala_domain::agent::DiscoveryRecord>,
    connection: &rusqlite::Connection,
    refresh_error: Option<&str>,
    completed: bool,
    discovery_started_unix: Option<u64>,
) -> io::Result<()> {
    use thala_domain::agent::{DiscoveryRecord, LoginState};
    use thala_domain::authorization::AgentModel;
    use thala_domain::snapshot::SnapshotBody;

    let discovered = records.values().cloned().collect::<Vec<DiscoveryRecord>>();
    let available: Vec<AgentModel> = discovered
        .iter()
        .filter(|record| record.cli_present && record.login != LoginState::LoggedOut)
        .flat_map(|record| {
            record.available_models.iter().map(|model| AgentModel {
                harness: harness_name(record.harness).to_owned(),
                model: model.clone(),
            })
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let now = unix_now();
    let (_, quotas) =
        thala_store::facts::load_runtime_agent_observations(connection).map_err(store_io)?;
    let mut updated_quotas = Vec::new();
    for quota in &quotas {
        let Some(discovery) = records
            .values()
            .find(|record| harness_name(record.harness) == quota.agent_model.harness)
        else {
            continue;
        };
        if let Some(updated) = thala_domain::agent::merge_quota_observation(
            Some(quota),
            Some(quota.clone()),
            discovery,
            now,
        ) {
            updated_quotas.push(updated);
        }
    }
    for discovery in records.values() {
        if !quotas
            .iter()
            .any(|quota| quota.agent_model.harness == harness_name(discovery.harness))
        {
            for model in &discovery.available_models {
                updated_quotas.push(thala_domain::agent::availability_inputs(
                    discovery,
                    harness_name(discovery.harness),
                    model,
                    None,
                ));
            }
        }
    }
    thala_store::write::persist_discovery_batch(
        connection,
        &SnapshotBody::AgentCapability {
            available: available.clone(),
            discovered: discovered.clone(),
        },
        updated_quotas.first(),
        now,
    )
    .map_err(store_io)?;
    for extra in updated_quotas.iter().skip(1) {
        thala_store::write::persist_discovery_batch(
            connection,
            &SnapshotBody::AgentCapability {
                available: available.clone(),
                discovered: discovered.clone(),
            },
            Some(extra),
            now,
        )
        .map_err(store_io)?;
    }
    // An older in-flight pass must not acknowledge a manual request before the scheduler has
    // consumed it and synchronized credentials. A batch is fresh only after all harnesses finish.
    let manual_pending = thala_store::facts::load_refresh_freshness(connection)
        .map_err(store_io)?
        .iter()
        .any(|record| {
            record.kind == thala_domain::release::RefreshKind::AgentDiscovery
                && record.last_error.as_deref() == Some("manual agent refresh requested")
        });
    if manual_pending || thala_daemon::schedule::credential_discovery_pending() {
        return Ok(());
    }
    let error = if completed {
        refresh_error
    } else {
        // Other harnesses may still carry the previous pass's error. Publishing it now
        // makes a waiting CLI reject this pass before their new observations arrive.
        Some("agent discovery running")
    };
    if let Some(started) = discovery_started_unix {
        thala_store::write::complete_refresh_freshness(
            connection,
            thala_domain::release::RefreshKind::AgentDiscovery,
            started,
            now,
            error,
        )
        .map_err(store_io)?;
    } else {
        thala_store::write::complete_refresh_freshness_without_start(
            connection,
            thala_domain::release::RefreshKind::AgentDiscovery,
            now,
            error,
        )
        .map_err(store_io)?;
    }
    Ok(())
}

/// A failed refresh must not replace the last valid harness facts or advance `last_ok`. agy is
/// specified to report an honest unknown login state, so only login-capable harnesses require the
/// LoginStatus signal for a successful periodic refresh.
fn discovery_refresh_error(record: &thala_domain::agent::DiscoveryRecord) -> Option<String> {
    use thala_domain::agent::{DiscoverySignalKind, HarnessKind, LoginState};

    let detail = |message: &str| match thala_daemon::discovery::command_diagnostics(record) {
        Some(detail) => format!("{message}; {detail}"),
        None => message.to_owned(),
    };

    if !record.cli_present && record.signals.contains(&DiscoverySignalKind::CliVersion) {
        return None;
    }
    if record.signals.is_empty() {
        return Some(detail(
            "discovery produced no completed free-command observation",
        ));
    }
    if matches!(record.harness, HarnessKind::Codex | HarnessKind::Claude)
        && record.login == LoginState::Unknown
        && !record.signals.contains(&DiscoverySignalKind::LoginStatus)
    {
        return Some(detail("discovery login observation did not complete"));
    }
    if !record.signals.contains(&DiscoverySignalKind::CliVersion) {
        return Some(detail("discovery version observation did not complete"));
    }
    None
}

fn reap_wrapper_children(children: &mut Vec<std::process::Child>) -> io::Result<()> {
    let mut index = 0;
    while index < children.len() {
        if children[index].try_wait()?.is_some() {
            let mut child = children.swap_remove(index);
            child.wait()?;
        } else {
            index += 1;
        }
    }
    Ok(())
}

fn harness_name(harness: thala_domain::agent::HarnessKind) -> &'static str {
    match harness {
        thala_domain::agent::HarnessKind::Codex => "codex",
        thala_domain::agent::HarnessKind::Claude => "claude",
        thala_domain::agent::HarnessKind::Agy => "agy",
        thala_domain::agent::HarnessKind::Pi => "pi",
        thala_domain::agent::HarnessKind::Copilot => "copilot",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoreLockObservation {
    Available,
    HeldIdentified {
        pid: u32,
        process_start_time: u64,
        alive: bool,
    },
    HeldUnidentified,
}

fn should_log_core_lock_transition(
    previous: &mut Option<CoreLockObservation>,
    current: CoreLockObservation,
) -> bool {
    let changed = *previous != Some(current);
    let was_locked =
        previous.is_some_and(|observation| observation != CoreLockObservation::Available);
    let is_locked = current != CoreLockObservation::Available;
    *previous = Some(current);
    changed && (was_locked || is_locked)
}

fn note_core_lock_available(previous: &mut Option<CoreLockObservation>) {
    if should_log_core_lock_transition(previous, CoreLockObservation::Available) {
        eprintln!(
            "{} info Core lock released; supervision resumes",
            unix_now()
        );
    }
}

// 並行 fork 可能暫時保留同一個開檔描述。探測成功後立即解鎖，避免讓
// 新啟動的 Core 等到其他子程序 exec。daemon.lock 與 runtime.lock 仍持有到程序退出。
#[allow(clippy::incompatible_msrv)] // 同 try_lock，使用 Rust 1.89 的標準檔案鎖。
fn probe_core_lock(probe: File) -> io::Result<bool> {
    let available = try_lock(&probe)?;
    #[cfg(unix)]
    if available {
        let _ = probe.unlock();
    }
    Ok(available)
}

fn ensure_core(
    config: &DaemonConfig,
    config_path: &Path,
    trust: TrustMode,
    instance: &str,
    observation: &mut Option<CoreLockObservation>,
) -> io::Result<Option<std::process::Child>> {
    if !probe_core_lock(open_core_lock_file(config, trust)?)? {
        log_locked_core_identity(config, observation);
        // The OS lock is authoritative. An absent or invalid runtime identity
        // leaves the live Core unidentified; never start a second one.
        return Ok(None);
    }
    note_core_lock_available(observation);
    thala_daemon::release::validate_current_for_spawn(config)?;
    spawn_core(config, config_path, trust, instance).map(Some)
}

fn reconcile_core_identity(
    config: &DaemonConfig,
    trust: TrustMode,
    observation: &mut Option<CoreLockObservation>,
) -> io::Result<()> {
    if probe_core_lock(open_core_lock_file(config, trust)?)? {
        note_core_lock_available(observation);
        return Ok(());
    }
    log_locked_core_identity(config, observation);
    Ok(())
}

fn log_locked_core_identity(config: &DaemonConfig, observation: &mut Option<CoreLockObservation>) {
    let runtime_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
    match read_process_identity(&runtime_path) {
        Ok(identity) if process_identity_alive(&identity) => {
            let current = CoreLockObservation::HeldIdentified {
                pid: identity.pid,
                process_start_time: identity.process_start_time,
                alive: true,
            };
            if should_log_core_lock_transition(observation, current) {
                eprintln!(
                    "{} info Core lock held by pid={} start_time={}",
                    unix_now(),
                    identity.pid,
                    identity.process_start_time
                );
            }
        }
        Ok(identity) => {
            let current = CoreLockObservation::HeldIdentified {
                pid: identity.pid,
                process_start_time: identity.process_start_time,
                alive: false,
            };
            if should_log_core_lock_transition(observation, current) {
                eprintln!(
                    "{} warn Core lock held but runtime identity is not live (pid={}, start_time={}); retrying",
                    unix_now(), identity.pid, identity.process_start_time
                );
            }
        }
        Err(error) => {
            if should_log_core_lock_transition(observation, CoreLockObservation::HeldUnidentified) {
                eprintln!(
                    "{} warn Core lock held but runtime identity is unavailable at {}: {error}; retrying",
                    unix_now(), runtime_path.display()
                );
            }
        }
    }
}

fn monitor_endpoint_for_windows(state_dir: &str) -> String {
    let digest = Digest::of(&state_dir).to_string();
    format!(r"\\.\pipe\thala-monitor-{}", &digest[..8])
}

fn normalize_monitor_endpoint(state_dir: &str, configured: &str, windows: bool) -> String {
    if !windows {
        return configured.to_owned();
    }
    if configured.starts_with("\\\\.\\pipe\\") {
        configured.to_owned()
    } else {
        monitor_endpoint_for_windows(state_dir)
    }
}

fn read_process_identity(path: &Path) -> io::Result<ProcessIdentity> {
    let bytes = thala_daemon::envelope_io::read_runtime_document(path)?;
    serde_json::from_slice(&bytes).map_err(|error| invalid_data(error.to_string()))
}

fn spawn_core(
    config: &DaemonConfig,
    config_path: &Path,
    trust: TrustMode,
    instance: &str,
) -> io::Result<std::process::Child> {
    let current = std::env::current_exe()?;
    let production_core = if config.seeds_builtin_release() {
        Path::new(&config.paths.release_root).join("current/thala-core")
    } else {
        current.with_file_name(if cfg!(windows) {
            "thala-core.exe"
        } else {
            "thala-core"
        })
    };
    #[cfg(feature = "test-support")]
    let test_core = std::env::var_os("THALA_TEST_CORE_STUB_EXECUTABLE").map(PathBuf::from);
    #[cfg(not(feature = "test-support"))]
    let test_core: Option<PathBuf> = None;
    let executable = test_core.as_ref().unwrap_or(&production_core).clone();
    let mut command = Command::new(&executable);
    command.env_clear();
    if test_core.is_some() {
        command.args(["--exact", "c8_core_lock_stub_process_child", "--nocapture"]);
        let core_lock_path = Path::new(&config.paths.state_dir).join("core.lock");
        command.env("THALA_TEST_CORE_LOCK_PATH", core_lock_path);
        command.env(
            "THALA_TEST_CORE_RUNTIME_PATH",
            Path::new(&config.paths.state_dir).join("core-runtime.json"),
        );
        command.env("THALA_TEST_CORE_RUNTIME_INSTANCE", instance);
        #[cfg(feature = "test-support")]
        for key in [
            "THALA_TEST_CORE_STUB_STOP_PATH",
            "THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
    } else {
        command.args([
            "--config",
            &config_path.to_string_lossy(),
            "--isolation",
            trust.argument(),
            "--runtime-instance",
            instance,
        ]);
    }
    if test_core.is_none() && config.seeds_builtin_release() {
        command.args([
            "--daemon-protocol",
            &thala_daemon::release::DAEMON_PROTOCOL.to_string(),
        ]);
    }
    thala_daemon::retention::configure_core_log(&mut command, config)?;
    for (key, value) in &config.inherited_env {
        command.env(key, value);
    }
    command.env("THALA_CONFIG", config_path);
    thala_daemon::storage_fault::configure_core_run_dir(&mut command, config);
    #[cfg(unix)]
    if trust == TrustMode::UidSeparated {
        use std::os::unix::process::CommandExt;
        let (uid, gid) = config
            .core_uid
            .ok_or_else(|| invalid_data("core_uid is required"))?;
        command.uid(uid).gid(gid);
    }
    // A core-stop flag left by an earlier Core generation would make the new Core exit right after it
    // publishes its identity (Windows stop protocol), so the daemon clears it before every spawn.
    if thala_daemon::core_loop::clear_stale_stop_flag(&config.paths.state_dir)? {
        eprintln!(
            "{} info removed stale core-stop flag before spawning Core",
            unix_now()
        );
    }
    // The real Core publishes core-runtime.json itself after it takes core.lock; the daemon only
    // reads that identity (m3-wp10-int-rulings (b)). Test Core stubs publish their own file too.
    thala_daemon::platform::spawn_without_discovery_pipes(&mut command).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            io::Error::new(
                error.kind(),
                format!("Core executable does not exist: {}", executable.display()),
            )
        } else {
            error
        }
    })
}

fn wait_for_monitor(
    endpoint: &str,
    monitor: &mut Option<thread::JoinHandle<io::Result<()>>>,
) -> io::Result<()> {
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::RuntimeStatus,
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(MonitorReply::RuntimeStatus(_)) =
            thala_daemon::monitor::client::request(endpoint, &request)
        {
            return Ok(());
        }
        if monitor
            .as_ref()
            .is_some_and(thread::JoinHandle::is_finished)
        {
            let monitor = monitor.take().expect("finished monitor handle is present");
            let server = monitor
                .join()
                .map_err(|_| io::Error::other(format!("monitor thread panicked at {endpoint}")))?;
            return match server {
                Err(error) => Err(io::Error::new(
                    error.kind(),
                    format!("monitor endpoint {endpoint}: {error}"),
                )),
                Ok(()) => Err(io::Error::other(format!(
                    "monitor endpoint {endpoint}: server exited before becoming ready"
                ))),
            };
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("monitor endpoint {endpoint} did not become ready"),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn process_start_time(pid: u32) -> io::Result<u64> {
    thala_daemon::platform::process_start_time(pid)
}

#[cfg(windows)]
fn process_start_time(pid: u32) -> io::Result<u64> {
    thala_daemon::platform::process_start_time(pid)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn arm_crash_point_from_environment() -> io::Result<()> {
    let configured =
        std::env::var("THALA_CRASH_POINT").or_else(|_| std::env::var("THALA_TEST_CRASH_AT"));
    let Ok(configured) = configured else {
        thala_daemon::crash_point::arm(None);
        return Ok(());
    };
    let name = serde_json::from_str::<String>(&configured).unwrap_or(configured);
    let point =
        parse_crash_point(&name).ok_or_else(|| invalid_input("unknown THALA_CRASH_POINT value"))?;
    thala_daemon::crash_point::arm(Some(point));
    Ok(())
}

#[cfg(feature = "test-support")]
fn arm_pause_from_environment() -> io::Result<()> {
    let Some(name) = std::env::var_os("THALA_TEST_PAUSE_AT") else {
        return Ok(());
    };
    let point = serde_json::from_value::<thala_daemon::crash_point::CrashPoint>(
        serde_json::Value::String(name.to_string_lossy().into_owned()),
    )
    .map_err(|_| invalid_input("unknown THALA_TEST_PAUSE_AT value"))?;
    let directory = std::env::var_os("THALA_TEST_PAUSE_DIR").ok_or_else(|| {
        invalid_input("THALA_TEST_PAUSE_DIR is required with THALA_TEST_PAUSE_AT")
    })?;
    thala_daemon::crash_point::arm_pause(point, PathBuf::from(directory));
    Ok(())
}

fn parse_crash_point(name: &str) -> Option<thala_daemon::crash_point::CrashPoint> {
    use thala_daemon::crash_point::CrashPoint as C;
    Some(match name {
        "launch_after_runtime_dir_created" => C::LaunchAfterRuntimeDirCreated,
        "launch_after_job_home_created" => C::LaunchAfterJobHomeCreated,
        "launch_after_skills_materialized" => C::LaunchAfterSkillsMaterialized,
        "launch_after_launch_pending_recorded" => C::LaunchAfterLaunchPendingRecorded,
        "worktree_after_intent" => C::WorktreeAfterIntent,
        "worktree_after_add" => C::WorktreeAfterAdd,
        "launch_after_launch_json" => C::LaunchAfterLaunchJson,
        "launch_after_spawn" => C::LaunchAfterSpawn,
        "wrapper_runtime_tmp_written" => C::WrapperRuntimeTmpWritten,
        "wrapper_after_runtime_json" => C::WrapperAfterRuntimeJson,
        "launch_after_runtime_observed_before_sqlite" => C::LaunchAfterRuntimeObservedBeforeSqlite,
        "wrapper_terminal_tmp_written" => C::WrapperTerminalTmpWritten,
        "launch_after_sqlite_launch" => C::LaunchAfterSqliteLaunch,
        "core_harvest_before_commit" => C::CoreHarvestBeforeCommit,
        "core_harvest_after_commit" => C::CoreHarvestAfterCommit,
        "git_after_ref_update_before_result" => C::GitAfterRefUpdateBeforeResult,
        "core_candidate_accepted_before_ref_intent" => C::CoreCandidateAcceptedBeforeRefIntent,
        "worktree_after_ref_persisted_before_deleted" => C::WorktreeAfterRefPersistedBeforeDeleted,
        "worktree_after_deleted_before_remove" => C::WorktreeAfterDeletedBeforeRemove,
        "core_dispatch_before_commit" => C::CoreDispatchBeforeCommit,
        "core_dispatch_after_commit" => C::CoreDispatchAfterCommit,
        "core_authorization_restore_before_commit" => C::CoreAuthorizationRestoreBeforeCommit,
        "core_authorization_restore_after_commit" => C::CoreAuthorizationRestoreAfterCommit,
        "core_init_before_commit" => C::CoreInitBeforeCommit,
        _ => return None,
    })
}
fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn permission_denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}
fn store_io(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(all(test, unix))]
#[path = "../../tests/common/executable.rs"]
mod executable;

#[cfg(test)]
mod tests {
    #[test]
    fn discovery_refresh_error_preserves_login_after_missing_credentials_override() {
        use thala_domain::agent::{
            DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
            UnavailableReasonKind,
        };

        for harness in [
            HarnessKind::Codex,
            HarnessKind::Claude,
            HarnessKind::Agy,
            HarnessKind::Copilot,
        ] {
            let mut previous = DiscoveryRecord {
                harness,
                unavailable_reason: None,
                cli_present: true,
                version: Some("1".into()),
                available_models: vec![],
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: SkillSupport::Unknown,
                signals: std::collections::BTreeSet::from([
                    DiscoverySignalKind::CliVersion,
                    DiscoverySignalKind::LoginStatus,
                ]),
                observed_unix: 1000,
                login_failure_valid_until_unix: None,
            };
            thala_domain::agent::mark_login_required(&mut previous, 1000);
            let mut record = previous.clone();
            record.unavailable_reason = None;
            record.login = LoginState::LoggedIn;
            record.signals = std::collections::BTreeSet::from([DiscoverySignalKind::LoginStatus]);
            let (mut merged, error) =
                super::merge_daemon_discovery(Some(&previous), record.clone(), 5000);
            assert!(error.is_some());
            // 模擬 refresh_error 且憑證來源缺檔時的覆寫。
            merged.login = LoginState::LoggedOut;
            merged.login_failure_valid_until_unix = Some(8600);
            record.login = merged.login;
            record.login_failure_valid_until_unix = merged.login_failure_valid_until_unix;
            super::preserve_discovery_login(Some(&previous), &mut merged, &mut record, false);
            for result in [&merged, &record] {
                assert_eq!(result.login, LoginState::LoggedOut);
                assert_eq!(
                    result.unavailable_reason,
                    Some(UnavailableReasonKind::LoginRequired)
                );
                assert_eq!(result.login_failure_valid_until_unix, None);
            }
        }
    }
    #[test]
    fn discovery_preserves_login_after_overrides_and_syncs_record() {
        use thala_domain::agent::{HarnessKind, LoginState};
        for harness in [
            HarnessKind::Codex,
            HarnessKind::Claude,
            HarnessKind::Agy,
            HarnessKind::Copilot,
            HarnessKind::Pi,
        ] {
            let mut previous = thala_domain::agent::DiscoveryRecord {
                harness,
                unavailable_reason: None,
                cli_present: true,
                version: Some("1".into()),
                available_models: vec![],
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: thala_domain::agent::SkillSupport::Unknown,
                signals: std::collections::BTreeSet::from([
                    thala_domain::agent::DiscoverySignalKind::CliVersion,
                    thala_domain::agent::DiscoverySignalKind::LoginStatus,
                ]),
                observed_unix: 1000,
                login_failure_valid_until_unix: None,
            };
            if harness == HarnessKind::Pi {
                previous.login = LoginState::LoggedOut;
                previous.login_failure_valid_until_unix = Some(4600);
            } else {
                thala_domain::agent::mark_login_required(&mut previous, 1000);
            }
            for cleared in [false, true] {
                for override_logout in [false, true] {
                    let mut fresh = previous.clone();
                    fresh.unavailable_reason = None;
                    fresh.login_failure_valid_until_unix = None;
                    fresh.login = LoginState::LoggedIn;
                    let (mut merged, _) =
                        super::merge_daemon_discovery(Some(&previous), fresh.clone(), 5000);
                    if override_logout {
                        merged.login = LoginState::LoggedOut;
                        merged.login_failure_valid_until_unix = Some(8600);
                    }
                    super::preserve_discovery_login(
                        Some(&previous),
                        &mut merged,
                        &mut fresh,
                        cleared,
                    );
                    assert_eq!(fresh.login, merged.login);
                    assert_eq!(fresh.unavailable_reason, merged.unavailable_reason);
                    assert_eq!(
                        fresh.login_failure_valid_until_unix,
                        merged.login_failure_valid_until_unix
                    );
                    assert_eq!(
                        thala_domain::agent::is_login_required(&merged),
                        harness != HarnessKind::Pi && !cleared
                    );
                }
            }
        }
    }
    use super::{
        acquire_daemon_lock, merge_daemon_discovery, monitor_endpoint_for_windows,
        normalize_monitor_endpoint, open_lock_file, parse_crash_point, runtime_epoch_from,
        should_log_core_lock_transition, try_lock, write_daemon_doctor, write_daemon_ready,
        CoreLockObservation, DaemonDeadlines, DaemonReady,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::fs;
    use thala_daemon::crash_point::CrashPoint;
    use thala_domain::agent::{
        DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
    };
    use thala_domain::digest::Digest;
    use thala_domain::job::{runtime_instance_for, JobIsolation, RuntimeInstanceSource};
    use thala_domain::projection::{DoctorEntry, DoctorKind};

    // The scheduler tracks credential generations process-wide. Keep tests that read or mutate
    // that state separate, including persist_discovery's freshness check during a pending refresh.
    static DISCOVERY_SCHEDULE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// On Windows the discovery environment builder (`build_discovery_environment`) requires
    /// `SystemRoot` in `inherited_env` to construct PATH, COMSPEC, TEMP, etc. for the discovery
    /// subprocess. On Unix this returns an empty map.
    fn windows_inherited_env() -> serde_json::Value {
        #[cfg(windows)]
        {
            let mut map = serde_json::Map::new();
            if let Some(root) = std::env::var_os("SystemRoot") {
                map.insert(
                    "SystemRoot".into(),
                    serde_json::Value::String(root.to_string_lossy().into_owned()),
                );
            }
            serde_json::Value::Object(map)
        }
        #[cfg(not(windows))]
        {
            serde_json::json!({})
        }
    }

    /// Forward Windows-critical environment variables to a child process spawned with `env_clear`.
    /// Without TEMP/TMP the child cannot create temp files (tempfile, SQLite journal); without
    /// SystemRoot it cannot locate system DLLs. On Unix this is a no-op.
    fn forward_windows_child_env(command: &mut std::process::Command) {
        #[cfg(windows)]
        for key in ["SystemRoot", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(not(windows))]
        let _ = command;
    }

    #[test]
    fn local_root_personas_require_core_uid_before_initialization() {
        use thala_daemon::config::DeploymentKind::{Container, Local};
        let directory = tempfile::tempdir().unwrap();
        let mut config = periodic_config(directory.path());
        config.deployment = Local;
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (23001, 23001));
        for managed in [false, true] {
            config.managed_release = managed;
            let error = super::validate_local_core_uid(&config, true).unwrap_err();
            assert!(error.to_string().contains("core_uid"));
        }
        assert!(super::validate_local_core_uid(&config, false).is_ok());
        config.core_uid = Some((23002, 23002));
        assert!(super::validate_local_core_uid(&config, true).is_ok());
        config.core_uid = None;
        config.persona_uids.clear();
        assert!(super::validate_local_core_uid(&config, true).is_ok());
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (23001, 23001));
        config.deployment = Container;
        assert!(super::validate_local_core_uid(&config, true).is_ok());
    }

    #[test]
    fn wp11_copilot_harness_string_bin_env_resolves() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("copilot-bin");
        fs::write(&executable, b"copilot\n").unwrap();
        let table = thala_daemon::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/copilot.json"
        ))
        .unwrap();
        assert_eq!(table.executable_env, "THALA_COPILOT_BIN");
        let environment = BTreeMap::from([(
            table.executable_env.clone(),
            executable.to_string_lossy().into_owned(),
        )]);
        let resolved = thala_daemon::config::resolve_harness_executables(
            std::slice::from_ref(&table),
            &environment,
        )
        .unwrap();
        let stored = resolved
            .get(&HarnessKind::Copilot)
            .expect("THALA_COPILOT_BIN resolves to harness_executables[Copilot]");
        assert_eq!(
            fs::canonicalize(&executable).unwrap(),
            fs::canonicalize(stored).unwrap()
        );
    }

    fn periodic_config(root: &std::path::Path) -> thala_daemon::config::DaemonConfig {
        let mut paths = thala_daemon::config::runtime_paths_from(root, root);
        paths.credential_source_dir = root.join("source").to_string_lossy().into_owned();
        paths.credential_cache_dir = root.join("cache").to_string_lossy().into_owned();
        paths.job_tmp_root = root.join("tmp").to_string_lossy().into_owned();
        let table = thala_daemon::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let inherited_env = windows_inherited_env();
        serde_json::from_value(serde_json::json!({
            "paths": paths, "repo_dir": root, "harness_tables": [table],
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
            "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": inherited_env, "toolchain_executables": {},
            "credential_poll_secs": 1, "discovery_interval_secs": 600
        }))
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn free_quota_drain_persists_observations_and_preserves_failures() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};
        use thala_domain::agent::HarnessCommandKind;
        use thala_domain::resource::AvailabilityDecision;
        let _guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        for initially_successful in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let mut config = periodic_config(root);
            config
                .inherited_env
                .insert("PATH".into(), "/usr/bin:/bin".into());
            let mut table = thala_daemon::agents::load_harness_command_table(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/harness/copilot.json"
            ))
            .unwrap();
            table.commands.insert(
                HarnessCommandKind::FreeQuota,
                vec![thala_daemon::agents::copilot::COPILOT_QUOTA_URL.into()],
            );
            config.harness_tables = vec![table];
            let source = std::path::Path::new(&config.paths.credential_source_dir).join("copilot");
            fs::create_dir_all(&source).unwrap();
            fs::write(source.join("token"), "synthetic-token").unwrap();
            thala_daemon::cred::sync_config(&config).unwrap();
            let copilot = root.join("copilot-cli");
            fs::write(&copilot, "#!/bin/sh\necho 'copilot 1.0'\n").unwrap();
            fs::set_permissions(&copilot, fs::Permissions::from_mode(0o755)).unwrap();
            config
                .harness_executables
                .insert(HarnessKind::Copilot, copilot.to_string_lossy().into_owned());
            let curl = root.join("curl-fake");
            config
                .toolchain_executables
                .insert("curl".into(), curl.to_string_lossy().into_owned());
            let response = root.join("response");
            fs::write(
                &response,
                include_str!("../../tests/fixtures/copilot-quota-user.json")
                    .replace("2027-01-01", "2099-01-01"),
            )
            .unwrap();
            let connection = thala_store::connection::open_path(&root.join("state.db")).unwrap();
            let mut records = BTreeMap::new();
            let mut pending = BTreeSet::new();
            let mut errors = BTreeMap::new();
            let mut completed = std::collections::VecDeque::new();
            for round in 0..2 {
                let success = initially_successful && round == 0;
                fs::write(
                    &curl,
                    if success {
                        format!("#!/bin/sh\ncat '{}'\n", response.display())
                    } else {
                        "#!/bin/sh\nexit 22\n".into()
                    },
                )
                .unwrap();
                fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
                config.paths.job_tmp_root = root
                    .join(format!("tmp-{round}"))
                    .to_string_lossy()
                    .into_owned();
                let mut receivers =
                    vec![
                        super::queue_daemon_discovery(&config, config.harness_tables.clone())
                            .unwrap(),
                    ];
                thala_daemon::schedule::discovery_queued(HarnessKind::Copilot);
                pending.insert(HarnessKind::Copilot);
                let deadline = Instant::now() + Duration::from_secs(20);
                while !pending.is_empty() {
                    super::drain_discovery(
                        &mut receivers,
                        &mut completed,
                        &mut pending,
                        &mut records,
                        &mut errors,
                        &connection,
                        &config,
                        None,
                    )
                    .unwrap();
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(errors.is_empty());
                let status =
                    thala_store::facts::load_runtime_status(&connection, super::unix_now())
                        .unwrap();
                let agents: Vec<_> = status
                    .agents
                    .iter()
                    .filter(|agent| agent.subscription == "copilot")
                    .collect();
                assert_eq!(agents.len(), 2);
                for agent in agents {
                    assert_eq!(
                        agent.decision,
                        if initially_successful {
                            AvailabilityDecision::SkipToNext
                        } else {
                            AvailabilityDecision::AvailableQuotaUnknown
                        }
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn free_quota_agy_drain_writes_each_group_with_its_models() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};
        use thala_domain::agent::HarnessCommandKind;
        use thala_domain::resource::{AvailabilityDecision, QuotaSourceKind};
        let _guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut config = periodic_config(root);
        config
            .inherited_env
            .insert("PATH".into(), "/usr/bin:/bin".into());
        config.weekly_quota_ttl_secs = 30000;
        let mut table = thala_daemon::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/agy.json"
        ))
        .unwrap();
        table.models = [
            "gemini-4-neon-high",
            "gemini-4-hydrogen-high",
            "claude-opus-5-5",
            "other-model",
        ]
        .map(String::from)
        .to_vec();
        table.commands.insert(
            HarnessCommandKind::FreeQuota,
            vec![thala_daemon::agents::agy::AGY_USAGE_COMMAND.into()],
        );
        config.harness_tables = vec![table];
        let source = std::path::Path::new(&config.paths.credential_source_dir)
            .join(".gemini/antigravity-cli");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("antigravity-oauth-token"), "synthetic-login").unwrap();
        thala_daemon::cred::sync_config(&config).unwrap();
        let agy = root.join("agy-cli");
        config
            .harness_executables
            .insert(HarnessKind::Agy, agy.to_string_lossy().into_owned());
        let usage = |five_hour_reset: &str| {
            let mut value: serde_json::Value =
                serde_json::from_str(include_str!("../../tests/fixtures/agy-usage.json")).unwrap();
            let groups = &mut value["command"]["data"]["groups"];
            groups[0]["buckets"][0]["remaining_fraction"] = serde_json::json!(0.05);
            groups[0]["buckets"][0]["reset_time"] = serde_json::json!("2099-01-01T00:00:00Z");
            groups[0]["buckets"][1]["reset_time"] = serde_json::json!(five_hour_reset);
            groups[1]["buckets"][0]["remaining_fraction"] = serde_json::json!(0.5);
            groups[1]["buckets"][0]["reset_time"] = serde_json::json!("2099-01-02T00:00:00Z");
            groups[1]["buckets"][1]["remaining_fraction"] = serde_json::json!(0);
            groups[1]["buckets"][1]["reset_time"] = serde_json::json!("2099-01-01T05:00:00Z");
            value.to_string()
        };
        let connection = thala_store::connection::open_path(&root.join("state.db")).unwrap();
        let mut records = BTreeMap::new();
        let mut errors = BTreeMap::new();
        let mut completed = std::collections::VecDeque::new();
        let quota_rows = |connection: &rusqlite::Connection| -> i64 {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM snapshots WHERE kind = 'quota'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let mut row_counts = Vec::new();
        for (round, reset) in ["2099-01-01T01:00:00Z", "2099-01-01T01:30:00Z"]
            .into_iter()
            .enumerate()
        {
            let response = root.join(format!("usage-{round}.json"));
            fs::write(&response, usage(reset)).unwrap();
            let script = root.join(format!("agy-script-{round}"));
            fs::write(
                &script,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'agy 1.0'; exit 0; fi\ncat '{}'\n",
                    response.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            config
                .harness_executables
                .insert(HarnessKind::Agy, script.to_string_lossy().into_owned());
            config.paths.job_tmp_root = root
                .join(format!("tmp-{round}"))
                .to_string_lossy()
                .into_owned();
            let mut receivers =
                vec![
                    super::queue_daemon_discovery(&config, config.harness_tables.clone()).unwrap(),
                ];
            thala_daemon::schedule::discovery_queued(HarnessKind::Agy);
            let mut pending = BTreeSet::from([HarnessKind::Agy]);
            let deadline = Instant::now() + Duration::from_secs(20);
            while !pending.is_empty() {
                super::drain_discovery(
                    &mut receivers,
                    &mut completed,
                    &mut pending,
                    &mut records,
                    &mut errors,
                    &connection,
                    &config,
                    None,
                )
                .unwrap();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            row_counts.push(quota_rows(&connection));
        }
        assert_eq!(
            row_counts[0], row_counts[1],
            "未使用視窗的重置時間不得新增快照"
        );
        let status =
            thala_store::facts::load_runtime_status(&connection, super::unix_now()).unwrap();
        let decision = |model: &str| {
            status
                .agents
                .iter()
                .find(|agent| agent.agent_model.model == model)
                .unwrap()
                .decision
                .clone()
        };
        assert_eq!(
            [
                "gemini-4-neon-high",
                "gemini-4-hydrogen-high",
                "claude-opus-5-5",
                "other-model"
            ]
            .map(decision),
            [
                AvailabilityDecision::SkipToNext,
                AvailabilityDecision::SkipToNext,
                AvailabilityDecision::TemporarilyUnavailable,
                AvailabilityDecision::AvailableQuotaUnknown,
            ]
        );
        let source_of = |model: &str| {
            status
                .subscription_quotas
                .iter()
                .find(|view| {
                    view.agent_model
                        .as_ref()
                        .is_some_and(|agent| agent.model == model)
                })
                .unwrap()
                .source
        };
        assert_eq!(
            source_of("gemini-4-neon-high"),
            Some(QuotaSourceKind::FreeCommand)
        );
        assert_eq!(
            source_of("gemini-4-hydrogen-high"),
            Some(QuotaSourceKind::FreeCommand)
        );
        assert_eq!(
            source_of("claude-opus-5-5"),
            Some(QuotaSourceKind::FreeCommand)
        );
        assert_eq!(source_of("other-model"), None);
        let body: String = connection
            .query_row(
                "SELECT body_json FROM snapshots WHERE kind = 'quota' \
                 AND json_extract(body_json, '$.quota.agent_model.model') = 'claude-opus-5-5' \
                 ORDER BY observed_seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let quota: serde_json::Value = serde_json::from_str(&body).unwrap();
        let quota = &quota["quota"];
        assert_eq!(
            quota["valid_until_unix"].as_u64().unwrap(),
            quota["weekly_observed_unix"].as_u64().unwrap() + 30000
        );
    }

    #[cfg(unix)]
    #[test]
    fn s11_12_container_discovery_failed_command_diagnostics() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        let _schedule_guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut config = periodic_config(directory.path());
        config.deployment = thala_daemon::config::DeploymentKind::Container;
        let cache = Path::new(&config.paths.credential_cache_dir).join(".codex");
        fs::create_dir_all(&cache).unwrap();
        let secret = "discovery-r8-private-token";
        fs::write(
            cache.join("auth.json"),
            format!(r#"{{"token":"{secret}"}}"#),
        )
        .unwrap();
        let executable = directory.path().join("free-command");
        config.harness_executables.insert(
            thala_domain::agent::HarnessKind::Codex,
            executable.to_string_lossy().into_owned(),
        );
        for (version_status, login_status) in [(23, 24), (0, 24), (0, 0)] {
            fs::write(&executable, format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo r8-diagnostic-version; echo version-stderr >&2; exit {version_status}; fi\nprintf 'login-stderr {secret} ' >&2\ncat \"$HOME/.codex/auth.json\" >&2\nprintf '%0600d' 0 >&2\nexit {login_status}\n"
            )).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let record = thala_daemon::discovery::try_queue_discovery_for_config(
                &config,
                config.harness_tables.clone(),
            )
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
            let error = super::discovery_refresh_error(&record).unwrap();
            assert!(error.contains("harness=codex"), "{error}");
            assert!(
                error.contains(&format!("login_status exit_code={login_status}")),
                "{error}"
            );
            assert!(error.contains("login-stderr"), "{error}");
            assert!(
                error.contains("uid=") && error.contains("gid=") && error.contains("HOME="),
                "{error}"
            );
            assert!(
                !error.contains(secret),
                "credential leaked in discovery diagnostic"
            );
            assert!(
                !error.contains(&"0".repeat(401)),
                "stderr exceeded 400 characters"
            );
            if version_status != 0 {
                assert!(error.contains("version exit_code=23"), "{error}");
                assert!(error.contains("version-stderr"), "{error}");
            }
        }
    }

    /// F-REL34 / F-CTL3: an unregistered WP5 connection lets restore start on its old inode.
    #[cfg(all(unix, feature = "test-support"))]
    #[test]
    fn c8_d3_restore_drains_periodic_worker_and_resumes_discovery() {
        use std::path::Path;
        use std::time::{Duration, Instant};
        use thala_daemon::release;

        // Isolate the process-wide scheduler and the one-shot release pause from other fixtures.
        if std::env::var_os("THALA_WP11_DRAIN_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .env_clear()
                .env("THALA_WP11_DRAIN_CHILD", "1")
                .args([
                    "--exact",
                    "tests::c8_d3_restore_drains_periodic_worker_and_resumes_discovery",
                    "--nocapture",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let config = periodic_config(directory.path());
        fs::create_dir_all(&config.paths.state_dir).unwrap();
        thala_daemon::cred::sync_config(&config).unwrap();
        let database = Path::new(&config.paths.state_db);
        drop(thala_store::connection::open_path(database).unwrap());
        let backup = directory.path().join("backup.sqlite");
        release::backup_database(database, &backup).unwrap();
        release::arm_pause(
            Some("worker_connection".into()),
            Some(directory.path().to_owned()),
        )
        .unwrap();
        let mut discovery = super::PeriodicDiscovery::start(&config).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !directory.path().join("worker_connection.reached").exists() {
            assert!(
                Instant::now() < deadline,
                "worker did not open its database"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let (send, entered) = std::sync::mpsc::channel();
        let db = database.to_owned();
        let supervisor = std::thread::spawn(move || {
            release::with_fixture_maintenance(&db, || {
                send.send(()).unwrap();
                release::restore_database(&db, &backup, None, true, "fixture", Duration::ZERO)?;
                let connection =
                    thala_store::connection::open_read_only(&db).map_err(super::store_io)?;
                let before = thala_store::facts::load_refresh_freshness(&connection)
                    .map_err(super::store_io)?;
                std::thread::sleep(Duration::from_millis(150));
                assert_eq!(
                    thala_store::facts::load_refresh_freshness(&connection).unwrap(),
                    before,
                    "worker wrote freshness during maintenance"
                );
                assert!(
                    thala_store::facts::load_runtime_agent_observations(&connection)
                        .unwrap()
                        .0
                        .is_empty(),
                    "worker persisted discovery during maintenance"
                );
                Ok(())
            })
        });
        // Observe the request before releasing the paused worker, even on a loaded runner.
        // An unregistered worker may let the supervisor finish (and reset the flag) immediately.
        while !release::maintenance_requested(database) && !supervisor.is_finished() {
            assert!(Instant::now() < deadline, "maintenance was never requested");
            std::thread::sleep(Duration::from_millis(5));
        }
        let restored_before_drain = entered.recv_timeout(Duration::from_millis(150)).is_ok();
        // Always release the worker, including the expected-red run.
        fs::write(
            directory.path().join("worker_connection.continue"),
            b"continue",
        )
        .unwrap();
        let restored = supervisor.join().unwrap();
        assert!(
            !restored_before_drain,
            "restore advanced before the WP5 connection drained"
        );
        restored.unwrap();
        let connection = thala_store::connection::open_read_only(database).unwrap();
        loop {
            discovery.poll().expect("worker stopped during maintenance");
            let observed = thala_store::facts::load_runtime_agent_observations(&connection)
                .unwrap()
                .0;
            let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
            if !observed.is_empty()
                && freshness.iter().any(|row| {
                    row.kind == thala_domain::release::RefreshKind::CredentialPoll
                        && row.last_ok_unix.is_some()
                })
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "discovery and credential polling did not resume on the restored DB"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let super::PeriodicDiscovery {
            requests,
            updates,
            _worker,
            ..
        } = discovery;
        drop(requests);
        drop(updates);
        _worker.join().unwrap();
    }

    #[test]
    fn s11_12_periodic_discovery_retries_failed_persistence() {
        use std::path::Path;
        use std::time::{Duration, Instant};

        // Isolate the process-wide production scheduler from fixtures with synthetic clocks.
        if std::env::var_os("THALA_WP5_PERSIST_RETRY_CHILD").is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .env_clear()
                .env("THALA_WP5_PERSIST_RETRY_CHILD", "1")
                .args([
                    "--exact",
                    "tests::s11_12_periodic_discovery_retries_failed_persistence",
                    "--nocapture",
                ]);
            forward_windows_child_env(&mut child);
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let config = periodic_config(directory.path());
        fs::create_dir_all(&config.paths.state_dir).unwrap();
        thala_daemon::cred::sync_config(&config).unwrap();
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER fail_discovery BEFORE INSERT ON snapshots
             BEGIN SELECT RAISE(FAIL, 'injected persistence failure'); END;",
            )
            .unwrap();
        let mut discovery = super::PeriodicDiscovery::start(&config).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((_, doctor)) = discovery
                .poll()
                .expect("persistence failure stopped the worker")
            {
                if doctor
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::AgentUnavailable)
                {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "persistence failure was not diagnosed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            thala_store::facts::load_runtime_agent_observations(&connection)
                .unwrap()
                .0
                .is_empty()
        );
        connection
            .execute_batch("DROP TRIGGER fail_discovery")
            .unwrap();
        loop {
            discovery
                .poll()
                .expect("worker did not survive transient persistence failure");
            if !thala_store::facts::load_runtime_agent_observations(&connection)
                .unwrap()
                .0
                .is_empty()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "completed discovery was lost instead of retried"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let super::PeriodicDiscovery {
            requests,
            updates,
            _worker,
            ..
        } = discovery;
        drop(requests);
        drop(updates);
        _worker.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn s11_12_credential_removal_login_failure_still_unavailable() {
        use std::collections::{BTreeMap, BTreeSet};
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        use std::time::{Duration, Instant};
        if std::env::var_os("THALA_WP5_REVOKED_CHILD").is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.env_clear().env("THALA_WP5_REVOKED_CHILD", "1").args([
                "--exact",
                "tests::s11_12_credential_removal_login_failure_still_unavailable",
                "--nocapture",
            ]);
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let _guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut config = periodic_config(directory.path());
        config
            .inherited_env
            .insert("PATH".into(), "/usr/bin:/bin".into());
        let source = Path::new(&config.paths.credential_source_dir).join(".codex");
        fs::create_dir_all(&source).unwrap();
        let executable = directory.path().join("codex");
        config.harness_executables.insert(
            HarnessKind::Codex,
            executable.to_string_lossy().into_owned(),
        );
        let connection =
            thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
        let previous: DiscoveryRecord = serde_json::from_value(serde_json::json!({
            "harness": "codex", "cli_present": true, "version": "1.0", "available_models": ["codex"],
            "login": "logged_in", "quota_readable": false, "skill_support": "unknown",
            "signals": ["cli_version", "login_status"], "observed_unix": 100
        })).unwrap();
        let mut records = BTreeMap::from([(HarnessKind::Codex, previous)]);
        let mut pending = BTreeSet::new();
        let mut errors = BTreeMap::new();
        let mut completed = std::collections::VecDeque::new();
        for (index, command) in ["exit 23", "sleep 11"].into_iter().enumerate() {
            fs::write(source.join("auth.json"), b"fake credential").unwrap();
            thala_daemon::cred::sync_config(&config).unwrap();
            let now = 1_000 + index as u64 * 10;
            thala_daemon::schedule::tick(&connection, &config, now, &pending);
            super::persist_discovery(&records, &connection, None, true, None).unwrap();
            fs::remove_file(source.join("auth.json")).unwrap();
            assert_eq!(
                thala_daemon::schedule::tick(&connection, &config, now + 1, &pending),
                vec![HarnessKind::Codex]
            );
            fs::write(&executable, format!("#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex 2.0';;\nlogin) {command};;\nesac\n")).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let mut receivers =
                vec![
                    super::queue_daemon_discovery(&config, config.harness_tables.clone()).unwrap(),
                ];
            thala_daemon::schedule::discovery_queued(HarnessKind::Codex);
            pending.insert(HarnessKind::Codex);
            let deadline = Instant::now() + Duration::from_secs(15);
            while !pending.is_empty() {
                super::drain_discovery(
                    &mut receivers,
                    &mut completed,
                    &mut pending,
                    &mut records,
                    &mut errors,
                    &connection,
                    &config,
                    None,
                )
                .unwrap();
                assert!(
                    Instant::now() < deadline,
                    "login failure discovery did not finish"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let status =
                thala_store::facts::load_runtime_status(&connection, super::unix_now()).unwrap();
            let agent = status
                .agents
                .iter()
                .find(|agent| agent.subscription == "codex")
                .unwrap();
            assert_eq!(
                agent.discovery.as_ref().unwrap().login,
                LoginState::LoggedOut,
                "revoked credentials remained logged in after {command}"
            );
            assert!(
                !thala_domain::agent::availability_inputs(
                    agent.discovery.as_ref().unwrap(),
                    "codex",
                    &agent.agent_model.model,
                    None
                )
                .credential_ok
            );
            assert_eq!(agent.label, "不可用");
            assert!(
                errors.contains_key(&HarnessKind::Codex),
                "failed login must not count as a successful refresh"
            );
            // Restore a valid previous observation for the second independent failure mode.
            records.get_mut(&HarnessKind::Codex).unwrap().login = LoginState::LoggedIn;
        }
    }

    #[test]
    fn s11_12_periodic_discovery_does_not_block_launch_on_store_contention() {
        use std::path::Path;
        use std::time::{Duration, Instant};

        // Run in a separate process because the production scheduler owns process-wide state.
        // Other fixtures use synthetic clocks and must not inherit this worker's wall clock.
        if std::env::var_os("THALA_WP5_CONTENTION_CHILD").is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .env_clear()
                .env("THALA_WP5_CONTENTION_CHILD", "1")
                .args([
                    "--exact",
                    "tests::s11_12_periodic_discovery_does_not_block_launch_on_store_contention",
                    "--nocapture",
                ]);
            forward_windows_child_env(&mut child);
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let mut paths =
            thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        paths.credential_source_dir = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        paths.credential_cache_dir = directory.path().join("cred").to_string_lossy().into_owned();
        paths.job_tmp_root = directory.path().join("tmp").to_string_lossy().into_owned();
        let table = thala_daemon::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let inherited_env = windows_inherited_env();
        let config: thala_daemon::config::DaemonConfig =
            serde_json::from_value(serde_json::json!({
                "paths": paths, "repo_dir": directory.path(), "harness_tables": [table],
                "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
                "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
                "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
                "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
                "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
                "powershell_bin": "pwsh", "inherited_env": inherited_env, "toolchain_executables": {}
            }))
            .unwrap();
        fs::create_dir_all(&config.paths.state_dir).unwrap();
        thala_daemon::cred::sync_config(&config).unwrap();
        let writer = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut discovery = super::PeriodicDiscovery::start(&config).unwrap();
        let (done, completed) = std::sync::mpsc::channel();
        let probe = std::thread::spawn(move || {
            discovery.poll().unwrap();
            discovery.request([HarnessKind::Codex]);
            done.send(()).unwrap();
            discovery
        });
        // Release the store writer only after observing the launch loop's non-blocking boundary.
        let progressed_while_locked = completed.recv_timeout(Duration::from_secs(3)).is_ok();
        writer.execute_batch("ROLLBACK").unwrap();
        let mut discovery = probe.join().unwrap();
        assert!(progressed_while_locked, "periodic credential/freshness work blocked the daemon's next launch behind a store writer");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((records, doctor)) = discovery.poll().unwrap() {
                if records.contains_key(&HarnessKind::Codex) {
                    assert!(!records[&HarnessKind::Codex].cli_present);
                    assert!(doctor.iter().any(|entry| entry.kind
                        == thala_domain::projection::DoctorKind::CredentialSourceMissing));
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "periodic discovery did not resume after store writer released"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(thala_store::facts::load_refresh_freshness(&writer)
            .unwrap()
            .iter()
            .any(
                |row| row.kind == thala_domain::release::RefreshKind::CredentialPoll
                    && row.last_ok_unix.is_some()
            ));
        let super::PeriodicDiscovery {
            requests,
            updates,
            _worker,
            ..
        } = discovery;
        drop(requests);
        drop(updates);
        _worker.join().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn s11_12_credential_removal_inflight_requeues_and_discards_old_generation() {
        use std::collections::{BTreeMap, BTreeSet};
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        use std::time::{Duration, Instant};
        let _schedule_guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut paths =
            thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        paths.credential_source_dir = directory
            .path()
            .join("source")
            .to_string_lossy()
            .into_owned();
        paths.credential_cache_dir = directory
            .path()
            .join("cache")
            .to_string_lossy()
            .into_owned();
        paths.job_tmp_root = directory.path().join("tmp").to_string_lossy().into_owned();
        let source = Path::new(&paths.credential_source_dir).join(".codex");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("auth.json"), b"fake credential").unwrap();
        let entered = directory.path().join("entered");
        let release = directory.path().join("release");
        let executable = directory.path().join("slow-codex");
        fs::write(&executable, format!(r#"#!/bin/sh
case "$1" in
--version)
  touch '{}'
  while ! test -f '{}'; do sleep 0.01; done
  echo 'codex fake 1.0';;
login) if test -f "$HOME/.codex/auth.json"; then echo 'Logged in using ChatGPT'; else echo 'Not logged in'; exit 1; fi;;
esac
"#, entered.display(), release.display())).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let table = thala_daemon::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let config: thala_daemon::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths":paths,"repo_dir":directory.path(),"harness_tables":[table],"harness_executables":{"codex":executable},
            "persona_uids":{},"core_uid":null,"same_uid_execution_enabled":false,"discovery_concurrency":2,"launch_quota_max_age_secs":3600,
            "job_timeout_secs":{},"gate_timeout_secs":60,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":3600,"tick_interval_ms":10,
            "worktree_capacity":2,"job_git_identity":["Test","test@example.invalid"],"powershell_bin":"pwsh","inherited_env":{"PATH":"/usr/bin:/bin"},"toolchain_executables":{},
            "credential_poll_secs":1,"discovery_interval_secs":600
        })).unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
        thala_daemon::cred::sync_config(&config).unwrap();
        let mut pending = BTreeSet::from([HarnessKind::Codex]);
        let mut receivers =
            vec![super::queue_daemon_discovery(&config, config.harness_tables.clone()).unwrap()];
        let wait = |predicate: &mut dyn FnMut() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !predicate() {
                assert!(Instant::now() < deadline, "discovery barrier timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut || entered.exists());
        assert!(thala_daemon::schedule::tick(&connection, &config, 100, &pending).is_empty());
        fs::remove_file(source.join("auth.json")).unwrap();
        assert_eq!(
            thala_daemon::schedule::tick(&connection, &config, 101, &pending),
            vec![HarnessKind::Codex]
        );
        fs::write(&release, b"release").unwrap();
        let mut records = BTreeMap::new();
        let mut errors = BTreeMap::new();
        let mut completed = std::collections::VecDeque::new();
        wait(&mut || {
            super::drain_discovery(
                &mut receivers,
                &mut completed,
                &mut pending,
                &mut records,
                &mut errors,
                &connection,
                &config,
                None,
            )
            .unwrap();
            pending.is_empty()
        });
        assert!(records.is_empty(), "stale HOME result was accepted");
        let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
        assert!(
            freshness
                .iter()
                .filter(|row| row.kind == thala_domain::release::RefreshKind::AgentDiscovery)
                .all(|row| row.last_ok_unix.is_none()),
            "old generation acknowledged new credentials"
        );
        assert_eq!(
            thala_daemon::schedule::tick(&connection, &config, 102, &pending),
            vec![HarnessKind::Codex],
            "credential change was lost while pending"
        );
        // The retry reads the newly empty cache and observes logout without any launch.
        receivers
            .push(super::queue_daemon_discovery(&config, config.harness_tables.clone()).unwrap());
        thala_daemon::schedule::discovery_queued(HarnessKind::Codex);
        pending.insert(HarnessKind::Codex);
        wait(&mut || {
            super::drain_discovery(
                &mut receivers,
                &mut completed,
                &mut pending,
                &mut records,
                &mut errors,
                &connection,
                &config,
                None,
            )
            .unwrap();
            pending.is_empty()
        });
        assert_eq!(records[&HarnessKind::Codex].login, LoginState::LoggedOut);
        assert!(thala_store::facts::load_refresh_freshness(&connection)
            .unwrap()
            .iter()
            .any(
                |row| row.kind == thala_domain::release::RefreshKind::AgentDiscovery
                    && row.last_ok_unix.is_some()
            ));

        // F-SNAP1 counterexample: a confirmed removal must reach status even when another
        // declared source entry is unreadable. Exercise the real tick -> worker -> persistence
        // path, starting with a durable logged-in observation and without launching any job.
        let mut config = config;
        config.harness_tables[0]
            .credential_files
            .push(".codex/other.json".into());
        fs::write(source.join("auth.json"), b"fake credential").unwrap();
        fs::write(source.join("other.json"), b"other credential").unwrap();
        for (now, expected_login) in [(103, LoginState::LoggedIn), (104, LoginState::LoggedOut)] {
            if expected_login == LoginState::LoggedOut {
                fs::remove_file(source.join("auth.json")).unwrap();
                fs::remove_file(source.join("other.json")).unwrap();
                std::os::unix::fs::symlink("absent", source.join("other.json")).unwrap();
                fs::remove_file(&entered).unwrap();
                fs::remove_file(&release).unwrap();
            }
            assert_eq!(
                thala_daemon::schedule::tick(&connection, &config, now, &pending),
                vec![HarnessKind::Codex]
            );
            receivers.push(
                super::queue_daemon_discovery(&config, config.harness_tables.clone()).unwrap(),
            );
            thala_daemon::schedule::discovery_queued(HarnessKind::Codex);
            pending.insert(HarnessKind::Codex);
            if expected_login == LoginState::LoggedOut {
                wait(&mut || entered.exists());
                // Keep polling the broken source while the actual free command is blocked.
                // Re-publishing the same empty cache must not invalidate this generation.
                for poll_unix in now + 1..=now + 3 {
                    thala_daemon::schedule::tick(&connection, &config, poll_unix, &pending);
                }
                fs::write(&release, b"release").unwrap();
            }
            wait(&mut || {
                super::drain_discovery(
                    &mut receivers,
                    &mut completed,
                    &mut pending,
                    &mut records,
                    &mut errors,
                    &connection,
                    &config,
                    None,
                )
                .unwrap();
                pending.is_empty()
            });
            let status =
                thala_store::facts::load_runtime_status(&connection, super::unix_now()).unwrap();
            let agent = status
                .agents
                .iter()
                .find(|agent| agent.subscription == "codex")
                .unwrap();
            assert_eq!(agent.discovery.as_ref().unwrap().login, expected_login);
            let availability = thala_domain::agent::availability_inputs(
                agent.discovery.as_ref().unwrap(),
                "codex",
                &agent.agent_model.model,
                None,
            );
            assert_eq!(
                availability.credential_ok,
                expected_login == LoginState::LoggedIn
            );
            if expected_login == LoginState::LoggedOut {
                assert_eq!(agent.label, "不可用");
                assert!(
                    errors.is_empty(),
                    "login command must complete after cache revocation"
                );
            }
        }
        let poll = thala_store::facts::load_refresh_freshness(&connection)
            .unwrap()
            .into_iter()
            .find(|row| row.kind == thala_domain::release::RefreshKind::CredentialPoll)
            .unwrap();
        assert_eq!(poll.last_ok_unix, Some(103));
        assert!(
            poll.last_error.is_some(),
            "source error must remain visible after discovery"
        );
        assert!(thala_daemon::cred::missing_config_source_files(
            &config,
            &config.harness_tables[0].credential_files,
        )
        .contains(&".codex/auth.json".into()));

        // F-SNAP2: after successful discovery, distinguish an unknown HOME setup failure
        // from a confirmed missing executable on subsequent periodic passes.
        let mut initial = Vec::new();
        let temporary_root = config.paths.job_tmp_root.clone();
        config.discovery_interval_secs = 1;
        for now in [108, 109, 110] {
            if now == 108 {
                fs::remove_file(source.join("other.json")).unwrap();
                fs::write(source.join("auth.json"), b"fake credential").unwrap();
                fs::write(source.join("other.json"), b"other credential").unwrap();
            } else if now == 109 {
                let blocked_root = directory.path().join("not-a-directory");
                fs::write(&blocked_root, b"blocked").unwrap();
                config.paths.job_tmp_root = blocked_root.to_string_lossy().into();
            } else {
                config.paths.job_tmp_root = temporary_root.clone();
                fs::remove_file(&executable).unwrap();
            }
            assert_eq!(
                thala_daemon::schedule::tick(&connection, &config, now, &pending),
                vec![HarnessKind::Codex]
            );
            receivers.push(
                super::queue_daemon_discovery(&config, config.harness_tables.clone()).unwrap(),
            );
            thala_daemon::schedule::discovery_queued(HarnessKind::Codex);
            pending.insert(HarnessKind::Codex);
            wait(&mut || {
                super::drain_discovery(
                    &mut receivers,
                    &mut completed,
                    &mut pending,
                    &mut records,
                    &mut errors,
                    &connection,
                    &config,
                    None,
                )
                .unwrap();
                pending.is_empty()
            });
            let (durable, _) =
                thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
            if now == 108 {
                assert!(durable[0].cli_present);
                assert_eq!(durable[0].version.as_deref(), Some("codex fake 1.0"));
                assert_eq!(durable[0].login, LoginState::LoggedIn);
                assert!(errors.is_empty());
                initial = durable;
            } else if now == 109 {
                assert_eq!(durable, initial);
                assert!(errors.contains_key(&HarnessKind::Codex));
            } else {
                assert!(
                    !durable[0].cli_present,
                    "removed executable stayed installed"
                );
                assert_eq!(durable[0].version, None);
                let status =
                    thala_store::facts::load_runtime_status(&connection, super::unix_now())
                        .unwrap();
                let agent = status
                    .agents
                    .iter()
                    .find(|a| a.subscription == "codex")
                    .unwrap();
                assert!(!agent.discovery.as_ref().unwrap().cli_present);
                assert_eq!(agent.label, "不可用");
                assert!(
                    !thala_domain::agent::availability_inputs(
                        &durable[0],
                        "codex",
                        &agent.agent_model.model,
                        None,
                    )
                    .credential_ok
                );
                assert!(
                    errors.is_empty(),
                    "confirmed absence is a valid observation"
                );
            }
        }
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM jobs", [], |row| row.get::<_, u64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn s11_12_discovery_hang_does_not_replace_unexpired_logged_out_observation() {
        let previous = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("1.0".into()),
            available_models: vec!["codex".into()],
            login: LoginState::LoggedOut,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: std::collections::BTreeSet::from([
                DiscoverySignalKind::CliVersion,
                DiscoverySignalKind::LoginStatus,
            ]),
            observed_unix: 100,
            login_failure_valid_until_unix: Some(200),
        };
        let timed_out = DiscoveryRecord {
            login: LoginState::Unknown,
            signals: std::collections::BTreeSet::from([DiscoverySignalKind::CliVersion]),
            observed_unix: 110,
            ..previous.clone()
        };

        let (merged, error) = merge_daemon_discovery(Some(&previous), timed_out, 110);

        assert_eq!(
            error.as_deref(),
            Some("discovery login observation did not complete")
        );
        assert_eq!(merged, previous);
    }

    #[test]
    fn s11_12_discovery_version_hang_with_successful_login_is_not_fresh() {
        let previous = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("1.0".into()),
            available_models: vec!["codex".into()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: std::collections::BTreeSet::from([
                DiscoverySignalKind::CliVersion,
                DiscoverySignalKind::LoginStatus,
            ]),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
        };
        let fresh = DiscoveryRecord {
            version: None,
            login: LoginState::LoggedOut,
            signals: std::collections::BTreeSet::from([DiscoverySignalKind::LoginStatus]),
            observed_unix: 110,
            login_failure_valid_until_unix: Some(3710),
            ..previous.clone()
        };
        let (merged, error) = merge_daemon_discovery(Some(&previous), fresh, 110);
        assert!(error.is_some());
        assert_eq!(merged.version, previous.version);
        // A completed logout is still authoritative even when the version command timed out.
        assert_eq!(merged.login, LoginState::LoggedOut);
    }

    #[test]
    fn s11_12_stuck_harness_completed_reread_does_not_repeat_before_launch() {
        let _schedule_guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = periodic_config(directory.path());
        let auth = directory.path().join("source/.codex/auth.json");
        std::fs::create_dir_all(auth.parent().unwrap()).unwrap();
        std::fs::write(&auth, b"{}").unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
        let previous = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("1.0".into()),
            available_models: vec!["codex".into()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: std::collections::BTreeSet::from([
                DiscoverySignalKind::CliVersion,
                DiscoverySignalKind::LoginStatus,
            ]),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
        };
        let mut records = std::collections::BTreeMap::from([(previous.harness, previous.clone())]);
        super::persist_discovery(&records, &connection, None, true, None).unwrap();
        let baseline = thala_store::facts::load_refresh_freshness(&connection).unwrap();
        let completed_unix = super::unix_now();
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(DiscoveryRecord {
                login: LoginState::Unknown,
                version: None,
                signals: Default::default(),
                observed_unix: completed_unix,
                ..previous.clone()
            })
            .unwrap();
        drop(sender);
        let mut pending = std::collections::BTreeSet::from([HarnessKind::Codex]);
        let mut errors = std::collections::BTreeMap::new();
        super::drain_discovery(
            &mut vec![receiver],
            &mut std::collections::VecDeque::new(),
            &mut pending,
            &mut records,
            &mut errors,
            &connection,
            &config,
            None,
        )
        .unwrap();
        assert!(pending.is_empty());
        assert!(errors.contains_key(&HarnessKind::Codex));
        let (durable, _) =
            thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
        assert_eq!(durable, vec![previous]);
        let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
        assert_eq!(freshness[0].last_ok_unix, baseline[0].last_ok_unix);
        assert!(freshness[0].last_error.is_some());
        assert_eq!(
            records[&HarnessKind::Codex].observed_unix,
            completed_unix,
            "launch must recognize the completed reread even when its quota is unreadable"
        );
    }

    #[test]
    fn s11_12_login_timeout_respects_local_credential_history() {
        const CHILD: &str = "THALA_WP8_CREDENTIAL_HISTORY_CASE";
        let Ok(case) = std::env::var(CHILD) else {
            for case in ["absent", "empty", "other-harness", "container"] {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child.env_clear().env(CHILD, case).args([
                    "--exact",
                    "tests::s11_12_login_timeout_respects_local_credential_history",
                    "--nocapture",
                ]);
                forward_windows_child_env(&mut child);
                let output = child.output().unwrap();
                assert!(
                    output.status.success(),
                    "{case}: {}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let mut config = periodic_config(directory.path());
        match case.as_str() {
            "empty" => fs::create_dir_all(&config.paths.credential_source_dir).unwrap(),
            "other-harness" => {
                config.harness_tables.push(
                    thala_daemon::agents::load_harness_command_table(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/harness/claude.json"
                    ))
                    .unwrap(),
                );
                let auth = directory.path().join("source/.claude/.credentials.json");
                fs::create_dir_all(auth.parent().unwrap()).unwrap();
                fs::write(auth, b"{}").unwrap();
            }
            "container" => config.deployment = thala_daemon::config::DeploymentKind::Container,
            "absent" => {}
            _ => panic!("unknown credential history case"),
        }
        let connection =
            thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
        thala_daemon::cred::sync_config(&config).unwrap();
        thala_daemon::schedule::tick(&connection, &config, 100, &BTreeSet::new());
        thala_daemon::schedule::discovery_queued(HarnessKind::Codex);
        // A real poll must not turn the first observation of an empty Local source into logout.
        let previous = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("1.0".into()),
            available_models: vec!["codex".into()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: BTreeSet::from([
                DiscoverySignalKind::CliVersion,
                DiscoverySignalKind::LoginStatus,
            ]),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
        };
        let mut records = BTreeMap::from([(HarnessKind::Codex, previous.clone())]);
        super::persist_discovery(&records, &connection, None, true, None).unwrap();
        // Model a completed version command followed by a timed-out login command.
        let mut completed = std::collections::VecDeque::from([DiscoveryRecord {
            login: LoginState::Unknown,
            signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
            observed_unix: 110,
            ..previous
        }]);
        super::drain_discovery(
            &mut Vec::new(),
            &mut completed,
            &mut BTreeSet::from([HarnessKind::Codex]),
            &mut records,
            &mut BTreeMap::new(),
            &connection,
            &config,
            None,
        )
        .unwrap();
        let (durable, _) =
            thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
        let expected = if case == "container" {
            LoginState::LoggedOut
        } else {
            LoginState::LoggedIn
        };
        assert_eq!(durable[0].login, expected);
        if case == "container" {
            let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
            let discovery = freshness
                .iter()
                .find(|record| record.kind == thala_domain::release::RefreshKind::AgentDiscovery)
                .unwrap();
            assert!(discovery.last_error.is_none(), "empty container credentials must be a completed negative observation: {discovery:?}");
            assert!(discovery.last_ok_unix.is_some());
            assert!(
                !thala_domain::agent::availability_inputs(&durable[0], "codex", "codex", None)
                    .credential_ok
            );
        }
    }

    #[test]
    fn s11_12_partial_discovery_does_not_complete_refresh_with_stale_login_error() {
        const CHILD: &str = "THALA_WP8_PARTIAL_REFRESH_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.env_clear().env(CHILD, "1").args([
                "--exact",
                "tests::s11_12_partial_discovery_does_not_complete_refresh_with_stale_login_error",
                "--nocapture",
            ]);
            forward_windows_child_env(&mut child);
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        use thala_domain::release::RefreshKind;
        let connection = thala_store::connection::open_in_memory().unwrap();
        thala_store::write::begin_refresh_freshness(
            &connection,
            RefreshKind::AgentDiscovery,
            100,
            false,
        )
        .unwrap();
        // Codex has completed this pass, but Claude's previous error is still in the
        // worker's error map until its new result arrives. The CLI must keep waiting.
        let records = BTreeMap::from([(
            HarnessKind::Codex,
            DiscoveryRecord {
                harness: HarnessKind::Codex,
                unavailable_reason: None,
                cli_present: true,
                version: Some("fixture-version".into()),
                available_models: vec!["codex".into()],
                login: LoginState::LoggedOut,
                quota_readable: false,
                skill_support: SkillSupport::MaterializedDirectory,
                signals: BTreeSet::from([
                    DiscoverySignalKind::CliVersion,
                    DiscoverySignalKind::LoginStatus,
                ]),
                observed_unix: 100,
                login_failure_valid_until_unix: Some(3700),
            },
        )]);
        let error = "discovery login observation did not complete";
        super::persist_discovery(&records, &connection, Some(error), false, Some(100)).unwrap();
        let row = thala_store::facts::load_refresh_freshness(&connection)
            .unwrap()
            .remove(0);
        assert_eq!(row.last_error.as_deref(), Some("agent discovery running"));
        assert!(row.last_ok_unix.is_none());
        // An error from a completed pass remains a failure, never a false success.
        super::persist_discovery(&records, &connection, Some(error), true, Some(100)).unwrap();
        let row = thala_store::facts::load_refresh_freshness(&connection)
            .unwrap()
            .remove(0);
        assert_eq!(row.last_error.as_deref(), Some(error));
        assert!(row.last_ok_unix.is_none());
        thala_store::write::begin_refresh_freshness(
            &connection,
            RefreshKind::AgentDiscovery,
            101,
            false,
        )
        .unwrap();
        super::persist_discovery(&records, &connection, None, true, Some(101)).unwrap();
        let row = thala_store::facts::load_refresh_freshness(&connection)
            .unwrap()
            .remove(0);
        assert!(row.last_error.is_none());
        assert!(row.last_ok_unix.is_some());
    }

    #[test]
    fn s11_12_login_timeout_revokes_logged_in_when_credential_source_is_missing() {
        // A fresh daemon has its own scheduler clock and source generation. Other fixtures
        // advance synthetic clocks, so a mutex alone cannot guarantee that this first poll runs.
        const CHILD: &str = "THALA_WP8_CREDENTIAL_REVOCATION_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.env_clear().env(CHILD, "1").args([
                "--exact",
                "tests::s11_12_login_timeout_revokes_logged_in_when_credential_source_is_missing",
                "--nocapture",
            ]);
            forward_windows_child_env(&mut child);
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let _schedule_guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config = periodic_config(directory.path());
        let auth = directory.path().join("source/.codex/auth.json");
        fs::create_dir_all(auth.parent().unwrap()).unwrap();
        fs::write(&auth, b"{}").unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
        let idle = std::collections::BTreeSet::new();
        thala_daemon::schedule::tick(&connection, &config, 100, &idle);
        assert!(
            !thala_daemon::schedule::credential_revoked(HarnessKind::Codex),
            "steady state must not depend on the in-memory revocation set"
        );
        fs::remove_file(&auth).unwrap();
        let cached = directory.path().join("cache/.codex/auth.json");
        if cached.exists() {
            fs::remove_file(&cached).unwrap();
        }
        assert!(!thala_daemon::schedule::credential_revoked(
            HarnessKind::Codex
        ));
        assert!(thala_daemon::schedule::credential_source_missing(
            &config,
            HarnessKind::Codex
        ));
        // Like run_periodic_discovery, acknowledge queuing a pass with the current cache.
        thala_daemon::schedule::discovery_queued(HarnessKind::Codex);
        let previous = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("1.0".into()),
            available_models: vec!["codex".into()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: std::collections::BTreeSet::from([
                DiscoverySignalKind::CliVersion,
                DiscoverySignalKind::LoginStatus,
            ]),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
        };
        let mut records = std::collections::BTreeMap::from([(previous.harness, previous.clone())]);
        super::persist_discovery(&records, &connection, None, true, None).unwrap();
        let observed = 110;
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(DiscoveryRecord {
                login: LoginState::Unknown,
                signals: std::collections::BTreeSet::from([DiscoverySignalKind::CliVersion]),
                observed_unix: observed,
                ..previous
            })
            .unwrap();
        drop(sender);
        let mut pending = std::collections::BTreeSet::from([HarnessKind::Codex]);
        let mut errors = std::collections::BTreeMap::new();
        super::drain_discovery(
            &mut vec![receiver],
            &mut std::collections::VecDeque::new(),
            &mut pending,
            &mut records,
            &mut errors,
            &connection,
            &config,
            None,
        )
        .unwrap();
        let (durable, _) =
            thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
        assert_eq!(durable[0].login, LoginState::LoggedOut);
        assert_eq!(
            durable[0].login_failure_valid_until_unix,
            Some(observed + 3600)
        );
    }

    #[test]
    fn s11_12_discovery_persist_single_entry_no_duplicate_snapshot() {
        let _schedule_guard = DISCOVERY_SCHEDULE_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&path).unwrap();
        let other = thala_store::connection::open_path(&path).unwrap();
        let record: DiscoveryRecord = serde_json::from_value(serde_json::json!({
            "harness": "codex", "cli_present": true, "version": "1.0", "available_models": ["codex"],
            "login": "logged_in", "quota_readable": false, "skill_support": "unknown",
            "signals": ["cli_version", "login_status"], "observed_unix": 100
        })).unwrap();
        let body = thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: vec![thala_domain::authorization::AgentModel {
                harness: "codex".into(),
                model: "codex".into(),
            }],
            discovered: vec![record.clone()],
        };
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let other_barrier = barrier.clone();
        let writer = std::thread::spawn(move || {
            other_barrier.wait();
            thala_store::write::persist_discovery_batch(&other, &body, None, 100).unwrap();
        });
        barrier.wait();
        super::persist_discovery(
            &std::collections::BTreeMap::from([(HarnessKind::Codex, record)]),
            &connection,
            None,
            true,
            None,
        )
        .unwrap();
        writer.join().unwrap();
        let count: u64 = connection
            .query_row(
                "SELECT count(*) FROM snapshots WHERE kind='agent_capability'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn m6_a3_3_container_never_falls_back_to_same_uid() {
        use thala_daemon::config::DeploymentKind::{Container, Local};
        let directory = tempfile::tempdir().unwrap();
        let paths = thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        let config_for = |deployment: &str, same_uid: bool| -> thala_daemon::config::DaemonConfig {
            serde_json::from_value(
                serde_json::json!({"paths": paths, "repo_dir": directory.path(),
                "harness_tables": [], "persona_uids": {}, "core_uid": null,
                "same_uid_execution_enabled": same_uid,
                "discovery_concurrency": 1, "launch_quota_max_age_secs": 1,
                "job_timeout_secs": {}, "gate_timeout_secs": 1, "straggler_grace_secs": 1,
                "kill_grace_secs": 1, "retention_secs": 1, "tick_interval_ms": 10,
                "worktree_capacity": 1, "job_git_identity": ["Test", "test@example.invalid"],
                "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
                "deployment": deployment}),
            )
            .unwrap()
        };
        // Container 且隔離不成立：same_uid=true 也拒絕，不退為同 UID。
        let container = config_for("container", true);
        assert_eq!(container.deployment, Container);
        let error = super::resolve_trust_mode(&container, false, false).unwrap_err();
        assert!(error.to_string().contains("不退為同 UID"), "{error}");
        // Container 且隔離成立：行為不變。
        assert_eq!(
            super::resolve_trust_mode(&container, true, false).unwrap(),
            (super::TrustMode::UidSeparated, true)
        );
        // Container 未啟用同 UID：維持 Observe。
        assert_eq!(
            super::resolve_trust_mode(&config_for("container", false), false, false).unwrap(),
            (super::TrustMode::Observe, false)
        );
        // Local：行為不變。
        let local = config_for("local", true);
        assert_eq!(local.deployment, Local);
        assert_eq!(
            super::resolve_trust_mode(&local, false, false).unwrap(),
            (super::TrustMode::SameUidOptIn, true)
        );
        assert_eq!(
            super::resolve_trust_mode(&config_for("local", false), false, false).unwrap(),
            (super::TrustMode::Observe, false)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn startup_uid_exclusivity_applicability() {
        let directory = tempfile::tempdir().unwrap();
        let paths = thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        let base = serde_json::json!({
            "paths": paths, "repo_dir": directory.path(), "harness_tables": [],
            "persona_uids": {"builder": [23001, 23004]}, "core_uid": [23003, 23003],
            "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 1, "job_timeout_secs": {}, "gate_timeout_secs": 1,
            "straggler_grace_secs": 1, "kill_grace_secs": 1, "retention_secs": 1,
            "tick_interval_ms": 10, "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {}, "deployment": "local",
            "managed_release": true
        });
        let check = |value, root| {
            let config = serde_json::from_value(value).unwrap();
            super::needs_startup_uid_exclusivity(&config, root)
        };
        assert!(check(base.clone(), true));
        assert!(!check(base.clone(), false));
        for (key, value) in [
            ("deployment", serde_json::json!("container")),
            ("managed_release", serde_json::json!(false)),
            ("persona_uids", serde_json::json!({})),
            ("core_uid", serde_json::Value::Null),
        ] {
            let mut modified = base.clone();
            modified[key] = value;
            assert!(!check(modified.clone(), true));
            assert!(!check(modified, false));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn startup_uid_exclusivity_verdicts() {
        use thala_daemon::deployment::{
            CollisionRecord, ExclusivityVerdict, IncompleteReason, InventorySourceKind,
            ResourceKind, ResourceRecord, UnprovenRecord,
        };
        assert!(super::startup_uid_exclusivity_result(Ok(ExclusivityVerdict::Exclusive)).is_ok());
        let collisions = (0..7)
            .map(|i| CollisionRecord {
                source: InventorySourceKind::Nss,
                resource: ResourceRecord::new(ResourceKind::Uid(i), format!("label-{i}"), false),
            })
            .collect();
        let (entry, error) =
            super::startup_uid_exclusivity_result(Ok(ExclusivityVerdict::Collision {
                collisions,
                unproven: vec![],
            }))
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("UID 專屬性"));
        assert!(entry.detail.contains("帳號"));
        assert!(entry.detail.contains("label-4"));
        assert!(!entry.detail.contains("label-5"));
        let (entry, error) =
            super::startup_uid_exclusivity_result(Ok(ExclusivityVerdict::Unproven {
                unproven: vec![
                    UnprovenRecord {
                        source: InventorySourceKind::Processes,
                        reason: IncompleteReason::Timeout,
                    },
                    UnprovenRecord {
                        source: InventorySourceKind::Containers,
                        reason: IncompleteReason::PermissionDenied,
                    },
                ],
            }))
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(entry.detail.contains("程序") && entry.detail.contains("Timeout"));
        assert!(entry.detail.contains("容器對映") && entry.detail.contains("PermissionDenied"));
        let (entry, error) = super::startup_uid_exclusivity_result(Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "設定原因",
        )))
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(entry.detail.contains("設定原因"));
        assert_eq!(
            entry.kind,
            thala_domain::projection::DoctorKind::UidSeparationUnavailable
        );
        assert!(entry.claim.is_none() && entry.job.is_none());
    }

    #[test]
    fn managed_local_uid_isolation_requires_a_lease_pool() {
        let directory = tempfile::tempdir().unwrap();
        let paths = thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        let base = serde_json::json!({
            "paths": paths, "repo_dir": directory.path(), "harness_tables": [],
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": true,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 1,
            "job_timeout_secs": {}, "gate_timeout_secs": 1, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 1, "tick_interval_ms": 10,
            "worktree_capacity": 1, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "local", "managed_release": true, "uid_pools": {}
        });
        let config_for = |value| -> thala_daemon::config::DaemonConfig {
            serde_json::from_value(value).unwrap()
        };
        for pools in [
            serde_json::json!({}),
            serde_json::json!({"builder": [], "reviewer": []}),
        ] {
            let mut value = base.clone();
            value["uid_pools"] = pools;
            let error = super::resolve_trust_mode(&config_for(value), true, true).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            for expected in ["uid_pools", "受管", "逐 job 租約", "非 root", "同 UID"] {
                assert!(error.to_string().contains(expected), "{error}");
            }
        }
        let mut value = base.clone();
        value["uid_pools"] = serde_json::json!({"builder": [[24000, 24000]], "reviewer": []});
        assert_eq!(
            super::resolve_trust_mode(&config_for(value), true, true).unwrap(),
            (super::TrustMode::UidSeparated, true)
        );
        let mut value = base.clone();
        value.as_object_mut().unwrap().remove("managed_release");
        assert_eq!(
            super::resolve_trust_mode(&config_for(value), true, true).unwrap(),
            (super::TrustMode::UidSeparated, true)
        );
        let mut value = base.clone();
        value["deployment"] = serde_json::json!("container");
        assert_eq!(
            super::resolve_trust_mode(&config_for(value), true, true).unwrap(),
            (super::TrustMode::UidSeparated, true)
        );
        let config = config_for(base);
        assert_eq!(
            super::resolve_trust_mode(&config, false, false).unwrap(),
            (super::TrustMode::SameUidOptIn, true)
        );
        let error = super::resolve_trust_mode(&config, false, true).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("同 UID 模式不得以 root 執行"));
        let mut config = config;
        config.same_uid_execution_enabled = false;
        assert_eq!(
            super::resolve_trust_mode(&config, false, true).unwrap(),
            (super::TrustMode::Observe, false)
        );
    }

    #[test]
    fn m6_local_root_same_uid_is_denied() {
        let directory = tempfile::tempdir().unwrap();
        let paths = thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        let config: thala_daemon::config::DaemonConfig =
            serde_json::from_value(serde_json::json!({
                "paths": paths, "repo_dir": directory.path(), "harness_tables": [],
                "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": true,
                "discovery_concurrency": 1, "launch_quota_max_age_secs": 1,
                "job_timeout_secs": {}, "gate_timeout_secs": 1, "straggler_grace_secs": 1,
                "kill_grace_secs": 1, "retention_secs": 1, "tick_interval_ms": 10,
                "worktree_capacity": 1, "job_git_identity": ["Test", "test@example.invalid"],
                "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
                "deployment": "local"
            }))
            .unwrap();
        let error = super::resolve_trust_mode(&config, false, true).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("同 UID 模式不得以 root 執行"));
        assert!(error.to_string().contains("非 root 帳號"));
        assert_eq!(
            super::resolve_trust_mode(&config, true, true).unwrap(),
            (super::TrustMode::UidSeparated, true)
        );
        let mut observe = config;
        observe.same_uid_execution_enabled = false;
        assert_eq!(
            super::resolve_trust_mode(&observe, false, true).unwrap(),
            (super::TrustMode::Observe, false)
        );
    }

    #[test]
    fn s11_12_container_discovery_rejects_missing_null_root_and_shared_uid() {
        let directory = tempfile::tempdir().unwrap();
        let paths = thala_daemon::config::runtime_paths_from(directory.path(), directory.path());
        let base = serde_json::json!({"paths": paths, "repo_dir": directory.path(),
            "harness_tables": [], "persona_uids": {"builder": [23100, 23100]},
            "core_uid": [23003,23003], "same_uid_execution_enabled": false,
            "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
            "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "container", "uid_pools": {"builder": [[24000,24000]]}
        });
        for uid in [
            None,
            Some(serde_json::Value::Null),
            Some(serde_json::json!([0, 0])),
            Some(serde_json::json!([23003, 23003])),
            Some(serde_json::json!([23100, 23100])),
            Some(serde_json::json!([24000, 24000])),
        ] {
            let mut value = base.clone();
            if let Some(uid) = uid {
                value["discovery_uid"] = uid;
            }
            let config: thala_daemon::config::DaemonConfig = serde_json::from_value(value).unwrap();
            assert!(
                super::queue_daemon_discovery(&config, vec![]).is_err(),
                "unsafe UID accepted: {:?}",
                config.discovery_uid
            );
        }
    }

    #[cfg(unix)]
    fn write_core_stub(executable: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        super::executable::write_script(
            executable,
            "#!/bin/sh -u\nprintf '%s' \"$0\" > \"${THALA_CONFIG%/*}/spawned-core\"\n",
        );
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn s17c_2_fresh_volume_core_init_then_daemon_starts_selected_release() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let config: thala_daemon::config::DaemonConfig =
            serde_json::from_value(serde_json::json!({
                "paths": {
                    "state_dir": root, "state_db": root.join("state.db"),
                    "runtime_root": root, "worktree_root": root, "isolation_root": root,
                    "job_home_root": root, "skill_mount_root": root, "skills_root": root,
                    "skill_cache_root": root, "credential_source_home": root,
                    "monitor_endpoint": root.join("monitor"), "release_root": root.join("releases")
                },
                "repo_dir": root, "harness_tables": [], "persona_uids": {}, "core_uid": null,
                "same_uid_execution_enabled": true, "discovery_concurrency": 1,
                "launch_quota_max_age_secs": 1, "job_timeout_secs": {}, "gate_timeout_secs": 1,
                "straggler_grace_secs": 1, "kill_grace_secs": 1, "retention_secs": 1,
                "tick_interval_ms": 10, "worktree_capacity": 1,
                "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
                "inherited_env": {}, "toolchain_executables": {}, "deployment": "container"
            }))
            .unwrap();
        let release = root.join("releases/current");
        fs::create_dir_all(&release).unwrap();
        let executable = release.join("thala-core");
        let observed = root.join("spawned-core");
        write_core_stub(&executable);
        let mut child = super::spawn_core(
            &config,
            &root.join("daemon.json"),
            super::TrustMode::SameUidOptIn,
            "test-instance",
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(
            fs::read_to_string(&observed).unwrap(),
            executable.to_string_lossy()
        );
        fs::remove_file(&executable).unwrap();
        let error = super::spawn_core(
            &config,
            &root.join("daemon.json"),
            super::TrustMode::SameUidOptIn,
            "test-instance",
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(
            error.to_string().contains(executable.to_str().unwrap()),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_spawns_selected_release_and_refuses_missing_current() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let config: thala_daemon::config::DaemonConfig =
            serde_json::from_value(serde_json::json!({
                "paths": {
                    "state_dir": root, "state_db": root.join("state.db"),
                    "runtime_root": root, "worktree_root": root, "isolation_root": root,
                    "job_home_root": root, "skill_mount_root": root, "skills_root": root,
                    "skill_cache_root": root, "credential_source_home": root,
                    "monitor_endpoint": root.join("monitor"), "release_root": root.join("releases")
                },
                "repo_dir": root, "harness_tables": [], "persona_uids": {}, "core_uid": null,
                "same_uid_execution_enabled": true, "discovery_concurrency": 1,
                "launch_quota_max_age_secs": 1, "job_timeout_secs": {}, "gate_timeout_secs": 1,
                "straggler_grace_secs": 1, "kill_grace_secs": 1, "retention_secs": 1,
                "tick_interval_ms": 10, "worktree_capacity": 1,
                "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
                "inherited_env": {}, "toolchain_executables": {}, "deployment": "local", "managed_release": true
            }))
            .unwrap();
        let release = root.join("releases/current");
        fs::create_dir_all(&release).unwrap();
        let executable = release.join("thala-core");
        let observed = root.join("spawned-core");
        write_core_stub(&executable);
        let mut child = super::spawn_core(
            &config,
            &root.join("daemon.json"),
            super::TrustMode::SameUidOptIn,
            "test-instance",
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(
            fs::read_to_string(&observed).unwrap(),
            executable.to_string_lossy()
        );
        fs::remove_file(&executable).unwrap();
        let error = super::spawn_core(
            &config,
            &root.join("daemon.json"),
            super::TrustMode::SameUidOptIn,
            "test-instance",
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(
            error.to_string().contains(executable.to_str().unwrap()),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn store_doctor_entries_keep_existing_duplicates_and_append_unseen_entries_in_order() {
        let entry = |detail: &str| DoctorEntry {
            kind: DoctorKind::UnexpectedEgress,
            claim: None,
            job: None,
            detail: detail.to_owned(),
        };
        let mut other = entry("a");
        other.kind = DoctorKind::CoreRestartsExhausted;
        let mut entries = vec![entry("a"), entry("b"), entry("a")];
        let derived = vec![
            entry("z"),
            entry("a"),
            other.clone(),
            entry("c"),
            entry("b"),
        ];
        let mut empty = Vec::new();
        super::merge_store_doctor_entries(&mut empty, derived.clone());
        assert_eq!(empty, derived);
        super::merge_store_doctor_entries(&mut entries, derived);
        super::merge_store_doctor_entries(&mut entries, Vec::new());
        assert_eq!(
            entries,
            [
                entry("a"),
                entry("b"),
                entry("a"),
                entry("z"),
                other,
                entry("c")
            ]
        );
    }

    #[test]
    fn s17c_6_main_loop_doctor_file_keeps_container_warning_across_ticks() {
        let state_dir = std::env::temp_dir().join(format!(
            "thala-main-loop-doctor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&state_dir).unwrap();
        let unrelated = DoctorEntry {
            kind: DoctorKind::CoreRestartsExhausted,
            claim: None,
            job: None,
            detail: "Core exceeded the restart limit".to_owned(),
        };
        let docker_api = DoctorEntry {
            kind: DoctorKind::DockerApiReachable,
            claim: None,
            job: None,
            detail: "error: Docker API is reachable".to_owned(),
        };

        for _ in 0..3 {
            write_daemon_doctor(
                state_dir.to_str().unwrap(),
                std::slice::from_ref(&unrelated),
                Some(docker_api.clone()),
            )
            .unwrap();
            let bytes = fs::read(state_dir.join("daemon-doctor.json")).unwrap();
            let decoded: Vec<DoctorEntry> = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(decoded.len(), 2);
            assert!(decoded.iter().any(|entry| {
                entry.kind == DoctorKind::DockerApiReachable && entry.detail.starts_with("error:")
            }));
            assert!(decoded
                .iter()
                .any(|entry| entry.kind == DoctorKind::CoreRestartsExhausted));
        }

        fs::remove_dir_all(state_dir).unwrap();
    }

    #[test]
    fn monitor_endpoint_uses_state_directory_digest_prefix() {
        let state_dir = r"C:\thala\state";
        let digest = Digest::of(&state_dir).to_string();
        assert_eq!(
            monitor_endpoint_for_windows(state_dir),
            format!(r"\\.\pipe\thala-monitor-{}", &digest[..8])
        );
        assert_eq!(
            normalize_monitor_endpoint(state_dir, r"C:\thala\state\monitor.sock", true),
            monitor_endpoint_for_windows(state_dir)
        );
        assert_eq!(
            normalize_monitor_endpoint(state_dir, r"\\.\pipe\custom-monitor", true),
            r"\\.\pipe\custom-monitor"
        );
        assert_eq!(
            normalize_monitor_endpoint(state_dir, r"C:\thala\state\monitor.sock", false),
            r"C:\thala\state\monitor.sock"
        );
    }

    #[test]
    fn core_lock_diagnostic_logs_only_observation_changes() {
        let mut previous = None;
        let first = CoreLockObservation::HeldIdentified {
            pid: 41,
            process_start_time: 92,
            alive: true,
        };
        assert!(should_log_core_lock_transition(&mut previous, first));
        assert!(!should_log_core_lock_transition(&mut previous, first));
        assert!(should_log_core_lock_transition(
            &mut previous,
            CoreLockObservation::HeldIdentified {
                pid: 42,
                process_start_time: 93,
                alive: true,
            }
        ));
        assert!(should_log_core_lock_transition(
            &mut previous,
            CoreLockObservation::Available
        ));
        assert!(!should_log_core_lock_transition(
            &mut previous,
            CoreLockObservation::Available
        ));
    }

    #[cfg(unix)]
    #[test]
    fn core_lock_probe_releases_its_own_lock_even_with_an_inherited_descriptor() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("core.lock");
        let probe = open_lock_file(&path).unwrap();
        let inherited = probe.try_clone().unwrap();
        assert!(super::probe_core_lock(probe).unwrap());
        let core = open_lock_file(&path).unwrap();
        assert!(try_lock(&core).unwrap());
        assert!(!super::probe_core_lock(open_lock_file(&path).unwrap()).unwrap());
        drop(inherited);
        assert!(!super::probe_core_lock(open_lock_file(&path).unwrap()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn core_lock_symlink_is_refused_and_its_target_keeps_owner_and_mode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let state = tempfile::tempdir().unwrap();
        let target = state.path().join("other-file");
        fs::write(&target, b"not the lock").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        let before = fs::metadata(&target).unwrap();
        let core_lock = state.path().join("core.lock");
        std::os::unix::fs::symlink(&target, &core_lock).unwrap();

        // The owner is the test's own, so the owner change that would follow the link succeeds without root.
        let error = super::open_core_lock_at(&core_lock, Some((before.uid(), before.gid())))
            .expect_err("a symlinked core.lock must not be opened");
        assert_eq!(error.raw_os_error(), Some(libc::ELOOP), "{error}");
        assert!(
            fs::symlink_metadata(&core_lock)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the symlink must stay in place"
        );
        let after = fs::metadata(&target).unwrap();
        assert_eq!(after.permissions().mode() & 0o777, 0o644);
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        assert_eq!(fs::read(&target).unwrap(), b"not the lock");
    }

    #[test]
    fn m3_wp7_os_lock_ignores_empty_and_partial_diagnostic_contents() {
        let state = tempfile::tempdir().unwrap();
        let lock_path = state.path().join("daemon.lock");
        for bytes in [b"".as_slice(), b"{ half-written".as_slice()] {
            fs::write(&lock_path, bytes).unwrap();
            let acquired = acquire_daemon_lock(state.path())
                .expect("an available lock is acquired without writing identity bytes");
            // A concurrent fork can retain this open-file description until exec.
            let inherited = acquired.try_clone().unwrap();
            #[allow(clippy::incompatible_msrv)]
            acquired.unlock().unwrap();
            drop(acquired);
            assert_eq!(fs::read(&lock_path).unwrap(), bytes);

            let holder = open_lock_file(&lock_path).unwrap();
            assert!(try_lock(&holder).unwrap());
            let error = acquire_daemon_lock(state.path())
                .expect_err("an OS-locked file cannot be taken over from its contents");
            assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
            #[allow(clippy::incompatible_msrv)]
            holder.unlock().unwrap();
            drop(holder);
            drop(inherited);
            assert_eq!(fs::read(&lock_path).unwrap(), bytes);
        }
    }

    #[test]
    fn m3_wp7_concurrent_daemon_lock_acquisition_has_one_winner() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().to_owned();
        let start = std::sync::Arc::new(std::sync::Barrier::new(3));
        let finish = std::sync::Arc::new(std::sync::Barrier::new(3));
        let (tx, rx) = std::sync::mpsc::channel();
        let workers = (0..2)
            .map(|_| {
                let path = path.clone();
                let start = std::sync::Arc::clone(&start);
                let finish = std::sync::Arc::clone(&finish);
                let tx = tx.clone();
                std::thread::spawn(move || {
                    start.wait();
                    let lock = acquire_daemon_lock(&path);
                    tx.send(lock.is_ok()).unwrap();
                    finish.wait();
                    drop(lock);
                })
            })
            .collect::<Vec<_>>();
        start.wait();
        let winners = [rx.recv().unwrap(), rx.recv().unwrap()]
            .into_iter()
            .filter(|won| *won)
            .count();
        finish.wait();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(
            winners, 1,
            "the creation window is serialized by the OS lock"
        );
    }

    #[test]
    fn s11_7_daemon_deadlines_pin_production_timeout_and_backoff_values() {
        let deadlines = DaemonDeadlines::production(25);
        assert_eq!(
            deadlines.runtime_record_timeout,
            std::time::Duration::from_secs(10)
        );
        assert_eq!(
            deadlines.core_restart_window,
            std::time::Duration::from_secs(30)
        );
        assert_eq!(
            deadlines.core_restart_initial_backoff,
            std::time::Duration::from_secs(1)
        );
        assert_eq!(
            deadlines.core_restart_max_backoff,
            std::time::Duration::from_secs(60)
        );
        assert_eq!(
            deadlines.loop_interval,
            std::time::Duration::from_millis(25)
        );
        assert_eq!(
            DaemonDeadlines::production(1).loop_interval,
            std::time::Duration::from_millis(10),
            "production loop keeps its 10 ms lower bound"
        );
    }

    #[test]
    fn s17c_8_injected_runtime_instance_overrides_boot_epoch() {
        let boot_epoch_read = std::cell::Cell::new(false);
        let (source, epoch) = runtime_epoch_from(Some(OsString::from("ri-wp7-test")), || {
            boot_epoch_read.set(true);
            Ok("boot-epoch".to_owned())
        })
        .unwrap();
        assert_eq!(source, RuntimeInstanceSource::Injected);
        assert_eq!(epoch, "ri-wp7-test");
        assert!(
            !boot_epoch_read.get(),
            "injected epoch must take precedence"
        );

        let (injected, _) = runtime_instance_for(None, source, &epoch, 1);
        let (boot, _) =
            runtime_instance_for(None, RuntimeInstanceSource::BootEpoch, "boot-epoch", 1);
        assert_ne!(injected.runtime_instance_id, boot.runtime_instance_id);
        assert_eq!(injected.epoch, "ri-wp7-test");
    }

    #[test]
    fn crash_point_arming_maps_launch_and_wrapper_failpoints() {
        let mappings = [
            (
                "launch_after_runtime_dir_created",
                CrashPoint::LaunchAfterRuntimeDirCreated,
            ),
            (
                "launch_after_job_home_created",
                CrashPoint::LaunchAfterJobHomeCreated,
            ),
            (
                "launch_after_skills_materialized",
                CrashPoint::LaunchAfterSkillsMaterialized,
            ),
            (
                "launch_after_launch_pending_recorded",
                CrashPoint::LaunchAfterLaunchPendingRecorded,
            ),
            ("worktree_after_intent", CrashPoint::WorktreeAfterIntent),
            ("worktree_after_add", CrashPoint::WorktreeAfterAdd),
            (
                "launch_after_launch_json",
                CrashPoint::LaunchAfterLaunchJson,
            ),
            ("launch_after_spawn", CrashPoint::LaunchAfterSpawn),
            (
                "wrapper_runtime_tmp_written",
                CrashPoint::WrapperRuntimeTmpWritten,
            ),
            (
                "wrapper_after_runtime_json",
                CrashPoint::WrapperAfterRuntimeJson,
            ),
            (
                "launch_after_runtime_observed_before_sqlite",
                CrashPoint::LaunchAfterRuntimeObservedBeforeSqlite,
            ),
            (
                "wrapper_terminal_tmp_written",
                CrashPoint::WrapperTerminalTmpWritten,
            ),
            (
                "launch_after_sqlite_launch",
                CrashPoint::LaunchAfterSqliteLaunch,
            ),
            (
                "core_harvest_before_commit",
                CrashPoint::CoreHarvestBeforeCommit,
            ),
            (
                "git_after_ref_update_before_result",
                CrashPoint::GitAfterRefUpdateBeforeResult,
            ),
            (
                "core_candidate_accepted_before_ref_intent",
                CrashPoint::CoreCandidateAcceptedBeforeRefIntent,
            ),
            (
                "worktree_after_ref_persisted_before_deleted",
                CrashPoint::WorktreeAfterRefPersistedBeforeDeleted,
            ),
            (
                "worktree_after_deleted_before_remove",
                CrashPoint::WorktreeAfterDeletedBeforeRemove,
            ),
            (
                "core_dispatch_after_commit",
                CrashPoint::CoreDispatchAfterCommit,
            ),
        ];
        for (name, point) in mappings {
            assert_eq!(parse_crash_point(name), Some(point), "{name}");
        }
        assert_eq!(parse_crash_point("not_a_crash_point"), None);
    }

    #[test]
    fn daemon_ready_writer_uses_fixed_fields_and_null_for_observe_mode() {
        let root = tempfile::tempdir().unwrap();
        let ready = DaemonReady {
            runtime_instance_id: "ri-observe".into(),
            daemon_pid: 19,
            daemon_start_unix: 23,
            monitor_wire: None,
            monitor_endpoint: "monitor.sock".into(),
            isolation: None,
        };

        let path = write_daemon_ready(root.path().to_str().unwrap(), &ready).unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let fields = stored.as_object().unwrap();
        assert_eq!(fields.len(), 5);
        assert_eq!(fields["runtime_instance_id"], "ri-observe");
        assert_eq!(fields["daemon_pid"], 19);
        assert_eq!(fields["daemon_start_unix"], 23);
        assert_eq!(fields["monitor_endpoint"], "monitor.sock");
        assert!(fields["isolation"].is_null());

        let separated = DaemonReady {
            isolation: Some(JobIsolation::UidSeparated),
            ..ready
        };
        let path = write_daemon_ready(root.path().to_str().unwrap(), &separated).unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(stored["isolation"], "uid_separated");
    }
}
