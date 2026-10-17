//! UID 租約（規格 §8.1）。容器模式才啟用；Local 部署維持 M3。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::ids::ClaimId;
use thala_domain::job::{JobRef, UidPoolKind};
use thala_domain::projection::{DoctorEntry, DoctorKind};

use crate::config::{DaemonConfig, DeploymentKind};

static REMEMBERED_CONFIG: Mutex<Option<DaemonConfig>> = Mutex::new(None);
static GRACE_STARTED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

#[cfg(any(test, feature = "test-support"))]
static FAKE_PIDS: Mutex<Option<Vec<u32>>> = Mutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static UNKILLABLE_PIDS: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

/// Remember the daemon config and, in container mode, create the attempt directories for a lease
/// that `begin_launch_with_uid_pool` already wrote.
pub fn lease_apply(connection: &Connection, config: &DaemonConfig, job: &JobRef) -> io::Result<()> {
    if let Ok(mut slot) = REMEMBERED_CONFIG.lock() {
        *slot = Some(config.clone());
    }
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let Some((uid, gid)) = active_lease_identity(connection, job)? else {
        return Ok(());
    };
    let key = attempt_key(job);
    let attempt_objects = Path::new(&config.paths.attempt_objects_root).join(&key);
    fs::create_dir_all(&attempt_objects)?;
    set_mode(&attempt_objects, 0o2750)?;
    let core_gid = config.core_uid.map(|(_, gid)| gid).unwrap_or(gid);
    best_effort_owner(&attempt_objects, uid, core_gid)?;
    let home = Path::new(&config.paths.job_home_root).join(&key);
    if home.is_dir() {
        best_effort_owner(&home, uid, gid)?;
        write_job_gitconfig(config, &home)?;
    }
    let tmp = Path::new(&config.paths.job_tmp_root).join(&key);
    fs::create_dir_all(&tmp)?;
    set_mode(&tmp, 0o700)?;
    best_effort_owner(&tmp, uid, gid)?;
    if lease_pool(connection, job)?.is_some_and(|pool| pool == UidPoolKind::CandidateTest) {
        let root = Path::new(&config.paths.candidate_test_root).join(&key);
        for name in ["home", "tmp", "state"] {
            let path = root.join(name);
            fs::create_dir_all(&path)?;
            set_mode(&path, 0o700)?;
            best_effort_owner(&path, uid, gid)?;
        }
    }
    Ok(())
}

/// 收取前確認該 job 的 UID 已無存活程序。沒有未釋放租約時回 true（Local）。
pub fn processes_cleared(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    let cleared: Option<Option<i64>> = connection
        .query_row(
            "SELECT processes_cleared_seq FROM uid_leases
             WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(match cleared {
        None | Some(Some(_)) => true,
        Some(None) => false,
    })
}

/// 啟動序列第 8 步。重啟後重算未釋放租約；沒有退出列時不寫 processes_cleared_seq。
pub fn reconcile(connection: &Connection) -> io::Result<()> {
    tick(connection)
}

/// 主迴圈的分層回收：退出列之後才 SIGKILL，歸零後才寫 cleared，收取且清理完成才釋放。
pub fn tick(connection: &Connection) -> io::Result<()> {
    let Some(config) = remembered_config() else {
        return Ok(());
    };
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let leases = thala_store::facts::load_uid_leases(connection, false)
        .map_err(|error| io::Error::other(error.to_string()))?;
    for lease in leases {
        recover_one(connection, &config, &lease)?;
    }
    crate::cred_grant::retry_revoke(connection, &config)?;
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub fn remember_config_for_test(config: &DaemonConfig) {
    if let Ok(mut slot) = REMEMBERED_CONFIG.lock() {
        *slot = Some(config.clone());
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_set_live_pids(pids: Option<Vec<u32>>) {
    if let Ok(mut slot) = FAKE_PIDS.lock() {
        *slot = pids;
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_set_unkillable_pids(pids: impl IntoIterator<Item = u32>) {
    if let Ok(mut slot) = UNKILLABLE_PIDS.lock() {
        *slot = pids.into_iter().collect();
    }
}

fn remembered_config() -> Option<DaemonConfig> {
    if let Ok(slot) = REMEMBERED_CONFIG.lock() {
        if let Some(config) = slot.clone() {
            return Some(config);
        }
    }
    let path = config_path_from_process()?;
    crate::config::load_config(&path).ok()
}

fn config_path_from_process() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" {
            return args.next().map(PathBuf::from);
        }
        if let Some(path) = arg.strip_prefix("--config=") {
            return Some(PathBuf::from(path));
        }
    }
    std::env::var_os("THALA_CONFIG").map(PathBuf::from)
}

fn recover_one(
    connection: &Connection,
    config: &DaemonConfig,
    lease: &thala_domain::job::UidLeaseRecord,
) -> io::Result<()> {
    let job = &lease.job;
    let tree_exit = tree_exit_recorded(connection, job)?;
    let mut pids = live_pids(lease.uid);
    if !tree_exit || pids.is_empty() {
        clear_grace(job);
    } else if grace_elapsed(job, config.straggler_grace_secs) {
        kill_uid(lease.uid);
        reap_children();
        pids = live_pids(lease.uid);
        if pids.is_empty() {
            clear_grace(job);
        }
    }
    if tree_exit && pids.is_empty() && lease.processes_cleared_seq.is_none() {
        let _ = thala_store::write::mark_uid_processes_cleared(connection, job);
    }
    if tree_exit && !pids.is_empty() {
        record_lease_held(
            config,
            job,
            &format!("UID {} 仍有程序：{pids:?}", lease.uid),
        );
        return Ok(());
    }
    if !tree_exit || !job_collected(connection, job)? || !processes_cleared(connection, job)? {
        return Ok(());
    }
    let key = attempt_key(job);
    remove_child(&Path::new(&config.paths.job_home_root).join(&key))?;
    remove_child(&Path::new(&config.paths.job_tmp_root).join(&key))?;
    remove_child(&Path::new(&config.paths.attempt_objects_root).join(&key))?;
    if lease.pool == UidPoolKind::CandidateTest {
        remove_child(&Path::new(&config.paths.candidate_test_root).join(&key))?;
    }
    if cleanup_pending(config, lease, &key) {
        record_lease_held(config, job, "可寫路徑或殘留尚未清完，租約保持");
        return Ok(());
    }
    thala_store::write::release_uid_lease(connection, job, "cleanup complete")
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

fn cleanup_pending(
    config: &DaemonConfig,
    lease: &thala_domain::job::UidLeaseRecord,
    key: &str,
) -> bool {
    let home = Path::new(&config.paths.job_home_root).join(key);
    let tmp = Path::new(&config.paths.job_tmp_root).join(key);
    let objects = Path::new(&config.paths.attempt_objects_root).join(key);
    if home.exists() || tmp.exists() || objects.exists() {
        return true;
    }
    if lease.pool == UidPoolKind::CandidateTest
        && Path::new(&config.paths.candidate_test_root)
            .join(key)
            .exists()
    {
        return true;
    }
    if worktree_owned_by_uid(config, lease.uid) {
        return true;
    }
    residual_count(lease.uid) > 0
}

fn worktree_owned_by_uid(config: &DaemonConfig, uid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let root = Path::new(&config.paths.worktree_root);
        let Ok(entries) = fs::read_dir(root) else {
            return false;
        };
        for entry in entries.flatten() {
            if entry
                .metadata()
                .ok()
                .is_some_and(|metadata| metadata.uid() == uid)
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = (config, uid);
        false
    }
}

fn residual_count(uid: u32) -> u32 {
    if current_uid() != Some(0) || fake_pid_override().is_some() {
        return 0;
    }
    let mut count = 0_u32;
    let started = Instant::now();
    for directory in ["/tmp", "/dev/shm", "/dev/mqueue"] {
        count = count.saturating_add(count_owned(Path::new(directory), uid, started));
        if count > 100_000 || started.elapsed() > Duration::from_secs(5) {
            return u32::MAX;
        }
    }
    count.saturating_add(sysv_ipc_count(uid))
}

fn count_owned(root: &Path, uid: u32, started: Instant) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut count = 0_u32;
        let mut stack = vec![root.to_path_buf()];
        while let Some(directory) = stack.pop() {
            if count > 100_000 || started.elapsed() > Duration::from_secs(5) {
                return u32::MAX;
            }
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.uid() == uid {
                    let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
                    count = count.saturating_add(1);
                }
                if metadata.file_type().is_dir() {
                    stack.push(path);
                }
            }
        }
        count
    }
    #[cfg(not(unix))]
    {
        let _ = (root, uid, started);
        0
    }
}

fn sysv_ipc_count(uid: u32) -> u32 {
    let output = std::process::Command::new("ipcs")
        .args(["-m", "-q", "-s"])
        .output();
    let Ok(output) = output else {
        return 0;
    };
    if !output.status.success() {
        return 0;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let uid_text = uid.to_string();
    text.lines()
        .filter(|line| line.split_whitespace().any(|field| field == uid_text))
        .count() as u32
}

fn tree_exit_recorded(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2)",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .map_err(|error| io::Error::other(error.to_string()))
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

pub(crate) fn active_lease_identity(
    connection: &Connection,
    job: &JobRef,
) -> io::Result<Option<(u32, u32)>> {
    let row: Option<(i64, i64)> = connection
        .query_row(
            "SELECT uid, gid FROM uid_leases
             WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    row.map(|(uid, gid)| {
        u32::try_from(uid)
            .and_then(|uid| u32::try_from(gid).map(|gid| (uid, gid)))
            .map_err(|_| io::Error::other("UID lease identity 超出 u32"))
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
        serde_json::from_str(&format!("\"{pool}\""))
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .transpose()
}

fn live_pids(uid: u32) -> Vec<u32> {
    if let Some(pids) = fake_pid_override() {
        return pids;
    }
    #[cfg(unix)]
    {
        scan_proc_uids(uid)
    }
    #[cfg(not(unix))]
    {
        let _ = uid;
        Vec::new()
    }
}

fn fake_pid_override() -> Option<Vec<u32>> {
    #[cfg(any(test, feature = "test-support"))]
    {
        FAKE_PIDS.lock().ok().and_then(|slot| slot.clone())
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        None
    }
}

#[cfg(unix)]
fn scan_proc_uids(uid: u32) -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let status = entry.path().join("status");
        if status_uid(&status) == Some(uid) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

#[cfg(unix)]
fn status_uid(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    let line = text.lines().find(|line| line.starts_with("Uid:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn kill_uid(uid: u32) {
    if uid == current_uid().unwrap_or(u32::MAX) {
        return;
    }
    #[cfg(any(test, feature = "test-support"))]
    if FAKE_PIDS.lock().ok().is_some_and(|slot| slot.is_some()) {
        let unkillable = UNKILLABLE_PIDS
            .lock()
            .ok()
            .map(|slot| slot.clone())
            .unwrap_or_default();
        if let Ok(mut slot) = FAKE_PIDS.lock() {
            if let Some(pids) = slot.as_mut() {
                pids.retain(|pid| unkillable.contains(pid));
            }
        }
        return;
    }
    if current_uid() != Some(0) {
        return;
    }
    let _ = std::process::Command::new("pkill")
        .args(["-KILL", "-u", &uid.to_string()])
        .status();
}

fn reap_children() {
    #[cfg(unix)]
    {
        // A real kill may have reparented children onto this process when it is a subreaper.
        // `(0, 0)` and `ECHILD` end the loop; the round cap stops a respawner from spinning.
        for _ in 0..32 {
            if reap_once_is_idle() {
                break;
            }
        }
    }
}

#[cfg(unix)]
fn reap_once_is_idle() -> bool {
    crate::platform::unix::reap_one_child_is_idle()
}

fn grace_elapsed(job: &JobRef, grace_secs: u64) -> bool {
    let key = attempt_key(job);
    let mut started = match GRACE_STARTED.lock() {
        Ok(started) => started,
        Err(poisoned) => poisoned.into_inner(),
    };
    let instant = started.entry(key).or_insert_with(Instant::now);
    instant.elapsed() >= Duration::from_secs(grace_secs)
}

fn clear_grace(job: &JobRef) {
    if let Ok(mut started) = GRACE_STARTED.lock() {
        started.remove(&attempt_key(job));
    }
}

fn attempt_key(job: &JobRef) -> String {
    format!("{}@{}", job.job, job.attempt)
}

fn remove_child(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(metadata) if metadata.file_type().is_symlink() => fs::remove_file(path),
        Ok(_) => fs::remove_dir_all(path),
    }
}

fn write_job_gitconfig(config: &DaemonConfig, home: &Path) -> io::Result<()> {
    let (name, email) = &config.job_git_identity;
    let body = format!(
        "[user]\n\tname = {name}\n\temail = {email}\n[gc]\n\tauto = 0\n[commit]\n\tgpgsign = false\n[safe]\n\tdirectory = {}\n",
        config.repo_dir
    );
    let path = home.join(".gitconfig");
    fs::write(&path, body)?;
    set_mode(&path, 0o644)?;
    Ok(())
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

fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata("/proc/self")
            .ok()
            .map(|metadata| metadata.uid())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn record_lease_held(config: &DaemonConfig, job: &JobRef, detail: &str) {
    let path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut entries = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
        .unwrap_or_default();
    let claim = claim_for(config, job);
    let entry = DoctorEntry {
        kind: DoctorKind::UidLeaseHeld,
        claim,
        job: Some(job.clone()),
        detail: detail.to_owned(),
    };
    if !entries.contains(&entry) {
        entries.push(entry);
        let _ = crate::envelope_io::write_json_atomic(&path, &entries);
    }
}

fn claim_for(_config: &DaemonConfig, _job: &JobRef) -> Option<ClaimId> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::ids::JobId;

    fn config_at(root: &Path) -> DaemonConfig {
        let mut paths = crate::config::runtime_paths_from(root, root);
        paths.state_dir = root.join("state").display().to_string();
        paths.job_home_root = root.join("homes").display().to_string();
        paths.job_tmp_root = root.join("tmp").display().to_string();
        paths.attempt_objects_root = root.join("objects").display().to_string();
        paths.candidate_test_root = root.join("candidate").display().to_string();
        paths.worktree_root = root.join("worktrees").display().to_string();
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
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap();
        config.paths = paths;
        config
    }

    fn seed(connection: &Connection, collected: i64) -> JobRef {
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
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-1', 0, 'terminal', 1,
                           {collected}, 3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);"
            ))
            .unwrap();
        JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        }
    }

    fn record_exit(connection: &Connection) {
        connection
            .execute_batch(
                "UPDATE jobs SET runtime_instance_id = 'runtime' WHERE job_id = 'job-1' AND attempt = 1;
                 INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                   VALUES ('job-1', 1, 'runtime', 'daemon', 'tree_exited', 5);",
            )
            .unwrap();
    }

    #[test]
    fn processes_cleared_is_true_without_a_lease_and_false_until_marked() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = JobRef {
            job: JobId::from("missing"),
            attempt: 1,
        };
        assert!(processes_cleared(&connection, &job).unwrap());
        let job = seed(&connection, 0);
        assert!(!processes_cleared(&connection, &job).unwrap());
        thala_store::write::mark_uid_processes_cleared(&connection, &job).unwrap();
        assert!(processes_cleared(&connection, &job).unwrap());
    }

    #[test]
    fn s11_6_uid_lease_reconciled_after_daemon_crash() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        remember_config_for_test(&config);
        test_set_live_pids(None);
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        reconcile(&connection).unwrap();
        assert!(!processes_cleared(&connection, &job).unwrap());
        let released: Option<i64> = connection
            .query_row(
                "SELECT released_seq FROM uid_leases WHERE lease_id = 'job-1:1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(released.is_none());
    }

    #[test]
    fn s11_6_uid_reap_converges_with_respawner_and_bounded_rounds() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        remember_config_for_test(&config);
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        fs::create_dir_all(directory.path().join("homes").join("job-1@1")).unwrap();
        test_set_unkillable_pids([7]);
        test_set_live_pids(Some(vec![7]));
        tick(&connection).unwrap();
        assert!(!processes_cleared(&connection, &job).unwrap());
        let doctor = fs::read(directory.path().join("state").join("daemon-doctor.json")).unwrap();
        let entries: Vec<DoctorEntry> = serde_json::from_slice(&doctor).unwrap();
        assert!(entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidLeaseHeld));

        test_set_unkillable_pids([]);
        test_set_live_pids(Some(vec![]));
        tick(&connection).unwrap();
        assert!(processes_cleared(&connection, &job).unwrap());
        let released: Option<i64> = connection
            .query_row(
                "SELECT released_seq FROM uid_leases WHERE lease_id = 'job-1:1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(released.is_some());
        assert!(!directory.path().join("homes").join("job-1@1").exists());
        test_set_live_pids(None);
    }

    #[test]
    fn lease_apply_writes_gitconfig_and_attempt_directory() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config_at(directory.path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata("/proc/self").unwrap();
            config.core_uid = Some((metadata.uid(), metadata.gid()));
        }
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let uid = fs::metadata("/proc/self").unwrap().uid();
            connection
                .execute(
                    "UPDATE uid_leases SET uid = ?1, gid = ?1 WHERE lease_id = 'job-1:1'",
                    [uid],
                )
                .unwrap();
        }
        fs::create_dir_all(directory.path().join("homes").join("job-1@1")).unwrap();
        lease_apply(&connection, &config, &job).unwrap();
        let gitconfig = fs::read_to_string(
            directory
                .path()
                .join("homes")
                .join("job-1@1")
                .join(".gitconfig"),
        )
        .unwrap();
        assert!(gitconfig.contains("[safe]"));
        assert!(gitconfig.contains(&config.repo_dir));
        assert!(gitconfig.contains("gpgsign = false"));
        assert!(directory.path().join("objects").join("job-1@1").is_dir());
        let _ = UidPoolKind::Builder;
    }

    #[test]
    fn s11_6_reused_uid_cannot_alter_prior_attempt_objects() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        remember_config_for_test(&config);
        test_set_live_pids(Some(Vec::new()));
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        lease_apply(&connection, &config, &job).unwrap();
        let prior = directory.path().join("objects").join("job-1@1");
        fs::write(prior.join("MARKER"), b"prior-attempt").unwrap();
        tick(&connection).unwrap();
        assert!(!prior.exists(), "released attempt objects must be removed");

        connection
            .execute_batch(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 2, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'terminal', 0, 0,
                           6);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:2', 'builder', 39999, 39999, 'job-1', 2, 7);",
            )
            .unwrap();
        let second = JobRef {
            job: JobId::from("job-1"),
            attempt: 2,
        };
        lease_apply(&connection, &config, &second).unwrap();
        let next = directory.path().join("objects").join("job-1@2");
        assert!(next.is_dir());
        assert!(!next.join("MARKER").exists());
        assert!(!prior.join("MARKER").exists());
        test_set_live_pids(None);
    }
}
