//! daemon 主迴圈的 M4 排程入口（規格 §6.2、§13.5）。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use rusqlite::Connection;
use thala_domain::agent::HarnessKind;
use thala_domain::digest::Digest;
use thala_domain::release::RefreshKind;

use crate::config::DaemonConfig;
use crate::envelope_io::json_byte_array_digest;

#[derive(Default)]
struct ScheduleState {
    started_unix: Option<u64>,
    login_required_bindings: BTreeMap<HarnessKind, Digest>,
    login_required_cleared: BTreeSet<HarnessKind>,
    last_discovery_unix: Option<u64>,
    last_credential_poll_unix: Option<u64>,
    credential_polls: u64,
    credential_source: Option<Digest>,
    credential_source_content: Option<Digest>,
    credential_discovery: BTreeSet<HarnessKind>,
    revoked_credentials: BTreeSet<HarnessKind>,
    deadline_attempts: BTreeMap<(HarnessKind, u64), u64>,
    serviced_deadlines: BTreeSet<(HarnessKind, u64)>,
}

static SCHEDULE_STATE: OnceLock<Mutex<ScheduleState>> = OnceLock::new();

/// 回傳登入失敗是否已因憑證更新或 daemon 重啟而解除。
pub fn login_required_cleared(harness: HarnessKind) -> bool {
    SCHEDULE_STATE
        .get_or_init(|| Mutex::new(ScheduleState::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .login_required_cleared
        .contains(&harness)
}

fn update_login_required(
    records: &BTreeMap<HarnessKind, u64>,
    started: u64,
    bindings: &mut BTreeMap<HarnessKind, Digest>,
    cleared: &mut BTreeSet<HarnessKind>,
    versions: &BTreeMap<HarnessKind, Option<Digest>>,
) {
    bindings.retain(|harness, _| records.contains_key(harness));
    cleared.retain(|harness| records.contains_key(harness));
    for (&harness, &observed) in records {
        if cleared.contains(&harness) {
            continue;
        }
        match bindings.get(&harness) {
            None if observed < started => {
                cleared.insert(harness);
            }
            None => {
                if let Some(Some(version)) = versions.get(&harness) {
                    bindings.insert(harness, *version);
                }
            }
            Some(bound) => {
                if versions
                    .get(&harness)
                    .and_then(|v| v.as_ref())
                    .is_some_and(|version| version != bound)
                {
                    cleared.insert(harness);
                }
            }
        }
    }
}

fn harness_credential_version(
    config: &DaemonConfig,
    harness: HarnessKind,
) -> io::Result<Option<Digest>> {
    let Some(table) = config
        .harness_tables
        .iter()
        .find(|table| table.harness == harness)
    else {
        return Ok(None);
    };
    if table.credential_files.is_empty() {
        return Ok(None);
    }
    let mut files = Vec::new();
    for file in &table.credential_files {
        let Some(content) =
            crate::cred::read_cached(Path::new(&config.paths.credential_cache_dir), file)?
        else {
            return Ok(None);
        };
        files.push((file, json_byte_array_digest(content.as_slice())?));
    }
    files.sort_unstable();
    Ok(Some(Digest::of(&files)))
}

/// A source change remains outstanding until a discovery using the new cache is actually queued.
/// Pending tasks still own their old HOME, so their result cannot acknowledge the new generation.
pub fn discovery_is_current(harness: HarnessKind) -> bool {
    let state = SCHEDULE_STATE.get_or_init(|| Mutex::new(ScheduleState::default()));
    !state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .credential_discovery
        .contains(&harness)
}

pub fn credential_discovery_pending() -> bool {
    let state = SCHEDULE_STATE.get_or_init(|| Mutex::new(ScheduleState::default()));
    !state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .credential_discovery
        .is_empty()
}

/// 來源或快取遭撤銷時，即使免費登入指令失敗仍維持撤銷。
/// 非受管 Local 僅撤銷曾觀察到的來源；受管部署（Container 或
/// managed_release 為真的 Local）一律要求宣告的來源檔案。
pub fn credential_source_missing(config: &DaemonConfig, harness: HarnessKind) -> bool {
    config.harness_tables.iter().any(|table| {
        table.harness == harness
            && !table.credential_files.is_empty()
            && !crate::cred::missing_config_source_files(config, &table.credential_files).is_empty()
            && (config.seeds_builtin_release()
                || load_credential_sources(config)
                    .map_or(true, |sources| sources.contains_key(&harness)))
    })
}

const CREDENTIAL_SOURCE_FINGERPRINTS: &str = "credential-source-fingerprints.json";

fn load_credential_sources(config: &DaemonConfig) -> io::Result<BTreeMap<HarnessKind, Digest>> {
    let path = Path::new(&config.paths.state_dir).join(CREDENTIAL_SOURCE_FINGERPRINTS);
    match crate::envelope_io::read_json(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        result => result,
    }
}

/// 只記錄非受管 Local 曾觀察到的來源，以區分撤銷與從未設定。
/// 受管部署（Container 或 managed_release 為真的 Local）不需要此紀錄。
fn record_credential_sources(config: &DaemonConfig) -> io::Result<()> {
    if config.seeds_builtin_release() {
        return Ok(());
    }
    let mut sources = load_credential_sources(config)?;
    let mut changed = false;
    for table in &config.harness_tables {
        let mut files = Vec::new();
        for file in &table.credential_files {
            let path = Path::new(&config.paths.credential_source_dir).join(file);
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.file_type().is_file() => files.push((
                    file,
                    metadata.len(),
                    metadata
                        .modified()?
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos(),
                    inode(&metadata),
                )),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "credential source entry is not a regular file",
                    ))
                }
            }
        }
        if !files.is_empty() {
            let fingerprint = Digest::of(&files);
            if sources.get(&table.harness) != Some(&fingerprint) {
                sources.insert(table.harness, fingerprint);
                changed = true;
            }
        }
    }
    if changed {
        crate::envelope_io::write_json_atomic(
            Path::new(&config.paths.state_dir).join(CREDENTIAL_SOURCE_FINGERPRINTS),
            &sources,
        )?;
    }
    Ok(())
}

pub fn credential_revoked(harness: HarnessKind) -> bool {
    SCHEDULE_STATE
        .get_or_init(|| Mutex::new(ScheduleState::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .revoked_credentials
        .contains(&harness)
}

pub fn discovery_queued(harness: HarnessKind) {
    let state = SCHEDULE_STATE.get_or_init(|| Mutex::new(ScheduleState::default()));
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .credential_discovery
        .remove(&harness);
}

/// Private extensibility boundary for daemon periodic work.  `DaemonConfig` owns all configured
/// paths, while the connection and clock remain explicit inputs so future WP ticks can add their
/// own work without adding another WP5-only public signature.
struct TickContext<'a> {
    connection: &'a Connection,
    config: &'a DaemonConfig,
    now_unix: u64,
    pending: &'a BTreeSet<HarnessKind>,
}

/// Keep the other work packages' runtime hooks on the daemon loop, including the forge drain
/// before release request processing. WP5's I/O runs separately in its periodic worker.
pub fn tick_runtime(
    connection: &Connection,
    config: &DaemonConfig,
) -> Vec<thala_domain::projection::DoctorEntry> {
    if let Err(error) = crate::storage_fault::probe_tick(connection, config) {
        eprintln!("periodic storage probe failed: {error}");
        let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
    }
    if !crate::storage_fault::writes_allowed(config) {
        return Vec::new();
    }
    if let Err(error) = crate::github::tick_background(config) {
        eprintln!("periodic GitHub refresh failed: {error}");
        let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
    }
    if let Err(error) = crate::disk::tick(connection, config) {
        eprintln!("periodic disk sample failed: {error}");
        let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
    }
    if let Err(error) = crate::retention::tick(connection, config) {
        eprintln!("periodic retention failed: {error}");
        let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
    }
    if let Err(error) = crate::container::probe_tick(connection) {
        eprintln!("periodic container probe failed: {error}");
        let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
    }
    match crate::uid_lease::tick(connection, config) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("periodic UID lease reconciliation failed: {error}");
            let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
            Vec::new()
        }
    }
}

/// Poll WP5 snapshot sources and return harnesses to queue through the discovery pool. This
/// includes filesystem I/O and store writes, so the daemon calls it only from its WP5 worker.
pub fn tick(
    connection: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
    pending: &BTreeSet<HarnessKind>,
) -> Vec<HarnessKind> {
    let state = SCHEDULE_STATE.get_or_init(|| Mutex::new(ScheduleState::default()));
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match tick_state(
        TickContext {
            connection,
            config,
            now_unix,
            pending,
        },
        &mut state,
    ) {
        Ok(due) => due,
        Err(error) => {
            eprintln!("periodic credential poll failed: {error}");
            Vec::new()
        }
    }
}

fn tick_state(context: TickContext<'_>, state: &mut ScheduleState) -> io::Result<Vec<HarnessKind>> {
    let TickContext {
        connection,
        config,
        now_unix,
        pending,
    } = context;
    let mut due = BTreeSet::new();
    let started = *state.started_unix.get_or_insert(now_unix);
    let poll_due = state.last_credential_poll_unix.map_or(true, |previous| {
        now_unix.saturating_sub(previous) >= config.credential_poll_secs.max(1)
    });
    if poll_due {
        state.last_credential_poll_unix = Some(now_unix);
        state.credential_polls = state.credential_polls.saturating_add(1);
        // 先存回 job 內換新的登入，下面的來源比對就會在同一輪更新快取。
        match crate::cred::adopt_refreshed_codex_login(config) {
            Ok(true) => eprintln!("codex 登入已在 job 內換新，已存回憑證來源"),
            Ok(false) => {}
            Err(error) => eprintln!("codex 登入無法存回憑證來源：{error}"),
        }
        let source = Path::new(&config.paths.credential_source_dir);
        let cache = Path::new(&config.paths.credential_cache_dir);
        let cache_generation = credential_contents_fingerprint(cache).ok();
        let fingerprint = record_credential_sources(config)
            .and_then(|()| source_fingerprint(config, source, false, false));
        let include_contents =
            state.credential_source.is_none() || state.credential_polls % 10 == 0;
        let mut result = fingerprint.and_then(|fingerprint| {
            let content = include_contents
                .then(|| source_fingerprint(config, source, true, true))
                .transpose()?;
            let changed = match state.credential_source.as_ref() {
                Some(previous) => credential_source_changed(
                    Some(previous),
                    state.credential_source_content.as_ref(),
                    &fingerprint,
                    content.as_ref(),
                ),
                None if config.seeds_builtin_release() => initial_credential_source_changed(
                    source,
                    Path::new(&config.paths.credential_cache_dir),
                )?,
                None => {
                    source_fingerprint(config, source, true, true)?
                        != source_fingerprint(
                            config,
                            Path::new(&config.paths.credential_cache_dir),
                            true,
                            true,
                        )?
                }
            };
            if changed {
                crate::cred::sync_config(config)?;
                state
                    .credential_discovery
                    .extend(config.harness_tables.iter().map(|table| table.harness));
            }
            for table in &config.harness_tables {
                if credential_source_missing(config, table.harness) {
                    state.revoked_credentials.insert(table.harness);
                } else {
                    state.revoked_credentials.remove(&table.harness);
                }
            }
            state.credential_source = Some(fingerprint);
            if let Some(content) = content {
                state.credential_source_content = Some(content);
            }
            Ok(())
        });
        if result.is_err() {
            // Fingerprinting is part of synchronization's trust boundary. Failure here must not
            // bypass the revocation performed by sync_config when copying fails later on.
            state.credential_source = None;
            state.credential_source_content = None;
            state.revoked_credentials.extend(
                config
                    .harness_tables
                    .iter()
                    .filter(|table| !table.credential_files.is_empty())
                    .map(|table| table.harness),
            );
            let generation_changed = match crate::cred::revoke_cache(cache) {
                Ok(()) => credential_contents_fingerprint(cache)
                    .map_or(true, |generation| cache_generation != Some(generation)),
                Err(error) => {
                    result = Err(io::Error::other(format!(
                        "credential poll and cache revocation failed: {error}"
                    )));
                    true
                }
            };
            // Results only become stale when the published cache generation changes. Repeated
            // source errors publish the same empty generation; they must not starve its in-flight
            // logout observation by repeatedly invalidating it.
            if generation_changed {
                state
                    .credential_discovery
                    .extend(config.harness_tables.iter().map(|table| table.harness));
            }
        }
        let error = result.as_ref().err().map(ToString::to_string);
        if let Err(error) = thala_store::write::record_refresh_freshness(
            connection,
            RefreshKind::CredentialPoll,
            now_unix,
            error.as_deref(),
        ) {
            eprintln!("credential refresh freshness write failed: {error}");
        }
        if let Err(error) = result {
            eprintln!("credential poll deferred after error: {error}");
        }
    }

    due.extend(&state.credential_discovery);

    let freshness = thala_store::facts::load_refresh_freshness(connection)
        .ok()
        .and_then(|records| {
            records
                .into_iter()
                .find(|record| record.kind == RefreshKind::AgentDiscovery)
        });
    let manual = freshness
        .as_ref()
        .and_then(|record| record.last_error.as_deref())
        == Some("manual agent refresh requested");
    if manual && pending.is_empty() {
        due.extend(config.harness_tables.iter().map(|table| table.harness));
    }
    if state.last_discovery_unix.is_none() {
        state.last_discovery_unix = Some(now_unix);
    } else if periodic_discovery_due(
        state.last_discovery_unix,
        now_unix,
        config.discovery_interval_secs,
    ) || (periodic_discovery_due(state.last_discovery_unix, now_unix, 30)
        && persisted_discovery_due(connection, now_unix, config.discovery_interval_secs))
    {
        state.last_discovery_unix = Some(now_unix);
        due.extend(config.harness_tables.iter().map(|table| table.harness));
    }
    match thala_store::facts::load_runtime_agent_observations(connection) {
        Ok((records, quotas)) => {
            if poll_due {
                let failures: BTreeMap<_, _> = records
                    .iter()
                    .filter(|record| {
                        thala_domain::agent::supports_login_required(record.harness)
                            && thala_domain::agent::is_login_required(record)
                    })
                    .map(|record| (record.harness, record.observed_unix))
                    .collect();
                let mut versions = BTreeMap::new();
                for (&harness, &observed) in &failures {
                    if !state.login_required_cleared.contains(&harness)
                        && (state.login_required_bindings.contains_key(&harness)
                            || observed >= started)
                    {
                        match harness_credential_version(config, harness) {
                            Ok(version) => {
                                versions.insert(harness, version);
                            }
                            Err(_) => eprintln!("credential cache read failed for {harness:?}"),
                        }
                    }
                }
                let previous = state.login_required_cleared.clone();
                update_login_required(
                    &failures,
                    started,
                    &mut state.login_required_bindings,
                    &mut state.login_required_cleared,
                    &versions,
                );
                due.extend(state.login_required_cleared.difference(&previous).copied());
            }
            let mut deadlines = BTreeSet::new();
            for record in &records {
                if !crate::discovery::rediscovery_due(std::slice::from_ref(record), &[], now_unix)
                    .is_empty()
                {
                    if let Some(deadline) = record.login_failure_valid_until_unix {
                        deadlines.insert((record.harness, deadline));
                    }
                }
            }
            for quota in &quotas {
                for harness in
                    crate::discovery::rediscovery_due(&[], std::slice::from_ref(quota), now_unix)
                {
                    if let Some(deadline) = quota.valid_until_unix {
                        deadlines.insert((harness, deadline));
                    }
                }
            }
            state
                .deadline_attempts
                .retain(|key, _| deadlines.contains(key));
            state
                .serviced_deadlines
                .retain(|key| deadlines.contains(key));
            for key @ (harness, _) in deadlines {
                if state.serviced_deadlines.contains(&key) {
                    continue;
                }
                let record = records.iter().find(|record| record.harness == harness);
                if let Some(attempted) = state.deadline_attempts.get(&key) {
                    if freshness.as_ref().is_some_and(|freshness| {
                        freshness.last_error.is_none()
                            && freshness.last_ok_unix.is_some_and(|ok| ok >= *attempted)
                    }) && record.is_some_and(|record| record.observed_unix >= *attempted)
                    {
                        state.serviced_deadlines.insert(key);
                        continue;
                    }
                    if now_unix.saturating_sub(*attempted) < 30 {
                        continue;
                    }
                }
                if pending.contains(&harness) {
                    continue;
                }
                state.deadline_attempts.insert(key, now_unix);
                due.insert(harness);
            }
        }
        Err(error) => eprintln!("periodic discovery freshness read failed: {error}"),
    }
    // A completed pass can have identical facts and the same second-resolution timestamp.
    // Mark a real queued attempt as running so only its later completion can acknowledge the
    // deadline. Never advance last_ok on scheduling, or consume a manual request while older
    // work is still pending.
    // An in-flight pass already owns `last_started_unix`. Advancing it here would let that
    // pass's later completion match the new stamp and clear a manual request the scheduler
    // has not consumed. A new pass is marked only when nothing is pending.
    if pending.is_empty() && !due.is_empty() {
        let claimed = thala_store::write::begin_refresh_freshness(
            connection,
            RefreshKind::AgentDiscovery,
            now_unix,
            true,
        )
        .map_err(io::Error::other)?;
        if claimed == Some(true) {
            if let Err(error) = crate::cred::sync_config(config) {
                thala_store::write::record_refresh_freshness(
                    connection,
                    RefreshKind::AgentDiscovery,
                    now_unix,
                    Some("manual agent refresh requested"),
                )
                .map_err(io::Error::other)?;
                return Err(error);
            }
            due.extend(config.harness_tables.iter().map(|table| table.harness));
        }
    }
    Ok(due.into_iter().collect())
}

/// 非受管 Local 的來源可能是使用者 HOME，只輪詢宣告的檔案。
/// 受管部署（Container 或 managed_release 為真的 Local）輪詢整個專用來源。
fn source_fingerprint(
    config: &DaemonConfig,
    root: &Path,
    content: bool,
    content_only: bool,
) -> io::Result<Digest> {
    if config.seeds_builtin_release() {
        return if content_only {
            credential_contents_fingerprint(root)
        } else {
            credential_fingerprint(root, content)
        };
    }
    let files = config
        .harness_tables
        .iter()
        .flat_map(|table| &table.credential_files)
        .collect::<BTreeSet<_>>();
    let mut records = Vec::new();
    for file in files {
        let path = root.join(file);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                let modified = metadata
                    .modified()?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let bytes = if content {
                    Some(json_byte_array_digest(fs::File::open(path)?)?)
                } else {
                    None
                };
                records.push((
                    file,
                    true,
                    if content_only { 0 } else { metadata.len() },
                    if content_only { 0 } else { modified },
                    if content_only { 0 } else { inode(&metadata) },
                    bytes,
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                records.push((file, false, 0, 0, 0, None))
            }
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential source entry is not a regular file",
                ))
            }
        }
    }
    Ok(Digest::of(&records))
}

/// The first credential poll establishes the post-startup baseline.  Startup already rebuilt the
/// tmpfs cache, so treating that first fingerprint as a change would enqueue duplicate discovery.
fn credential_source_changed(
    previous_fingerprint: Option<&Digest>,
    previous_content: Option<&Digest>,
    fingerprint: &Digest,
    content: Option<&Digest>,
) -> bool {
    let Some(previous_fingerprint) = previous_fingerprint else {
        return false;
    };
    previous_fingerprint != fingerprint
        || content.is_some_and(|content| previous_content != Some(content))
}

/// Startup publishes a credential cache before the first poll. The first poll must compare the
/// current source to that published generation: otherwise a removal between startup and this poll
/// becomes the baseline and leaves the revoked credentials in the cache forever.
fn initial_credential_source_changed(source: &Path, cache: &Path) -> io::Result<bool> {
    Ok(credential_contents_fingerprint(source)? != credential_contents_fingerprint(cache)?)
}

fn periodic_discovery_due(
    last_discovery_unix: Option<u64>,
    now_unix: u64,
    interval_secs: u64,
) -> bool {
    last_discovery_unix
        .is_some_and(|previous| now_unix.saturating_sub(previous) >= interval_secs.max(1))
}

/// The daemon owns secret-bearing rediscovery.  Persisted freshness is authoritative across a
/// Core restart, while the in-process timestamp above merely prevents duplicate startup work.
fn persisted_discovery_due(connection: &Connection, now_unix: u64, interval_secs: u64) -> bool {
    thala_store::facts::load_refresh_freshness(connection)
        .ok()
        .and_then(|freshness| {
            freshness
                .into_iter()
                .find(|record| record.kind == RefreshKind::AgentDiscovery)
        })
        .and_then(|record| record.last_ok_unix)
        .is_some_and(|last_ok| now_unix.saturating_sub(last_ok) >= interval_secs.max(1))
}

/// Metadata notices normal changes; every tenth pass includes file content to catch a replacement
/// preserving timestamps. Missing source has a stable fingerprint so cache removal propagates once.
fn credential_fingerprint(root: &Path, include_contents: bool) -> io::Result<Digest> {
    if fs::symlink_metadata(root).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        return Ok(Digest::of(&vec![(
            "missing".to_owned(),
            0_u64,
            0_u64,
            0_u64,
            None::<Digest>,
        )]));
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential source is not a directory",
        ));
    }
    let mut pending = vec![root.to_path_buf()];
    let mut records = Vec::new();
    while let Some(directory) = pending.pop() {
        for name in crate::platform::sorted_children(&directory)? {
            let path = directory.join(name);
            let metadata = fs::symlink_metadata(&path)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "credential path escaped source")
                })?
                .to_string_lossy()
                .into_owned();
            if metadata.file_type().is_dir() {
                pending.push(path.clone());
            } else if !metadata.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential source contains a non-regular entry",
                ));
            }
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |duration| {
                    duration.as_nanos().min(u128::from(u64::MAX)) as u64
                });
            let inode = inode(&metadata);
            let content = if include_contents && metadata.file_type().is_file() {
                Some(json_byte_array_digest(fs::File::open(&path)?)?)
            } else {
                None
            };
            records.push((relative, metadata.len(), modified, inode, content));
        }
    }
    records.sort_unstable();
    Ok(Digest::of_slice(&records))
}

/// Content comparison intentionally excludes inode and mtime. Cache publication necessarily
/// creates new inodes and timestamps, so those metadata fields can only identify a source change,
/// never equality between the source and the published cache generation.
fn credential_contents_fingerprint(root: &Path) -> io::Result<Digest> {
    if fs::symlink_metadata(root).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        return Ok(Digest::of(&vec![("missing".to_owned(), None::<Digest>)]));
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential source is not a directory",
        ));
    }
    let mut pending = vec![root.to_path_buf()];
    let mut records = Vec::new();
    while let Some(directory) = pending.pop() {
        for name in crate::platform::sorted_children(&directory)? {
            let path = directory.join(name);
            let metadata = fs::symlink_metadata(&path)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "credential path escaped source")
                })?
                .to_path_buf();
            let relative = crate::cred::credential_home_path(&relative)
                .to_string_lossy()
                .into_owned();
            if metadata.file_type().is_dir() {
                pending.push(path);
                records.push((relative, None));
            } else if metadata.file_type().is_file() {
                records.push((
                    relative,
                    Some(json_byte_array_digest(fs::File::open(path)?)?),
                ));
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential source contains a non-regular entry",
                ));
            }
        }
    }
    records.sort_unstable();
    Ok(Digest::of_slice(&records))
}

#[cfg(unix)]
fn inode(metadata: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;

    metadata.ino()
}

#[cfg(not(unix))]
fn inode(_metadata: &fs::Metadata) -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_fingerprints_keep_directory_order_and_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("codex");
        fs::create_dir(&home).unwrap();
        for name in ["z", "a", "a-1", "文"] {
            fs::write(home.join(name), name.as_bytes()).unwrap();
        }
        let mut records = vec![(".codex".to_string(), None)];
        for name in ["a", "a-1", "z", "文"] {
            records.push((
                Path::new(".codex")
                    .join(name)
                    .to_string_lossy()
                    .into_owned(),
                Some(Digest::of(name.as_bytes())),
            ));
        }
        assert_eq!(
            credential_contents_fingerprint(root).unwrap(),
            Digest::of(&records)
        );
        let before = credential_fingerprint(root, true).unwrap();
        fs::write(home.join("z"), b"changed").unwrap();
        assert_ne!(credential_fingerprint(root, true).unwrap(), before);
        assert_ne!(
            credential_contents_fingerprint(root).unwrap(),
            Digest::of(&records)
        );
    }

    #[test]
    fn login_required_version_rules() {
        let h = HarnessKind::Codex;
        let a = Digest::of(&b"a");
        let b = Digest::of(&b"b");
        let mut bindings = BTreeMap::new();
        let mut cleared = BTreeSet::new();
        let records = BTreeMap::from([(h, 100)]);
        update_login_required(
            &records,
            100,
            &mut bindings,
            &mut cleared,
            &BTreeMap::from([(h, Some(a))]),
        );
        assert!(bindings.contains_key(&h));
        assert!(!cleared.contains(&h));
        update_login_required(
            &records,
            100,
            &mut bindings,
            &mut cleared,
            &BTreeMap::from([(h, None)]),
        );
        assert!(!cleared.contains(&h));
        update_login_required(
            &records,
            100,
            &mut bindings,
            &mut cleared,
            &BTreeMap::from([(h, Some(b))]),
        );
        assert!(cleared.contains(&h));
        update_login_required(
            &BTreeMap::new(),
            100,
            &mut bindings,
            &mut cleared,
            &BTreeMap::new(),
        );
        assert!(bindings.is_empty() && cleared.is_empty());
        update_login_required(&records, 101, &mut bindings, &mut cleared, &BTreeMap::new());
        assert!(cleared.contains(&h));
    }

    #[test]
    fn login_required_poll_uses_credential_contents_for_agy_and_copilot() {
        use thala_domain::snapshot::SnapshotBody;
        for (harness, name) in [(HarnessKind::Agy, "agy"), (HarnessKind::Copilot, "copilot")] {
            for managed in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut config = config(dir.path());
                config.managed_release = managed;
                config.credential_poll_secs = 1;
                if harness == HarnessKind::Agy {
                    config.harness_tables.push(
                        crate::agents::load_harness_command_table(concat!(
                            env!("CARGO_MANIFEST_DIR"),
                            "/harness/agy.json"
                        ))
                        .unwrap(),
                    );
                }
                let path = match (harness, managed) {
                    (HarnessKind::Agy, true) => "gemini/antigravity-cli/antigravity-oauth-token",
                    (HarnessKind::Agy, false) => ".gemini/antigravity-cli/antigravity-oauth-token",
                    _ => "copilot/token",
                };
                let source = Path::new(&config.paths.credential_source_dir).join(path);
                fs::create_dir_all(source.parent().unwrap()).unwrap();
                fs::write(&source, b"first").unwrap();
                crate::cred::sync_config(&config).unwrap();
                let connection =
                    thala_store::connection::open_path(&dir.path().join("test.db")).unwrap();
                let mut record: thala_domain::agent::DiscoveryRecord = serde_json::from_value(serde_json::json!({
                    "harness": name, "cli_present":true, "version":"1", "available_models":[name],
                    "login":"logged_in", "quota_readable":false, "skill_support":"unknown", "signals":[], "observed_unix":100
                })).unwrap();
                thala_domain::agent::mark_login_required(&mut record, 100);
                thala_store::write::persist_discovery_batch(
                    &connection,
                    &SnapshotBody::AgentCapability {
                        available: vec![],
                        discovered: vec![record],
                    },
                    None,
                    100,
                )
                .unwrap();
                let tick = |state: &mut ScheduleState, now| {
                    tick_state(
                        TickContext {
                            connection: &connection,
                            config: &config,
                            now_unix: now,
                            pending: &BTreeSet::new(),
                        },
                        state,
                    )
                    .unwrap()
                };
                let mut state = ScheduleState::default();
                tick(&mut state, 100);
                assert!(state.login_required_bindings.contains_key(&harness));
                tick(&mut state, 3701);
                assert!(!state.login_required_cleared.contains(&harness));
                let replacement = source.with_extension("replacement");
                fs::write(&replacement, b"first").unwrap();
                fs::remove_file(&source).unwrap();
                fs::rename(replacement, &source).unwrap();
                tick(&mut state, 3702);
                assert!(!state.login_required_cleared.contains(&harness));
                fs::write(&source, b"second").unwrap();
                assert!(tick(&mut state, 3703).contains(&harness));
                assert!(state.login_required_cleared.contains(&harness));
            }
        }
    }

    #[test]
    fn login_required_poll_tracks_cached_content() {
        use thala_domain::snapshot::SnapshotBody;
        for managed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut config = config(dir.path());
            config.managed_release = managed;
            config.credential_poll_secs = 1;
            let source = Path::new(&config.paths.credential_source_dir).join(if managed {
                "codex/auth.json"
            } else {
                ".codex/auth.json"
            });
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, b"first").unwrap();
            crate::cred::sync_config(&config).unwrap();
            let connection =
                thala_store::connection::open_path(&dir.path().join("test.db")).unwrap();
            let mut record: thala_domain::agent::DiscoveryRecord = serde_json::from_value(serde_json::json!({
                "harness":"codex", "cli_present":true, "version":"1", "available_models":["codex"],
                "login":"logged_in", "quota_readable":false, "skill_support":"unknown", "signals":[], "observed_unix":100
            })).unwrap();
            thala_domain::agent::mark_login_required(&mut record, 100);
            let save = |record| {
                thala_store::write::persist_discovery_batch(
                    &connection,
                    &SnapshotBody::AgentCapability {
                        available: vec![],
                        discovered: vec![record],
                    },
                    None,
                    100,
                )
                .unwrap()
            };
            save(record.clone());
            let tick = |state: &mut ScheduleState, now| {
                tick_state(
                    TickContext {
                        connection: &connection,
                        config: &config,
                        now_unix: now,
                        pending: &BTreeSet::new(),
                    },
                    state,
                )
                .unwrap()
            };
            let mutex = SCHEDULE_STATE.get_or_init(|| Mutex::new(ScheduleState::default()));
            let mut state = mutex.lock().unwrap();
            *state = ScheduleState::default();
            assert!(tick(&mut state, 100).is_empty());
            assert!(state
                .login_required_bindings
                .contains_key(&HarnessKind::Codex));
            assert!(!state.login_required_cleared.contains(&HarnessKind::Codex));
            drop(state);
            assert!(!login_required_cleared(HarnessKind::Codex));
            let mut state = mutex.lock().unwrap();
            assert!(record.login_failure_valid_until_unix.is_none());
            assert!(tick(&mut state, 100).is_empty());
            let state_dir = Path::new(&config.paths.state_dir);
            let entries = || -> BTreeSet<_> {
                fs::read_dir(state_dir)
                    .map(|entries| entries.map(|entry| entry.unwrap().file_name()).collect())
                    .unwrap_or_default()
            };
            let before = entries();
            fs::write(&source, b"temporary").unwrap();
            crate::cred::sync_config(&config).unwrap();
            tick(&mut state, 100);
            assert!(!state.login_required_cleared.contains(&HarnessKind::Codex));
            fs::write(&source, b"first").unwrap();
            crate::cred::sync_config(&config).unwrap();
            let replacement = source.with_extension("replacement");
            fs::write(&replacement, b"first").unwrap();
            fs::remove_file(&source).unwrap();
            fs::rename(replacement, &source).unwrap();
            tick(&mut state, 101);
            assert!(!state.login_required_cleared.contains(&HarnessKind::Codex));
            fs::remove_file(&source).unwrap();
            tick(&mut state, 102);
            assert!(!state.login_required_cleared.contains(&HarnessKind::Codex));
            fs::write(&source, b"second").unwrap();
            assert!(tick(&mut state, 103).contains(&HarnessKind::Codex));
            assert!(state.login_required_cleared.contains(&HarnessKind::Codex));
            drop(state);
            assert!(login_required_cleared(HarnessKind::Codex));
            let mut state = mutex.lock().unwrap();
            fs::remove_file(&source).unwrap();
            let mut restarted = ScheduleState::default();
            assert!(tick(&mut restarted, 104).contains(&HarnessKind::Codex));
            assert!(restarted
                .login_required_cleared
                .contains(&HarnessKind::Codex));
            record.unavailable_reason = None;
            record.login = thala_domain::agent::LoginState::LoggedIn;
            record.observed_unix = 105;
            save(record);
            tick(&mut state, 105);
            assert!(state.login_required_bindings.is_empty());
            assert!(state.login_required_cleared.is_empty());
            assert!(entries() == before);
            *state = ScheduleState::default();
        }
    }

    #[test]
    fn login_required_versions_isolate_harnesses_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        let cache = Path::new(&config.paths.credential_cache_dir);
        let codex = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Codex)
            .unwrap();
        codex.credential_files = vec!["one".into(), "two".into()];
        let claude = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Claude)
            .unwrap();
        claude.credential_files = vec!["three".into()];
        fs::write(cache.join("one"), b"a").unwrap();
        assert!(harness_credential_version(&config, HarnessKind::Codex)
            .unwrap()
            .is_none());
        fs::write(cache.join("two"), b"b").unwrap();
        fs::write(cache.join("three"), b"c").unwrap();
        let first = harness_credential_version(&config, HarnessKind::Codex)
            .unwrap()
            .unwrap();
        let other = harness_credential_version(&config, HarnessKind::Claude)
            .unwrap()
            .unwrap();
        fs::write(cache.join("two"), b"changed").unwrap();
        assert!(
            harness_credential_version(&config, HarnessKind::Codex)
                .unwrap()
                .unwrap()
                != first
        );
        assert!(
            harness_credential_version(&config, HarnessKind::Claude)
                .unwrap()
                .unwrap()
                == other
        );
        fs::remove_file(cache.join("two")).unwrap();
        fs::create_dir(cache.join("two")).unwrap();
        assert!(harness_credential_version(&config, HarnessKind::Codex).is_err());
        let mut bindings = BTreeMap::new();
        let mut cleared = BTreeSet::new();
        let records = BTreeMap::from([(HarnessKind::Codex, 100)]);
        update_login_required(&records, 100, &mut bindings, &mut cleared, &BTreeMap::new());
        assert!(bindings.is_empty() && cleared.is_empty());
        bindings.insert(HarnessKind::Codex, first);
        update_login_required(&records, 100, &mut bindings, &mut cleared, &BTreeMap::new());
        assert!(bindings.contains_key(&HarnessKind::Codex) && cleared.is_empty());
    }

    fn config(root: &Path) -> DaemonConfig {
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let mut paths = crate::config::runtime_paths_from(&home, root);
        paths.credential_source_dir = home.to_string_lossy().into_owned();
        paths.credential_cache_dir = root.join("cred").to_string_lossy().into_owned();
        paths.job_tmp_root = root.join("tmp").to_string_lossy().into_owned();
        crate::cred::initial_sync(
            Path::new(&paths.credential_source_dir),
            Path::new(&paths.credential_cache_dir),
        )
        .unwrap();
        let mut tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        tables.retain(|table| table.harness != HarnessKind::Agy);
        serde_json::from_value(serde_json::json!({
            "paths": paths, "repo_dir": root, "harness_tables": tables,
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
            "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {}
        }))
        .unwrap()
    }

    #[test]
    fn poll_saves_refreshed_codex_login_and_updates_cache() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.managed_release = true;
        config.same_uid_execution_enabled = true;
        config.credential_poll_secs = 1;
        config.paths.job_home_root = directory.path().join("homes").display().to_string();
        let login = |token: &str, refreshed: &str| {
            serde_json::json!({"last_refresh": refreshed, "tokens": {
                "account_id": "team", "id_token": token, "access_token": token, "refresh_token": token}})
        };
        let write = |path: &Path, value: &serde_json::Value| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value.to_string()).unwrap();
        };
        let source = Path::new(&config.paths.credential_source_dir).join("codex/auth.json");
        write(&source, &login("old", "2026-12-21T00:00:00Z"));
        crate::cred::sync_config(&config).unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        let mut state = ScheduleState::default();
        let mut tick = |now_unix| {
            tick_state(
                TickContext {
                    connection: &connection,
                    config: &config,
                    now_unix,
                    pending: &BTreeSet::new(),
                },
                &mut state,
            )
            .unwrap()
        };
        assert!(tick(100).is_empty());
        let fresh = login("new", "2026-12-31T00:00:00Z");
        write(
            &Path::new(&config.paths.job_home_root).join("job@1/.codex/auth.json"),
            &fresh,
        );
        // 收取 job 時不能刪掉還沒存回的登入。
        crate::cred_grant::revoke(
            &connection,
            &config,
            &thala_domain::job::JobRef {
                job: "job".into(),
                attempt: 1,
            },
        )
        .unwrap();
        assert!(tick(101).contains(&HarnessKind::Codex));
        for path in [
            source,
            Path::new(&config.paths.credential_cache_dir).join(".codex/auth.json"),
        ] {
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(saved, fresh);
        }
    }

    #[test]
    fn managed_local_poll_revokes_and_restores_without_observation_file() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.managed_release = true;
        config.credential_poll_secs = 1;
        let source = Path::new(&config.paths.credential_source_dir);
        let auth = source.join("codex/auth.json");
        fs::create_dir_all(auth.parent().unwrap()).unwrap();
        fs::write(&auth, b"synthetic-a").unwrap();
        crate::cred::sync_config(&config).unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        let mut state = ScheduleState::default();
        assert!(tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 100,
                pending: &BTreeSet::new()
            },
            &mut state
        )
        .unwrap()
        .is_empty());
        fs::remove_file(&auth).unwrap();
        fs::create_dir_all(source.join(".codex")).unwrap();
        fs::write(source.join(".codex/auth.json"), b"synthetic-home").unwrap();
        assert!(credential_source_missing(&config, HarnessKind::Codex));
        fs::remove_file(source.join(".codex/auth.json")).unwrap();
        tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 101,
                pending: &BTreeSet::new(),
            },
            &mut state,
        )
        .unwrap();
        assert!(state.revoked_credentials.contains(&HarnessKind::Codex));
        assert!(!Path::new(&config.paths.credential_cache_dir)
            .join(".codex/auth.json")
            .is_file());
        fs::write(&auth, b"synthetic-b").unwrap();
        tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 102,
                pending: &BTreeSet::new(),
            },
            &mut state,
        )
        .unwrap();
        assert!(!state.revoked_credentials.contains(&HarnessKind::Codex));
        assert!(
            fs::read(Path::new(&config.paths.credential_cache_dir).join(".codex/auth.json"))
                .unwrap()
                == b"synthetic-b"
        );
        assert!(!Path::new(&config.paths.state_dir)
            .join(CREDENTIAL_SOURCE_FINGERPRINTS)
            .exists());
    }

    #[test]
    fn agy_container_credential_source_maps_to_job_home() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.deployment = crate::config::DeploymentKind::Container;
        let source = Path::new(&config.paths.credential_source_dir)
            .join("gemini/antigravity-cli/antigravity-oauth-token");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(source, b"agy-synthetic").unwrap();
        crate::cred::sync_config(&config).unwrap();
        let path = ".gemini/antigravity-cli/antigravity-oauth-token";
        assert!(crate::cred::missing_config_source_files(&config, &[path.into()]).is_empty());
        assert_eq!(
            crate::cred::read_cached(Path::new(&config.paths.credential_cache_dir), path).unwrap(),
            Some(b"agy-synthetic".to_vec())
        );
    }

    #[test]
    fn s11_12_local_credential_removal_remains_revoked_after_restart() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let auth = Path::new(&config.paths.credential_source_dir).join(".codex/auth.json");
        fs::create_dir_all(auth.parent().unwrap()).unwrap();
        fs::write(&auth, b"wp8-private-source-canary").unwrap();
        crate::cred::sync_config(&config).unwrap();
        let db = directory.path().join("test.db");
        let connection = thala_store::connection::open_path(&db).unwrap();
        tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 100,
                pending: &BTreeSet::new(),
            },
            &mut ScheduleState::default(),
        )
        .unwrap();
        drop(connection);
        fs::remove_file(&auth).unwrap();
        // Startup has already rebuilt an empty cache. Neither the old cache nor scheduler
        // memory may be needed to recognize this harness's previously observed source.
        crate::cred::sync_config(&config).unwrap();
        let connection = thala_store::connection::open_path(&db).unwrap();
        let mut restarted = ScheduleState::default();
        tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 101,
                pending: &BTreeSet::new(),
            },
            &mut restarted,
        )
        .unwrap();
        assert!(restarted.revoked_credentials.contains(&HarnessKind::Codex));
        assert!(credential_source_missing(&config, HarnessKind::Codex));
        assert!(
            !restarted.revoked_credentials.contains(&HarnessKind::Claude),
            "a source observed for Codex must not revoke an unconfigured Claude harness"
        );
        assert!(!credential_source_missing(&config, HarnessKind::Claude));
        fs::write(&auth, b"wp8-replacement-source-canary").unwrap();
        tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 131,
                pending: &BTreeSet::new(),
            },
            &mut restarted,
        )
        .unwrap();
        assert!(!restarted.revoked_credentials.contains(&HarnessKind::Codex));
        assert!(!credential_source_missing(&config, HarnessKind::Codex));
        for entry in fs::read_dir(&config.paths.state_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let bytes = fs::read(path).unwrap();
                for secret in [
                    b"wp8-private-source-canary".as_slice(),
                    b"wp8-replacement-source-canary",
                ] {
                    assert!(!bytes.windows(secret.len()).any(|window| window == secret));
                }
            }
        }
    }

    #[test]
    fn s11_12_credential_source_layout_maps_to_home_without_duplicate_initial_poll() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.deployment = crate::config::DeploymentKind::Container;
        let source = Path::new(&config.paths.credential_source_dir);
        fs::create_dir_all(source.join("codex")).unwrap();
        fs::create_dir_all(source.join("claude")).unwrap();
        fs::create_dir_all(source.join("pi")).unwrap();
        fs::create_dir_all(source.join("copilot")).unwrap();
        fs::write(source.join("codex/auth.json"), b"codex-secret").unwrap();
        fs::write(source.join("claude/.credentials.json"), b"claude-secret").unwrap();
        fs::write(source.join("pi/key"), b"pi-secret").unwrap();
        fs::write(source.join("copilot/token"), b"copilot-secret").unwrap();
        crate::cred::sync_config(&config).unwrap();
        let cache = Path::new(&config.paths.credential_cache_dir);
        assert_eq!(
            crate::cred::read_cached(cache, ".codex/auth.json").unwrap(),
            Some(b"codex-secret".to_vec())
        );
        assert_eq!(
            crate::cred::read_cached(cache, ".claude/.credentials.json").unwrap(),
            Some(b"claude-secret".to_vec())
        );
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        assert!(tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 100,
                pending: &BTreeSet::new()
            },
            &mut ScheduleState::default()
        )
        .unwrap()
        .is_empty());
        for table in &config.harness_tables {
            assert!(
                crate::cred::missing_config_source_files(&config, &table.credential_files)
                    .is_empty()
            );
        }
        let home = directory.path().join("discovery-home");
        crate::cred::copy_cached_files(
            cache,
            &home,
            &[
                ".codex/auth.json".into(),
                ".claude/.credentials.json".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            fs::read(home.join(".codex/auth.json")).unwrap(),
            b"codex-secret"
        );
        assert_eq!(
            fs::read(home.join(".claude/.credentials.json")).unwrap(),
            b"claude-secret"
        );
        fs::remove_file(source.join("codex/auth.json")).unwrap();
        crate::cred::sync_config(&config).unwrap();
        assert_eq!(
            crate::cred::missing_config_source_files(&config, &[".codex/auth.json".into()]),
            vec![".codex/auth.json"]
        );
        assert_eq!(
            crate::cred::read_cached(cache, ".codex/auth.json").unwrap(),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn s11_12_periodic_discovery_reflects_credential_removal_with_fingerprint_error() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.deployment = crate::config::DeploymentKind::Container;
        config.credential_poll_secs = 1;
        let source = Path::new(&config.paths.credential_source_dir);
        fs::write(source.join("credential"), b"secret").unwrap();
        crate::cred::sync_config(&config).unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        let mut state = ScheduleState::default();
        let mut run = |now| {
            tick_state(
                TickContext {
                    connection: &connection,
                    config: &config,
                    now_unix: now,
                    pending: &BTreeSet::new(),
                },
                &mut state,
            )
            .unwrap()
        };
        assert!(run(100).is_empty());
        fs::remove_file(source.join("credential")).unwrap();
        symlink("absent", source.join("broken")).unwrap();
        assert!(
            !run(101).is_empty(),
            "a failed poll must trigger credential re-evaluation"
        );
        assert_eq!(
            crate::cred::read_cached(Path::new(&config.paths.credential_cache_dir), "credential")
                .unwrap(),
            None,
            "fingerprint failure kept revoked credentials available"
        );
        let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
        let poll = freshness
            .iter()
            .find(|record| record.kind == RefreshKind::CredentialPoll)
            .unwrap();
        assert_eq!(poll.last_ok_unix, Some(100));
        assert!(poll.last_error.is_some());
        fs::remove_file(source.join("broken")).unwrap();
        fs::write(source.join("credential"), b"replacement").unwrap();
        assert!(!run(102).is_empty());
        assert_eq!(
            crate::cred::read_cached(Path::new(&config.paths.credential_cache_dir), "credential")
                .unwrap(),
            Some(b"replacement".to_vec())
        );
    }

    #[test]
    fn s11_12_same_expired_quota_is_serviced_once_across_ticks() {
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        let quota = serde_json::from_value(serde_json::json!({
            "subscription": "codex", "agent_model": {"harness": "codex", "model": "codex"},
            "weekly_remaining_pct": null, "five_hour_exhausted": true,
            "rate_limited_retry_after_secs": null, "credential_ok": true,
            "cli_present": true, "observed_unix": 10, "valid_until_unix": 100
        }))
        .unwrap();
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota),
            10,
        )
        .unwrap();
        let mut state = ScheduleState::default();
        let mut run = |now| {
            tick_state(
                TickContext {
                    connection: &connection,
                    config: &config,
                    now_unix: now,
                    pending: &BTreeSet::new(),
                },
                &mut state,
            )
            .unwrap()
        };
        assert_eq!(run(100), vec![HarnessKind::Codex]);
        assert!(
            run(101).is_empty(),
            "the same deadline was queued on the next tick"
        );
        assert!(
            run(110).is_empty(),
            "failed discovery retried without backoff"
        );
        assert_eq!(
            run(130),
            vec![HarnessKind::Codex],
            "failure was never retried"
        );
        let record = serde_json::from_value(serde_json::json!({
            "harness": "codex", "cli_present": true, "version": "1.0", "available_models": ["codex"],
            "login": "logged_in", "quota_readable": false, "skill_support": "unknown",
            "signals": ["cli_version", "login_status"], "observed_unix": 132
        })).unwrap();
        thala_store::write::persist_discovery_batch(
            &connection,
            &SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![record],
            },
            None,
            132,
        )
        .unwrap();
        thala_store::write::record_refresh_freshness(
            &connection,
            RefreshKind::AgentDiscovery,
            132,
            None,
        )
        .unwrap();
        for now in [133, 160, 200, 599] {
            assert!(run(now).is_empty(), "deadline repeated at {now}");
        }
    }

    #[test]
    fn s11_12_same_second_success_services_unchanged_quota_once() {
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        let quota = serde_json::from_value(serde_json::json!({"subscription":"codex", "agent_model":{"harness":"codex","model":"codex"}, "weekly_remaining_pct":null,"five_hour_exhausted":true,"rate_limited_retry_after_secs":null,"credential_ok":true,"cli_present":true,"observed_unix":10,"valid_until_unix":100})).unwrap();
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota),
            10,
        )
        .unwrap();
        let record = serde_json::from_value(serde_json::json!({"harness":"codex","cli_present":true,"version":"1.0","available_models":["codex"],"login":"logged_in","quota_readable":false,"skill_support":"unknown","signals":["cli_version","login_status"],"observed_unix":100})).unwrap();
        thala_store::write::persist_discovery_batch(
            &connection,
            &SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![record],
            },
            None,
            100,
        )
        .unwrap();
        thala_store::write::record_refresh_freshness(
            &connection,
            RefreshKind::AgentDiscovery,
            100,
            None,
        )
        .unwrap();
        let mut state = ScheduleState::default();
        let mut run = |now| {
            tick_state(
                TickContext {
                    connection: &connection,
                    config: &config,
                    now_unix: now,
                    pending: &BTreeSet::new(),
                },
                &mut state,
            )
            .unwrap()
        };
        assert_eq!(run(100), vec![HarnessKind::Codex]);
        // The free commands completed in the same second, with identical facts. Persistence
        // correctly deduplicates the snapshot; freshness still acknowledges this new attempt.
        thala_store::write::record_refresh_freshness(
            &connection,
            RefreshKind::AgentDiscovery,
            100,
            None,
        )
        .unwrap();
        for now in [101, 130, 200] {
            assert!(
                run(now).is_empty(),
                "unchanged successful observation retriggered at {now}"
            );
        }
    }

    #[test]
    fn s11_12_manual_refresh_is_queued_before_interval_and_failure_retries_are_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let connection =
            thala_store::connection::open_path(&directory.path().join("test.db")).unwrap();
        let mut state = ScheduleState::default();
        assert!(tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 100,
                pending: &BTreeSet::new()
            },
            &mut state
        )
        .unwrap()
        .is_empty());
        thala_store::write::record_refresh_freshness(
            &connection,
            RefreshKind::AgentDiscovery,
            100,
            Some("manual agent refresh requested"),
        )
        .unwrap();
        assert_eq!(
            tick_state(
                TickContext {
                    connection: &connection,
                    config: &config,
                    now_unix: 101,
                    pending: &BTreeSet::new()
                },
                &mut state
            )
            .unwrap()
            .len(),
            config.harness_tables.len()
        );
        assert!(tick_state(
            TickContext {
                connection: &connection,
                config: &config,
                now_unix: 102,
                pending: &BTreeSet::new()
            },
            &mut state
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn s11_12_legacy_local_config_keeps_home_credentials_and_private_state_paths() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let mut json = serde_json::to_value(config).unwrap();
        for key in [
            "credential_source_dir",
            "credential_cache_dir",
            "job_tmp_root",
        ] {
            json["paths"].as_object_mut().unwrap().remove(key);
        }
        json.as_object_mut().unwrap().remove("deployment");
        let path = directory.path().join("legacy.json");
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let loaded = crate::config::load_config(&path).unwrap();
        assert_eq!(
            loaded.paths.credential_source_dir,
            loaded.paths.credential_source_home
        );
        assert!(Path::new(&loaded.paths.credential_cache_dir).starts_with(&loaded.paths.state_dir));
        assert!(Path::new(&loaded.paths.job_tmp_root).starts_with(&loaded.paths.state_dir));
        let source = Path::new(&loaded.paths.credential_source_home);
        fs::create_dir_all(source.join(".codex")).unwrap();
        fs::write(source.join(".codex/auth.json"), b"fake-secret").unwrap();
        fs::write(source.join("unrelated"), b"must not be cached").unwrap();
        crate::cred::sync_config(&loaded).unwrap();
        assert_eq!(
            fs::read(Path::new(&loaded.paths.credential_cache_dir).join(".codex/auth.json"))
                .unwrap(),
            b"fake-secret"
        );
        assert!(!Path::new(&loaded.paths.credential_cache_dir)
            .join("unrelated")
            .exists());
    }

    // F-SNAP3 is a Linux case (§16 platform column): Windows has no stable inode in std, so a
    // same-length rename within one mtime tick is indistinguishable there by metadata alone.
    #[cfg(unix)]
    #[test]
    fn s11_12_credential_dir_rename_replace_detected() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        fs::create_dir_all(&source).unwrap();
        let current = source.join("codex.json");
        fs::write(&current, b"same-length").unwrap();
        let before = credential_fingerprint(&source, false).unwrap();
        let before_inode = fs::metadata(&current).unwrap().ino();

        let replacement = source.join("codex.next");
        fs::write(&replacement, b"same-length").unwrap();
        fs::rename(&replacement, &current).unwrap();

        let after = credential_fingerprint(&source, false).unwrap();
        assert_ne!(before_inode, fs::metadata(&current).unwrap().ino());
        assert_ne!(before, after);
    }

    #[test]
    fn s11_12_periodic_discovery_waits_for_interval_after_startup_discovery() {
        let interval = 600;

        assert!(!periodic_discovery_due(None, 1_000, interval));
        assert!(!periodic_discovery_due(Some(1_000), 1_599, interval));
        assert!(periodic_discovery_due(Some(1_000), 1_600, interval));
    }

    #[test]
    fn s11_12_initial_credential_poll_establishes_baseline_without_rediscovery() {
        let fingerprint = Digest::of(&"credential-source");
        let content = Digest::of(&"credential-content");

        assert!(!credential_source_changed(
            None,
            None,
            &fingerprint,
            Some(&content)
        ));
        assert!(!credential_source_changed(
            Some(&fingerprint),
            Some(&content),
            &fingerprint,
            Some(&content)
        ));
        assert!(credential_source_changed(
            Some(&fingerprint),
            Some(&content),
            &Digest::of(&"replacement"),
            Some(&content)
        ));
        assert!(credential_source_changed(
            Some(&fingerprint),
            Some(&content),
            &fingerprint,
            Some(&Digest::of(&"replacement-content"))
        ));
    }

    #[test]
    fn s11_12_initial_credential_poll_detects_startup_then_revoke() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(source.join("codex.json"), b"credential-a").unwrap();
        fs::write(cache.join("codex.json"), b"credential-a").unwrap();

        assert!(!initial_credential_source_changed(&source, &cache).unwrap());

        fs::remove_file(source.join("codex.json")).unwrap();
        assert!(initial_credential_source_changed(&source, &cache).unwrap());
    }
}
