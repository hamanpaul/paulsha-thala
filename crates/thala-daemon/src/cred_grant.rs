//! 逐 attempt 的憑證授予（規格 §8.4）。容器模式才把快取檔複製到 job HOME。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use thala_domain::agent::HarnessKind;
use thala_domain::job::{
    CredentialGrantId, CredentialGrantRecord, CredentialGrantStateKind, JobRef, UidPoolKind,
};
use thala_domain::projection::{DoctorEntry, DoctorKind};

use crate::config::{DaemonConfig, DeploymentKind};

/// launch 準備時把授予的憑證物化到 job HOME（§13.5）。
pub fn materialize(connection: &Connection, config: &DaemonConfig, job: &JobRef) -> io::Result<()> {
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    if lease_pool(connection, job)?.is_some_and(|pool| pool == UidPoolKind::CandidateTest) {
        return Ok(());
    }
    let Some((uid, gid)) = crate::uid_lease::active_lease_identity(connection, job)? else {
        return Ok(());
    };
    let Some(harness) = job_harness(connection, job)? else {
        return Ok(());
    };
    let files = grant_files(config, harness);
    if files.is_empty() {
        return Ok(());
    }
    let id = CredentialGrantId(format!("{}:{}", job.job, job.attempt));
    let existing = grant_for(connection, job)?;
    let record = match existing {
        Some(record) if record.state != CredentialGrantStateKind::Intended => return Ok(()),
        Some(record) => record,
        None => thala_store::write::create_credential_grant(connection, &id, job, harness, &files)
            .map_err(|error| io::Error::other(error.to_string()))?,
    };
    let home = job_home(config, job);
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    for relative in &record.files {
        match read_cache_bytes(config, relative)? {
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
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let Some(record) = grant_for(connection, job)? else {
        return Ok(());
    };
    if record.state == CredentialGrantStateKind::Revoked {
        return Ok(());
    }
    let home = job_home(config, job);
    let recorded = read_digest_map(config, job)?;
    let mut refreshed = record.refreshed_in_attempt == Some(true);
    for relative in &record.files {
        let path = home.join(relative);
        match fs::read(&path) {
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
            Err(error) => return Err(error),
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
        refreshed.then_some(true),
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

/// 已收取但撤銷未完成的授予，在租約 tick 再試一次。
pub fn retry_revoke(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let grants = thala_store::facts::load_credential_grants(connection, None)
        .map_err(|error| io::Error::other(error.to_string()))?;
    for grant in grants {
        if grant.state != CredentialGrantStateKind::Materialized {
            continue;
        }
        if job_collected(connection, &grant.job)? {
            revoke(connection, config, &grant.job)?;
        }
    }
    Ok(())
}

fn grant_files(config: &DaemonConfig, harness: HarnessKind) -> Vec<String> {
    let mut files = config
        .harness_tables
        .iter()
        .find(|table| table.harness == harness)
        .map(|table| table.credential_files.clone())
        .unwrap_or_default();
    if harness == HarnessKind::Pi {
        for profile in &config.api_profiles {
            if !profile.key_file.trim().is_empty() {
                files.push(profile.key_file.clone());
            }
        }
    }
    files.sort();
    files.dedup();
    files
        .into_iter()
        .filter(|file| {
            let path = Path::new(file);
            !file.trim().is_empty() && !path.is_absolute() && !file.contains("..")
        })
        .collect()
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
    if destination.exists() {
        fs::remove_file(destination)?;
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
    let relative = parent.strip_prefix(home).unwrap_or(parent);
    let mut cursor = home.to_path_buf();
    if !cursor.exists() {
        fs::create_dir_all(&cursor)?;
    }
    set_mode(&cursor, 0o700)?;
    best_effort_owner(&cursor, uid, gid)?;
    for component in relative.components() {
        cursor.push(component);
        if !cursor.exists() {
            fs::create_dir(&cursor)?;
        }
        set_mode(&cursor, 0o700)?;
        best_effort_owner(&cursor, uid, gid)?;
    }
    Ok(())
}

fn delete_grant_files(home: &Path, files: &[String]) -> io::Result<()> {
    for relative in files {
        let path = home.join(relative);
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
    Ok(grants.into_iter().next())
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
    Ok(collected == Some(1))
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
        crate::envelope_io::write_json_atomic(&path, &entries)?;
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
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;

    use super::materialize;
    use crate::config::DaemonConfig;

    #[test]
    fn s17_1_pi_key_never_in_launch_json_or_sqlite() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut paths = crate::config::runtime_paths_from(root, root);
        paths.state_dir = root.join("state").display().to_string();
        paths.state_db = root.join("state.db").display().to_string();
        paths.job_home_root = root.join("homes").display().to_string();
        paths.credential_cache_dir = root.join("cache").display().to_string();
        paths.credential_source_dir = root.join("source").display().to_string();
        let secret = b"pi-key-bytes-not-for-launch-or-sqlite";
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
                "endpoint": "azure_open_ai",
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
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{}', 'd-spec', 1);
                 INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                   VALUES ('wf-1', 'classify_children', 1, '{}');
                 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                    target_branch, spec_id, spec_version, workflow_identity,
                                    authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'pi', 'model', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1,
                           0, 3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);",
            )
            .unwrap();
        let job = JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        };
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
}
