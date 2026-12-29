//! 逐 attempt 的憑證授予（規格 §8.4），依租約與授予紀錄處理。

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use thala_domain::agent::{api_profile_for_model, ApiEndpointKind, HarnessKind};
use thala_domain::job::{
    CredentialGrantId, CredentialGrantRecord, CredentialGrantStateKind, JobRef, UidPoolKind,
};
use thala_domain::projection::{DoctorEntry, DoctorKind};

use crate::config::DaemonConfig;

/// launch 準備時把授予的憑證物化到 job HOME（§13.5）。
pub fn materialize(connection: &Connection, config: &DaemonConfig, job: &JobRef) -> io::Result<()> {
    if lease_pool(connection, job)?.is_some_and(|pool| pool == UidPoolKind::CandidateTest) {
        return Ok(());
    }
    let Some((uid, gid)) = crate::uid_lease::active_lease_identity(connection, job)? else {
        return Ok(());
    };
    let Some(harness) = job_harness(connection, job)? else {
        return Ok(());
    };
    let model = job_model(connection, job)?.unwrap_or_default();
    let files = grant_files(config, harness, &model);
    if files.is_empty() {
        return Ok(());
    }
    // For pi + Vertex the record stores the wrapper's fixed convention path, but the verified key
    // lives under the profile's own `key_file` in the cache. Resolve the cache name separately so a
    // non-default key_file (e.g. `pi/trial-vertex-key`) is still delivered where the wrapper reads it.
    let cache_relative =
        |relative: &str| credential_cache_relative(config, harness, &model, relative);
    let grants = thala_store::facts::load_credential_grants(connection, Some(job))
        .map_err(io::Error::other)?;
    let id = CredentialGrantId(format!("{}:{}:{}", job.job, job.attempt, grants.len()));
    let existing = grant_for(connection, job)?;
    let record = match existing {
        Some(record) if record.state != CredentialGrantStateKind::Revoked => record,
        _ => thala_store::write::create_credential_grant(connection, &id, job, harness, &files)
            .map_err(|error| io::Error::other(error.to_string()))?,
    };
    let home = job_home(config, job);
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    for relative in &record.files {
        match read_cache_bytes(config, &cache_relative(relative))? {
            Some(bytes) => {
                let destination = home.join(relative);
                write_private_file(&home, &destination, &bytes, uid, gid)?;
                lines.push(format!("{relative} {}", sha256_hex(&bytes)));
            }
            None => missing.push(relative.clone()),
        }
    }
    if !missing.is_empty() {
        record_doctor(
            config,
            job,
            DoctorKind::CredentialNotCopied,
            &format!("憑證檔未複製：{}", missing.join(", ")),
        )?;
    }
    write_digest(config, job, &lines)?;
    thala_store::write::transition_credential_grant(
        connection,
        &record.id,
        CredentialGrantStateKind::Materialized,
        None,
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

/// 收取交易提交後撤銷授予（§13.5）。刪除失敗保持 materialized，下一輪再試。
pub fn revoke(connection: &Connection, config: &DaemonConfig, job: &JobRef) -> io::Result<()> {
    let Some(record) = grant_for(connection, job)? else {
        return Ok(());
    };
    if record.state == CredentialGrantStateKind::Revoked {
        return Ok(());
    }
    // Core cannot traverse the leased HOME. Its post-commit hook leaves the grant durable;
    // daemon's root tick performs the removal before any lease can be released.
    #[cfg(unix)]
    if config
        .core_uid
        .is_some_and(|(uid, _)| uid != 0 && current_uid() == Some(uid))
    {
        return Ok(());
    }
    let home = job_home(config, job);
    let digest_available = digest_path(config, job).is_file();
    let recorded = read_digest_map(config, job)?;
    let mut refreshed = record.refreshed_in_attempt == Some(true);
    for relative in &record.files {
        match read_grant_bytes(&home, relative) {
            Ok(bytes) => {
                let now = sha256_hex(&bytes);
                if recorded
                    .get(relative)
                    .is_some_and(|previous| previous != &now)
                {
                    refreshed = true;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidData => refreshed = true,
            Err(error) => {
                record_doctor(
                    config,
                    job,
                    DoctorKind::CredentialRevokeFailed,
                    &format!("憑證讀取失敗：{error}"),
                )?;
                return Ok(());
            }
        }
    }
    if refreshed && record.refreshed_in_attempt != Some(true) {
        record_doctor(
            config,
            job,
            DoctorKind::CredentialRefreshedInAttempt,
            "attempt 內的憑證檔與授予摘要不同",
        )?;
        let _ = thala_store::write::transition_credential_grant(
            connection,
            &record.id,
            CredentialGrantStateKind::Materialized,
            Some(true),
        );
    }
    if let Err(error) = delete_grant_files(&home, &record.files) {
        record_doctor(
            config,
            job,
            DoctorKind::CredentialRevokeFailed,
            &format!("撤銷憑證檔失敗：{error}"),
        )?;
        return Ok(());
    }
    let _ = fs::remove_file(digest_path(config, job));
    thala_store::write::transition_credential_grant(
        connection,
        &record.id,
        CredentialGrantStateKind::Revoked,
        if refreshed {
            Some(true)
        } else {
            digest_available.then_some(false)
        },
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

pub(crate) fn revoked(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    Ok(grant_for(connection, job)?.map_or(true, |grant| {
        grant.state == CredentialGrantStateKind::Revoked
    }))
}

/// 已收取但撤銷未完成的授予，在租約 tick 再試一次。
pub fn retry_revoke(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let grants = thala_store::facts::load_credential_grants(connection, None)
        .map_err(|error| io::Error::other(error.to_string()))?;
    for grant in grants {
        if grant.state == CredentialGrantStateKind::Revoked {
            continue;
        }
        if job_collected(connection, &grant.job)? {
            revoke(connection, config, &grant.job)?;
        }
    }
    Ok(())
}

/// Anthropic workspace ID for tokens not scoped to a workspace; the pi wrapper turns it into
/// the `anthropic-workspace-id` header.
const PI_WORKSPACE_ID_FILE: &str = "pi/workspace-id";

/// The pi wrapper always reads the Vertex key from this fixed path inside job HOME, regardless of
/// the profile's declared `key_file`. Grant maps the selected Vertex key here (spec §9.4(4)～(5));
/// the wrapper is never asked to read an arbitrary path (finding rv6-2a).
const PI_VERTEX_CONVENTIONAL_FILE: &str = "pi/vertex-key";

fn grant_files(config: &DaemonConfig, harness: HarnessKind, model: &str) -> Vec<String> {
    let mut files = if harness == HarnessKind::Pi {
        let Some(profile) = api_profile_for_model(&config.api_profiles, model) else {
            return Vec::new();
        };
        let mut list = Vec::new();
        match profile.endpoint {
            // The pi wrapper reads the Vertex key from a fixed convention path. Map the selected
            // key_file there so a non-default path (e.g. `pi/trial-vertex-key`) still reaches the
            // wrapper. Fail closed: an unsafe key_file is not granted at all.
            ApiEndpointKind::GoogleVertex => {
                if key_file_safe(&profile.key_file) {
                    list.push(PI_VERTEX_CONVENTIONAL_FILE.to_owned());
                }
            }
            ApiEndpointKind::Anthropic => {
                if !profile.key_file.trim().is_empty() {
                    list.push(profile.key_file.clone());
                }
                // m4-wp14-vendor-r1-rulings (6): optional, granted only when the source provides it, so
                // workspace-scoped keys do not produce a CredentialNotCopied doctor entry.
                if read_cache_bytes(config, PI_WORKSPACE_ID_FILE)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    list.push(PI_WORKSPACE_ID_FILE.to_owned());
                }
            }
            _ => {}
        }
        list
    } else {
        config
            .harness_tables
            .iter()
            .find(|table| table.harness == harness)
            .map(|table| table.credential_files.clone())
            .unwrap_or_default()
    };
    files.sort_unstable();
    files.dedup();
    files
        .into_iter()
        .filter(|file| {
            let path = Path::new(file);
            !file.trim().is_empty()
                && !path.is_absolute()
                && !file.contains("..")
                && !credential_file_is_jev(file)
        })
        .collect()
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

fn read_cache_bytes(config: &DaemonConfig, relative: &str) -> io::Result<Option<Vec<u8>>> {
    let cache = Path::new(&config.paths.credential_cache_dir);
    for name in cache_names(relative) {
        if let Some(bytes) = crate::cred::read_cached(cache, &name)? {
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

/// Whether a profile `key_file` is a safe relative path that may be granted (not absolute, no
/// `..`, only normal components). Mirrors the safety check in `agents/pi.rs::key_file_present`.
fn key_file_safe(key_file: &str) -> bool {
    let path = Path::new(key_file);
    !key_file.trim().is_empty()
        && !path.is_absolute()
        && !key_file.contains("..")
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// For pi + Vertex the grant record stores the wrapper's fixed convention path (`pi/vertex-key`),
/// but the verified key lives under the profile's own `key_file` in the cache. Resolve that cache
/// name so the copy reads the right source while the destination stays the convention path. Any
/// other harness/profile keeps the record path as the cache name.
fn credential_cache_relative(
    config: &DaemonConfig,
    harness: HarnessKind,
    model: &str,
    home_relative: &str,
) -> String {
    if harness == HarnessKind::Pi {
        if let Some(profile) = api_profile_for_model(&config.api_profiles, model) {
            if profile.endpoint == ApiEndpointKind::GoogleVertex && key_file_safe(&profile.key_file)
            {
                return profile.key_file.clone();
            }
        }
    }
    home_relative.to_owned()
}

fn cache_names(relative: &str) -> Vec<String> {
    let mut names = vec![relative.to_owned()];
    let path = Path::new(relative);
    for (home, source) in [(".codex", "codex"), (".claude", "claude")] {
        if let Ok(suffix) = path.strip_prefix(home) {
            names.push(join_mapped(source, suffix));
        }
        if let Ok(suffix) = path.strip_prefix(source) {
            names.push(join_mapped(home, suffix));
        }
    }
    names
}

fn join_mapped(prefix: &str, suffix: &Path) -> String {
    if suffix.as_os_str().is_empty() {
        prefix.to_owned()
    } else {
        Path::new(prefix).join(suffix).display().to_string()
    }
}

fn write_private_file(
    home: &Path,
    destination: &Path,
    bytes: &[u8],
    uid: u32,
    gid: u32,
) -> io::Result<()> {
    if let Some(parent) = destination.parent() {
        prepare_parents(home, parent, uid, gid)?;
    }
    match fs::symlink_metadata(destination) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            fs::remove_file(destination)?
        }
        Ok(_) => return Err(io::Error::other("grant destination must be a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(destination)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    set_mode(destination, 0o600)?;
    best_effort_owner(destination, uid, gid)
}

fn prepare_parents(home: &Path, parent: &Path, uid: u32, gid: u32) -> io::Result<()> {
    let relative = parent.strip_prefix(home).map_err(io::Error::other)?;
    let mut cursor = home.to_path_buf();
    for component in std::iter::once(None).chain(relative.components().map(Some)) {
        if let Some(component) = component {
            if !matches!(component, Component::Normal(_)) {
                return Err(io::Error::other("unsafe grant parent"));
            }
            cursor.push(component);
        }
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&cursor)?;
            }
            _ => return Err(io::Error::other("grant parent must be a real directory")),
        }
        set_mode(&cursor, 0o700)?;
        best_effort_owner(&cursor, uid, gid)?;
    }
    Ok(())
}

fn grant_path(home: &Path, relative: &str, prune_links: bool) -> io::Result<Option<PathBuf>> {
    let relative = Path::new(relative);
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe grant path",
        ));
    }
    let mut cursor = home.to_path_buf();
    if !fs::symlink_metadata(home)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "grant HOME is not a directory",
        ));
    }
    for component in relative.components() {
        cursor.push(component);
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                if prune_links {
                    fs::remove_file(&cursor)?;
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "grant path contains a symlink",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(cursor))
}

fn read_grant_bytes(home: &Path, relative: &str) -> io::Result<Vec<u8>> {
    let path = grant_path(home, relative, false)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "grant is not a regular file",
        ));
    }
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "grant exceeds read bound",
        ));
    }
    Ok(bytes)
}

fn delete_grant_files(home: &Path, files: &[String]) -> io::Result<()> {
    for relative in files {
        let path = match grant_path(home, relative, true) {
            Ok(Some(path)) => path,
            Ok(None) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(metadata) if metadata.file_type().is_symlink() => fs::remove_file(&path)?,
            Ok(_) => fs::remove_file(&path)?,
        }
    }
    Ok(())
}

fn write_digest(config: &DaemonConfig, job: &JobRef, lines: &[String]) -> io::Result<()> {
    let path = digest_path(config, job);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        set_mode(parent, 0o700)?;
    }
    let mut body = lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    fs::write(&path, body)?;
    set_mode(&path, 0o600)
}

fn read_digest_map(
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<std::collections::BTreeMap<String, String>> {
    let path = digest_path(config, job);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    let mut map = std::collections::BTreeMap::new();
    for line in text.lines() {
        if let Some((relative, digest)) = line.split_once(' ') {
            map.insert(relative.to_owned(), digest.to_owned());
        }
    }
    Ok(map)
}

fn digest_path(config: &DaemonConfig, job: &JobRef) -> PathBuf {
    let parent = Path::new(&config.paths.credential_cache_dir)
        .parent()
        .unwrap_or_else(|| Path::new("."));
    parent
        .join("grants")
        .join(format!("{}@{}", job.job, job.attempt))
}

fn job_home(config: &DaemonConfig, job: &JobRef) -> PathBuf {
    Path::new(&config.paths.job_home_root).join(format!("{}@{}", job.job, job.attempt))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn grant_for(connection: &Connection, job: &JobRef) -> io::Result<Option<CredentialGrantRecord>> {
    let grants = thala_store::facts::load_credential_grants(connection, Some(job))
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(grants.into_iter().max_by_key(|grant| grant.seq))
}

fn job_harness(connection: &Connection, job: &JobRef) -> io::Result<Option<HarnessKind>> {
    let tag: Option<String> = connection
        .query_row(
            "SELECT agent_harness FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    tag.map(|tag| {
        serde_json::from_value(serde_json::Value::String(tag))
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .transpose()
}

fn job_model(connection: &Connection, job: &JobRef) -> io::Result<Option<String>> {
    connection
        .query_row(
            "SELECT agent_model FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))
}

fn lease_pool(connection: &Connection, job: &JobRef) -> io::Result<Option<UidPoolKind>> {
    let pool: Option<String> = connection
        .query_row(
            "SELECT pool FROM uid_leases
             WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    pool.map(|pool| {
        serde_json::from_value(serde_json::Value::String(pool))
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .transpose()
}

fn job_collected(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    let collected: Option<i64> = connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(collected.is_none() || collected == Some(1))
}

fn record_doctor(
    config: &DaemonConfig,
    job: &JobRef,
    kind: DoctorKind,
    detail: &str,
) -> io::Result<()> {
    let path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut entries = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
        .unwrap_or_default();
    let entry = DoctorEntry {
        kind,
        claim: claim_for(config, job)?,
        job: Some(job.clone()),
        detail: detail.to_owned(),
    };
    if !entries.contains(&entry) {
        entries.push(entry);
        crate::envelope_io::write_doctor_entries(Path::new(&config.paths.state_dir), &entries)?;
    }
    Ok(())
}

fn claim_for(
    config: &DaemonConfig,
    _job: &JobRef,
) -> io::Result<Option<thala_domain::ids::ClaimId>> {
    let _ = config;
    Ok(None)
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

fn best_effort_owner(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    #[cfg(all(test, unix))]
    if current_uid() != Some(0) {
        return Ok(());
    }
    #[cfg(unix)]
    {
        match crate::platform::unix::set_owner(path, uid, gid) {
            Ok(()) => Ok(()),
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied && current_uid() != Some(0) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, uid, gid);
        Ok(())
    }
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self")
        .ok()
        .map(|metadata| metadata.uid())
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, ChildStdout, Command, Stdio};

    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;

    use super::{grant_files, materialize, PI_VERTEX_CONVENTIONAL_FILE, PI_WORKSPACE_ID_FILE};
    use crate::config::{DaemonConfig, DeploymentKind};
    use thala_domain::agent::HarnessKind;
    use thala_domain::budget::{BudgetUnitKind, Units};

    const SECRET: &[u8] = b"pi-key-bytes-not-for-launch-or-sqlite";

    fn fixture() -> (
        tempfile::TempDir,
        DaemonConfig,
        thala_store::connection::StoreConnectionReceipt,
        JobRef,
    ) {
        fixture_for("pi")
    }

    fn fixture_deployment(
        deployment: DeploymentKind,
    ) -> (
        tempfile::TempDir,
        DaemonConfig,
        thala_store::connection::StoreConnectionReceipt,
        JobRef,
    ) {
        let (directory, mut config, connection, job) = fixture();
        config.deployment = deployment;
        (directory, config, connection, job)
    }

    fn assert_no_secret(directory: &tempfile::TempDir, config: &DaemonConfig) {
        for path in [
            directory.path().join("state.db"),
            directory.path().join("state.db-wal"),
            Path::new(&config.paths.state_dir).join("daemon-doctor.json"),
        ] {
            if path.exists() {
                let bytes = fs::read(path).unwrap();
                assert!(!bytes.windows(SECRET.len()).any(|window| window == SECRET));
            }
        }
    }

    fn fixture_for(
        harness: &str,
    ) -> (
        tempfile::TempDir,
        DaemonConfig,
        thala_store::connection::StoreConnectionReceipt,
        JobRef,
    ) {
        fixture_for_model(harness, "model")
    }

    fn fixture_for_model(
        harness: &str,
        model: &str,
    ) -> (
        tempfile::TempDir,
        DaemonConfig,
        thala_store::connection::StoreConnectionReceipt,
        JobRef,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut paths = crate::config::runtime_paths_from(root, root);
        paths.state_dir = root.join("state").display().to_string();
        paths.state_db = root.join("state.db").display().to_string();
        paths.job_home_root = root.join("homes").display().to_string();
        paths.credential_cache_dir = root.join("cache").display().to_string();
        paths.credential_source_dir = root.join("source").display().to_string();
        let secret = SECRET;
        let cache_key = Path::new(&paths.credential_cache_dir).join("pi/key");
        fs::create_dir_all(cache_key.parent().unwrap()).unwrap();
        fs::write(&cache_key, secret).unwrap();
        let mut config = serde_json::from_value::<DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 50,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container",
            "api_profiles": [{
                "profile": "pi",
                "endpoint": "anthropic",
                "base_url": "https://example.invalid",
                "models": ["model"],
                "key_file": "pi/key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 1,
                "budget_version": 1
            }]
        }))
        .unwrap();
        config.paths.state_db = root.join("state.db").display().to_string();
        // store 不讓 root 建立不存在的 state database；root-mode 的 F-COP6 測試也用這個夾具，
        // 所以比照 tests/common/monitor.rs 先建立空檔，再由 open_path 初始化。
        fs::File::create_new(&config.paths.state_db).unwrap();
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        connection
            .execute_batch(&format!(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{{}}', 'd-spec', 1);
                 INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                   VALUES ('wf-1', 'classify_children', 1, '{{}}');
                 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                    target_branch, spec_id, spec_version, workflow_identity,
                                    authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', '{harness}', '{model}', 'bash',
                           'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-1', 0, 'launched', 1,
                           0, 3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);",
            ))
            .unwrap();
        let job = JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        };
        (directory, config, connection, job)
    }

    #[test]
    fn m5_wp14_cred_grant_never_grants_jev() {
        let (_directory, mut config, _connection, _job) = fixture();
        let harnesses = [
            ("codex", HarnessKind::Codex),
            ("claude", HarnessKind::Claude),
            ("agy", HarnessKind::Agy),
            ("pi", HarnessKind::Pi),
            ("copilot", HarnessKind::Copilot),
        ];
        config.harness_tables = harnesses
            .iter()
            .map(|(name, _)| {
                let mut table = crate::agents::load_harness_command_table(format!(
                    "{}/harness/{name}.json",
                    env!("CARGO_MANIFEST_DIR")
                ))
                .unwrap();
                table.credential_files = vec!["jev/key".to_owned()];
                table
            })
            .collect();
        config.api_profiles[0].key_file = "jev/key".to_owned();

        for (name, harness) in harnesses {
            assert!(
                !grant_files(&config, harness, "model")
                    .iter()
                    .any(|file| file == "jev/key"),
                "{name} received the JEV credential"
            );
        }
    }

    #[test]
    fn m4_vendor_pi_workspace_id_is_granted_only_when_synced() {
        let (directory, config, connection, job) = fixture();
        let root = directory.path();
        assert_eq!(grant_files(&config, HarnessKind::Pi, "model"), ["pi/key"]);
        materialize(&connection, &config, &job).unwrap();
        assert!(!root.join("homes/job-1@1/pi/workspace-id").exists());

        let cache = Path::new(&config.paths.credential_cache_dir).join(PI_WORKSPACE_ID_FILE);
        fs::write(&cache, b"wrkspc_fixture\n").unwrap();
        assert_eq!(
            grant_files(&config, HarnessKind::Pi, "model"),
            ["pi/key", "pi/workspace-id"]
        );
        assert!(grant_files(&config, HarnessKind::Codex, "model").is_empty());
    }

    #[test]
    fn s17_1_pi_key_never_in_launch_json_or_sqlite() {
        let (directory, config, connection, job) = fixture();
        let root = directory.path();
        let secret = SECRET;
        materialize(&connection, &config, &job).unwrap();
        let granted = root.join("homes/job-1@1/pi/key");
        assert_eq!(fs::read(&granted).unwrap(), secret);
        let mode = fs::metadata(&granted).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let home = root.join("homes/job-1@1").display().to_string();
        let environment = crate::launch::container_job_environment(&config, &job, &home, 39999);
        let launch_json = serde_json::to_vec(&environment).unwrap();
        assert!(
            !launch_json
                .windows(secret.len())
                .any(|window| window == secret),
            "pi key bytes were copied into the launch environment"
        );
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        drop(connection);
        for name in ["state.db", "state.db-wal", "state.db-shm"] {
            let path = root.join(name);
            if path.exists() {
                let bytes = fs::read(&path).unwrap();
                assert!(
                    !bytes.windows(secret.len()).any(|window| window == secret),
                    "{name} contains pi key bytes"
                );
            }
        }
    }
    #[test]
    fn local_missing_cache_records_credential_not_copied() {
        let (directory, config, connection, job) = fixture_deployment(DeploymentKind::Local);
        fs::remove_file(directory.path().join("cache/pi/key")).unwrap();
        materialize(&connection, &config, &job).unwrap();
        assert_eq!(
            super::grant_for(&connection, &job).unwrap().unwrap().state,
            thala_domain::job::CredentialGrantStateKind::Materialized
        );
        assert!(!directory.path().join("homes/job-1@1/pi/key").exists());
        let doctor =
            fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
                .unwrap();
        assert!(doctor.contains("credential_not_copied"));
        assert_no_secret(&directory, &config);
    }

    #[test]
    fn local_without_lease_leaves_no_grant_or_files() {
        let (directory, mut config, connection, job) = fixture();
        config.deployment = DeploymentKind::Local;
        connection.execute("DELETE FROM uid_leases", []).unwrap();
        materialize(&connection, &config, &job).unwrap();
        super::revoke(&connection, &config, &job).unwrap();
        super::retry_revoke(&connection, &config).unwrap();
        assert!(super::grant_for(&connection, &job).unwrap().is_none());
        assert!(!directory.path().join("homes").exists());
        assert!(!directory.path().join("grants").exists());
    }

    #[test]
    fn local_revoke_retries_after_removal_failure() {
        let (directory, mut config, connection, job) = fixture();
        config.deployment = DeploymentKind::Local;
        materialize(&connection, &config, &job).unwrap();
        let key = directory.path().join("homes/job-1@1/pi/key");
        fs::remove_file(&key).unwrap();
        fs::create_dir(&key).unwrap();
        fs::write(key.join("child"), b"fixture").unwrap();
        connection
            .execute_batch("INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance) VALUES('job-1',1,6,'{}','completed','applied'); UPDATE jobs SET terminal_collected=1, state='terminal';")
            .unwrap();
        super::revoke(&connection, &config, &job).unwrap();
        assert_eq!(
            super::grant_for(&connection, &job).unwrap().unwrap().state,
            thala_domain::job::CredentialGrantStateKind::Materialized
        );
        let doctor =
            fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
                .unwrap();
        assert!(doctor.contains("credential_revoke_failed"));
        fs::remove_dir_all(&key).unwrap();
        super::retry_revoke(&connection, &config).unwrap();
        assert!(super::revoked(&connection, &job).unwrap());
        assert!(!super::digest_path(&config, &job).exists());
    }

    #[test]
    fn local_core_defers_revoke_until_retry() {
        let (directory, mut config, connection, job) = fixture();
        let uid = super::current_uid().unwrap();
        if uid == 0 {
            return;
        }
        config.deployment = DeploymentKind::Local;
        materialize(&connection, &config, &job).unwrap();
        connection
            .execute_batch("INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance) VALUES('job-1',1,6,'{}','completed','applied'); UPDATE jobs SET terminal_collected=1, state='terminal';")
            .unwrap();
        config.core_uid = Some((uid, uid));
        super::revoke(&connection, &config, &job).unwrap();
        assert!(directory.path().join("homes/job-1@1/pi/key").exists());
        assert!(!super::revoked(&connection, &job).unwrap());
        config.core_uid = None;
        super::retry_revoke(&connection, &config).unwrap();
        assert!(super::revoked(&connection, &job).unwrap());
    }

    #[test]
    fn local_candidate_and_unsafe_parent_are_rejected() {
        let (directory, mut config, connection, job) = fixture();
        config.deployment = DeploymentKind::Local;
        connection
            .execute("UPDATE uid_leases SET pool='candidate_test'", [])
            .unwrap();
        materialize(&connection, &config, &job).unwrap();
        assert!(super::grant_for(&connection, &job).unwrap().is_none());
        connection
            .execute("UPDATE uid_leases SET pool='builder'", [])
            .unwrap();
        let home = directory.path().join("homes/job-1@1");
        fs::create_dir_all(&home).unwrap();
        let outside = directory.path().join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("pi")).unwrap();
        assert!(materialize(&connection, &config, &job).is_err());
        assert!(!outside.join("key").exists());
    }

    #[test]
    fn local_refreshed_credential_is_not_written_back() {
        let (directory, mut config, connection, job) = fixture();
        config.deployment = DeploymentKind::Local;
        materialize(&connection, &config, &job).unwrap();
        fs::write(
            directory.path().join("homes/job-1@1/pi/key"),
            b"synthetic-refresh",
        )
        .unwrap();
        super::revoke(&connection, &config, &job).unwrap();
        assert_eq!(
            super::grant_for(&connection, &job)
                .unwrap()
                .unwrap()
                .refreshed_in_attempt,
            Some(true)
        );
        assert_eq!(
            fs::read(directory.path().join("cache/pi/key")).unwrap(),
            SECRET
        );
        let doctor = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
        assert!(fs::read_to_string(&doctor)
            .unwrap()
            .contains("credential_refreshed_in_attempt"));
        for path in [
            directory.path().join("state.db"),
            directory.path().join("state.db-wal"),
            doctor,
        ] {
            if path.exists() {
                let bytes = fs::read(path).unwrap();
                assert!(!bytes.windows(SECRET.len()).any(|window| window == SECRET));
            }
        }
    }

    #[test]
    #[ignore = "需要 Linux root 與 CI 池帳號；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_lease_owns_granted_files() {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(super::current_uid(), Some(0));
        let (directory, mut config, connection, job) = fixture();
        config.deployment = DeploymentKind::Local;
        materialize(&connection, &config, &job).unwrap();
        let parent = directory.path().join("homes/job-1@1/pi");
        let key = parent.join("key");
        let file_metadata = fs::metadata(&key).unwrap();
        let dir_metadata = fs::metadata(&parent).unwrap();
        assert_eq!(file_metadata.uid(), 39999);
        assert_eq!(dir_metadata.uid(), 39999);
        assert_eq!(file_metadata.mode() & 0o777, 0o600);
        assert_eq!(dir_metadata.mode() & 0o777, 0o700);
        super::revoke(&connection, &config, &job).unwrap();
        assert!(!key.exists());
        assert!(!super::digest_path(&config, &job).exists());
    }

    #[test]
    fn local_lease_materializes_credential() {
        let (directory, mut config, connection, job) = fixture();
        config.deployment = DeploymentKind::Local;
        materialize(&connection, &config, &job).unwrap();
        assert!(super::grant_for(&connection, &job).unwrap().is_some());
        assert_eq!(
            fs::read(directory.path().join("homes/job-1@1/pi/key")).unwrap(),
            SECRET
        );
    }

    #[test]
    fn s17c_5_materialized_grant_rebuilt_after_abandoned_home() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            let (directory, config, connection, job) = fixture_deployment(deployment);
            materialize(&connection, &config, &job).unwrap();
            let home = directory.path().join("homes/job-1@1");
            fs::remove_dir_all(&home).unwrap();
            materialize(&connection, &config, &job).unwrap();
            assert_eq!(fs::read(home.join("pi/key")).unwrap(), SECRET);

            if deployment == DeploymentKind::Local {
                assert_no_secret(&directory, &config);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn s17c_5_materialize_rejects_symlink_parent() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            let (directory, config, connection, job) = fixture_deployment(deployment);
            let home = directory.path().join("homes/job-1@1");
            fs::create_dir_all(&home).unwrap();
            let outside = directory.path().join("outside");
            fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, home.join("pi")).unwrap();
            assert!(materialize(&connection, &config, &job).is_err());
            assert!(!outside.join("key").exists());

            if deployment == DeploymentKind::Local {
                assert_no_secret(&directory, &config);
            }
        }
    }

    #[test]
    fn s17c_5_credential_revoked_at_harvest_and_reconciled_after_crash() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            let (directory, config, connection, job) = fixture_deployment(deployment);
            thala_store::write::create_credential_grant(
                &connection,
                &thala_domain::job::CredentialGrantId("partial-grant".into()),
                &job,
                thala_domain::agent::HarnessKind::Pi,
                &["pi/key".into()],
            )
            .unwrap();
            let partial = directory.path().join("homes/job-1@1/pi/key");
            fs::create_dir_all(partial.parent().unwrap()).unwrap();
            fs::write(&partial, SECRET).unwrap();
            connection
            .execute_batch(
                "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance)
            VALUES('job-1',1,6,'{}','completed','applied');
            UPDATE jobs SET terminal_collected=1, state='terminal';",
            )
            .unwrap();
            super::retry_revoke(&connection, &config).unwrap();
            assert!(!directory.path().join("homes/job-1@1/pi/key").exists());
            assert_eq!(
                super::grant_for(&connection, &job).unwrap().unwrap().state,
                thala_domain::job::CredentialGrantStateKind::Revoked
            );

            if deployment == DeploymentKind::Local {
                assert_no_secret(&directory, &config);
            }
        }
    }

    #[test]
    fn s17c_5_credential_refreshed_in_attempt_detected_not_written_back() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            let (directory, config, connection, job) = fixture_deployment(deployment);
            materialize(&connection, &config, &job).unwrap();
            fs::write(
                directory.path().join("homes/job-1@1/pi/key"),
                b"refreshed-key",
            )
            .unwrap();
            super::revoke(&connection, &config, &job).unwrap();
            let record = super::grant_for(&connection, &job).unwrap().unwrap();
            assert_eq!(record.refreshed_in_attempt, Some(true));
            assert_eq!(
                fs::read(directory.path().join("cache/pi/key")).unwrap(),
                SECRET
            );
            let doctor =
                fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
                    .unwrap();
            assert!(doctor.contains("credential_refreshed_in_attempt"));

            if deployment == DeploymentKind::Local {
                assert_no_secret(&directory, &config);
            }
        }
    }

    #[test]
    fn s17c_5_revoke_records_false_with_digest_and_none_after_tmpfs_loss() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            for lost in [false, true] {
                let (directory, config, connection, job) = fixture_deployment(deployment);
                materialize(&connection, &config, &job).unwrap();
                if lost {
                    fs::remove_file(super::digest_path(&config, &job)).unwrap();
                }
                super::revoke(&connection, &config, &job).unwrap();
                assert_eq!(
                    super::grant_for(&connection, &job)
                        .unwrap()
                        .unwrap()
                        .refreshed_in_attempt,
                    if lost { None } else { Some(false) }
                );
                if deployment == DeploymentKind::Local {
                    assert_no_secret(&directory, &config);
                }
            }
        }
    }

    #[test]
    fn s17d_1_candidate_test_receives_no_credentials() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            let (directory, config, connection, job) = fixture_deployment(deployment);
            connection
                .execute("UPDATE uid_leases SET pool='candidate_test'", [])
                .unwrap();
            materialize(&connection, &config, &job).unwrap();
            assert!(super::grant_for(&connection, &job).unwrap().is_none());
            assert!(!directory.path().join("homes/job-1@1/pi/key").exists());

            if deployment == DeploymentKind::Local {
                assert_no_secret(&directory, &config);
            }
        }
    }

    #[test]
    fn s17c_5_revoke_never_follows_a_job_replaced_credential_parent() {
        for deployment in [DeploymentKind::Container, DeploymentKind::Local] {
            use std::os::unix::fs::symlink;
            let (directory, config, connection, job) = fixture_deployment(deployment);
            materialize(&connection, &config, &job).unwrap();
            let outside = directory.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("key"), b"must survive").unwrap();
            let parent = directory.path().join("homes/job-1@1/pi");
            fs::remove_dir_all(&parent).unwrap();
            symlink(&outside, &parent).unwrap();
            super::revoke(&connection, &config, &job).unwrap();
            assert_eq!(fs::read(outside.join("key")).unwrap(), b"must survive");
            assert!(parent.symlink_metadata().is_err());

            if deployment == DeploymentKind::Local {
                assert_no_secret(&directory, &config);
            }
        }
    }

    #[test]
    fn s17c_5_credential_granted_only_for_selected_harness() {
        let (directory, mut config, connection, job) = fixture_for("claude");
        config.harness_tables = vec![
            serde_json::from_str(include_str!("../harness/claude.json")).unwrap(),
            serde_json::from_str(include_str!("../harness/codex.json")).unwrap(),
        ];
        for (harness, relative) in [
            ("codex", ".codex/auth.json"),
            ("claude", ".claude/.credentials.json"),
        ] {
            let cache = Path::new(&config.paths.credential_cache_dir).join(relative);
            fs::create_dir_all(cache.parent().unwrap()).unwrap();
            fs::write(cache, harness).unwrap();
        }
        materialize(&connection, &config, &job).unwrap();
        let home = directory.path().join("homes/job-1@1");
        assert_eq!(
            fs::read(home.join(".claude/.credentials.json")).unwrap(),
            b"claude"
        );
        assert!(!home.join(".codex").exists());
        assert!(!home.join("pi").exists());
        assert_eq!(
            super::grant_for(&connection, &job).unwrap().unwrap().files,
            [".claude/.credentials.json"]
        );
    }

    #[test]
    fn s11_6_host_config_files_never_supplied() {
        let (directory, config, connection, job) = fixture();
        for parent in [
            &config.paths.credential_cache_dir,
            &config.paths.credential_source_dir,
        ] {
            fs::create_dir_all(parent).unwrap();
            for name in [".claude.json", "config.toml"] {
                fs::write(Path::new(parent).join(name), b"private host configuration").unwrap();
            }
        }
        materialize(&connection, &config, &job).unwrap();
        let home = directory.path().join("homes/job-1@1");
        assert!(home.join("pi/key").is_file());
        for name in [".claude.json", "config.toml"] {
            assert!(!home.join(name).exists());
        }
    }

    #[test]
    fn s17c_5_refreshed_token_not_written_back() {
        let (directory, config, connection, job) = fixture();
        let source = Path::new(&config.paths.credential_source_dir).join("pi/key");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, SECRET).unwrap();
        materialize(&connection, &config, &job).unwrap();
        fs::write(
            directory.path().join("homes/job-1@1/pi/key"),
            b"refreshed token",
        )
        .unwrap();
        super::revoke(&connection, &config, &job).unwrap();
        connection.execute_batch("UPDATE jobs SET is_current=0;
            INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,
                shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,
                reservation_id,generation,state,is_current,terminal_collected,created_seq)
            SELECT job_id,2,claim_id,stage_id,persona,agent_harness,agent_model,shell,
                stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,
                'reservation-2',generation,state,1,0,7 FROM jobs WHERE attempt=1;
            INSERT INTO uid_leases(lease_id,pool,uid,gid,job_id,attempt,leased_seq)
                VALUES('job-1:2','builder',39998,39998,'job-1',2,8);").unwrap();
        let next = JobRef {
            job: job.job,
            attempt: 2,
        };
        materialize(&connection, &config, &next).unwrap();
        assert_eq!(
            fs::read(directory.path().join("homes/job-1@2/pi/key")).unwrap(),
            SECRET
        );
        assert_eq!(
            fs::read(directory.path().join("cache/pi/key")).unwrap(),
            SECRET
        );
        assert_eq!(fs::read(source).unwrap(), SECRET);
    }

    #[test]
    fn s17_1_pi_grants_only_selected_profile_key() {
        let (directory, mut config, connection, job) = fixture_for_model("pi", "gemini-4-argon");
        let root = directory.path();
        config.api_profiles = vec![
            serde_json::from_value(serde_json::json!({
                "profile": "anthropic",
                "endpoint": "anthropic",
                "base_url": "https://example.invalid",
                "models": ["claude-haiku-5-5"],
                "key_file": "pi/key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 1,
                "budget_version": 1
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "profile": "google-vertex",
                "endpoint": "google_vertex",
                "base_url": "https://example.invalid",
                "models": ["gemini-4-argon"],
                "key_file": "pi/vertex-key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 1,
                "budget_version": 1
            }))
            .unwrap(),
        ];
        let cache_dir = Path::new(&config.paths.credential_cache_dir);
        let vertex_key_file = cache_dir.join("pi/vertex-key");
        fs::create_dir_all(vertex_key_file.parent().unwrap()).unwrap();
        fs::write(&vertex_key_file, b"vertex-key-secret").unwrap();
        let workspace_id_file = cache_dir.join(PI_WORKSPACE_ID_FILE);
        fs::write(&workspace_id_file, b"wrkspc_fixture\n").unwrap();

        // Job 1 selects gemini-4-argon
        assert_eq!(
            grant_files(&config, HarnessKind::Pi, "gemini-4-argon"),
            ["pi/vertex-key"]
        );

        materialize(&connection, &config, &job).unwrap();

        let home_argon = root.join("homes/job-1@1");
        assert_eq!(
            fs::read(home_argon.join("pi/vertex-key")).unwrap(),
            b"vertex-key-secret"
        );
        assert!(
            !home_argon.join("pi/key").exists(),
            "pi/key must not be granted to a Vertex job"
        );
        assert!(
            !home_argon.join("pi/workspace-id").exists(),
            "pi/workspace-id must not be granted to a Vertex job"
        );
        assert_eq!(
            super::grant_for(&connection, &job).unwrap().unwrap().files,
            ["pi/vertex-key"]
        );

        // Job 2 selects claude-haiku-5-5
        connection
            .execute_batch(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-2', 1, 'claim-1', 'stage-1', 'builder', 'pi', 'claude-haiku-5-5', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'launched', 1, 0, 5);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-2:1', 'builder', 39998, 39998, 'job-2', 1, 6);",
            )
            .unwrap();
        let job_claude = JobRef {
            job: JobId::from("job-2"),
            attempt: 1,
        };

        assert_eq!(
            grant_files(&config, HarnessKind::Pi, "claude-haiku-5-5"),
            ["pi/key", "pi/workspace-id"]
        );

        materialize(&connection, &config, &job_claude).unwrap();

        let home_claude = root.join("homes/job-2@1");
        assert_eq!(fs::read(home_claude.join("pi/key")).unwrap(), SECRET);
        assert_eq!(
            fs::read(home_claude.join("pi/workspace-id")).unwrap(),
            b"wrkspc_fixture\n"
        );
        assert!(
            !home_claude.join("pi/vertex-key").exists(),
            "pi/vertex-key must not be granted to an Anthropic job"
        );
        assert_eq!(
            super::grant_for(&connection, &job_claude)
                .unwrap()
                .unwrap()
                .files,
            ["pi/key", "pi/workspace-id"]
        );

        // Fail-closed for unknown model
        assert!(grant_files(&config, HarnessKind::Pi, "unknown-model").is_empty());
    }

    fn vertex_profile(key_file: &str) -> thala_domain::agent::ApiProfileRecord {
        thala_domain::agent::ApiProfileRecord {
            profile: "google-vertex".into(),
            endpoint: thala_domain::agent::ApiEndpointKind::GoogleVertex,
            base_url: "https://example.invalid".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: key_file.into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: Default::default(),
        }
    }

    #[test]
    fn rv6_2a_pi_vertex_grants_selected_key_to_conventional_path() {
        // A non-default key_file (`pi/trial-vertex-key`) must still be delivered where the pi
        // wrapper reads it (`pi/vertex-key`), not at the profile's declared path (finding rv6-2a).
        let (directory, mut config, connection, job) = fixture_for_model("pi", "gemini-4-argon");
        let root = directory.path();
        config.api_profiles = vec![vertex_profile("pi/trial-vertex-key")];

        let cache = Path::new(&config.paths.credential_cache_dir);
        fs::create_dir_all(cache.join("pi")).unwrap();
        fs::write(cache.join("pi/trial-vertex-key"), b"trial-vertex-secret").unwrap();

        // Grant maps to the wrapper's fixed convention path, never the profile key_file.
        assert_eq!(
            grant_files(&config, HarnessKind::Pi, "gemini-4-argon"),
            [PI_VERTEX_CONVENTIONAL_FILE]
        );

        materialize(&connection, &config, &job).unwrap();

        let home = root.join("homes/job-1@1");
        assert_eq!(
            fs::read(home.join(PI_VERTEX_CONVENTIONAL_FILE)).unwrap(),
            b"trial-vertex-secret",
            "wrapper convention path must hold the selected key bytes"
        );
        assert!(
            !home.join("pi/trial-vertex-key").exists(),
            "the profile key_file path must not be materialized in job HOME"
        );
    }

    #[test]
    fn rv6_2a_pi_vertex_default_key_file_is_unchanged() {
        // The shipped default (`pi/vertex-key`) keeps working: cache source equals convention path.
        let (directory, mut config, connection, job) = fixture_for_model("pi", "gemini-4-argon");
        let root = directory.path();
        config.api_profiles = vec![vertex_profile("pi/vertex-key")];

        let cache = Path::new(&config.paths.credential_cache_dir);
        fs::create_dir_all(cache.join("pi")).unwrap();
        fs::write(cache.join("pi/vertex-key"), b"shipped-vertex-key").unwrap();

        assert_eq!(
            grant_files(&config, HarnessKind::Pi, "gemini-4-argon"),
            [PI_VERTEX_CONVENTIONAL_FILE]
        );
        materialize(&connection, &config, &job).unwrap();
        assert_eq!(
            fs::read(root.join("homes/job-1@1/pi/vertex-key")).unwrap(),
            b"shipped-vertex-key"
        );
    }

    #[test]
    fn rv6_2a_pi_vertex_rejects_unsafe_key_file_paths() {
        for unsafe_key in ["../escape.json", "/etc/vertex.json", "pi/../../x"] {
            let (directory, mut config, connection, job) =
                fixture_for_model("pi", "gemini-4-argon");
            config.api_profiles = vec![vertex_profile(unsafe_key)];

            assert_eq!(
                grant_files(&config, HarnessKind::Pi, "gemini-4-argon"),
                Vec::<String>::new(),
                "unsafe key_file {unsafe_key} must not be granted"
            );
            materialize(&connection, &config, &job).unwrap();
            let home = directory.path().join("homes/job-1@1");
            assert!(
                !home.join(PI_VERTEX_CONVENTIONAL_FILE).exists(),
                "unsafe key_file {unsafe_key} must not produce a wrapper key"
            );
        }
    }

    #[test]
    fn rv6_2a_pi_vertex_nested_key_file_is_mapped_to_convention() {
        // A nested but safe key_file (`pi/keys/trial.json`) also maps to the convention path.
        let (directory, mut config, connection, job) = fixture_for_model("pi", "gemini-4-argon");
        let root = directory.path();
        config.api_profiles = vec![vertex_profile("pi/keys/trial.json")];

        let cache = Path::new(&config.paths.credential_cache_dir);
        fs::create_dir_all(cache.join("pi/keys")).unwrap();
        fs::write(cache.join("pi/keys/trial.json"), b"nested-vertex-key").unwrap();

        assert_eq!(
            grant_files(&config, HarnessKind::Pi, "gemini-4-argon"),
            [PI_VERTEX_CONVENTIONAL_FILE]
        );
        materialize(&connection, &config, &job).unwrap();
        assert_eq!(
            fs::read(root.join("homes/job-1@1/pi/vertex-key")).unwrap(),
            b"nested-vertex-key"
        );
        assert!(!root.join("homes/job-1@1/pi/keys").exists());
    }
    #[test]
    fn agy_login_is_granted_only_to_agy_job() {
        let relative = ".gemini/antigravity-cli/antigravity-oauth-token";
        for harness in ["agy", "claude"] {
            let (directory, mut config, connection, job) = fixture_for(harness);
            config.harness_tables = vec![
                serde_json::from_str(include_str!("../harness/agy.json")).unwrap(),
                serde_json::from_str(include_str!("../harness/claude.json")).unwrap(),
            ];
            let source = Path::new(&config.paths.credential_cache_dir).join(relative);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, b"synthetic").unwrap();
            materialize(&connection, &config, &job).unwrap();
            let target = directory.path().join("homes/job-1@1").join(relative);
            assert_eq!(target.exists(), harness == "agy");
            if harness == "agy" {
                assert_eq!(fs::read(&target).unwrap(), b"synthetic");
                assert_eq!(
                    fs::metadata(target).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
    }

    fn copilot_credential_fixture() -> (
        tempfile::TempDir,
        DaemonConfig,
        thala_store::connection::StoreConnectionReceipt,
        JobRef,
        JobRef,
    ) {
        let (directory, mut config, connection, claude_job) = fixture_for("claude");
        config.harness_tables = vec![
            serde_json::from_str(include_str!("../harness/claude.json")).unwrap(),
            serde_json::from_str(include_str!("../harness/copilot.json")).unwrap(),
            serde_json::from_str(include_str!("../harness/codex.json")).unwrap(),
        ];
        assert_eq!(
            grant_files(&config, HarnessKind::Copilot, "mai-code-1.1-flash"),
            vec!["copilot/token".to_string()]
        );
        assert!(
            !grant_files(&config, HarnessKind::Claude, "claude-haiku-5-5")
                .contains(&"copilot/token".to_string())
        );
        assert!(!grant_files(&config, HarnessKind::Codex, "test-model")
            .contains(&"copilot/token".to_string()));
        assert!(!grant_files(&config, HarnessKind::Pi, "gemini-4-argon")
            .contains(&"copilot/token".to_string()));

        let copilot_files = grant_files(&config, HarnessKind::Copilot, "mai-code-1.1-flash");
        for forbidden in [
            ".claude",
            ".credentials.json",
            "pi/key",
            "forge",
            "token.json",
        ] {
            assert!(
                !copilot_files.iter().any(|file| file.contains(forbidden)),
                "copilot grant_files must not include {forbidden}"
            );
        }

        let cache_copilot = Path::new(&config.paths.credential_cache_dir).join("copilot/token");
        fs::create_dir_all(cache_copilot.parent().unwrap()).unwrap();
        fs::write(
            &cache_copilot,
            concat!("ghu_", "secret_copilot_token").as_bytes(),
        )
        .unwrap();

        let cache_claude =
            Path::new(&config.paths.credential_cache_dir).join(".claude/.credentials.json");
        fs::create_dir_all(cache_claude.parent().unwrap()).unwrap();
        fs::write(&cache_claude, b"claude_session_token").unwrap();

        connection
            .execute_batch(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                 VALUES ('job-2', 1, 'claim-1', 'stage-1', 'builder', 'copilot', 'mai-code-1.1-flash', 'bash',
                         'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'launched', 1,
                         0, 5);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                 VALUES ('job-2:1', 'builder', 39998, 39998, 'job-2', 1, 6);",
            )
            .unwrap();
        let copilot_job = JobRef {
            job: JobId::from("job-2"),
            attempt: 1,
        };

        materialize(&connection, &config, &claude_job).unwrap();
        materialize(&connection, &config, &copilot_job).unwrap();

        (directory, config, connection, claude_job, copilot_job)
    }

    // Each reader stays alive between probes, including during grant revocation.
    // No harness CLI, network, or real credential is used. The timeout also bounds
    // a reader's lifetime if the parent fails before the Drop cleanup runs.
    struct CredentialReader {
        child: Child,
        output: BufReader<ChildStdout>,
    }

    impl CredentialReader {
        fn spawn(
            home: &Path,
            own_file: &str,
            expected: &str,
            peer_file: &Path,
            identity: Option<(u32, u32)>,
        ) -> Self {
            let mut command = Command::new("python3");
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", home)
                .env("EXPECTED_CREDENTIAL", expected)
                .current_dir(home)
                .args([
                    "-u",
                    "-c",
                    r#"
import json, os, pathlib, select, sys

def read(path):
    try:
        return path.read_bytes(), 0
    except OSError as error:
        return None, error.errno

own = pathlib.Path(os.environ['HOME']) / sys.argv[1]
peer = pathlib.Path(sys.argv[2])
while select.select([sys.stdin], [], [], 30)[0]:
    if not sys.stdin.readline():
        break
    value, own_errno = read(own)
    _, peer_errno = read(peer)
    print(json.dumps({
        'uid': os.geteuid(), 'gid': os.getegid(), 'pid': os.getpid(),
        'own_matches': value == os.environ['EXPECTED_CREDENTIAL'].encode(),
        'own_errno': own_errno, 'peer_errno': peer_errno,
    }), flush=True)
"#,
                    own_file,
                ])
                .arg(peer_file)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            if let Some((uid, gid)) = identity {
                command.uid(uid).gid(gid);
            }
            let mut child = command.spawn().expect("start credential reader");
            let output = BufReader::new(child.stdout.take().unwrap());
            Self { child, output }
        }

        fn probe(&mut self) -> serde_json::Value {
            assert!(self.child.try_wait().unwrap().is_none(), "reader exited");
            self.child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(b"probe\n")
                .unwrap();
            let mut line = String::new();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "reader exited"
            );
            let report: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(report["pid"], self.child.id());
            assert!(self.child.try_wait().unwrap().is_none(), "reader exited");
            report
        }
    }

    impl Drop for CredentialReader {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[test]
    fn s17c_copilot_credential_granted_only_to_copilot_job() {
        let (directory, config, connection, claude_job, copilot_job) = copilot_credential_fixture();
        let claude_home = directory.path().join("homes/job-1@1");
        let copilot_home = directory.path().join("homes/job-2@1");

        let copilot_token = copilot_home.join("copilot/token");
        assert!(
            copilot_token.is_file(),
            "copilot token must exist in copilot home"
        );
        assert_eq!(
            fs::read(&copilot_token).unwrap(),
            concat!("ghu_", "secret_copilot_token").as_bytes()
        );
        let mode = fs::metadata(&copilot_token).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "copilot token file mode must be 0600");
        // Job HOME and credential subdirectories gate peer reads: a degraded
        // directory mode would expose the token even if the file itself is 0600.
        for dir in [
            claude_home.clone(),
            claude_home.join(".claude"),
            copilot_home.clone(),
            copilot_home.join("copilot"),
        ] {
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                dir_mode,
                0o700,
                "grant directory {} must be 0700",
                dir.display()
            );
        }

        assert!(
            !claude_home.join("copilot").exists(),
            "claude home must not contain copilot credentials"
        );
        assert!(
            !copilot_home.join(".claude").exists(),
            "copilot home must not contain claude credentials"
        );

        assert_eq!(
            fs::read(claude_home.join(".claude/.credentials.json")).unwrap(),
            b"claude_session_token"
        );

        // On an unprivileged runner these processes share the test UID. The
        // separate root fixture below checks denial across the actual lease UIDs.
        let identity = super::current_uid()
            .filter(|uid| *uid == 0)
            .map(|_| ((39999, 39999), (39998, 39998)));
        if identity.is_some() {
            super::set_mode(directory.path(), 0o711).unwrap();
            super::set_mode(&directory.path().join("homes"), 0o711).unwrap();
        }
        let mut claude = CredentialReader::spawn(
            &claude_home,
            ".claude/.credentials.json",
            "claude_session_token",
            &copilot_token,
            identity.map(|(claude, _)| claude),
        );
        let mut copilot = CredentialReader::spawn(
            &copilot_home,
            "copilot/token",
            concat!("ghu_", "secret_copilot_token"),
            &claude_home.join(".claude/.credentials.json"),
            identity.map(|(_, copilot)| copilot),
        );
        assert_eq!(claude.probe()["own_matches"], true);
        assert_eq!(copilot.probe()["own_matches"], true);
        assert!(claude.child.try_wait().unwrap().is_none());

        super::revoke(&connection, &config, &copilot_job).unwrap();
        assert!(
            !copilot_token.exists(),
            "copilot token must be removed upon revoke"
        );
        assert_eq!(copilot.probe()["own_errno"], libc::ENOENT);
        assert_eq!(claude.probe()["own_matches"], true);

        super::revoke(&connection, &config, &claude_job).unwrap();
        assert!(
            !claude_home.join(".claude/.credentials.json").exists(),
            "claude credentials must be removed upon revoke"
        );
        assert_eq!(claude.probe()["own_errno"], libc::ENOENT);
    }

    /// F-COP6 cross-job denial acceptance (WP11, no real harness/API involved).
    /// Executed by the CI Linux root-mode step (`cred_grant` executable in
    /// `.github/workflows/tests.yml`). Manual run as Linux root:
    /// `--ignored --exact cred_grant::tests::s17c_copilot_credential_granted_only_to_copilot_job_parallel_uids --nocapture`
    /// Non-root runs fail fast: lease-UID ownership cannot be established without root.
    #[test]
    #[ignore = "F-COP6 requires Linux root for two concurrent lease UIDs; run by the CI root-mode step"]
    fn s17c_copilot_credential_granted_only_to_copilot_job_parallel_uids() {
        use std::os::unix::fs::MetadataExt;

        assert_eq!(
            super::current_uid(),
            Some(0),
            "F-COP6 parallel-UID test must run as Linux root (CI root-mode step)"
        );
        let (directory, config, connection, claude_job, copilot_job) = copilot_credential_fixture();
        // Do not let tempfile's 0700 parent mask a leaked job HOME/token.
        super::set_mode(directory.path(), 0o711).unwrap();
        super::set_mode(&directory.path().join("homes"), 0o711).unwrap();
        let claude_home = directory.path().join("homes/job-1@1");
        let copilot_home = directory.path().join("homes/job-2@1");
        let claude_token = claude_home.join(".claude/.credentials.json");
        let copilot_token = copilot_home.join("copilot/token");
        for (token, uid) in [(&claude_token, 39999), (&copilot_token, 39998)] {
            let metadata = fs::metadata(token).unwrap();
            assert_eq!((metadata.uid(), metadata.gid()), (uid, uid));
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }
        for (dir, uid) in [
            (claude_home.clone(), 39999),
            (claude_home.join(".claude"), 39999),
            (copilot_home.clone(), 39998),
            (copilot_home.join("copilot"), 39998),
        ] {
            let metadata = fs::metadata(&dir).unwrap();
            assert_eq!(
                (metadata.uid(), metadata.gid()),
                (uid, uid),
                "grant directory {} owner",
                dir.display()
            );
            assert_eq!(
                metadata.permissions().mode() & 0o777,
                0o700,
                "grant directory {} mode",
                dir.display()
            );
        }
        let mut claude = CredentialReader::spawn(
            &claude_home,
            ".claude/.credentials.json",
            "claude_session_token",
            &copilot_token,
            Some((39999, 39999)),
        );
        let mut copilot = CredentialReader::spawn(
            &copilot_home,
            "copilot/token",
            concat!("ghu_", "secret_copilot_token"),
            &claude_token,
            Some((39998, 39998)),
        );
        for (reader, uid) in [(&mut claude, 39999), (&mut copilot, 39998)] {
            let report = reader.probe();
            assert_eq!(report["uid"], uid);
            assert_eq!(report["gid"], uid);
            assert_eq!(report["own_matches"], true);
            assert_eq!(report["peer_errno"], libc::EACCES);
        }
        assert!(claude.child.try_wait().unwrap().is_none());

        // Negative control: the same live Claude process must detect an exposed
        // Copilot token. Restoring through materialize must close that access.
        super::set_mode(&copilot_home, 0o755).unwrap();
        super::set_mode(&copilot_home.join("copilot"), 0o755).unwrap();
        super::set_mode(&copilot_token, 0o644).unwrap();
        assert_eq!(claude.probe()["peer_errno"], 0);
        materialize(&connection, &config, &copilot_job).unwrap();
        assert_eq!(claude.probe()["peer_errno"], libc::EACCES);
        assert_eq!(copilot.probe()["own_matches"], true);
        assert_eq!(
            fs::metadata(&copilot_token).unwrap().permissions().mode() & 0o777,
            0o600
        );

        super::revoke(&connection, &config, &copilot_job).unwrap();
        assert_eq!(copilot.probe()["own_errno"], libc::ENOENT);
        assert_eq!(claude.probe()["peer_errno"], libc::EACCES);
        assert_eq!(claude.probe()["own_matches"], true);
        super::revoke(&connection, &config, &claude_job).unwrap();
        assert_eq!(claude.probe()["own_errno"], libc::ENOENT);
        assert!(!copilot_token.exists());
        assert!(!claude_token.exists());
    }
}
