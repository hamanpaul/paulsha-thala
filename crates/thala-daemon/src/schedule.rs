//! daemon 主迴圈的 M4 排程入口（規格 §6.2、§13.5）。

use std::collections::BTreeSet;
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

#[derive(Default)]
struct ScheduleState {
    last_discovery_unix: Option<u64>,
    last_credential_poll_unix: Option<u64>,
    credential_polls: u64,
    credential_source: Option<Digest>,
    credential_source_content: Option<Digest>,
}

static SCHEDULE_STATE: OnceLock<Mutex<ScheduleState>> = OnceLock::new();

/// Private extensibility boundary for daemon periodic work.  `DaemonConfig` owns all configured
/// paths, while the connection and clock remain explicit inputs so future WP ticks can add their
/// own work without adding another WP5-only public signature.
struct TickContext<'a> {
    connection: &'a Connection,
    config: &'a DaemonConfig,
    now_unix: u64,
}

/// Execute non-blocking periodic work and return harnesses that the daemon should queue through
/// its existing discovery pool. The actual discovery never runs while this lock is held.
pub fn tick(connection: &Connection, config: &DaemonConfig, now_unix: u64) -> Vec<HarnessKind> {
    if let Err(error) = crate::github::tick() {
        eprintln!("periodic GitHub refresh failed: {error}");
    }
    if let Err(error) = crate::disk::tick() {
        eprintln!("periodic disk sample failed: {error}");
    }
    if let Err(error) = crate::retention::tick() {
        eprintln!("periodic retention failed: {error}");
    }
    if let Err(error) = crate::storage_fault::probe_tick() {
        eprintln!("periodic storage probe failed: {error}");
    }
    if let Err(error) = crate::container::probe_tick(connection) {
        eprintln!("periodic container probe failed: {error}");
    }
    if let Err(error) = crate::uid_lease::tick(connection) {
        eprintln!("periodic UID lease reconciliation failed: {error}");
    }

    let state = SCHEDULE_STATE.get_or_init(|| Mutex::new(ScheduleState::default()));
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match tick_state(
        TickContext {
            connection,
            config,
            now_unix,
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
    } = context;
    let mut due = BTreeSet::new();
    let poll_due = state.last_credential_poll_unix.map_or(true, |previous| {
        now_unix.saturating_sub(previous) >= config.credential_poll_secs.max(1)
    });
    if poll_due {
        state.last_credential_poll_unix = Some(now_unix);
        state.credential_polls = state.credential_polls.saturating_add(1);
        let source = Path::new(&config.paths.credential_source_dir);
        let fingerprint = credential_fingerprint(source, false);
        let include_contents =
            state.credential_source.is_none() || state.credential_polls % 10 == 0;
        let result = fingerprint.and_then(|fingerprint| {
            let content = include_contents
                .then(|| credential_contents_fingerprint(source))
                .transpose()?;
            let changed = match state.credential_source.as_ref() {
                Some(previous) => credential_source_changed(
                    Some(previous),
                    state.credential_source_content.as_ref(),
                    &fingerprint,
                    content.as_ref(),
                ),
                None => initial_credential_source_changed(
                    source,
                    Path::new(&config.paths.credential_cache_dir),
                )?,
            };
            if changed {
                crate::cred::sync_from_source(
                    source,
                    Path::new(&config.paths.credential_cache_dir),
                )?;
                due.extend(config.harness_tables.iter().map(|table| table.harness));
            }
            state.credential_source = Some(fingerprint);
            if let Some(content) = content {
                state.credential_source_content = Some(content);
            }
            Ok(())
        });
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

    if state.last_discovery_unix.is_none() {
        // M3 queues the startup discovery before this periodic tick is entered.  Establishing the
        // baseline here prevents the scheduler from issuing a duplicate discovery immediately.
        state.last_discovery_unix = Some(now_unix);
    } else if periodic_discovery_due(
        state.last_discovery_unix,
        now_unix,
        config.discovery_interval_secs,
    ) || persisted_discovery_due(connection, now_unix, config.discovery_interval_secs)
    {
        state.last_discovery_unix = Some(now_unix);
        due.extend(config.harness_tables.iter().map(|table| table.harness));
    }
    match thala_store::facts::load_runtime_agent_observations(connection) {
        Ok((records, quotas)) => {
            due.extend(crate::discovery::rediscovery_due(
                &records, &quotas, now_unix,
            ));
        }
        Err(error) => eprintln!("periodic discovery freshness read failed: {error}"),
    }
    // AgentDiscovery freshness is written by the persistence caller after its free commands
    // complete.  Scheduling is not a successful observation.
    Ok(due.into_iter().collect())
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
        let mut entries = fs::read_dir(&directory)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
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
                Some(Digest::of(&fs::read(&path)?))
            } else {
                None
            };
            records.push((relative, metadata.len(), modified, inode, content));
        }
    }
    records.sort();
    Ok(Digest::of(&records))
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
        let mut entries = fs::read_dir(&directory)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "credential path escaped source")
                })?
                .to_string_lossy()
                .into_owned();
            if metadata.file_type().is_dir() {
                pending.push(path);
                records.push((relative, None));
            } else if metadata.file_type().is_file() {
                records.push((relative, Some(Digest::of(&fs::read(path)?))));
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential source contains a non-regular entry",
                ));
            }
        }
    }
    records.sort();
    Ok(Digest::of(&records))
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
    fn s11_12_credential_dir_rename_replace_detected() {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        fs::create_dir_all(&source).unwrap();
        let current = source.join("codex.json");
        fs::write(&current, b"same-length").unwrap();
        let before = credential_fingerprint(&source, false).unwrap();
        #[cfg(unix)]
        let before_inode = fs::metadata(&current).unwrap().ino();

        let replacement = source.join("codex.next");
        fs::write(&replacement, b"same-length").unwrap();
        fs::rename(&replacement, &current).unwrap();

        let after = credential_fingerprint(&source, false).unwrap();
        #[cfg(unix)]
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
