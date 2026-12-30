//! M4 forge worker（規格 §10.5）。

#[cfg(any(test, feature = "test-support"))]
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thala_domain::forge::{
    ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason, ForgeRefreshVerdict, ForgeResponseKind,
};
use thala_domain::ids::Seq;
use thala_domain::intervention::ForgeIssueRecord;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::trial::{ProviderKind, ProviderThrottleRecord};

use crate::config::{DaemonConfig, ForgeAccessRecord};

mod repos;
pub use repos::{doctor_entries, request_manual_refresh};
pub(crate) use repos::{enabled as forge_enabled, route as forge_route};

#[cfg(test)]
#[path = "../tests/m7_repo_forge/requests.rs"]
mod m7_repo_forge;

pub trait ForgePort {
    fn fetch(
        &self,
        key: &ForgeObjectKey,
        etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeFetchRecord {
    pub response: ForgeResponseKind,
    pub etag: Option<String>,
    pub body: Option<SnapshotBody>,
    pub issue: Option<thala_domain::intervention::ForgeIssueRecord>,
    /// 回應是否為限流（429，或 `forbidden_is_rate_limit` 判定的 403）；決定是否寫 `ProviderKind::Github` 限流事件。
    pub rate_limited: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("gh 無法啟動：{0}")]
    Spawn(String),
    #[error("gh 逾時")]
    Timeout,
}

const FORGE_WINDOW_SECS: u64 = 3_600;
const FORGE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const DEPENDENCY_REFRESH_SECS: u64 = 3_600;

/// The daemon loop only schedules this worker.  `gh` can wait for an external response and must
/// never hold up launching unrelated ready jobs on the daemon loop thread.
static FORGE_WORKER: OnceLock<Mutex<Option<thread::JoinHandle<()>>>> = OnceLock::new();

struct GhCli {
    executable: PathBuf,
    token: String,
    path: Option<OsString>,
    #[cfg(any(test, feature = "test-support"))]
    fixture_environment: BTreeMap<OsString, OsString>,
    #[cfg(unix)]
    forge_uid: Option<(u32, u32)>,
    timeout: Duration,
}

impl GhCli {
    fn from_config(config: &DaemonConfig, access: &ForgeAccessRecord) -> Result<Self, ForgeError> {
        let token = read_token(
            Path::new(&config.paths.credential_source_dir),
            &access.token_file,
        )?;
        #[cfg(unix)]
        let forge_uid = config
            .forge_uid
            .ok_or_else(|| ForgeError::Spawn("forge 子程序需要獨立的 forge UID".to_owned()))?;
        #[cfg(any(test, feature = "test-support"))]
        let timeout = config
            .inherited_env
            .get("THALA_TEST_FORGE_TIMEOUT_MS")
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(FORGE_COMMAND_TIMEOUT);
        #[cfg(not(any(test, feature = "test-support")))]
        let timeout = FORGE_COMMAND_TIMEOUT;
        Ok(Self {
            executable: PathBuf::from("gh"),
            token,
            path: config.inherited_env.get("PATH").map(OsString::from),
            #[cfg(any(test, feature = "test-support"))]
            fixture_environment: fake_gh_environment(&config.inherited_env),
            #[cfg(unix)]
            forge_uid: Some(forge_uid),
            timeout,
        })
    }

    #[cfg(all(test, unix))]
    fn for_test(
        executable: PathBuf,
        token: String,
        fixture_environment: BTreeMap<OsString, OsString>,
    ) -> Self {
        Self {
            executable,
            token,
            path: None,
            #[cfg(any(test, feature = "test-support"))]
            fixture_environment,
            #[cfg(unix)]
            forge_uid: None,
            timeout: FORGE_COMMAND_TIMEOUT,
        }
    }

    fn command_for(&self, key: &ForgeObjectKey, etag: Option<&str>) -> Result<Command, ForgeError> {
        let endpoint = endpoint_for(key)?;
        let mut command = Command::new(&self.executable);
        command.arg("api").arg("--include");
        if let Some(etag) = etag {
            command.arg("-H").arg(format!("If-None-Match: {etag}"));
        }
        command
            .arg(endpoint)
            .env_clear()
            .env("GH_TOKEN", &self.token)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(any(test, feature = "test-support"))]
        command.envs(&self.fixture_environment);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        #[cfg(unix)]
        if let Some((uid, gid)) = self.forge_uid {
            use std::os::unix::process::CommandExt;
            command.uid(uid).gid(gid);
        }
        Ok(command)
    }
}

impl ForgePort for GhCli {
    fn fetch(
        &self,
        key: &ForgeObjectKey,
        etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError> {
        let output = self.output_with_timeout(self.command_for(key, etag)?)?;
        parse_gh_response(key, &output.stdout, output.status.success())
    }
}

impl GhCli {
    fn output_with_timeout(
        &self,
        mut command: Command,
    ) -> Result<std::process::Output, ForgeError> {
        let mut child = command
            .spawn()
            .map_err(|error| ForgeError::Spawn(error.to_string()))?;
        // `gh` can return a PR response that is larger than the OS pipe buffer.  Start draining
        // both pipes before polling for exit; waiting first would deadlock a child blocked in
        // write(2), eventually turning a healthy response into a timeout/backoff.
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ForgeError::Spawn("gh stdout pipe unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ForgeError::Spawn("gh stderr pipe unavailable".into()))?;
        let (pending, done) = std::sync::mpsc::channel();
        let stdout_reader =
            crate::platform::pipe_reader(pending.clone(), move || read_pipe(stdout));
        let stderr_reader = crate::platform::pipe_reader(pending, move || read_pipe(stderr));
        let status = crate::platform::wait_for_output(
            &mut child,
            self.timeout,
            Duration::from_millis(10),
            done,
        )
        .map_err(|error| ForgeError::Spawn(error.to_string()))?
        .ok_or(ForgeError::Timeout)?;
        Ok(std::process::Output {
            status,
            stdout: join_pipe(stdout_reader)?,
            stderr: join_pipe(stderr_reader)?,
        })
    }
}

fn read_pipe(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn join_pipe(reader: thread::JoinHandle<io::Result<Vec<u8>>>) -> Result<Vec<u8>, ForgeError> {
    reader
        .join()
        .map_err(|_| ForgeError::Spawn("gh pipe reader panicked".into()))?
        .map_err(|error| ForgeError::Spawn(error.to_string()))
}

#[cfg(any(test, feature = "test-support"))]
fn fake_gh_environment(inherited_env: &BTreeMap<String, String>) -> BTreeMap<OsString, OsString> {
    ["THALA_FAKE_GH_SCENARIO", "THALA_FAKE_GH_LOG"]
        .into_iter()
        .filter_map(|name| {
            inherited_env
                .get(name)
                .map(|value| (OsString::from(name), OsString::from(value)))
        })
        .collect()
}

/// Runs the configured `gh` port. Credential failures leave only forge-dependent claims pending.
pub fn service_configured_pending(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> io::Result<()> {
    service_configured_pending_with_clock(connection, config, || now_unix)
}

fn service_configured_pending_with_clock<F>(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    now_unix: F,
) -> io::Result<()>
where
    F: FnMut() -> u64,
{
    if config.forge_hourly_limit().is_none() {
        return Ok(());
    }
    // A release switch holds all forge effects.  Do this before creating periodic intents too,
    // so the hold cannot turn into a post-restore request backlog created by this daemon.
    if connection
        .path()
        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
        || !crate::gates::git_effects_open(connection)?
    {
        return Ok(());
    }
    if !config.repos.is_empty() {
        return repos::service(connection, config, now_unix, |access| {
            GhCli::from_config(config, access)
        });
    }
    let Some(access) = config.forge.as_ref() else {
        return Ok(());
    };
    let mut now_unix = now_unix;
    // Creating a durable periodic intent is deliberately independent from reading the token.
    // A credential outage must be visible as a pending forge dependency plus ForgeDegraded,
    // not silently disable the periodic provider refresh forever.
    schedule_periodic_requests(connection, access, now_unix())?;
    let Ok(port) = GhCli::from_config(config, access) else {
        // A missing or invalid credential must not take the daemon down. The daemon's doctor
        // owner turns this condition into ForgeDegraded; until then, dependency requests remain
        // pending and unrelated work can continue.
        thala_store::write::record_refresh_freshness(
            connection,
            thala_domain::release::RefreshKind::ForgeRefresh,
            now_unix(),
            Some("forge refresh failed"),
        )
        .map_err(store_error)?;
        return Ok(());
    };
    service_pending_with_clock(connection, access, &port, now_unix)
}

/// Main daemon scheduling entry: it is intentionally the only route that spawns `gh`.
pub fn tick(connection: &rusqlite::Connection, config: &DaemonConfig) -> io::Result<()> {
    service_configured_pending_with_clock(connection, config, unix_now)
}

/// Schedule one controlled forge worker, if none is still serving durable requests.  The worker
/// opens its own SQLite connection so it can perform network I/O without borrowing the daemon
/// loop's connection or blocking the next launch pass.
pub fn tick_background(config: &DaemonConfig) -> io::Result<()> {
    if config.forge_hourly_limit().is_none()
        || crate::release::maintenance_requested(Path::new(&config.paths.state_db))
    {
        return Ok(());
    }
    let effects_open = {
        // The scheduling probe is also a daemon-owned connection. Order its open against
        // maintenance just like the worker's writable connection, and close before deregistering.
        let _registration =
            match crate::release::register_connection(Path::new(&config.paths.state_db)) {
                Ok(registration) => registration,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            };
        thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
            .is_ok_and(|connection| crate::gates::git_effects_open(&connection).unwrap_or(false))
    };
    let workers = FORGE_WORKER.get_or_init(|| Mutex::new(None));
    let mut worker = workers
        .lock()
        .map_err(|_| io::Error::other("forge worker state unavailable"))?;
    if !effects_open {
        // schedule::tick runs before the next release::process_requests step. Finish recording
        // the in-flight observation and drop its checked connection (and maintenance lock)
        // before release advances. Per-request gate checks leave all followups pending.
        // An unreadable gate/DB also holds forge without stopping unrelated daemon work.
        if let Some(running) = worker.take() {
            running
                .join()
                .map_err(|_| io::Error::other("forge worker drain failed"))?;
        }
        return Ok(());
    }
    if worker.as_ref().is_some_and(thread::JoinHandle::is_finished) {
        if let Some(finished) = worker.take() {
            let _ = finished.join();
        }
    }
    if worker.is_none() {
        let config = config.clone();
        let handle = thread::Builder::new()
            .name("thala-forge".into())
            .spawn(move || {
                let registration =
                    crate::release::register_connection(Path::new(&config.paths.state_db));
                let result = registration.and_then(|_registration| {
                    if crate::release::maintenance_requested(Path::new(&config.paths.state_db)) {
                        return Ok(());
                    }
                    thala_store::connection::open_checked(
                        Path::new(&config.paths.state_db),
                        &crate::release::daemon_schema_range(),
                        true,
                    )
                    .map_err(store_error)
                    .and_then(|connection| {
                        if crate::release::maintenance_requested(Path::new(&config.paths.state_db))
                        {
                            return Ok(());
                        }
                        service_configured_pending_with_clock(&connection, &config, unix_now)
                    })
                });
                if let Err(error) = result {
                    eprintln!("forge worker failed: {error}");
                }
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        *worker = Some(handle);
    }
    Ok(())
}

/// Return the current local reason why forge-dependent claims cannot make progress.
/// This reads only configuration and SQLite; it never runs `gh`.
pub fn doctor_entry(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> Option<thala_domain::projection::DoctorEntry> {
    crate::monitor::m4::forge::configure(config);
    let access = config.forge.as_ref()?;
    let degraded = |detail: String| thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::ForgeDegraded,
        claim: None,
        job: None,
        detail,
    };
    if let Err(error) = GhCli::from_config(config, access) {
        return Some(degraded(format!("forge credential unavailable: {error}")));
    }
    forge_doctor_from_store(connection, access, now_unix)
}

/// Report 可讀的 forge 狀態；只查 store，不檢查憑證或執行 forge worker。
pub(crate) fn forge_doctor_from_store(
    connection: &rusqlite::Connection,
    access: &ForgeAccessRecord,
    now_unix: u64,
) -> Option<thala_domain::projection::DoctorEntry> {
    forge_doctor_for(connection, access.hourly_request_limit, now_unix, |_| true)
}

fn forge_doctor_for(
    connection: &rusqlite::Connection,
    limit: u32,
    now_unix: u64,
    applies: impl Fn(&ForgeObjectKey) -> bool,
) -> Option<thala_domain::projection::DoctorEntry> {
    let degraded = |detail: String| thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::ForgeDegraded,
        claim: None,
        job: None,
        detail,
    };
    let pending = match thala_store::facts::load_forge_refresh_requests(connection, true) {
        Ok(pending) => pending,
        Err(error) => return Some(degraded(format!("forge state unavailable: {error}"))),
    };
    if !pending.iter().any(|request| applies(&request.key)) {
        return None;
    }
    let budget = match thala_store::facts::load_external_api_budget(
        connection,
        now_unix,
        limit,
        FORGE_WINDOW_SECS,
    ) {
        Ok(budget) => budget,
        Err(error) => return Some(degraded(format!("forge budget unavailable: {error}"))),
    };
    match thala_domain::forge::forge_refresh_verdict(&budget, now_unix) {
        ForgeRefreshVerdict::BudgetExhausted { until_unix } => {
            Some(thala_domain::projection::DoctorEntry {
                kind: thala_domain::projection::DoctorKind::ForgeBudgetExhausted,
                claim: None,
                job: None,
                detail: format!("forge request budget exhausted until {until_unix}"),
            })
        }
        ForgeRefreshVerdict::Deferred { until_unix } => {
            Some(degraded(format!("forge backoff until {until_unix}")))
        }
        ForgeRefreshVerdict::Allowed => None,
    }
}

/// Service durable refresh intents with an injected forge port. The caller must pass a port whose
/// `fetch` performs the actual `gh` spawn; the request reservation below therefore always commits
/// before an external request can leave the process (D-30).
pub fn service_pending(
    connection: &rusqlite::Connection,
    access: &ForgeAccessRecord,
    now_unix: u64,
    port: &dyn ForgePort,
) -> io::Result<()> {
    service_pending_with_clock(connection, access, port, || now_unix)
}

fn service_pending_with_clock<F>(
    connection: &rusqlite::Connection,
    access: &ForgeAccessRecord,
    port: &dyn ForgePort,
    now_unix: F,
) -> io::Result<()>
where
    F: FnMut() -> u64,
{
    service_selected_pending(connection, now_unix, |key| {
        key.repo_object().is_none().then_some((access, port))
    })
}

fn service_selected_pending<'a, F>(
    connection: &rusqlite::Connection,
    mut now_unix: F,
    select: impl Fn(&ForgeObjectKey) -> Option<(&'a ForgeAccessRecord, &'a dyn ForgePort)>,
) -> io::Result<()>
where
    F: FnMut() -> u64,
{
    if connection
        .path()
        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
    {
        return Ok(());
    }
    let requests =
        thala_store::facts::load_forge_refresh_requests(connection, true).map_err(store_error)?;
    for request in requests {
        let Some((access, port)) = select(&request.key) else {
            continue;
        };
        if connection
            .path()
            .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
            || !crate::gates::git_effects_open(connection)?
        {
            break;
        }
        let request_now = now_unix();
        let verdict = thala_store::write::reserve_forge_api_request(
            connection,
            request_now,
            access.hourly_request_limit,
            FORGE_WINDOW_SECS,
        )
        .map_err(store_error)?;
        #[cfg(feature = "test-support")]
        if let ForgeRefreshVerdict::Deferred { until_unix } = verdict {
            // 回報實際核對的時刻與資料庫期限，讓測試等到這一輪判斷完成。
            if let Some(clock) = TEST_FORGE_CLOCK.get() {
                fs::write(
                    clock.with_extension("deferred"),
                    format!("{request_now} {until_unix}"),
                )?;
            }
        }
        match verdict {
            ForgeRefreshVerdict::Allowed => {
                let first = service_request(
                    connection,
                    &request.key,
                    request.requested_seq,
                    access,
                    request_now / FORGE_WINDOW_SECS * FORGE_WINDOW_SECS,
                    port,
                    &mut now_unix,
                )?;
                if first == RequestDisposition::NeedsUnconditionalRetry {
                    if connection
                        .path()
                        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
                        || !crate::gates::git_effects_open(connection)?
                    {
                        break;
                    }
                    let retry_now = now_unix();
                    match thala_store::write::reserve_forge_api_request(
                        connection,
                        retry_now,
                        access.hourly_request_limit,
                        FORGE_WINDOW_SECS,
                    )
                    .map_err(store_error)?
                    {
                        ForgeRefreshVerdict::Allowed => {
                            service_request_without_condition(
                                connection,
                                &request.key,
                                request.requested_seq,
                                access,
                                retry_now / FORGE_WINDOW_SECS * FORGE_WINDOW_SECS,
                                port,
                                &mut now_unix,
                            )?;
                        }
                        ForgeRefreshVerdict::Deferred { .. }
                        | ForgeRefreshVerdict::BudgetExhausted { .. } => break,
                    }
                }
            }
            ForgeRefreshVerdict::Deferred { .. } | ForgeRefreshVerdict::BudgetExhausted { .. } => {
                // All remaining requests share this configured forge window/backoff. Leave them
                // pending so only claims that depend on their observations remain Waiting.
                break;
            }
        }
    }
    Ok(())
}

fn schedule_periodic_requests(
    connection: &rusqlite::Connection,
    access: &ForgeAccessRecord,
    now_unix: u64,
) -> io::Result<()> {
    schedule_periodic_for(connection, access, None, now_unix)
}

fn schedule_periodic_for(
    connection: &rusqlite::Connection,
    access: &ForgeAccessRecord,
    repo_id: Option<&str>,
    now_unix: u64,
) -> io::Result<()> {
    if access.periodic_secs == 0 {
        return Ok(());
    }
    let records = thala_store::facts::load_forge_etags(connection).map_err(store_error)?;
    let provider = ForgeObjectKey("provider:github".into());
    let provider = match repo_id {
        Some(repo_id) => provider.for_repo(repo_id),
        None => provider,
    };
    let mut keys = records
        .iter()
        .filter(|record| record.key == provider)
        .filter(|record| now_unix.saturating_sub(record.fetched_unix) >= access.periodic_secs)
        .map(|record| record.key.clone())
        .collect::<Vec<_>>();
    if !records.iter().any(|record| record.key == provider) {
        keys.push(provider);
    }
    // Coalescing keeps one pending request, while actual PR references retain every live claim's
    // dependency. Periodic responses never extend retention after the last claim closes.
    let active_dependency_keys = thala_store::forge::load_active_forge_dependency_keys(
        connection,
        &access.repo_slug,
        repo_id,
    )
    .map_err(store_error)?;
    keys.extend(
        active_dependency_keys
            .into_iter()
            .filter(|key| key.0 != "provider:github")
            .filter(|key| {
                records
                    .iter()
                    .find(|record| record.key == *key)
                    .is_some_and(|record| {
                        now_unix.saturating_sub(record.fetched_unix) >= DEPENDENCY_REFRESH_SECS
                    })
            }),
    );
    for key in keys {
        thala_store::write::request_forge_refresh(
            connection,
            &ForgeRefreshIntent {
                key,
                reason: ForgeRefreshReason::Periodic,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .map_err(store_error)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestDisposition {
    Finished,
    NeedsUnconditionalRetry,
}

fn service_request<F>(
    connection: &rusqlite::Connection,
    key: &ForgeObjectKey,
    requested_seq: Seq,
    access: &ForgeAccessRecord,
    request_window_start_unix: u64,
    port: &dyn ForgePort,
    now_unix: &mut F,
) -> io::Result<RequestDisposition>
where
    F: FnMut() -> u64,
{
    service_request_inner(
        connection,
        key,
        requested_seq,
        access,
        request_window_start_unix,
        port,
        false,
        now_unix,
    )
}

fn service_request_without_condition<F>(
    connection: &rusqlite::Connection,
    key: &ForgeObjectKey,
    requested_seq: Seq,
    access: &ForgeAccessRecord,
    request_window_start_unix: u64,
    port: &dyn ForgePort,
    now_unix: &mut F,
) -> io::Result<RequestDisposition>
where
    F: FnMut() -> u64,
{
    service_request_inner(
        connection,
        key,
        requested_seq,
        access,
        request_window_start_unix,
        port,
        true,
        now_unix,
    )
}

#[allow(clippy::too_many_arguments)]
fn service_request_inner<F>(
    connection: &rusqlite::Connection,
    key: &ForgeObjectKey,
    requested_seq: Seq,
    access: &ForgeAccessRecord,
    request_window_start_unix: u64,
    port: &dyn ForgePort,
    force_unconditional: bool,
    now_unix: &mut F,
) -> io::Result<RequestDisposition>
where
    F: FnMut() -> u64,
{
    if key.0.starts_with("issue:") {
        return service_issue_request(
            connection,
            key,
            requested_seq,
            access,
            request_window_start_unix,
            port,
            now_unix,
        );
    }
    let previous = thala_store::facts::load_forge_etag(connection, key).map_err(store_error)?;
    let has_snapshot = !force_unconditional
        && thala_store::facts::forge_etag_has_valid_snapshot(connection, key)
            .map_err(store_error)?;
    if connection
        .path()
        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
        || !crate::gates::git_effects_open(connection)?
    {
        // A switch may have started since reservation. Keep the durable request pending; an
        // already committed charge is conservative and is never refunded (D-30).
        return Ok(RequestDisposition::Finished);
    }
    let remote = key
        .repo_object()
        .map(|(_, object)| ForgeObjectKey(object.to_owned()));
    let fetched = port.fetch(
        remote.as_ref().unwrap_or(key),
        has_snapshot
            .then(|| previous.as_ref().and_then(|record| record.etag.as_deref()))
            .flatten(),
    );
    if connection
        .path()
        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
    {
        // The response raced maintenance. Keep its durable request pending and release the
        // connection; the next worker retries against the restored DB. The reservation remains
        // charged, as required for an external request with an unknown outcome (D-30).
        return Ok(RequestDisposition::Finished);
    }
    // The completion time belongs after the external call.  It feeds Retry-After/backoff and
    // the response window accounting, so using the reservation time here would shorten a slow
    // response's backoff and misattribute requests that cross a wall-clock window.
    let completed_unix = now_unix();
    let (mut response, response_etag, body, rate_limited) = match fetched {
        Ok(record) => (
            record.response,
            record.etag,
            record.body,
            record.rate_limited,
        ),
        Err(_) => (ForgeResponseKind::Transport, None, None, false),
    };

    let snapshot = if matches!(response, ForgeResponseKind::Fresh) {
        match body.and_then(|body| validated_snapshot(body, requested_seq)) {
            Some(snapshot) => Some(snapshot),
            None => {
                response = ForgeResponseKind::Malformed;
                None
            }
        }
    } else {
        None
    };
    // A conditional ETag is usable only when it names a snapshot that was actually persisted.
    // In particular, a syntactically bad 200 body must not turn its ETag into a permanent 304
    // loop with no observation for the claim to consume.  A later transient failure must not
    // erase an already valid cache: it has not supplied a replacement observation.
    let preserve_cached_snapshot = has_snapshot
        && matches!(
            response,
            ForgeResponseKind::NotModified
                | ForgeResponseKind::Forbidden { .. }
                | ForgeResponseKind::TooManyRequests { .. }
                | ForgeResponseKind::Malformed
                | ForgeResponseKind::Transport
        );
    let etag = match response {
        ForgeResponseKind::Fresh if snapshot.is_some() => response_etag,
        _ if preserve_cached_snapshot => previous.and_then(|record| record.etag),
        _ => None,
    };
    let needs_unconditional_retry =
        matches!(response, ForgeResponseKind::NotModified) && !has_snapshot;
    thala_store::write::record_forge_response(
        connection,
        key,
        requested_seq,
        request_window_start_unix,
        completed_unix,
        access.hourly_request_limit,
        FORGE_WINDOW_SECS,
        &response,
        etag.as_deref(),
        snapshot.as_ref(),
        preserve_cached_snapshot,
    )
    .map_err(store_error)?;
    let freshness_error = match response {
        ForgeResponseKind::Fresh | ForgeResponseKind::NotModified | ForgeResponseKind::NotFound => {
            None
        }
        _ => Some("forge refresh failed"),
    };
    thala_store::write::record_refresh_freshness(
        connection,
        thala_domain::release::RefreshKind::ForgeRefresh,
        completed_unix,
        freshness_error,
    )
    .map_err(store_error)?;
    record_github_throttle_best_effort(connection, &response, rate_limited, completed_unix);
    Ok(if needs_unconditional_retry {
        RequestDisposition::NeedsUnconditionalRetry
    } else {
        RequestDisposition::Finished
    })
}

/// §11.1 第 5 點 (b)、(e)（r6 N2；審查 #1）：issue key 一律無條件 GET，不讀寫 `forge_etags`、不寫
/// `snapshots`；回應的可判定部分交 WP3 的 `record_forge_issue_response` 寫成 `follow_up_issue_checks`
/// 一列並依 served 規則標記。
fn service_issue_request<F>(
    connection: &rusqlite::Connection,
    key: &ForgeObjectKey,
    requested_seq: Seq,
    access: &ForgeAccessRecord,
    request_window_start_unix: u64,
    port: &dyn ForgePort,
    now_unix: &mut F,
) -> io::Result<RequestDisposition>
where
    F: FnMut() -> u64,
{
    if connection
        .path()
        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
        || !crate::gates::git_effects_open(connection)?
    {
        // Same rule as the snapshot path: keep the durable request pending (D-30).
        return Ok(RequestDisposition::Finished);
    }
    // 審查 #5：store 的 `record_forge_issue_response` 對無法解析的 key 回 InvalidData，會讓請求永遠 pending
    // 並卡住整個佇列；這類 key 改走一般 `record_forge_response` 的 Malformed 已服務路徑（不送請求）。
    if !store_parses_issue_key(&key.0) {
        let completed_unix = now_unix();
        thala_store::write::record_forge_response(
            connection,
            key,
            requested_seq,
            request_window_start_unix,
            completed_unix,
            access.hourly_request_limit,
            FORGE_WINDOW_SECS,
            &ForgeResponseKind::Malformed,
            None,
            None,
            false,
        )
        .map_err(store_error)?;
        return Ok(RequestDisposition::Finished);
    }
    // 審查 #8：key 本身不合法（確定性錯誤）重試也不會好；不送請求，直接標 Malformed 已服務、不重試。
    // 已知限制（WP19 前補規格）：呼叫端已預扣 1 次 budget，且仍經 record_forge_issue_response →
    // set_failure_backoff，consecutive_failures +1、全域 forge 退避至少 60 秒。
    let fetched = if endpoint_for(key).is_err() {
        Ok(ForgeFetchRecord {
            response: ForgeResponseKind::Malformed,
            etag: None,
            body: None,
            issue: None,
            rate_limited: false,
        })
    } else {
        port.fetch(key, None)
    };
    if connection
        .path()
        .is_some_and(|path| crate::release::maintenance_requested(Path::new(path)))
    {
        return Ok(RequestDisposition::Finished);
    }
    let completed_unix = now_unix();
    let (mut response, etag, issue, rate_limited) = match fetched {
        Ok(record) => (
            record.response,
            record.etag,
            record.issue,
            record.rate_limited,
        ),
        Err(_) => (ForgeResponseKind::Transport, None, None, false),
    };
    // 未送 If-None-Match 卻回 304 屬異常；沒有可判定記錄的 200／404／410 亦同。兩者都標 Malformed：
    // 已服務、不重試，且不寫成 forge_unavailable 的假讀回。
    if matches!(response, ForgeResponseKind::NotModified)
        || (matches!(
            response,
            ForgeResponseKind::Fresh | ForgeResponseKind::NotFound
        ) && issue.is_none())
    {
        response = ForgeResponseKind::Malformed;
    }
    let issue = matches!(
        response,
        ForgeResponseKind::Fresh | ForgeResponseKind::NotFound
    )
    .then_some(issue)
    .flatten();
    let etag = matches!(response, ForgeResponseKind::Fresh)
        .then_some(etag)
        .flatten();
    thala_store::write::record_forge_issue_response(
        connection,
        key,
        requested_seq,
        request_window_start_unix,
        completed_unix,
        access.hourly_request_limit,
        FORGE_WINDOW_SECS,
        &response,
        etag.as_deref(),
        issue.as_ref(),
    )
    .map_err(store_error)?;
    let freshness_error = match response {
        ForgeResponseKind::Fresh | ForgeResponseKind::NotModified | ForgeResponseKind::NotFound => {
            None
        }
        _ => Some("forge refresh failed"),
    };
    thala_store::write::record_refresh_freshness(
        connection,
        thala_domain::release::RefreshKind::ForgeRefresh,
        completed_unix,
        freshness_error,
    )
    .map_err(store_error)?;
    record_github_throttle_best_effort(connection, &response, rate_limited, completed_unix);
    Ok(RequestDisposition::Finished)
}

/// 與 `thala_store::write::record_forge_issue_response` 相同的 key 解析規則（store 未公開解析函式）。
fn store_parses_issue_key(key: &str) -> bool {
    key.strip_prefix("issue:")
        .and_then(|rest| rest.rsplit_once('#'))
        .is_some_and(|(repo, number)| {
            !repo.is_empty()
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && number.parse::<u64>().is_ok()
        })
}

/// 限流事件是 `record_forge_response`／`record_forge_issue_response` 提交之後的第二筆交易（編排者追認的位置）。
/// 它是觀測資料，不是請求結果：寫入失敗只記 log 並繼續，不得讓 `service_pending` 回 Err，也不得中斷同輪
/// 其餘排隊請求（M4 原本沒有這個失敗模式）。兩筆交易之間崩潰造成的事件遺失屬已知觀測缺口，見
/// `docs/runbook/m5-github-token.md`。
fn record_github_throttle_best_effort(
    connection: &rusqlite::Connection,
    response: &ForgeResponseKind,
    rate_limited: bool,
    completed_unix: u64,
) {
    if let Err(error) = record_github_throttle(connection, response, rate_limited, completed_unix) {
        eprintln!("forge throttle event not recorded: {error}");
    }
}

/// 只記錄限流回應（429；或 `parse_gh_response` 已判定為限流的 403，見 `forbidden_is_rate_limit`）。
fn record_github_throttle(
    connection: &rusqlite::Connection,
    response: &ForgeResponseKind,
    rate_limited: bool,
    completed_unix: u64,
) -> io::Result<()> {
    if !rate_limited {
        return Ok(());
    }
    let retry_after_secs = match response {
        ForgeResponseKind::TooManyRequests {
            retry_after_secs, ..
        }
        | ForgeResponseKind::Forbidden {
            retry_after_secs, ..
        } => *retry_after_secs,
        _ => return Ok(()),
    };
    thala_store::write::record_provider_throttle(
        connection,
        &ProviderThrottleRecord {
            id: String::new(),
            provider: ProviderKind::Github,
            observed_unix: completed_unix,
            retry_after_secs: retry_after_secs.map(|secs| u32::try_from(secs).unwrap_or(u32::MAX)),
            job: None,
        },
    )
    .map_err(store_error)?;
    Ok(())
}

fn validated_snapshot(body: SnapshotBody, observed_seq: Seq) -> Option<Snapshot> {
    let kind = match body {
        SnapshotBody::PullRequest { .. } => SnapshotKind::PullRequest,
        SnapshotBody::ProviderStatus { .. } => SnapshotKind::ProviderStatus,
        _ => return None,
    };
    Snapshot::new(kind, observed_seq, body).ok()
}

fn store_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(feature = "test-support")]
static TEST_FORGE_CLOCK: OnceLock<PathBuf> = OnceLock::new();

/// 由測試 daemon 在啟動 worker 前設定一次，僅影響這個程序的 GitHub 時間。
#[cfg(feature = "test-support")]
pub fn set_test_forge_clock(path: PathBuf) {
    TEST_FORGE_CLOCK
        .set(path)
        .expect("GitHub 測試時鐘只能設定一次");
}

fn unix_now() -> u64 {
    #[cfg(feature = "test-support")]
    if let Some(clock) = TEST_FORGE_CLOCK.get() {
        return fs::read_to_string(clock)
            .expect("讀取測試用的 GitHub 時鐘")
            .parse()
            .expect("GitHub 時鐘必須是 Unix 秒數");
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn read_token(root: &Path, token_file: &str) -> Result<String, ForgeError> {
    let relative = Path::new(token_file);
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(ForgeError::Spawn(
            "forge token 路徑必須在憑證來源目錄內".into(),
        ));
    }
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| ForgeError::Spawn(format!("無法讀取 forge token：{error}")))?;
    if !metadata.file_type().is_file() {
        return Err(ForgeError::Spawn("forge token 不是一般檔案".into()));
    }
    let token = fs::read_to_string(path)
        .map_err(|error| ForgeError::Spawn(format!("無法讀取 forge token：{error}")))?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(ForgeError::Spawn("forge token 為空".into()));
    }
    Ok(token)
}

fn endpoint_for(key: &ForgeObjectKey) -> Result<String, ForgeError> {
    if key.0 == "provider:github" {
        return Ok("rate_limit".into());
    }
    if let Some(value) = key.0.strip_prefix("issue:") {
        let Some((repo, number)) = value.rsplit_once('#') else {
            return Err(ForgeError::Spawn("issue forge key missing number".into()));
        };
        if repo.is_empty()
            || repo.split('/').count() != 2
            || repo
                .split('/')
                .any(|segment| segment.is_empty() || segment.contains(".."))
        {
            return Err(ForgeError::Spawn(
                "issue forge key repository invalid".into(),
            ));
        }
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ForgeError::Spawn("issue forge key number invalid".into()));
        }
        let number = number
            .parse::<u64>()
            .map_err(|_| ForgeError::Spawn("issue forge key number invalid".into()))?;
        return Ok(format!("repos/{repo}/issues/{number}"));
    }
    let Some(value) = key.0.strip_prefix("pr:") else {
        return Err(ForgeError::Spawn("未知的 forge 物件 key".into()));
    };
    let Some((repo, number)) = value.rsplit_once('#') else {
        return Err(ForgeError::Spawn("PR forge key 缺少號碼".into()));
    };
    let number = number
        .parse::<u64>()
        .map_err(|_| ForgeError::Spawn("PR forge key 號碼不合法".into()))?;
    if repo.is_empty()
        || repo.split('/').count() != 2
        || repo
            .split('/')
            .any(|segment| segment.is_empty() || segment.contains(".."))
    {
        return Err(ForgeError::Spawn("PR forge key repo 不合法".into()));
    }
    Ok(format!("repos/{repo}/pulls/{number}"))
}

fn parse_gh_response(
    key: &ForgeObjectKey,
    output: &[u8],
    success: bool,
) -> Result<ForgeFetchRecord, ForgeError> {
    let text =
        std::str::from_utf8(output).map_err(|_| ForgeError::Spawn("gh 回應不是 UTF-8".into()))?;
    let (header, body) = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))
        .ok_or_else(|| ForgeError::Spawn("gh 回應缺少 HTTP headers".into()))?;
    let mut lines = header.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or_else(|| ForgeError::Spawn("gh 回應沒有合法 HTTP status".into()))?;
    let header_value = |name: &str| {
        lines.clone().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    let etag = header_value("etag");
    let retry_after_secs = header_value("retry-after").and_then(|value| value.parse().ok());
    let reset_unix = header_value("x-ratelimit-reset").and_then(|value| value.parse().ok());
    let remaining_exhausted = header_value("x-ratelimit-remaining").as_deref() == Some("0");
    if key.0.starts_with("issue:") {
        match status {
            200 if success => {
                return Ok(match parse_issue_body(body) {
                    Ok(issue) => ForgeFetchRecord {
                        response: ForgeResponseKind::Fresh,
                        etag,
                        body: None,
                        issue: Some(issue),
                        rate_limited: false,
                    },
                    Err(_) => ForgeFetchRecord {
                        response: ForgeResponseKind::Malformed,
                        etag: None,
                        body: None,
                        issue: None,
                        rate_limited: false,
                    },
                });
            }
            404 | 410 => {
                return Ok(ForgeFetchRecord {
                    response: ForgeResponseKind::NotFound,
                    etag,
                    body: None,
                    issue: Some(ForgeIssueRecord {
                        http_status: status,
                        repository_url: None,
                        number: None,
                        is_pull_request: None,
                        created_unix: None,
                        author_login: None,
                        state: None,
                        markers: std::collections::BTreeSet::new(),
                        body_digest: None,
                    }),
                    rate_limited: false,
                });
            }
            _ => {}
        }
    }
    let response = match status {
        200 if success => ForgeResponseKind::Fresh,
        304 => ForgeResponseKind::NotModified,
        403 => ForgeResponseKind::Forbidden {
            retry_after_secs,
            reset_unix,
        },
        429 => ForgeResponseKind::TooManyRequests {
            retry_after_secs,
            reset_unix,
        },
        404 => ForgeResponseKind::NotFound,
        _ => ForgeResponseKind::Transport,
    };
    let rate_limited = match status {
        429 => true,
        403 => forbidden_is_rate_limit(retry_after_secs, remaining_exhausted, body),
        _ => false,
    };
    let (response, etag, body) = if matches!(response, ForgeResponseKind::Fresh) {
        match parse_snapshot_body(key, body) {
            Ok(snapshot_body) => (ForgeResponseKind::Fresh, etag, Some(snapshot_body)),
            Err(_) => (ForgeResponseKind::Malformed, None, None),
        }
    } else {
        (response, etag, None)
    };
    Ok(ForgeFetchRecord {
        response,
        etag,
        body,
        issue: None,
        rate_limited,
    })
}

/// 403 是否為限流：Retry-After 存在、`x-ratelimit-remaining: 0`，或訊息含限流字樣（secondary／primary）。
fn forbidden_is_rate_limit(
    retry_after_secs: Option<u64>,
    remaining_exhausted: bool,
    body: &str,
) -> bool {
    if retry_after_secs.is_some() || remaining_exhausted {
        return true;
    }
    let text = body.to_ascii_lowercase();
    text.contains("secondary rate limit") || text.contains("rate limit exceeded")
}

fn pr_number_from_key(key: &ForgeObjectKey) -> Result<u64, ForgeError> {
    let Some(value) = key.0.strip_prefix("pr:") else {
        return Err(ForgeError::Spawn("未知的 forge 物件 key".into()));
    };
    let Some((_repo, number)) = value.rsplit_once('#') else {
        return Err(ForgeError::Spawn("PR forge key 缺少號碼".into()));
    };
    number
        .parse::<u64>()
        .map_err(|_| ForgeError::Spawn("PR forge key 號碼不合法".into()))
}

fn parse_snapshot_body(key: &ForgeObjectKey, body: &str) -> Result<SnapshotBody, ForgeError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|_| ForgeError::Spawn("gh JSON 無法解析".into()))?;
    if key.0 == "provider:github" {
        return Ok(SnapshotBody::ProviderStatus {
            provider: "github".into(),
            healthy: true,
        });
    }
    let expected_number = pr_number_from_key(key)?;
    let number = value
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ForgeError::Spawn("PR JSON 缺少 number".into()))?;
    if number != expected_number {
        return Err(ForgeError::Spawn(format!(
            "PR JSON number ({number}) 與請求 key ({expected_number}) 不符"
        )));
    }
    let head = value
        .pointer("/head/sha")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ForgeError::Spawn("PR JSON 缺少 head.sha".into()))?;
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ForgeError::Spawn("PR JSON 缺少 state".into()))?;
    Ok(SnapshotBody::PullRequest {
        number,
        head: thala_domain::ids::CommitId::from(head),
        reviews: Vec::new(),
        comments: Vec::new(),
        state: state.to_owned(),
    })
}

fn parse_issue_body(body: &str) -> Result<ForgeIssueRecord, ForgeError> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| ForgeError::Spawn("GitHub issue JSON 無法解析".into()))?;
    let number = value
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ForgeError::Spawn("GitHub issue 缺少 number".into()))?;
    let created_at = value
        .get("created_at")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::Spawn("GitHub issue 缺少 created_at".into()))?;
    let created_unix = rfc3339_utc_to_unix(created_at)
        .ok_or_else(|| ForgeError::Spawn("GitHub issue created_at 不合法".into()))?;
    let author_login = value
        .pointer("/user/login")
        .and_then(serde_json::Value::as_str)
        .filter(|login| !login.is_empty())
        .ok_or_else(|| ForgeError::Spawn("GitHub issue 缺少 user.login".into()))?;
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .filter(|state| !state.is_empty())
        .ok_or_else(|| ForgeError::Spawn("GitHub issue 缺少 state".into()))?;
    let repository_url = value
        .get("repository_url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::Spawn("GitHub issue 缺少 repository_url".into()))?;
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::Spawn("GitHub issue 缺少 title".into()))?;
    let issue_body = match value.get("body") {
        Some(serde_json::Value::String(issue_body)) => issue_body.as_str(),
        Some(serde_json::Value::Null) => "",
        Some(_) => return Err(ForgeError::Spawn("GitHub issue body 型別不合法".into())),
        None => return Err(ForgeError::Spawn("GitHub issue 缺少 body".into())),
    };
    let title_and_body = format!("{title}\n{issue_body}");

    Ok(ForgeIssueRecord {
        http_status: 200,
        repository_url: Some(repository_url.to_owned()),
        number: Some(number),
        is_pull_request: Some(value.get("pull_request").is_some()),
        created_unix: Some(created_unix),
        author_login: Some(author_login.to_owned()),
        state: Some(state.to_owned()),
        markers: thala_domain::intervention::follow_up_issue_markers(&title_and_body),
        body_digest: Some(thala_domain::digest::Digest::of(&title_and_body)),
    })
}

pub(crate) fn rfc3339_utc_to_unix(text: &str) -> Option<u64> {
    if !text.is_ascii() || !text.ends_with('Z') {
        return None;
    }
    let without_z = &text[..text.len() - 1];
    let date_time = if let Some((date_time, fraction)) = without_z.split_once('.') {
        if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        date_time
    } else {
        without_z
    };
    let bytes = date_time.as_bytes();
    if bytes.len() != 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    for (start, end) in [(0, 4), (5, 7), (8, 10), (11, 13), (14, 16), (17, 19)] {
        if !bytes[start..end].iter().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    let number = |start, end| date_time.get(start..end)?.parse::<u32>().ok();
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    if year < 1970 || !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap_year => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > days_in_month {
        return None;
    }

    let adjusted_year = i64::from(year) - i64::from(month <= 2);
    let era = adjusted_year / 400;
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days_since_epoch = era * 146_097 + day_of_era - 719_468;
    let seconds_since_epoch = u64::try_from(days_since_epoch).ok()?.checked_mul(86_400)?;
    seconds_since_epoch
        .checked_add(u64::from(hour) * 3_600)?
        .checked_add(u64::from(minute) * 60)?
        .checked_add(u64::from(second))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::collections::BTreeMap;
    use std::collections::VecDeque;
    #[cfg(unix)]
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::path::PathBuf;
    use std::sync::Mutex;

    use thala_domain::forge::{
        ForgeEtagRecord, ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason,
        ForgeRefreshVerdict, ForgeResponseKind,
    };
    use thala_domain::ids::Seq;
    use thala_domain::snapshot::SnapshotBody;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    #[cfg(unix)]
    use crate::config::DaemonConfig;
    use crate::config::ForgeAccessRecord;

    use super::parse_gh_response;
    #[cfg(unix)]
    use super::service_configured_pending;
    use super::{service_pending, ForgeError, ForgeFetchRecord, ForgePort};

    struct ScriptedForgePort {
        responses: Mutex<VecDeque<ForgeFetchRecord>>,
        seen_etags: Mutex<Vec<Option<String>>>,
    }

    impl ScriptedForgePort {
        fn new(responses: impl IntoIterator<Item = ForgeFetchRecord>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().collect()),
                seen_etags: Mutex::new(Vec::new()),
            }
        }
    }

    impl ForgePort for ScriptedForgePort {
        fn fetch(
            &self,
            _key: &ForgeObjectKey,
            etag: Option<&str>,
        ) -> Result<ForgeFetchRecord, ForgeError> {
            self.seen_etags
                .lock()
                .unwrap()
                .push(etag.map(str::to_owned));
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| ForgeError::Spawn("missing fixture".into()))
        }
    }

    fn access(limit: u32) -> ForgeAccessRecord {
        ForgeAccessRecord {
            repo_slug: "example/thala".into(),
            token_file: "github-token".into(),
            hourly_request_limit: limit,
            periodic_secs: 600,
        }
    }

    #[cfg(unix)]
    fn configured_daemon(credential_source_dir: &std::path::Path) -> DaemonConfig {
        let config = serde_json::json!({
            "paths": {
                "state_dir": "/tmp/thala-state",
                "state_db": "/tmp/thala-state/state.db",
                "runtime_root": "/tmp/thala-runtime",
                "worktree_root": "/tmp/thala-worktrees",
                "isolation_root": "/tmp/thala-isolation",
                "job_home_root": "/tmp/thala-homes",
                "skill_mount_root": "/tmp/thala-skill-mounts",
                "skills_root": "/tmp/thala-skills",
                "skill_cache_root": "/tmp/thala-skill-cache",
                "credential_source_home": "/tmp/thala-credentials",
                "monitor_endpoint": "/tmp/thala-state/monitor.sock",
                "credential_source_dir": credential_source_dir,
            },
            "repo_dir": "/tmp/thala-repo",
            "harness_tables": [],
            "harness_executables": {},
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": true,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 1,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 1,
            "worktree_capacity": 1,
            "job_git_identity": ["test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "forge": {
                "repo_slug": "example/thala",
                "token_file": "forge/token",
                "hourly_request_limit": 5,
                "periodic_secs": 600,
            },
        });
        serde_json::from_value(config).unwrap()
    }

    fn request(connection: &rusqlite::Connection, key: &str) {
        thala_store::write::request_forge_refresh(
            connection,
            &ForgeRefreshIntent {
                key: ForgeObjectKey(key.into()),
                reason: ForgeRefreshReason::Dependency,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .unwrap();
    }

    #[cfg(all(unix, feature = "test-support"))]
    use crate::isolated::run_isolated;

    #[cfg(unix)]
    static TEST_BACKGROUND_WORKER: Mutex<()> = Mutex::new(());

    #[cfg(unix)]
    fn reset_test_worker() -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_BACKGROUND_WORKER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(workers) = super::FORGE_WORKER.get() {
            if let Ok(mut worker) = workers.lock() {
                if let Some(handle) = worker.take() {
                    let _ = handle.join();
                }
            }
        }
        guard
    }

    #[test]
    #[cfg(all(unix, feature = "test-support"))]
    fn c8_d3_restore_drains_forge_and_retries_inflight_response() {
        // This fixture changes the process-wide monitor maintenance flag as well as the
        // forge worker. Its own process prevents unrelated monitor fixtures seeing that pause.
        const TEST: &str =
            "github::tests::c8_d3_restore_drains_forge_and_retries_inflight_response";
        if run_isolated(TEST) {
            return;
        }
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::time::{Duration, Instant};
        let _worker_guard = reset_test_worker();
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&database).unwrap();
        request(&connection, "provider:github");
        let token = directory.path().join("forge");
        std::fs::create_dir(&token).unwrap();
        std::fs::write(token.join("token"), "fixture-token").unwrap();
        let started = directory.path().join("started");
        let finish = directory.path().join("finish");
        let script = directory.path().join("gh");
        std::fs::write(&script, format!("#!/bin/sh\nprintf 'call\\n' >> '{}'\nwhile [ ! -f '{}' ]; do /bin/sleep 0.01; done\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{{}}'\n", started.display(), finish.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = configured_daemon(directory.path());
        config.paths.state_db = database.to_string_lossy().into_owned();
        config.paths.state_dir = directory.path().to_string_lossy().into_owned();
        config.inherited_env.insert(
            "PATH".into(),
            directory.path().to_string_lossy().into_owned(),
        );
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.forge.as_mut().unwrap().periodic_secs = 0;
        super::tick_background(&config).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !started.exists() {
            assert!(Instant::now() < deadline, "forge did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(connection);
        let db = database.clone();
        let complete = std::thread::spawn(move || {
            while !crate::release::maintenance_requested(&db) {
                assert!(Instant::now() < deadline, "maintenance was never requested");
                std::thread::sleep(Duration::from_millis(5));
            }
            std::fs::write(finish, "complete in-flight fetch").unwrap();
        });
        let pending = crate::release::with_fixture_maintenance(&database, || {
            // A drained registration must also mean the SQLite shared lock was released.
            let lock = thala_store::connection::try_lock_maintenance_exclusive(&database)
                .map_err(super::store_error)?;
            let connection = thala_store::connection::open_for_restore(&database, &lock)
                .map_err(super::store_error)?;
            Ok(
                thala_store::facts::load_forge_refresh_requests(&connection, true)
                    .unwrap()
                    .len(),
            )
        })
        .unwrap();
        complete.join().unwrap();
        // Maintenance is over: the durable request can be served by a new connection.
        super::tick_background(&config).unwrap();
        if let Some(handle) = super::FORGE_WORKER.get().unwrap().lock().unwrap().take() {
            handle.join().unwrap();
        }
        assert_eq!(
            pending, 1,
            "forge wrote its response after maintenance was requested"
        );
        assert_eq!(
            std::fs::read_to_string(started).unwrap().lines().count(),
            2,
            "the pending request was not retried after maintenance"
        );
        let connection = thala_store::connection::open_read_only(&database).unwrap();
        assert!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    #[cfg(unix)]
    fn x8_background_worker_drains_before_the_next_release_step() {
        let _worker_guard = reset_test_worker();
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::time::{Duration, Instant};
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        std::fs::File::create(&database).unwrap();
        let connection = thala_store::connection::open_path(&database).unwrap();
        request(&connection, "provider:github");
        request(&connection, "pr:example/thala#42");
        let token = directory.path().join("forge");
        std::fs::create_dir(&token).unwrap();
        std::fs::write(token.join("token"), "fixture-token").unwrap();
        let started = directory.path().join("started");
        let release = directory.path().join("release");
        let script = directory.path().join("gh");
        std::fs::write(&script, format!("#!/bin/sh\nprintf 'call\\n' >> '{}'\nwhile [ ! -f '{}' ]; do /bin/sleep 0.01; done\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{{\"number\":42,\"head\":{{\"sha\":\"head\"}},\"state\":\"open\"}}'\n", started.display(), release.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = configured_daemon(directory.path());
        config.paths.state_db = database.to_string_lossy().into_owned();
        config.paths.state_dir = directory.path().to_string_lossy().into_owned();
        config.inherited_env.insert(
            "PATH".into(),
            directory.path().to_string_lossy().into_owned(),
        );
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.forge.as_mut().unwrap().periodic_secs = 0;
        super::tick_background(&config).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !started.exists() {
            assert!(
                Instant::now() < deadline,
                "background worker did not start gh"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        thala_store::write::set_dispatch_gate(
            &connection,
            thala_domain::release::DispatchGateReason::ReleaseSwitch,
            "release",
            "pause forge before backup",
            true,
        )
        .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let paused_config = config.clone();
        let scheduler =
            std::thread::spawn(move || send.send(super::tick_background(&paused_config)).unwrap());
        let returned_early = receive.recv_timeout(Duration::from_millis(50)).is_ok();
        // Always release the subprocess before asserting, including the expected-red run.
        std::fs::write(release, "finish the in-flight request").unwrap();
        scheduler.join().unwrap();
        if !returned_early {
            receive
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
        }
        assert!(
            !returned_early,
            "the schedule hook must drain the worker before release can advance"
        );
        assert_eq!(
            std::fs::read_to_string(started).unwrap().lines().count(),
            1,
            "the second request must stay pending"
        );
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    #[cfg(unix)]
    fn x8_parent_exited_descendant_holding_pipes_times_out_and_drains() {
        let _worker_guard = reset_test_worker();
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::time::{Duration, Instant};
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        std::fs::File::create(&database).unwrap();
        let connection = thala_store::connection::open_path(&database).unwrap();
        request(&connection, "pr:example/thala#42");
        let token = directory.path().join("forge");
        std::fs::create_dir(&token).unwrap();
        std::fs::write(token.join("token"), "fixture-token").unwrap();
        let started = directory.path().join("started");
        let script = directory.path().join("gh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf 'call\\n' >> '{}'\n/bin/sleep 30 &\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{{\"number\":42,\"head\":{{\"sha\":\"head\"}},\"state\":\"open\"}}'\nexit 0\n",
                started.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = configured_daemon(directory.path());
        config.paths.state_db = database.to_string_lossy().into_owned();
        config.paths.state_dir = directory.path().to_string_lossy().into_owned();
        config.inherited_env.insert(
            "PATH".into(),
            directory.path().to_string_lossy().into_owned(),
        );
        config
            .inherited_env
            .insert("THALA_TEST_FORGE_TIMEOUT_MS".into(), "100".into());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.forge.as_mut().unwrap().periodic_secs = 0;

        super::tick_background(&config).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !started.exists() {
            assert!(
                Instant::now() < deadline,
                "background worker did not start gh"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        thala_store::write::set_dispatch_gate(
            &connection,
            thala_domain::release::DispatchGateReason::ReleaseSwitch,
            "release",
            "pause forge before backup",
            true,
        )
        .unwrap();

        let drain_start = Instant::now();
        super::tick_background(&config).unwrap();
        let drain_elapsed = drain_start.elapsed();
        assert!(
            drain_elapsed < Duration::from_secs(5),
            "ReleaseSwitch drain took {drain_elapsed:?}, exceeding upper bound"
        );

        let etag = thala_store::facts::load_forge_etag(
            &connection,
            &ForgeObjectKey("pr:example/thala#42".into()),
        )
        .unwrap();
        if let Some(record) = etag {
            assert_eq!(record.last_response, ForgeResponseKind::Transport);
        }
    }

    #[test]
    fn x8_release_switch_during_fetch_holds_followup_and_unconditional_retry() {
        struct SwitchingPort<'a> {
            connection: &'a rusqlite::Connection,
            calls: std::cell::Cell<usize>,
            response: ForgeResponseKind,
        }
        impl ForgePort for SwitchingPort<'_> {
            fn fetch(
                &self,
                _: &ForgeObjectKey,
                _: Option<&str>,
            ) -> Result<ForgeFetchRecord, ForgeError> {
                self.calls.set(self.calls.get() + 1);
                thala_store::write::set_dispatch_gate(
                    self.connection,
                    thala_domain::release::DispatchGateReason::ReleaseSwitch,
                    "release",
                    "switch while gh is in flight",
                    true,
                )
                .unwrap();
                Ok(ForgeFetchRecord {
                    response: self.response.clone(),
                    etag: None,
                    body: (self.response == ForgeResponseKind::Fresh).then_some(
                        SnapshotBody::ProviderStatus {
                            provider: "github".into(),
                            healthy: true,
                        },
                    ),
                    issue: None,
                    rate_limited: false,
                })
            }
        }
        for response in [ForgeResponseKind::Fresh, ForgeResponseKind::NotModified] {
            let connection = thala_store::connection::open_in_memory().unwrap();
            request(&connection, "provider:github");
            request(&connection, "pr:example/thala#42");
            let port = SwitchingPort {
                connection: &connection,
                calls: std::cell::Cell::new(0),
                response,
            };
            service_pending(&connection, &access(5), 100, &port).unwrap();
            assert_eq!(
                port.calls.get(),
                1,
                "ReleaseSwitch must stop both followup requests and unconditional retries"
            );
            assert_eq!(
                thala_store::facts::load_external_api_budget(&connection, 100, 5, 3_600)
                    .unwrap()
                    .used_requests,
                1
            );
            assert!(
                !thala_store::facts::load_forge_refresh_requests(&connection, true)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn x8_coalesced_pr_dependency_survives_the_first_claim_closing() {
        use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
        use thala_domain::ids::OperationId;
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("pr:example/thala#42".into());
        for name in ["coalesced-a", "coalesced-b"] {
            let mut facts = ClaimFactsBuilder::new(name).build();
            // Both claims share immutable snapshot rows in this database.
            if name.ends_with('b') {
                facts.snapshots = facts
                    .snapshots
                    .into_iter()
                    .map(|(kind, snapshot)| {
                        (
                            kind,
                            thala_domain::snapshot::Snapshot::new(
                                kind,
                                Seq(snapshot.observed_seq.0 + 100),
                                snapshot.body,
                            )
                            .unwrap(),
                        )
                    })
                    .collect();
            }
            facts.git_operations.push(GitOperation {
                id: OperationId::from(format!("pr-{name}")),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::CreatePullRequest,
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(1),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: Some(42),
                    resync: None,
                    archive: None,
                    completed_seq: Seq(2),
                }),
            });
            write_claim_facts_fixture(&connection, &facts).unwrap();
            thala_store::write::request_forge_refresh(
                &connection,
                &ForgeRefreshIntent {
                    key: key.clone(),
                    reason: ForgeRefreshReason::Dependency,
                    claim: Some(facts.claim.id),
                    requested_seq: Seq(0),
                },
            )
            .unwrap();
        }
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            1
        );
        let port = ScriptedForgePort::new([ForgeFetchRecord {
            response: ForgeResponseKind::Fresh,
            etag: Some("shared-pr".into()),
            body: Some(SnapshotBody::PullRequest {
                number: 42,
                head: "head".into(),
                reviews: vec![],
                comments: vec![],
                state: "open".into(),
            }),
            issue: None,
            rate_limited: false,
        }]);
        service_pending(&connection, &access(10), 10, &port).unwrap();
        assert!(
            thala_store::facts::load_claim_facts(&connection, &"coalesced-b".into())
                .unwrap()
                .snapshots
                .contains_key(&thala_domain::snapshot::SnapshotKind::PullRequest)
        );
        connection.execute("UPDATE claims SET closure_kind = 'reject', closure_json = '{\"reason\":\"fixture\"}', closure_seq = 99 WHERE claim_id = 'coalesced-a'", []).unwrap();
        super::schedule_periodic_requests(&connection, &access(10), 3_610).unwrap();
        assert!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .iter()
                .any(|request| request.key == key),
            "B still references the PR even though coalescing only recorded A"
        );
    }

    #[test]
    fn m5_thr5_throttle_write_failure_does_not_stop_the_same_pass() {
        // 限流事件是第二筆交易（審查 #4，編排者追認位置）：它寫入失敗只記 log，不得讓
        // service_pending 回 Err，也不得讓同輪後面排隊的請求被丟下。
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER fixture_throttle_write_fails BEFORE INSERT ON provider_throttle_events
                 BEGIN SELECT RAISE(ABORT, 'fixture: throttle write failure'); END;",
            )
            .unwrap();
        request(&connection, "provider:github");
        request(&connection, "pr:example/thala#42");
        let throttled = || ForgeFetchRecord {
            response: ForgeResponseKind::TooManyRequests {
                retry_after_secs: Some(1),
                reset_unix: None,
            },
            etag: None,
            body: None,
            issue: None,
            rate_limited: true,
        };
        let port = ScriptedForgePort::new([throttled(), throttled()]);
        // Each call lands in a later window, so the first 429 backoff cannot defer the second.
        let mut now = 0_u64;
        super::service_pending_with_clock(&connection, &access(10), &port, || {
            now += 10_000;
            now
        })
        .expect("a failed throttle write must not fail the pass");
        assert_eq!(
            port.seen_etags.lock().unwrap().len(),
            2,
            "the request queued behind the failed throttle write was dropped"
        );
        assert!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .is_empty(),
            "the fixture trigger must have rejected every throttle write"
        );
    }

    #[test]
    fn x8_conditional_refresh_304_reuses_snapshot() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("provider:github".into());
        request(&connection, &key.0);
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("etag-one".into()),
                body: Some(SnapshotBody::ProviderStatus {
                    provider: "github".into(),
                    healthy: true,
                }),
                issue: None,
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::NotModified,
                etag: None,
                body: None,
                issue: None,
                rate_limited: false,
            },
        ]);

        service_pending(&connection, &access(3), 10, &port).unwrap();
        request(&connection, &key.0);
        service_pending(&connection, &access(3), 11, &port).unwrap();

        let etag = thala_store::facts::load_forge_etag(&connection, &key)
            .unwrap()
            .expect("worker preserves conditional request state");
        assert_eq!(etag.etag.as_deref(), Some("etag-one"));
        assert_eq!(etag.last_response, ForgeResponseKind::NotModified);
        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, Some("etag-one".into())]
        );
        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 11, 3, 3_600)
                .unwrap()
                .used_requests,
            2,
            "304 is still charged to the local forge window"
        );
        let snapshots: u64 = connection
            .query_row("SELECT COUNT(*) FROM snapshots", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            snapshots, 1,
            "304 must reuse rather than rewrite the snapshot"
        );
    }

    #[test]
    fn x8_forge_budget_exhausted_defers_only_dependent() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        for index in 0..5 {
            request(&connection, &format!("provider:github-{index}"));
        }
        let port = ScriptedForgePort::new((0..3).map(|_| ForgeFetchRecord {
            response: ForgeResponseKind::Fresh,
            etag: None,
            body: Some(SnapshotBody::ProviderStatus {
                provider: "github".into(),
                healthy: true,
            }),
            issue: None,
            rate_limited: false,
        }));

        service_pending(&connection, &access(3), 99, &port).unwrap();

        assert_eq!(port.seen_etags.lock().unwrap().len(), 3);
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            2,
            "requests beyond the window remain pending instead of exceeding the budget"
        );
    }

    #[test]
    fn x8_request_is_reserved_before_the_port_is_called() {
        struct ObservingPort<'a> {
            connection: &'a rusqlite::Connection,
        }

        impl ForgePort for ObservingPort<'_> {
            fn fetch(
                &self,
                _key: &ForgeObjectKey,
                _etag: Option<&str>,
            ) -> Result<ForgeFetchRecord, ForgeError> {
                let budget =
                    thala_store::facts::load_external_api_budget(self.connection, 123, 5, 3_600)
                        .map_err(|error| ForgeError::Spawn(error.to_string()))?;
                assert_eq!(budget.used_requests, 1, "D-30 reserves before gh spawn");
                Ok(ForgeFetchRecord {
                    response: ForgeResponseKind::Transport,
                    etag: None,
                    body: None,
                    issue: None,
                    rate_limited: false,
                })
            }
        }

        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github");
        service_pending(
            &connection,
            &access(5),
            123,
            &ObservingPort {
                connection: &connection,
            },
        )
        .unwrap();
        let etag = thala_store::facts::load_forge_etag(
            &connection,
            &ForgeObjectKey("provider:github".into()),
        )
        .unwrap()
        .expect("transport result is durable after the pre-spawn reservation");
        assert_eq!(etag.last_response, ForgeResponseKind::Transport);
    }

    #[test]
    fn x8_backoff_preserves_the_pending_request_without_a_second_spawn() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github");
        let port = ScriptedForgePort::new([ForgeFetchRecord {
            response: ForgeResponseKind::TooManyRequests {
                retry_after_secs: Some(120),
                reset_unix: None,
            },
            etag: None,
            body: None,
            issue: None,
            rate_limited: true,
        }]);

        service_pending(&connection, &access(5), 200, &port).unwrap();
        service_pending(&connection, &access(5), 201, &port).unwrap();

        assert_eq!(port.seen_etags.lock().unwrap().len(), 1);
        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 201, 5, 3_600)
                .unwrap()
                .backoff_until_unix,
            Some(320)
        );
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn x8_malformed_response_does_not_poison_the_next_conditional_refresh() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("provider:github".into());
        request(&connection, &key.0);
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Malformed,
                etag: Some("bad-etag".into()),
                body: None,
                issue: None,
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("good-etag".into()),
                body: Some(SnapshotBody::ProviderStatus {
                    provider: "github".into(),
                    healthy: true,
                }),
                issue: None,
                rate_limited: false,
            },
        ]);

        service_pending(&connection, &access(3), 10, &port).unwrap();
        request(&connection, &key.0);
        service_pending(&connection, &access(3), 70, &port).unwrap();

        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, None],
            "a malformed body has no valid cached snapshot, so its ETag must never become conditional state"
        );
        let etag = thala_store::facts::load_forge_etag(&connection, &key)
            .unwrap()
            .expect("the valid retry writes a conditional state");
        assert_eq!(etag.etag.as_deref(), Some("good-etag"));
    }

    #[test]
    fn x8_transient_response_preserves_an_existing_conditional_cache() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("provider:github".into());
        request(&connection, &key.0);
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("etag-one".into()),
                body: Some(SnapshotBody::ProviderStatus {
                    provider: "github".into(),
                    healthy: true,
                }),
                issue: None,
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::Transport,
                etag: None,
                body: None,
                issue: None,
                rate_limited: false,
            },
        ]);

        service_pending(&connection, &access(5), 10, &port).unwrap();
        request(&connection, &key.0);
        service_pending(&connection, &access(5), 100, &port).unwrap();

        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, Some("etag-one".into())]
        );
        assert_eq!(
            thala_store::facts::load_forge_etag(&connection, &key)
                .unwrap()
                .unwrap()
                .etag
                .as_deref(),
            Some("etag-one"),
            "a failed refresh must retain the only valid ETag/snapshot pair"
        );
        assert!(thala_store::facts::forge_etag_has_valid_snapshot(&connection, &key).unwrap());
    }

    #[test]
    fn x8_304_without_a_valid_snapshot_retries_unconditionally() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("provider:github".into());
        // This represents a pre-existing corrupt or incomplete cache row.  It must never be
        // trusted merely because it carries an ETag.
        thala_store::write::record_forge_etag(
            &connection,
            &ForgeEtagRecord {
                key: key.clone(),
                etag: Some("stale-etag".into()),
                last_response: ForgeResponseKind::Fresh,
                fetched_unix: 1,
            },
            None,
        )
        .unwrap();
        request(&connection, &key.0);
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::NotModified,
                etag: None,
                body: None,
                issue: None,
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("fresh-etag".into()),
                body: Some(SnapshotBody::ProviderStatus {
                    provider: "github".into(),
                    healthy: true,
                }),
                issue: None,
                rate_limited: false,
            },
        ]);

        service_pending(&connection, &access(3), 10, &port).unwrap();

        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, None],
            "an invalid cached snapshot cannot produce an If-None-Match request"
        );
        assert!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            thala_store::facts::load_forge_etag(&connection, &key)
                .unwrap()
                .unwrap()
                .etag
                .as_deref(),
            Some("fresh-etag")
        );
    }

    #[test]
    fn x8_periodic_refresh_keeps_only_nonterminal_claim_dependencies() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let provider = ForgeObjectKey("provider:github".into());
        let pr = ForgeObjectKey("pr:example/thala#42".into());
        for key in [&provider, &pr] {
            thala_store::write::record_forge_etag(
                &connection,
                &ForgeEtagRecord {
                    key: key.clone(),
                    etag: None,
                    last_response: ForgeResponseKind::Fresh,
                    fetched_unix: 0,
                },
                None,
            )
            .unwrap();
        }

        let referenced_claim = |name: &str| {
            use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
            let mut facts = ClaimFactsBuilder::new(name).build();
            facts.git_operations.push(GitOperation {
                id: thala_domain::ids::OperationId::from(format!("pr-{name}")),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::CreatePullRequest,
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(1),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: Some(42),
                    resync: None,
                    archive: None,
                    completed_seq: Seq(2),
                }),
            });
            facts
        };
        let first = referenced_claim("forge-periodic-first");
        write_claim_facts_fixture(&connection, &first).unwrap();
        thala_store::write::request_forge_refresh(
            &connection,
            &ForgeRefreshIntent {
                key: pr.clone(),
                reason: ForgeRefreshReason::Dependency,
                claim: Some(first.claim.id.clone()),
                requested_seq: Seq(0),
            },
        )
        .unwrap();
        thala_store::write::serve_forge_refresh(&connection, &pr, Seq(1), "fresh").unwrap();

        super::schedule_periodic_requests(&connection, &access(600), 601).unwrap();
        let keys = thala_store::facts::load_forge_refresh_requests(&connection, true)
            .unwrap()
            .into_iter()
            .map(|intent| intent.key)
            .collect::<Vec<_>>();
        assert_eq!(keys, vec![provider.clone()]);
        thala_store::write::serve_forge_refresh(&connection, &provider, Seq(1), "test").unwrap();

        super::schedule_periodic_requests(&connection, &access(600), 3_600).unwrap();
        let keys = thala_store::facts::load_forge_refresh_requests(&connection, true)
            .unwrap()
            .into_iter()
            .map(|intent| intent.key)
            .collect::<Vec<_>>();
        assert_eq!(keys, vec![provider.clone(), pr.clone()]);
        for key in [&provider, &pr] {
            thala_store::write::serve_forge_refresh(&connection, key, Seq(2), "test").unwrap();
        }

        connection
            .execute(
                "UPDATE claims SET closure_kind = 'reject', closure_json = '{\"reason\":\"fixture\"}', closure_seq = 99 WHERE claim_id = ?1",
                [first.claim.id.as_ref()],
            )
            .unwrap();
        super::schedule_periodic_requests(&connection, &access(600), 7_200).unwrap();
        let keys = thala_store::facts::load_forge_refresh_requests(&connection, true)
            .unwrap()
            .into_iter()
            .map(|intent| intent.key)
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            vec![provider.clone()],
            "a periodic refresh must not extend a closed claim's dependency retention"
        );
        thala_store::write::serve_forge_refresh(&connection, &provider, Seq(3), "test").unwrap();

        // A later dependency is a new open claim, not a periodic response mutating the old
        // retention.  Use a separate materialized fixture because the deterministic testkit
        // snapshots are intentionally immutable and shared per fixture database.
        let second_connection = thala_store::connection::open_in_memory().unwrap();
        let second = referenced_claim("forge-periodic-second");
        write_claim_facts_fixture(&second_connection, &second).unwrap();
        for key in [&provider, &pr] {
            thala_store::write::record_forge_etag(
                &second_connection,
                &ForgeEtagRecord {
                    key: key.clone(),
                    etag: None,
                    last_response: ForgeResponseKind::Fresh,
                    fetched_unix: 0,
                },
                None,
            )
            .unwrap();
        }
        thala_store::write::request_forge_refresh(
            &second_connection,
            &ForgeRefreshIntent {
                key: pr.clone(),
                reason: ForgeRefreshReason::Dependency,
                claim: Some(second.claim.id),
                requested_seq: Seq(0),
            },
        )
        .unwrap();
        thala_store::write::serve_forge_refresh(&second_connection, &pr, Seq(4), "fresh").unwrap();
        super::schedule_periodic_requests(&second_connection, &access(600), 10_800).unwrap();
        let keys = thala_store::facts::load_forge_refresh_requests(&second_connection, true)
            .unwrap()
            .into_iter()
            .map(|intent| intent.key)
            .collect::<Vec<_>>();
        assert_eq!(keys, vec![provider, pr]);
    }

    #[test]
    fn x8_forge_response_commit_is_atomic_and_replay_safe() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("provider:github".into());
        request(&connection, &key.0);
        let request = thala_store::facts::load_forge_refresh_requests(&connection, true)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            thala_store::write::reserve_forge_api_request(&connection, 5, 3, 3_600).unwrap(),
            ForgeRefreshVerdict::Allowed
        );
        let snapshot = thala_domain::snapshot::Snapshot::new(
            thala_domain::snapshot::SnapshotKind::ProviderStatus,
            request.requested_seq,
            SnapshotBody::ProviderStatus {
                provider: "github".into(),
                healthy: true,
            },
        )
        .unwrap();

        for _ in 0..2 {
            thala_store::write::record_forge_response(
                &connection,
                &key,
                request.requested_seq,
                0,
                6,
                3,
                3_600,
                &ForgeResponseKind::Fresh,
                Some("etag-one"),
                Some(&snapshot),
                false,
            )
            .unwrap();
        }

        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM snapshots", [], |row| row.get::<_, u64>(0))
                .unwrap(),
            1,
            "a restart after the snapshot write must replay the response rather than violate snapshot_id uniqueness"
        );
        assert!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            thala_store::facts::load_forge_etag(&connection, &key)
                .unwrap()
                .unwrap()
                .etag
                .as_deref(),
            Some("etag-one")
        );
    }

    #[test]
    fn x8_each_spawn_uses_its_own_window_and_completion_time() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github-first");
        request(&connection, "provider:github-second");
        let port = ScriptedForgePort::new((0..2).map(|_| ForgeFetchRecord {
            response: ForgeResponseKind::Fresh,
            etag: None,
            body: Some(SnapshotBody::ProviderStatus {
                provider: "github".into(),
                healthy: true,
            }),
            issue: None,
            rate_limited: false,
        }));
        let mut clock = [3_599, 3_601, 3_601, 3_603].into_iter();

        super::service_pending_with_clock(&connection, &access(5), &port, || {
            clock
                .next()
                .expect("one timestamp per reserve and completion")
        })
        .unwrap();

        let windows = connection
            .prepare("SELECT window_start_unix, requests FROM forge_api_windows ORDER BY window_start_unix")
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(windows, vec![(0, 1), (3_600, 1)]);
    }

    #[test]
    fn x8_retry_after_is_measured_from_response_completion() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github");
        let port = ScriptedForgePort::new([ForgeFetchRecord {
            response: ForgeResponseKind::TooManyRequests {
                retry_after_secs: Some(120),
                reset_unix: None,
            },
            etag: None,
            body: None,
            issue: None,
            rate_limited: true,
        }]);
        let mut clock = [10, 100].into_iter();

        super::service_pending_with_clock(&connection, &access(5), &port, || {
            clock.next().expect("reserve then completion timestamp")
        })
        .unwrap();

        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 101, 5, 3_600)
                .unwrap()
                .backoff_until_unix,
            Some(220),
            "Retry-After starts when the response arrives, not before a slow gh call"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_forge_port_refuses_to_run_without_a_dedicated_forge_uid() {
        use super::GhCli;

        let directory = tempfile::tempdir().unwrap();
        let token_directory = directory.path().join("forge");
        std::fs::create_dir(&token_directory).unwrap();
        std::fs::write(token_directory.join("token"), "unit-test-token").unwrap();
        let config = configured_daemon(directory.path());
        let access = config.forge.as_ref().unwrap();

        assert!(
            GhCli::from_config(&config, access).is_err(),
            "a configured forge must never fall back to the daemon UID"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_no_token_degrades_only_dependent() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().unwrap();
        let mut config = configured_daemon(directory.path());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.forge.as_mut().unwrap().periodic_secs = 0;
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "pr:example/thala#42");

        service_configured_pending(&connection, &config, 55).unwrap();

        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            1,
            "a missing token leaves only the dependent forge request pending"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_release_switch_holds_periodic_forge_work() {
        let directory = tempfile::tempdir().unwrap();
        let config = configured_daemon(directory.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        thala_store::write::set_dispatch_gate(
            &connection,
            thala_domain::release::DispatchGateReason::ReleaseSwitch,
            "fixture",
            "hold forge effects",
            true,
        )
        .unwrap();

        service_configured_pending(&connection, &config, 55).unwrap();

        assert!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .is_empty(),
            "ReleaseSwitch must suppress periodic intents as well as gh spawns"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_doctor_reports_missing_token_and_budget_exhaustion() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().unwrap();
        let mut config = configured_daemon(directory.path());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github");

        assert!(matches!(
            super::doctor_entry(&connection, &config, 10),
            Some(thala_domain::projection::DoctorEntry {
                kind: thala_domain::projection::DoctorKind::ForgeDegraded,
                ..
            })
        ));

        let token_directory = directory.path().join("forge");
        std::fs::create_dir(&token_directory).unwrap();
        std::fs::write(token_directory.join("token"), "unit-test-token").unwrap();
        config.forge.as_mut().unwrap().hourly_request_limit = 1;
        assert_eq!(
            thala_store::write::reserve_forge_api_request(&connection, 10, 1, 3_600).unwrap(),
            ForgeRefreshVerdict::Allowed
        );
        assert!(matches!(
            super::doctor_entry(&connection, &config, 10),
            Some(thala_domain::projection::DoctorEntry {
                kind: thala_domain::projection::DoctorKind::ForgeBudgetExhausted,
                ..
            })
        ));
    }

    #[test]
    fn forge_doctor_from_store_needs_no_token_and_only_reports_pending_budget() {
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let access = access(1);
        assert_eq!(
            thala_store::write::reserve_forge_api_request(&connection, 10, 1, 3_600).unwrap(),
            ForgeRefreshVerdict::Allowed
        );
        assert!(super::forge_doctor_from_store(&connection, &access, 10).is_none());
        request(&connection, "provider:github");
        assert!(matches!(
            super::forge_doctor_from_store(&connection, &access, 10),
            Some(thala_domain::projection::DoctorEntry {
                kind: thala_domain::projection::DoctorKind::ForgeBudgetExhausted,
                ..
            })
        ));
        assert!(super::forge_doctor_from_store(&connection, &access, 3_610).is_none());
    }

    /// A `gh` stand-in that never execs a freshly written file (which another test's fork
    /// could still hold writable, failing spawn with ETXTBSY): the executable is the installed
    /// bash, and the fake behaviour is a data file bash sources through `BASH_ENV` before it
    /// would look at the `api --include …` arguments. `body` must end by exiting.
    #[cfg(unix)]
    fn bash_fake_gh(directory: &std::path::Path, body: &str) -> super::GhCli {
        let script = directory.join("fake-gh.bash");
        std::fs::write(&script, body).unwrap();
        super::GhCli::for_test(
            "/bin/bash".into(),
            "unit-test-token".into(),
            BTreeMap::from([("BASH_ENV".into(), script.into_os_string())]),
        )
    }

    #[cfg(unix)]
    #[test]
    fn x8_gh_timeout_kills_the_child_and_leaves_the_worker_recoverable() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let configured_timeout = Duration::from_secs(1);
        let mut port = bash_fake_gh(
            directory.path(),
            "printf 'HTTP/1.1 200 OK\\r\\n\\r\\n{}'\nexit 0\n",
        );
        port.timeout = configured_timeout;
        let key = ForgeObjectKey("provider:github".into());
        // The stuck child runs the installed interpreter with an in-memory script.
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "IFS= read -r release"])
            .env_clear()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        // output_with_timeout owns the write end until the child is reaped, so
        // read cannot finish even if this test thread is descheduled.
        command.stdin(Stdio::piped());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            // Measured in the worker around the call itself, so neither the watchdog
            // receiver nor the recovery request is included.
            let started = Instant::now();
            let error = port.output_with_timeout(command).unwrap_err();
            let timed_out_after = started.elapsed();
            done_tx
                .send((error, timed_out_after, port.fetch(&key, None)))
                .unwrap();
        });
        // The watchdog only bounds a runaway worker; it is not the deadline oracle.
        let (error, timed_out_after, recovered) = done_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("forge worker did not complete timeout and recovery");
        worker.join().unwrap();
        assert!(matches!(error, ForgeError::Timeout), "{error:?}");
        // Bound derived from the configured timeout: 2 x timeout + 3 s for spawn, kill, reap
        // and scheduling (5 s for the configured 1 s; the original absolute bound was 10 s).
        // An implementation that ignores the configured timeout (for example a fixed 10 s or
        // 12 s deadline) cannot time out before this bound.
        let allowed = configured_timeout * 2 + Duration::from_secs(3);
        assert!(
            timed_out_after <= allowed,
            "the scheduler must recover from a stuck gh subprocess within the configured \
             {configured_timeout:?} deadline: {timed_out_after:?} > {allowed:?}"
        );
        assert_eq!(
            recovered.unwrap().response,
            ForgeResponseKind::Fresh,
            "the same worker must serve a normal request after timing out"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_gh_large_response_is_drained_before_waiting_for_exit() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        // 128 KiB body (twice the Linux pipe capacity) produced with shell built-ins only, so
        // no helper processes' start-up adds to the measurement.
        let mut port = bash_fake_gh(
            directory.path(),
            "printf 'HTTP/1.1 200 OK\\r\\n\\r\\n'\n\
             chunk='                                                                '\n\
             chunk=\"$chunk$chunk$chunk$chunk$chunk$chunk$chunk$chunk\"\n\
             chunk=\"$chunk$chunk$chunk$chunk$chunk$chunk$chunk$chunk\"\n\
             for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32; do printf '%s' \"$chunk\"; done\n\
             printf '{}'\n\
             exit 0\n",
        );
        let configured_timeout = Duration::from_secs(2);
        port.timeout = configured_timeout;

        let started = Instant::now();
        let response = port
            .fetch(&ForgeObjectKey("provider:github".into()), None)
            .expect("a response larger than the pipe capacity is drained while gh is running");
        let elapsed = started.elapsed();
        assert_eq!(response.response, ForgeResponseKind::Fresh);
        // Not blocking: the original bound, half the configured timeout (1 s for 2 s). Pipes are
        // drained while the child runs, so the call takes milliseconds; an implementation that
        // waits for exit before draining times out, and one that blocks the response for an
        // extra 1.2 s (or more) exceeds this bound even though it stays inside the timeout.
        let allowed = configured_timeout / 2;
        assert!(
            elapsed < allowed,
            "large gh response was not drained promptly: {elapsed:?} >= {allowed:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_token_only_in_forge_subprocess_env() {
        use std::os::unix::fs::PermissionsExt;

        if !crate::platform::unix::is_root() {
            eprintln!("DEFERRED: requires a Linux root CI runner to verify the forge UID");
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        let root_permissions = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(directory.path(), root_permissions).unwrap();
        let credential_directory = directory.path().join("forge");
        std::fs::create_dir(&credential_directory).unwrap();
        std::fs::write(credential_directory.join("token"), "root-only-token").unwrap();
        let child_observation = directory.path().join("child-observation");
        std::fs::write(&child_observation, "").unwrap();
        std::fs::set_permissions(&child_observation, std::fs::Permissions::from_mode(0o666))
            .unwrap();
        let script = directory.path().join("gh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n/usr/bin/id -u > '{}'\nif [ \"$GH_TOKEN\" = root-only-token ]; then printf token-present >> '{}'; else printf token-missing >> '{}'; fi\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{{}}'\n",
                child_observation.display(),
                child_observation.display(),
                child_observation.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut config = configured_daemon(directory.path());
        let database = directory.path().join("state.db");
        config.paths.state_db = database.to_string_lossy().into_owned();
        config.paths.state_dir = directory.path().to_string_lossy().into_owned();
        config.forge_uid = Some((23_011, 23_011));
        config.inherited_env = BTreeMap::from([(
            "PATH".into(),
            directory.path().to_string_lossy().into_owned(),
        )]);
        config.forge.as_mut().unwrap().periodic_secs = 0;
        let token = "root-only-token";
        std::fs::File::create(&database).unwrap();
        let connection = thala_store::connection::open_path(&database).unwrap();
        request(&connection, "provider:github");

        service_configured_pending(&connection, &config, 1).unwrap();
        assert_eq!(
            std::fs::read_to_string(&child_observation).unwrap(),
            "23011\ntoken-present",
            "gh must run as the configured forge UID and receive the token only there"
        );
        drop(connection);
        assert!(
            !serde_json::to_string(&config).unwrap().contains(token),
            "the daemon configuration must not carry the credential"
        );
        for suffix in ["", "-wal", "-shm"] {
            let path = PathBuf::from(format!("{}{suffix}", database.display()));
            if path.exists() {
                assert!(
                    !std::fs::read(&path)
                        .unwrap()
                        .windows(token.len())
                        .any(|bytes| bytes == token.as_bytes()),
                    "SQLite must not persist the forge token: {}",
                    path.display()
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn x8_configured_fake_gh_uses_only_inherited_fixture_environment() {
        use std::os::unix::fs::MetadataExt;

        use super::GhCli;

        let directory = tempfile::tempdir().unwrap();
        let token_directory = directory.path().join("forge");
        std::fs::create_dir(&token_directory).unwrap();
        std::fs::write(token_directory.join("token"), "unit-test-token").unwrap();

        let mut config = configured_daemon(directory.path());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.inherited_env = BTreeMap::from([
            (
                "PATH".into(),
                directory.path().to_string_lossy().into_owned(),
            ),
            ("THALA_FAKE_GH_SCENARIO".into(), "fixture-scenario".into()),
            ("THALA_FAKE_GH_LOG".into(), "fixture-log".into()),
        ]);
        let access = config.forge.as_ref().unwrap();

        let port = GhCli::from_config(&config, access).unwrap();
        let command = port
            .command_for(&ForgeObjectKey("provider:github".into()), None)
            .unwrap();
        let environment = command
            .get_envs()
            .map(|(name, value)| (name.to_os_string(), value.map(OsString::from)))
            .collect::<BTreeMap<_, _>>();

        assert_eq!(
            environment,
            BTreeMap::from([
                (
                    OsString::from("GH_TOKEN"),
                    Some(OsString::from("unit-test-token"))
                ),
                (
                    OsString::from("PATH"),
                    Some(OsString::from(
                        directory.path().to_string_lossy().into_owned()
                    )),
                ),
                (
                    OsString::from("THALA_FAKE_GH_LOG"),
                    Some(OsString::from("fixture-log")),
                ),
                (
                    OsString::from("THALA_FAKE_GH_SCENARIO"),
                    Some(OsString::from("fixture-scenario")),
                ),
            ]),
            "the child receives only the credential, configured PATH, and explicit fixture paths"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_gh_port_passes_the_etag_and_token_only_to_the_child() {
        use super::GhCli;

        let port = GhCli::for_test(
            PathBuf::from("fake-gh"),
            "unit-test-token".into(),
            BTreeMap::new(),
        );
        let command = port
            .command_for(
                &ForgeObjectKey("provider:github".into()),
                Some("\"etag-one\""),
            )
            .unwrap();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                std::ffi::OsStr::new("api"),
                std::ffi::OsStr::new("--include"),
                std::ffi::OsStr::new("-H"),
                std::ffi::OsStr::new("If-None-Match: \"etag-one\""),
                std::ffi::OsStr::new("rate_limit"),
            ]
        );
        assert_eq!(
            command
                .get_envs()
                .find(|(name, _)| *name == std::ffi::OsStr::new("GH_TOKEN"))
                .and_then(|(_, value)| value),
            Some(std::ffi::OsStr::new("unit-test-token"))
        );
        let response = parse_gh_response(
            &ForgeObjectKey("provider:github".into()),
            b"HTTP/2 304 Not Modified\r\nETag: \"etag-two\"\r\n\r\n",
            true,
        )
        .unwrap();
        assert_eq!(response.response, ForgeResponseKind::NotModified);
        assert_eq!(response.etag.as_deref(), Some("\"etag-two\""));
    }

    #[cfg(unix)]
    #[test]
    fn x8_fake_gh_fixture_environment_reaches_only_the_child() {
        use super::GhCli;

        let port = GhCli::for_test(
            PathBuf::from("fake-gh"),
            "unit-test-token".into(),
            BTreeMap::from([
                ("THALA_FAKE_GH_SCENARIO".into(), "fixture-scenario".into()),
                ("THALA_FAKE_GH_LOG".into(), "fixture-log".into()),
            ]),
        );
        let command = port
            .command_for(&ForgeObjectKey("provider:github".into()), None)
            .unwrap();

        assert_eq!(
            command
                .get_envs()
                .filter_map(|(name, value)| {
                    value.map(|value| (name.to_os_string(), value.to_os_string()))
                })
                .collect::<BTreeMap<_, _>>(),
            BTreeMap::from([
                (
                    OsString::from("GH_TOKEN"),
                    OsString::from("unit-test-token")
                ),
                (
                    OsString::from("THALA_FAKE_GH_LOG"),
                    OsString::from("fixture-log"),
                ),
                (
                    OsString::from("THALA_FAKE_GH_SCENARIO"),
                    OsString::from("fixture-scenario"),
                ),
            ]),
            "the fake-gh fixture needs its scenario and append-only log paths"
        );
    }

    #[test]
    fn x8_monitor_module_does_not_reference_forge_lint() {
        for source in monitor_module_tree() {
            assert!(
                !monitor_references_forge(source),
                "monitor status must use local SQLite rather than the forge worker"
            );
        }
        assert!(
            monitor_references_forge("// monitor/server.rs\nuse crate::github::ForgePort;"),
            "the lint has a concrete server-path forbidden-reference counterexample"
        );
    }

    fn monitor_module_tree() -> [&'static str; 12] {
        [
            include_str!("monitor/mod.rs"),
            include_str!("monitor/server.rs"),
            include_str!("monitor/client.rs"),
            include_str!("monitor/unix.rs"),
            include_str!("monitor/windows.rs"),
            include_str!("monitor/m4/mod.rs"),
            include_str!("monitor/m4/api_budget.rs"),
            include_str!("monitor/m4/disk.rs"),
            include_str!("monitor/m4/gates.rs"),
            include_str!("monitor/m4/refresh.rs"),
            include_str!("monitor/m4/forge.rs"),
            include_str!("monitor/m4/release.rs"),
        ]
    }

    #[test]
    fn x8_mismatched_pr_number_recorded_as_malformed_and_does_not_pollute_claims() {
        use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
        use thala_domain::ids::OperationId;
        use thala_domain::snapshot::SnapshotKind;

        let connection = thala_store::connection::open_in_memory().unwrap();
        for (name, pr_num) in [("claim-42", 42), ("claim-43", 43)] {
            let mut facts = ClaimFactsBuilder::new(name).build();
            if name == "claim-43" {
                facts.snapshots = facts
                    .snapshots
                    .into_iter()
                    .map(|(kind, snapshot)| {
                        (
                            kind,
                            thala_domain::snapshot::Snapshot::new(
                                kind,
                                Seq(snapshot.observed_seq.0 + 100),
                                snapshot.body,
                            )
                            .unwrap(),
                        )
                    })
                    .collect();
            }
            facts.git_operations.push(GitOperation {
                id: OperationId::from(format!("pr-{name}")),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::CreatePullRequest,
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(1),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: Some(pr_num),
                    resync: None,
                    archive: None,
                    completed_seq: Seq(2),
                }),
            });
            write_claim_facts_fixture(&connection, &facts).unwrap();
        }

        let key_42 = ForgeObjectKey("pr:example/thala#42".into());
        let key_43 = ForgeObjectKey("pr:example/thala#43".into());
        request(&connection, &key_42.0);

        let raw_mismatched = b"HTTP/1.1 200 OK\r\nETag: \"etag-43\"\r\n\r\n{\"number\":43,\"head\":{\"sha\":\"head43\"},\"state\":\"open\"}";
        let parsed = parse_gh_response(&key_42, raw_mismatched, true).unwrap();
        assert_eq!(
            parsed.response,
            ForgeResponseKind::Malformed,
            "response with mismatched PR number must be classified as Malformed"
        );
        assert_eq!(parsed.etag, None, "mismatched ETag must not be adopted");
        assert_eq!(parsed.body, None, "mismatched body must be discarded");

        let port = ScriptedForgePort::new([parsed]);
        service_pending(&connection, &access(5), 10, &port).unwrap();

        let facts_42 =
            thala_store::facts::load_claim_facts(&connection, &"claim-42".into()).unwrap();
        assert!(
            !facts_42.snapshots.contains_key(&SnapshotKind::PullRequest),
            "claim-42 must not receive an observation when the response was malformed"
        );
        let facts_43 =
            thala_store::facts::load_claim_facts(&connection, &"claim-43".into()).unwrap();
        assert!(
            !facts_43.snapshots.contains_key(&SnapshotKind::PullRequest),
            "claim-43 must not be polluted by mismatched observation from claim-42 request"
        );

        let etag_42 = thala_store::facts::load_forge_etag(&connection, &key_42)
            .unwrap()
            .unwrap();
        assert_eq!(etag_42.last_response, ForgeResponseKind::Malformed);
        assert_eq!(etag_42.etag, None, "key_42 must not adopt etag-43");
        assert!(
            thala_store::facts::load_forge_etag(&connection, &key_43)
                .unwrap()
                .is_none(),
            "key_43 must have no etag record created"
        );

        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM snapshots WHERE kind = 'pull_request'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "no PR snapshot should be saved for mismatched PR");
    }

    fn monitor_references_forge(source: &str) -> bool {
        source.contains("crate::github") || source.contains("github::")
    }

    fn ghr8_endpoint_cases() {
        assert_eq!(
            super::endpoint_for(&ForgeObjectKey("issue:o/r#12".into())).unwrap(),
            "repos/o/r/issues/12"
        );

        for key in [
            "issue:o/r#x",
            "issue:o#1",
            "issue:o/../r#1",
            "issue:o/r#",
            "issue:/r#1",
            "issue:o/r#+1",
            "issue:o//r#1",
        ] {
            assert!(
                super::endpoint_for(&ForgeObjectKey(key.into())).is_err(),
                "invalid issue key was accepted: {key}"
            );
        }

        assert_eq!(
            super::endpoint_for(&ForgeObjectKey("pr:o/r#5".into())).unwrap(),
            "repos/o/r/pulls/5"
        );
        assert_eq!(
            super::endpoint_for(&ForgeObjectKey("provider:github".into())).unwrap(),
            "rate_limit"
        );
    }

    fn ghr8_issue_body_cases() {
        let valid_body = || {
            serde_json::json!({
                "number": 12,
                "created_at": "2026-10-26T00:00:00Z",
                "user": {"login": "issue-author"},
                "state": "open",
                "repository_url": "https://api.github.com/repos/o/r",
                "title": "Follow-up thala-int:int-7",
                "body": "Details"
            })
        };
        let valid_text = valid_body().to_string();
        let parsed = super::parse_issue_body(&valid_text).unwrap();
        let title_and_body = "Follow-up thala-int:int-7\nDetails";
        assert_eq!(parsed.http_status, 200);
        assert_eq!(
            parsed.repository_url.as_deref(),
            Some("https://api.github.com/repos/o/r")
        );
        assert_eq!(parsed.number, Some(12));
        assert_eq!(parsed.is_pull_request, Some(false));
        assert_eq!(parsed.created_unix, Some(1_792_972_800));
        assert_eq!(parsed.author_login.as_deref(), Some("issue-author"));
        assert_eq!(parsed.state.as_deref(), Some("open"));
        assert!(parsed.markers.contains("thala-int:int-7"));
        assert_eq!(
            parsed.body_digest,
            Some(thala_domain::digest::Digest::of(&title_and_body))
        );

        let mut null_body = valid_body();
        null_body["body"] = serde_json::Value::Null;
        let parsed_null_body = super::parse_issue_body(&null_body.to_string()).unwrap();
        assert!(parsed_null_body.markers.contains("thala-int:int-7"));
        assert_eq!(parsed_null_body.markers.len(), 1);
        assert_eq!(
            parsed_null_body.body_digest,
            Some(thala_domain::digest::Digest::of(
                &"Follow-up thala-int:int-7\n"
            ))
        );

        let mut pull_request = valid_body();
        pull_request["pull_request"] = serde_json::Value::Null;
        assert_eq!(
            super::parse_issue_body(&pull_request.to_string())
                .unwrap()
                .is_pull_request,
            Some(true)
        );

        let mut missing_created_at = valid_body();
        missing_created_at
            .as_object_mut()
            .unwrap()
            .remove("created_at");
        assert!(super::parse_issue_body(&missing_created_at.to_string()).is_err());

        for created_at in [
            "2026-02-30T00:00:00Z",
            "2026-10-26T01:02:03+08:00",
            "1969-12-31T23:59:59Z",
        ] {
            let mut issue = valid_body();
            issue["created_at"] = serde_json::Value::String(created_at.to_owned());
            assert!(
                super::parse_issue_body(&issue.to_string()).is_err(),
                "accepted invalid created_at: {created_at}"
            );
        }

        assert_eq!(super::rfc3339_utc_to_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            super::rfc3339_utc_to_unix("2000-03-01T00:00:00Z"),
            Some(951_868_800)
        );
        assert_eq!(
            super::rfc3339_utc_to_unix("2024-02-29T23:59:59Z"),
            Some(1_709_251_199)
        );
        assert_eq!(
            super::rfc3339_utc_to_unix("2026-10-26T00:00:00Z"),
            Some(1_792_972_800)
        );
        assert_eq!(
            super::rfc3339_utc_to_unix("2024-02-29T23:59:59.987Z"),
            Some(1_709_251_199)
        );
        assert_eq!(super::rfc3339_utc_to_unix("2024-+2-29T23:59:59Z"), None);

        let mut missing_user = valid_body();
        missing_user["title"] = serde_json::Value::String("sentinel-issue-title".into());
        missing_user.as_object_mut().unwrap().remove("user");
        let error = super::parse_issue_body(&missing_user.to_string()).unwrap_err();
        assert!(
            !error.to_string().contains("sentinel-issue-title"),
            "issue title leaked through parse error"
        );

        for (field, invalid) in [
            ("number", serde_json::Value::String("12".into())),
            (
                "created_at",
                serde_json::Value::Number(serde_json::Number::from(12)),
            ),
            ("state", serde_json::Value::String(String::new())),
            (
                "repository_url",
                serde_json::Value::Number(serde_json::Number::from(12)),
            ),
            ("title", serde_json::Value::Null),
            ("body", serde_json::Value::Bool(false)),
        ] {
            let mut issue = valid_body();
            issue[field] = invalid;
            assert!(
                super::parse_issue_body(&issue.to_string()).is_err(),
                "accepted invalid field: {field}"
            );
        }

        let mut empty_login = valid_body();
        empty_login["user"]["login"] = serde_json::Value::String(String::new());
        assert!(super::parse_issue_body(&empty_login.to_string()).is_err());
    }

    fn ghr8_parse_cases() {
        let issue_key = ForgeObjectKey("issue:o/r#12".into());
        let raw_response = |status: u16, body: &str| {
            format!("HTTP/1.1 {status} Fixture\r\nETag: \"etag-{status}\"\r\n\r\n{body}")
        };
        let issue_body = serde_json::json!({
            "number": 12,
            "created_at": "2026-10-26T00:00:00Z",
            "user": {"login": "issue-author"},
            "state": "open",
            "repository_url": "https://api.github.com/repos/o/r",
            "title": "Follow-up thala-int:int-7",
            "body": "Details"
        });
        let issue_text = issue_body.to_string();
        let parsed =
            parse_gh_response(&issue_key, raw_response(200, &issue_text).as_bytes(), true).unwrap();
        assert_eq!(parsed.response, ForgeResponseKind::Fresh);
        assert_eq!(parsed.etag.as_deref(), Some("\"etag-200\""));
        assert_eq!(
            parsed.body, None,
            "issue responses never carry a snapshot body"
        );
        let issue = parsed
            .issue
            .expect("valid issue response must carry its record");
        assert_eq!(issue.http_status, 200);
        assert_eq!(
            issue.repository_url.as_deref(),
            Some("https://api.github.com/repos/o/r")
        );
        assert_eq!(issue.number, Some(12));
        assert_eq!(issue.is_pull_request, Some(false));
        assert_eq!(issue.created_unix, Some(1_792_972_800));
        assert_eq!(issue.author_login.as_deref(), Some("issue-author"));
        assert_eq!(issue.state.as_deref(), Some("open"));
        let title_and_body = "Follow-up thala-int:int-7\nDetails";
        assert_eq!(
            issue.markers,
            thala_domain::intervention::follow_up_issue_markers(title_and_body)
        );
        assert_eq!(
            issue.body_digest,
            Some(thala_domain::digest::Digest::of(title_and_body))
        );

        for status in [404, 410] {
            let parsed =
                parse_gh_response(&issue_key, raw_response(status, "{}").as_bytes(), false)
                    .unwrap();
            assert_eq!(parsed.response, ForgeResponseKind::NotFound);
            assert_eq!(
                parsed.etag.as_deref(),
                Some(format!("\"etag-{status}\"").as_str())
            );
            assert_eq!(parsed.body, None);
            let issue = parsed
                .issue
                .expect("missing issue response must carry its status");
            assert_eq!(issue.http_status, status);
            assert_eq!(issue.repository_url, None);
            assert_eq!(issue.number, None);
            assert_eq!(issue.is_pull_request, None);
            assert_eq!(issue.created_unix, None);
            assert_eq!(issue.author_login, None);
            assert_eq!(issue.state, None);
            assert!(issue.markers.is_empty());
            assert_eq!(issue.body_digest, None);
        }

        let mut missing_created_at = issue_body.clone();
        missing_created_at
            .as_object_mut()
            .unwrap()
            .remove("created_at");
        let malformed = parse_gh_response(
            &issue_key,
            raw_response(200, &missing_created_at.to_string()).as_bytes(),
            true,
        )
        .unwrap();
        assert_eq!(malformed.response, ForgeResponseKind::Malformed);
        assert_eq!(malformed.etag, None);
        assert_eq!(malformed.body, None);
        assert_eq!(malformed.issue, None);

        for (status, success, expected) in [
            (
                403,
                false,
                ForgeResponseKind::Forbidden {
                    retry_after_secs: None,
                    reset_unix: None,
                },
            ),
            (
                429,
                false,
                ForgeResponseKind::TooManyRequests {
                    retry_after_secs: None,
                    reset_unix: None,
                },
            ),
            (304, true, ForgeResponseKind::NotModified),
            (200, false, ForgeResponseKind::Transport),
            (500, false, ForgeResponseKind::Transport),
        ] {
            let parsed =
                parse_gh_response(&issue_key, raw_response(status, "{}").as_bytes(), success)
                    .unwrap();
            assert_eq!(
                parsed.response, expected,
                "unexpected issue status {status}"
            );
            assert_eq!(parsed.body, None);
            assert_eq!(parsed.issue, None);
        }

        for (status, expected) in [
            (410, ForgeResponseKind::Transport),
            (404, ForgeResponseKind::NotFound),
        ] {
            let parsed = parse_gh_response(
                &ForgeObjectKey("pr:o/r#5".into()),
                raw_response(status, "{}").as_bytes(),
                false,
            )
            .unwrap();
            assert_eq!(parsed.response, expected, "unexpected PR status {status}");
            assert_eq!(parsed.issue, None);
        }
    }

    #[test]
    fn thr5_forbidden_keeps_retry_signal_only_for_rate_limits() {
        // §9.7 第 4 點（審查 #3）：權限型 403 也會帶 x-ratelimit-reset，不得因此成為限流。
        let key = ForgeObjectKey("provider:github".into());
        let raw =
            |headers: &str, body: &str| format!("HTTP/1.1 403 Fixture\r\n{headers}\r\n{body}");
        let permission = r#"{"message":"Resource not accessible by integration"}"#;
        let secondary = r#"{"message":"You have exceeded a secondary rate limit."}"#;
        let primary = r#"{"message":"API rate limit exceeded for user."}"#;
        let forbidden = |retry_after_secs, reset_unix| ForgeResponseKind::Forbidden {
            retry_after_secs,
            reset_unix,
        };
        let cases = [
            // 權限錯誤＋reset：reset 保留（同 M4），但不是限流，不記事件。
            (
                "X-RateLimit-Reset: 4000\r\n",
                permission,
                forbidden(None, Some(4000)),
                false,
            ),
            // secondary limit 以 Retry-After 判定，reset 一併保留。
            (
                "Retry-After: 120\r\nX-RateLimit-Reset: 4000\r\n",
                secondary,
                forbidden(Some(120), Some(4000)),
                true,
            ),
            // 無 Retry-After，但訊息含 secondary rate limit：視為限流。
            (
                "X-RateLimit-Reset: 4000\r\n",
                secondary,
                forbidden(None, Some(4000)),
                true,
            ),
            // primary limit：x-ratelimit-remaining 為 0。
            (
                "X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 4000\r\n",
                primary,
                forbidden(None, Some(4000)),
                true,
            ),
            // remaining 仍有餘量：只是權限錯誤。
            (
                "X-RateLimit-Remaining: 17\r\nX-RateLimit-Reset: 4000\r\n",
                permission,
                forbidden(None, Some(4000)),
                false,
            ),
        ];
        for (headers, body, expected, limited) in cases {
            let parsed = parse_gh_response(&key, raw(headers, body).as_bytes(), false).unwrap();
            assert_eq!(parsed.response, expected, "{headers}{body}");
            assert_eq!(parsed.rate_limited, limited, "{headers}{body}");
        }
    }

    #[test]
    fn m4_permission_403_backs_off_to_reset_without_a_throttle_event() {
        // M4 回歸（審查 #3b）：權限型 403 帶 x-ratelimit-reset（now 之後 50 分鐘）、無 Retry-After，
        // remaining 非 0 時不是限流：退避到 reset、不記事件；同樣 403 但 remaining 為 0 才算限流。
        let key = ForgeObjectKey("provider:github".into());
        let permission_403 = |headers: &str| {
            let raw = format!(
                "HTTP/1.1 403 Fixture\r\n{headers}\r\n{}",
                r#"{"message":"Resource not accessible by integration"}"#
            );
            parse_gh_response(&key, raw.as_bytes(), false).unwrap()
        };
        let not_exhausted =
            || permission_403("X-RateLimit-Remaining: 4999\r\nX-RateLimit-Reset: 4000\r\n");
        let parsed = not_exhausted();
        assert_eq!(
            parsed.response,
            ForgeResponseKind::Forbidden {
                retry_after_secs: None,
                reset_unix: Some(4_000),
            }
        );
        assert!(
            !parsed.rate_limited,
            "permission 403 with quota left is not a throttle"
        );

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        request(&connection, "provider:github");
        let port = ScriptedForgePort::new([not_exhausted(), not_exhausted()]);
        service_pending(&connection, &access(5), 1_000, &port).unwrap();
        assert_eq!(port.seen_etags.lock().unwrap().len(), 1);
        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 1_001, 5, 3_600)
                .unwrap()
                .backoff_until_unix,
            Some(4_000),
            "M4 backoff: wait until x-ratelimit-reset"
        );
        assert!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .is_empty(),
            "permission 403 must not persist a throttle event"
        );
        service_pending(&connection, &access(5), 3_999, &port).unwrap();
        assert_eq!(
            port.seen_etags.lock().unwrap().len(),
            1,
            "gh must not be called again before reset"
        );
        service_pending(&connection, &access(5), 4_000, &port).unwrap();
        assert_eq!(
            port.seen_etags.lock().unwrap().len(),
            2,
            "gh is retried once x-ratelimit-reset has passed"
        );

        // 反例：同樣的權限訊息，但 x-ratelimit-remaining 為 0，判定為限流並記一筆事件。
        let exhausted = permission_403("X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 4000\r\n");
        assert!(exhausted.rate_limited);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        request(&connection, "provider:github");
        let port = ScriptedForgePort::new([exhausted]);
        service_pending(&connection, &access(5), 1_000, &port).unwrap();
        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 1_001, 5, 3_600)
                .unwrap()
                .backoff_until_unix,
            Some(4_000)
        );
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(
            events.len(),
            1,
            "exhausted quota must persist one throttle event"
        );
        assert_eq!(events[0].observed_unix, 1_000);
        assert_eq!(events[0].retry_after_secs, None);
    }

    #[test]
    fn s8_issue_key_forge_path_unconditional_and_carried() {
        ghr8_endpoint_cases();
        ghr8_issue_body_cases();
        ghr8_parse_cases();
        // F-GHR8 (3)(4)：worker 無條件請求、不寫 snapshot／etag，以及 store／pending／計數。
        ghr8_worker_unconditional_request_and_store();
    }

    /// 審查 #1：issue key 必須在 forge worker 路徑轉入 `service_issue_request`，無條件 GET，
    /// 並把 `ForgeFetchRecord.issue` 交給 WP3 的 `record_forge_issue_response` 寫成
    /// `follow_up_issue_checks` 一列；不寫 snapshots／forge_etags。
    #[test]
    fn s8_issue_key_worker_routes_response_to_follow_up_store() {
        use std::collections::BTreeSet;
        use thala_domain::digest::Digest;
        use thala_domain::intervention::{
            ForgeIssueRecord, InterventionActionKind, InterventionKind, InterventionRecord,
            InterventionSourceKind,
        };
        use thala_domain::measurement::{CohortItemKey, TAXONOMY_REVISION};

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let intervention = thala_store::write::record_intervention(
            &connection,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: None,
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::from([InterventionActionKind::DirectDb]),
                detail: thala_domain::ids::NonEmptyString::new("detail").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: 100,
                recorded_unix: 100,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
        let issue = CohortItemKey {
            repo: "example/thala".into(),
            issue: "42".into(),
        };
        thala_store::write::record_intervention_follow_up(
            &connection,
            &intervention.id,
            &issue,
            150,
        )
        .unwrap();
        let key = ForgeObjectKey("issue:example/thala#42".into());
        let marker = format!("thala-int:{}", intervention.id);
        let detail = ForgeIssueRecord {
            http_status: 200,
            repository_url: Some("https://api.github.com/repos/example/thala".into()),
            number: Some(42),
            is_pull_request: Some(false),
            created_unix: Some(120),
            author_login: Some("owner".into()),
            state: Some("open".into()),
            markers: BTreeSet::from([marker.clone()]),
            body_digest: Some(Digest([4; 32])),
        };
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("\"e1\"".into()),
                body: None,
                issue: Some(detail.clone()),
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::Transport,
                etag: None,
                body: None,
                issue: None,
                rate_limited: false,
            },
        ]);

        service_pending(&connection, &access(10), 3_600, &port).unwrap();
        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(
            checks.len(),
            1,
            "the worker must hand the issue record to the store"
        );
        assert_eq!(
            checks[0].fetch,
            thala_domain::intervention::FollowUpFetchKind::Fetched
        );
        assert_eq!(checks[0].markers, detail.markers);
        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None],
            "issue reads are unconditional"
        );
        let pending = |connection: &rusqlite::Connection| -> u64 {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM forge_refresh_requests WHERE served_seq IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(
            pending(&connection),
            0,
            "a fetched response serves the request"
        );
        let count = |connection: &rusqlite::Connection, table: &str| -> u64 {
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        assert_eq!(count(&connection, "snapshots"), 0);
        assert_eq!(count(&connection, "forge_etags"), 0);

        // A transient failure keeps the new request pending and records why it was unavailable.
        request(&connection, &key.0);
        service_pending(&connection, &access(10), 3_601, &port).unwrap();
        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(checks.len(), 2);
        assert_eq!(
            checks[1].fetch,
            thala_domain::intervention::FollowUpFetchKind::ForgeUnavailable
        );
        assert_eq!(pending(&connection), 1);
        assert_eq!(port.seen_etags.lock().unwrap().as_slice(), &[None, None]);
    }

    const GHR8_NOW: u64 = 10_000;
    const GHR8_REPO: &str = "example/thala";
    const GHR8_ISSUE: &str = "42";

    fn ghr8_worker_unconditional_request_and_store() {
        ghr8_issue_worker_skips_condition_snapshot_and_etag();
        ghr8_issue_terminal_responses_are_served_once();
        ghr8_issue_retryable_responses_stay_pending();
        ghr8_unexpected_304_serves_unavailable_without_reusing_verified();
        ghr8_unregistered_issue_is_served_without_a_check_or_retry();
        ghr8_invalid_issue_key_is_malformed_without_a_request();
        ghr8_store_unparseable_issue_key_does_not_block_queue();
        ghr8_replay_of_served_issue_only_updates_the_window();
        #[cfg(unix)]
        ghr8_fake_gh_records_unconditional_issue_argv();
    }

    fn ghr8_issue_key() -> ForgeObjectKey {
        ForgeObjectKey(format!("issue:{GHR8_REPO}#{GHR8_ISSUE}"))
    }

    fn ghr8_register_follow_up(connection: &rusqlite::Connection) -> String {
        use std::collections::BTreeSet;
        use thala_domain::intervention::{
            InterventionActionKind, InterventionKind, InterventionRecord, InterventionSourceKind,
        };
        use thala_domain::measurement::{CohortItemKey, TAXONOMY_REVISION};

        let intervention = thala_store::write::record_intervention(
            connection,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: None,
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::from([InterventionActionKind::DirectDb]),
                detail: thala_domain::ids::NonEmptyString::new("detail").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: 100,
                recorded_unix: 100,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
        thala_store::write::record_intervention_follow_up(
            connection,
            &intervention.id,
            &CohortItemKey {
                repo: GHR8_REPO.into(),
                issue: GHR8_ISSUE.into(),
            },
            GHR8_NOW,
        )
        .unwrap();
        intervention.id
    }

    fn ghr8_issue_record(
        status: u16,
        repository_url: Option<&str>,
        number: Option<u64>,
        marker: Option<&str>,
    ) -> thala_domain::intervention::ForgeIssueRecord {
        use std::collections::BTreeSet;
        use thala_domain::digest::Digest;
        use thala_domain::intervention::ForgeIssueRecord;

        let populated = status == 200;
        ForgeIssueRecord {
            http_status: status,
            repository_url: repository_url.map(str::to_owned),
            number,
            is_pull_request: populated.then_some(false),
            created_unix: populated.then_some(120),
            author_login: populated.then(|| "owner".to_owned()),
            state: populated.then(|| "open".to_owned()),
            markers: marker
                .map(|marker| BTreeSet::from([marker.to_owned()]))
                .unwrap_or_default(),
            body_digest: populated.then(|| Digest::of("title\nbody")),
        }
    }

    fn ghr8_service(connection: &rusqlite::Connection, port: &ScriptedForgePort) {
        service_pending(connection, &access(32), GHR8_NOW, port).unwrap();
    }

    fn ghr8_window(connection: &rusqlite::Connection) -> (i64, i64, i64) {
        match connection.query_row(
            "SELECT requests, not_modified, rate_limited FROM forge_api_windows",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ) {
            Ok(counts) => counts,
            Err(rusqlite::Error::QueryReturnedNoRows) => (0, 0, 0),
            Err(error) => panic!("forge window: {error}"),
        }
    }

    fn ghr8_count(connection: &rusqlite::Connection, sql: &str) -> i64 {
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn ghr8_outcomes(connection: &rusqlite::Connection, key: &str) -> Vec<Option<String>> {
        let mut statement = connection
            .prepare(
                "SELECT outcome FROM forge_refresh_requests WHERE object_key = ?1 ORDER BY requested_seq",
            )
            .unwrap();
        statement
            .query_map([key], |row| row.get(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    }

    fn ghr8_pending(connection: &rusqlite::Connection) -> usize {
        thala_store::facts::load_forge_refresh_requests(connection, true)
            .unwrap()
            .len()
    }

    fn ghr8_assert_issue_side_tables_unchanged(
        connection: &rusqlite::Connection,
        snapshots: i64,
        label: &str,
    ) {
        assert_eq!(
            ghr8_count(connection, "SELECT COUNT(*) FROM snapshots"),
            snapshots,
            "{label}: issue reads must not write snapshots"
        );
        assert_eq!(
            ghr8_count(
                connection,
                "SELECT COUNT(*) FROM forge_etags WHERE object_key LIKE 'issue:%'",
            ),
            0,
            "{label}: issue reads must not write forge_etags"
        );
    }

    fn ghr8_assert_no_retry(
        connection: &rusqlite::Connection,
        port: &ScriptedForgePort,
        fetches: usize,
    ) {
        let requests = ghr8_window(connection).0;
        ghr8_service(connection, port);
        assert_eq!(
            port.seen_etags.lock().unwrap().len(),
            fetches,
            "a served issue request must not be fetched again"
        );
        assert_eq!(
            ghr8_window(connection).0,
            requests,
            "a served issue request must not reserve another API call"
        );
        assert_eq!(ghr8_pending(connection), 0);
    }

    fn ghr8_seed_provider_snapshot(connection: &rusqlite::Connection) {
        request(connection, "provider:github");
        let pending = thala_store::facts::load_forge_refresh_requests(connection, true)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            thala_store::write::reserve_forge_api_request(connection, GHR8_NOW, 32, 3_600).unwrap(),
            ForgeRefreshVerdict::Allowed,
        );
        let snapshot = thala_domain::snapshot::Snapshot::new(
            thala_domain::snapshot::SnapshotKind::ProviderStatus,
            pending.requested_seq,
            SnapshotBody::ProviderStatus {
                provider: "github".into(),
                healthy: true,
            },
        )
        .unwrap();
        thala_store::write::record_forge_response(
            connection,
            &pending.key,
            pending.requested_seq,
            GHR8_NOW / 3_600 * 3_600,
            GHR8_NOW,
            32,
            3_600,
            &ForgeResponseKind::Fresh,
            Some("\"provider-etag\""),
            Some(&snapshot),
            false,
        )
        .unwrap();
    }

    fn ghr8_ignored_snapshot_body() -> SnapshotBody {
        SnapshotBody::ProviderStatus {
            provider: "github".into(),
            healthy: true,
        }
    }

    /// (3) 連續兩次讀回都不帶條件，且不新增 snapshot／issue etag。
    fn ghr8_issue_worker_skips_condition_snapshot_and_etag() {
        use thala_domain::intervention::FollowUpFetchKind;
        use thala_domain::measurement::CohortItemKey;

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        ghr8_seed_provider_snapshot(&connection);
        let marker = thala_domain::intervention::follow_up_issue_marker(&ghr8_register_follow_up(
            &connection,
        ));
        let snapshots = ghr8_count(&connection, "SELECT COUNT(*) FROM snapshots");
        let requests_before = ghr8_window(&connection).0;
        assert_eq!(snapshots, 1);
        let detail = ghr8_issue_record(
            200,
            Some("https://api.github.com/repos/example/thala"),
            Some(42),
            Some(&marker),
        );
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("\"e1\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: Some(detail.clone()),
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("\"e2\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: Some(detail.clone()),
                rate_limited: false,
            },
        ]);

        ghr8_service(&connection, &port);
        assert!(thala_store::write::request_follow_up_issue_refresh(
            &connection,
            &CohortItemKey {
                repo: GHR8_REPO.into(),
                issue: GHR8_ISSUE.into(),
            },
        )
        .unwrap());
        ghr8_service(&connection, &port);

        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, None],
            "both issue reads must omit If-None-Match"
        );
        ghr8_assert_issue_side_tables_unchanged(&connection, snapshots, "two fresh reads");
        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(checks.len(), 2);
        assert_ne!(checks[0].check_id, checks[1].check_id);
        assert!(checks.iter().all(|check| {
            check.fetch == FollowUpFetchKind::Fetched && check.markers == detail.markers
        }));
        assert_eq!(ghr8_pending(&connection), 0);
        let (requests, not_modified, _) = ghr8_window(&connection);
        assert_eq!(
            requests,
            requests_before + 2,
            "each issue GET is charged only when reserve_forge_api_request runs"
        );
        assert_eq!(
            not_modified, 0,
            "issue reads must not increment not_modified"
        );
        ghr8_assert_no_retry(&connection, &port, 2);
    }

    /// (4) fetched／moved／not_found／Malformed，以及丟掉 issue 記錄的 200，都標 served 且不重試。
    fn ghr8_issue_terminal_responses_are_served_once() {
        use thala_domain::intervention::FollowUpFetchKind;

        let marker = "thala-int:int-7";
        let api = "https://api.github.com/repos/example/thala";
        let cases = [
            (
                "fetched",
                ForgeResponseKind::Fresh,
                Some(ghr8_issue_record(200, Some(api), Some(42), Some(marker))),
                FollowUpFetchKind::Fetched,
                "fresh",
            ),
            (
                "moved",
                ForgeResponseKind::Fresh,
                Some(ghr8_issue_record(
                    200,
                    Some("https://api.github.com/repos/other/name"),
                    Some(42),
                    Some(marker),
                )),
                FollowUpFetchKind::Moved,
                "fresh",
            ),
            (
                "not_found",
                ForgeResponseKind::NotFound,
                Some(ghr8_issue_record(404, None, None, None)),
                FollowUpFetchKind::NotFound,
                "not_found",
            ),
            (
                "malformed",
                ForgeResponseKind::Malformed,
                None,
                FollowUpFetchKind::ForgeUnavailable,
                "malformed",
            ),
            (
                "dropped issue",
                ForgeResponseKind::Fresh,
                None,
                FollowUpFetchKind::ForgeUnavailable,
                "malformed",
            ),
        ];
        for (label, response, issue, fetch, outcome) in cases {
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            ghr8_register_follow_up(&connection);
            let port = ScriptedForgePort::new([ForgeFetchRecord {
                response,
                etag: Some("\"unused\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: issue.clone(),
                rate_limited: false,
            }]);
            ghr8_service(&connection, &port);

            assert_eq!(
                port.seen_etags.lock().unwrap().as_slice(),
                &[None],
                "{label} sent a conditional request"
            );
            assert_eq!(ghr8_pending(&connection), 0, "{label} stayed pending");
            ghr8_assert_issue_side_tables_unchanged(&connection, 0, label);
            let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
            assert_eq!(checks.len(), 1, "{label} check count");
            assert_eq!(checks[0].fetch, fetch, "{label} fetch");
            let (requests, not_modified, _) = ghr8_window(&connection);
            assert_eq!(requests, 1, "{label} request charge");
            assert_eq!(not_modified, 0, "{label} not_modified");
            assert_eq!(
                ghr8_outcomes(&connection, &ghr8_issue_key().0),
                vec![Some(outcome.to_owned())],
                "{label} outcome"
            );
            if matches!(fetch, FollowUpFetchKind::Fetched | FollowUpFetchKind::Moved) {
                assert_eq!(checks[0].markers, issue.unwrap().markers, "{label} markers");
                assert!(
                    checks[0].etag.is_some(),
                    "{label} must keep the response etag"
                );
            } else {
                assert!(checks[0].markers.is_empty(), "{label} markers");
                assert!(
                    checks[0].etag.is_none(),
                    "{label} must not keep an etag without a usable issue"
                );
                let status = if fetch == FollowUpFetchKind::NotFound {
                    Some(404)
                } else {
                    None
                };
                assert_eq!(checks[0].http_status, status, "{label} http status");
            }
            ghr8_assert_no_retry(&connection, &port, 1);
        }
    }

    /// (4) Transport／403／429 寫一列 forge_unavailable，請求維持 pending。
    fn ghr8_issue_retryable_responses_stay_pending() {
        use thala_domain::intervention::FollowUpFetchKind;

        let cases = [
            ForgeResponseKind::Transport,
            ForgeResponseKind::Forbidden {
                retry_after_secs: None,
                reset_unix: None,
            },
            ForgeResponseKind::TooManyRequests {
                retry_after_secs: None,
                reset_unix: None,
            },
        ];
        for response in cases {
            let label = format!("{response:?}");
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            ghr8_register_follow_up(&connection);
            let port = ScriptedForgePort::new([ForgeFetchRecord {
                response: response.clone(),
                etag: Some("\"unused\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: Some(ghr8_issue_record(
                    200,
                    Some("https://api.github.com/repos/example/thala"),
                    Some(42),
                    Some("thala-int:int-7"),
                )),
                rate_limited: false,
            }]);
            ghr8_service(&connection, &port);

            assert_eq!(
                port.seen_etags.lock().unwrap().as_slice(),
                &[None],
                "{label} sent a conditional request"
            );
            assert_eq!(ghr8_pending(&connection), 1, "{label} was served");
            ghr8_assert_issue_side_tables_unchanged(&connection, 0, &label);
            let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
            assert_eq!(checks.len(), 1, "{label}");
            assert_eq!(
                checks[0].fetch,
                FollowUpFetchKind::ForgeUnavailable,
                "{label}"
            );
            assert!(checks[0].markers.is_empty(), "{label} reused issue markers");
            assert_eq!(checks[0].http_status, None, "{label}");
            let (requests, not_modified, rate_limited) = ghr8_window(&connection);
            assert_eq!(requests, 1, "{label} request charge");
            assert_eq!(not_modified, 0, "{label} not_modified");
            let limited = matches!(
                response,
                ForgeResponseKind::Forbidden { .. } | ForgeResponseKind::TooManyRequests { .. }
            );
            assert_eq!(
                rate_limited,
                if limited { 1 } else { 0 },
                "{label} rate_limited"
            );
            assert_eq!(
                ghr8_outcomes(&connection, &ghr8_issue_key().0),
                vec![None],
                "{label} must stay unserved"
            );
        }
    }

    /// (4) 非預期 304 改判後寫 forge_unavailable 並 served；不得沿用舊的 Fetched／Verified 欄位，也不得送條件請求。
    fn ghr8_unexpected_304_serves_unavailable_without_reusing_verified() {
        use thala_domain::intervention::FollowUpFetchKind;
        use thala_domain::measurement::CohortItemKey;

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let marker = thala_domain::intervention::follow_up_issue_marker(&ghr8_register_follow_up(
            &connection,
        ));
        let key = ghr8_issue_key();
        thala_store::write::record_forge_etag(
            &connection,
            &ForgeEtagRecord {
                key: key.clone(),
                etag: Some("\"stale-issue\"".into()),
                last_response: ForgeResponseKind::Fresh,
                fetched_unix: 1,
            },
            None,
        )
        .unwrap();
        let cached = thala_store::facts::load_forge_etag(&connection, &key)
            .unwrap()
            .unwrap();
        let detail = ghr8_issue_record(
            200,
            Some("https://api.github.com/repos/example/thala"),
            Some(42),
            Some(&marker),
        );
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("\"e1\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: Some(detail.clone()),
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::NotModified,
                etag: Some("\"e1\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: Some(detail.clone()),
                rate_limited: false,
            },
        ]);

        ghr8_service(&connection, &port);
        assert!(thala_store::write::request_follow_up_issue_refresh(
            &connection,
            &CohortItemKey {
                repo: GHR8_REPO.into(),
                issue: GHR8_ISSUE.into(),
            },
        )
        .unwrap());
        let requests_before = ghr8_window(&connection).0;
        ghr8_service(&connection, &port);

        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, None],
            "a stored issue etag must not become If-None-Match"
        );
        assert_eq!(
            thala_store::facts::load_forge_etag(&connection, &key)
                .unwrap()
                .as_ref(),
            Some(&cached),
            "issue reads must not replace a forged etag row"
        );
        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0].fetch, FollowUpFetchKind::Fetched);
        assert_eq!(checks[0].markers, detail.markers);
        assert_eq!(checks[1].fetch, FollowUpFetchKind::ForgeUnavailable);
        assert!(
            checks[1].markers.is_empty(),
            "304 reused the previous markers"
        );
        assert_eq!(checks[1].http_status, None);
        assert_eq!(checks[1].etag, None);
        assert_eq!(
            ghr8_count(&connection, "SELECT COUNT(*) FROM snapshots"),
            0,
            "an issue 304 must not write a snapshot"
        );
        assert_eq!(
            ghr8_pending(&connection),
            0,
            "unexpected 304 must be served"
        );
        let (requests, not_modified, _) = ghr8_window(&connection);
        assert_eq!(requests, requests_before + 1);
        assert_eq!(
            not_modified, 0,
            "an issue 304 must not increment not_modified"
        );
        assert_eq!(
            ghr8_outcomes(&connection, &key.0),
            vec![Some("fresh".into()), Some("malformed".into())]
        );
        ghr8_assert_no_retry(&connection, &port, 2);
    }

    /// (4) 未登記 issue：不寫 check、標 served、不再取。
    fn ghr8_unregistered_issue_is_served_without_a_check_or_retry() {
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let key = "issue:example/thala#99";
        request(&connection, key);
        let port = ScriptedForgePort::new([ForgeFetchRecord {
            response: ForgeResponseKind::Fresh,
            etag: Some("\"e\"".into()),
            body: Some(ghr8_ignored_snapshot_body()),
            issue: Some(ghr8_issue_record(
                200,
                Some("https://api.github.com/repos/example/thala"),
                Some(99),
                Some("thala-int:int-7"),
            )),
            rate_limited: false,
        }]);
        ghr8_service(&connection, &port);

        assert!(
            thala_store::facts::load_follow_up_issue_checks(&connection)
                .unwrap()
                .is_empty(),
            "an unregistered issue must not gain a check row"
        );
        assert_eq!(ghr8_pending(&connection), 0);
        assert_eq!(port.seen_etags.lock().unwrap().as_slice(), &[None]);
        let (requests, not_modified, _) = ghr8_window(&connection);
        assert_eq!(requests, 1);
        assert_eq!(not_modified, 0);
        ghr8_assert_issue_side_tables_unchanged(&connection, 0, "unregistered");
        assert_eq!(ghr8_outcomes(&connection, key), vec![Some("fresh".into())]);
        ghr8_assert_no_retry(&connection, &port, 1);
    }

    /// 審查 #8：endpoint_for 拒絕的 issue key 不送請求、標 Malformed 已服務、不重試。
    fn ghr8_invalid_issue_key_is_malformed_without_a_request() {
        for key in ["issue:o#1", "issue:a/b/c#1"] {
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            request(&connection, key);
            let port = ScriptedForgePort::new([]);
            ghr8_service(&connection, &port);

            assert!(
                port.seen_etags.lock().unwrap().is_empty(),
                "{key} must not reach the forge port"
            );
            assert_eq!(ghr8_pending(&connection), 0, "{key} stayed pending");
            assert_eq!(
                ghr8_outcomes(&connection, key),
                vec![Some("malformed".into())],
                "{key} outcome"
            );
            let budget =
                thala_store::facts::load_external_api_budget(&connection, GHR8_NOW, 32, 3_600)
                    .unwrap();
            assert_eq!(budget.used_requests, 1, "{key} pre-reserved one call");
            assert_eq!(budget.consecutive_failures, 1, "{key} failure count");
            assert_eq!(
                budget.backoff_until_unix,
                Some(GHR8_NOW + 60),
                "{key} global backoff"
            );
            ghr8_assert_no_retry(&connection, &port, 0);
        }
    }

    fn ghr8_store_unparseable_issue_key_does_not_block_queue() {
        for key in [
            "issue:o/r#x",
            "issue:o/r#",
            "issue:o/r",
            "issue:o/r#99999999999999999999",
        ] {
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            request(&connection, key);
            request(&connection, "pr:o/r#7");
            let port = ScriptedForgePort::new([ForgeFetchRecord {
                response: ForgeResponseKind::Malformed,
                etag: None,
                body: None,
                issue: None,
                rate_limited: false,
            }]);
            service_pending(&connection, &access(32), GHR8_NOW, &port)
                .unwrap_or_else(|error| panic!("{key}: service_pending failed: {error}"));
            assert!(
                port.seen_etags.lock().unwrap().is_empty(),
                "{key} reached the forge port"
            );
            assert_eq!(
                ghr8_outcomes(&connection, key),
                vec![Some("malformed".into())],
                "{key} outcome"
            );
            // Malformed 依 forge_budget_after 觸發全域 60 秒退避，同輪後面的請求被延後（非卡死）；
            // 退避過後的下一輪必須服務排在後面的 pr: 請求。
            assert_eq!(ghr8_pending(&connection), 1, "{key}: only pr stays pending");
            service_pending(&connection, &access(32), GHR8_NOW + 61, &port)
                .unwrap_or_else(|error| panic!("{key}: second round failed: {error}"));
            assert_eq!(
                ghr8_pending(&connection),
                0,
                "{key}: pr not served after backoff"
            );
            assert_eq!(port.seen_etags.lock().unwrap().len(), 1, "{key}: pr fetch");
        }
    }

    /// (4) 請求已被服務時再交一次回應：不寫第二列 check、不再預扣，只更新視窗。
    fn ghr8_replay_of_served_issue_only_updates_the_window() {
        use thala_domain::intervention::FollowUpFetchKind;

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let marker = thala_domain::intervention::follow_up_issue_marker(&ghr8_register_follow_up(
            &connection,
        ));
        let detail = ghr8_issue_record(
            200,
            Some("https://api.github.com/repos/example/thala"),
            Some(42),
            Some(&marker),
        );
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("\"e1\"".into()),
                body: None,
                issue: Some(detail.clone()),
                rate_limited: false,
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::Forbidden {
                    retry_after_secs: None,
                    reset_unix: None,
                },
                etag: Some("\"again\"".into()),
                body: Some(ghr8_ignored_snapshot_body()),
                issue: Some(detail),
                rate_limited: false,
            },
        ]);
        ghr8_service(&connection, &port);
        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].fetch, FollowUpFetchKind::Fetched);
        assert_eq!(ghr8_window(&connection), (1, 0, 0));
        let intent = thala_store::facts::load_forge_refresh_requests(&connection, false)
            .unwrap()
            .pop()
            .unwrap();

        super::service_issue_request(
            &connection,
            &intent.key,
            intent.requested_seq,
            &access(32),
            GHR8_NOW / 3_600 * 3_600,
            &port,
            &mut || GHR8_NOW,
        )
        .unwrap();

        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(checks.len(), 1, "replay must not append another check");
        assert_eq!(checks[0].fetch, FollowUpFetchKind::Fetched);
        assert_eq!(checks[0].markers.len(), 1);
        assert_eq!(ghr8_pending(&connection), 0);
        assert_eq!(
            ghr8_window(&connection),
            (1, 0, 1),
            "replay records the window and does not charge another request"
        );
        assert_eq!(port.seen_etags.lock().unwrap().as_slice(), &[None, None]);
        ghr8_assert_issue_side_tables_unchanged(&connection, 0, "replay");
    }

    #[cfg(unix)]
    fn ghr8_fake_gh_records_unconditional_issue_argv() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use thala_domain::intervention::FollowUpFetchKind;
        use thala_domain::measurement::CohortItemKey;

        let directory = tempfile::tempdir().unwrap();
        let token_directory = directory.path().join("forge");
        std::fs::create_dir(&token_directory).unwrap();
        std::fs::write(token_directory.join("token"), "fixture-token").unwrap();
        let log = directory.path().join("argv.log");
        let body = r#"{"number":42,"created_at":"2026-10-26T00:00:00Z","user":{"login":"owner"},"state":"open","repository_url":"https://api.github.com/repos/example/thala","title":"Follow-up","body":"thala-int:int-7"}"#;
        let script = directory.path().join("gh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nprintf 'HTTP/1.1 200 OK\\r\\nETag: \"issue-etag\"\\r\\n\\r\\n{body}\\n'\n",
                log = log.display(),
                body = body,
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        ghr8_seed_provider_snapshot(&connection);
        ghr8_register_follow_up(&connection);
        let snapshots = ghr8_count(&connection, "SELECT COUNT(*) FROM snapshots");
        let mut config = configured_daemon(directory.path());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.inherited_env.insert(
            "PATH".into(),
            directory.path().to_string_lossy().into_owned(),
        );
        config.forge.as_mut().unwrap().hourly_request_limit = 32;

        super::service_configured_pending(&connection, &config, GHR8_NOW).unwrap();
        assert!(thala_store::write::request_follow_up_issue_refresh(
            &connection,
            &CohortItemKey {
                repo: GHR8_REPO.into(),
                issue: GHR8_ISSUE.into(),
            },
        )
        .unwrap());
        super::service_configured_pending(&connection, &config, GHR8_NOW).unwrap();

        let recorded = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<_> = recorded.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines.len(), 2, "fake gh argv log: {recorded}");
        for line in &lines {
            assert!(
                line.contains("repos/example/thala/issues/42"),
                "issue endpoint missing: {line}"
            );
            assert!(
                !line.contains("If-None-Match"),
                "issue read sent a conditional header: {line}"
            );
        }
        let conditional = super::GhCli::for_test(
            std::path::PathBuf::from("gh"),
            "fixture-token".into(),
            BTreeMap::new(),
        )
        .command_for(&ghr8_issue_key(), Some("\"stale-issue\""))
        .unwrap();
        assert!(
            conditional
                .get_args()
                .any(|arg| arg.to_string_lossy().contains("If-None-Match")),
            "the argv check must be able to see a conditional header when an etag is supplied"
        );
        ghr8_assert_issue_side_tables_unchanged(&connection, snapshots, "fake gh");
        let checks = thala_store::facts::load_follow_up_issue_checks(&connection).unwrap();
        assert_eq!(checks.len(), 2);
        assert!(checks
            .iter()
            .all(|check| check.fetch == FollowUpFetchKind::Fetched));
        assert_eq!(ghr8_window(&connection).1, 0);
        assert_eq!(ghr8_pending(&connection), 0);
    }
}
