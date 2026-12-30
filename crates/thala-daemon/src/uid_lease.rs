//! UID 租約（規格 §8.1）；容器與持有租約列的 Local 共用租約處理。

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

static GRACE_STARTED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static FAKE_PIDS: std::cell::RefCell<Option<Vec<u32>>> = const { std::cell::RefCell::new(None) };
    static UNKILLABLE_PIDS: std::cell::RefCell<BTreeSet<u32>> = const { std::cell::RefCell::new(BTreeSet::new()) };
}

// P12：讓下一次 builder target 的搬移或待清理區刪除回錯（root 會直接刪掉 chmod 過的目錄，
// 不能用權限製造失敗；EXDEV 也無法在單一檔案系統的測試環境重現）。
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static FAIL_NEXT_BUILD_CACHE_REMOVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_NEXT_BUILD_CACHE_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    // 測試行程不是 root，也通常在 sticky、world-writable 的 /tmp 之下：測試以暫存目錄為信任邊界
    // （邊界本身仍驗證），並可覆寫「daemon 自己的 uid」以模擬擁有者不符。正式建置沒有這兩個掛點。
    static BUILD_CACHE_TRUST_BOUNDARY: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static BUILD_CACHE_DAEMON_UID: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// cargo 寫在 `target/CACHEDIR.TAG` 開頭的標準簽章（Cache Directory Tagging Specification）。
const CARGO_CACHEDIR_TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// P12：root 管理的 builder target 待清理區，放在 worktree root 的上一層（容器內為
/// `/claim/build-cache-reclaim`）：與 worktree 同一個 claim volume，又不在任何以 worktree root
/// 為起點的掃描範圍內。名稱刻意不以 `worktrees` 開頭，避免字串前綴比對誤判。
const BUILD_CACHE_RECLAIM_DIR: &str = "build-cache-reclaim";
static BUILD_CACHE_RECLAIM_SEQUENCE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// fork 這個具名呼叫點因 EAGAIN 失敗（主機暫時無法建立行程）。以型別保留原始 errno 錯誤，供 launch 區分
/// 「fork 暫缺」與 lease_apply 其他子步驟碰巧回的 errno 11（後者仍照舊 fail-closed）。
#[derive(Debug)]
pub struct LeaseForkUnavailableError(pub io::Error);

impl std::fmt::Display for LeaseForkUnavailableError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "setgid 目錄設定的 fork 失敗：{}", self.0)
    }
}

impl std::error::Error for LeaseForkUnavailableError {}

/// `error` 是否為 [`LeaseForkUnavailableError`]（lease_apply 的 fork 呼叫點 EAGAIN）。
pub fn is_lease_fork_unavailable(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<LeaseForkUnavailableError>())
}

#[cfg(all(unix, feature = "test-support"))]
thread_local! {
    // 以執行緒為界：同一測試行程內並行的其他測試不得吃掉注入。
    static FAIL_NEXT_LEASE_FORK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 測試注入：下一次 lease_apply 的 fork 呼叫點回 EAGAIN（一次性）。
#[cfg(all(unix, feature = "test-support"))]
pub fn fail_next_lease_fork_for_test() {
    FAIL_NEXT_LEASE_FORK.with(|flag| flag.set(true));
}

/// lease_apply 中唯一會建立行程的呼叫點（setgid 目錄權限經 `run_as_uid` fork）。
fn set_attempt_group_mode(path: &Path) -> io::Result<()> {
    #[cfg(all(unix, feature = "test-support"))]
    if FAIL_NEXT_LEASE_FORK.with(|flag| flag.replace(false)) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            LeaseForkUnavailableError(io::Error::from_raw_os_error(libc::EAGAIN)),
        ));
    }
    set_mode(path, 0o751)
}

/// 為持有租約的 attempt 建立目錄並交付身分。
pub fn lease_apply(connection: &Connection, config: &DaemonConfig, job: &JobRef) -> io::Result<()> {
    let Some((uid, gid)) = active_lease_identity(connection, job)? else {
        return if config.deployment == DeploymentKind::Container {
            Err(io::Error::other("container job has no active UID lease"))
        } else {
            Ok(())
        };
    };
    if !lease_identity_safe(config, uid, gid)
        || ((current_uid() == Some(0) || fake_pid_override().is_some())
            && !live_pids(uid)?.is_empty())
    {
        record_lease_held(config, job, "租約 UID 不安全或已有存活程序，拒絕啟動");
        return Err(io::Error::other("leased UID is unavailable for launch"));
    }
    let key = attempt_key(job);
    let skill_mount = Path::new(&config.paths.skill_mount_root).join(&key);
    match fs::symlink_metadata(&skill_mount) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(io::Error::other(
                "per-job skill mount is not a real directory",
            ));
        }
        Ok(_) => {
            #[cfg(unix)]
            if current_uid() == Some(0) {
                crate::platform::unix::set_owner(&skill_mount, 0, gid)?;
            } else {
                #[cfg(not(any(test, feature = "test-support")))]
                return Err(io::Error::other(
                    "container skill mount ownership requires the root daemon",
                ));
            }
            set_mode(&skill_mount, 0o550)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let attempt_objects = Path::new(&config.paths.attempt_objects_root).join(&key);
    fs::create_dir_all(&attempt_objects)?;
    let core_gid = config.core_uid.map(|(_, gid)| gid).unwrap_or(gid);
    if let Some((core_uid, _)) = config.core_uid {
        best_effort_owner(&attempt_objects, core_uid, core_gid)?;
    } else {
        #[cfg(unix)]
        if current_uid() == Some(0) {
            std::os::unix::fs::lchown(&attempt_objects, None, Some(core_gid))?;
        }
    }
    set_attempt_group_mode(&attempt_objects)?;
    prepare_object_directories(&attempt_objects, uid, core_gid)?;
    set_worktree_identity(connection, config, job, uid, core_gid)?;
    let home = Path::new(&config.paths.job_home_root).join(&key);
    if home.is_dir() {
        write_job_gitconfig(config, &home)?;
        best_effort_owner(&home.join(".gitconfig"), uid, gid)?;
        best_effort_owner(&home, uid, gid)?;
        set_mode(&home, 0o700)?;
    }
    let tmp = Path::new(&config.paths.job_tmp_root).join(&key);
    fs::create_dir_all(&tmp)?;
    set_mode(&tmp, 0o700)?;
    best_effort_owner(&tmp, uid, gid)?;
    if lease_pool(connection, job)?.is_some_and(|pool| pool == UidPoolKind::CandidateTest) {
        let root = Path::new(&config.paths.candidate_test_root).join(&key);
        fs::create_dir_all(&root)?;
        set_mode(&root, 0o700)?;
        for name in ["home", "tmp", "state"] {
            let path = root.join(name);
            fs::create_dir_all(&path)?;
            set_mode(&path, 0o700)?;
        }
        write_job_gitconfig(config, &root.join("home"))?;
        best_effort_owner(&root.join("home/.gitconfig"), uid, gid)?;
        for name in ["home", "tmp", "state"] {
            best_effort_owner(&root.join(name), uid, gid)?;
        }
        best_effort_owner(&root, uid, gid)?;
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

pub(crate) fn collection_allowed(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<bool> {
    if (config.deployment == DeploymentKind::Container || has_lease(connection, job)?)
        && active_lease_identity(connection, job)?.is_none()
    {
        return Ok(false);
    }
    processes_cleared(connection, job)
}

/// 啟動序列第 8 步。重啟後重算未釋放租約；沒有退出列時不寫 processes_cleared_seq。
pub fn reconcile(connection: &Connection, config: &DaemonConfig) -> io::Result<Vec<DoctorEntry>> {
    tick(connection, config)
}

/// 主迴圈的分層回收：退出列之後才 SIGKILL，歸零後才寫 cleared，收取且清理完成才釋放。
pub fn tick(connection: &Connection, config: &DaemonConfig) -> io::Result<Vec<DoctorEntry>> {
    if config.deployment == DeploymentKind::Local {
        return tick_local_at(connection, config, Path::new("/proc"));
    }
    // P12：清理失敗的紀錄除了直接寫 daemon-doctor.json，也放進回傳值；正式主迴圈每輪以回傳的
    // entries 整份重寫 doctor，只靠直接寫檔的紀錄會在同一輪被蓋掉。
    let mut doctor_entries = Vec::new();
    sweep_build_cache_reclaim(config, &mut doctor_entries);
    let leases = thala_store::facts::load_uid_leases(connection, false)
        .map_err(|error| io::Error::other(error.to_string()))?;
    for lease in leases {
        recover_one(connection, config, &lease, &mut doctor_entries)?;
    }
    doctor_entries.extend(clean_unlaunched_incidents(
        connection,
        &mut RootUnlaunchedCleanup { connection, config },
        unix_now(),
    )?);
    crate::cred_grant::retry_revoke(connection, config)?;
    Ok(doctor_entries)
}

fn tick_local_at(
    connection: &Connection,
    config: &DaemonConfig,
    proc_root: &Path,
) -> io::Result<Vec<DoctorEntry>> {
    #[cfg(target_os = "linux")]
    return tick_local_with_signal(
        connection,
        config,
        proc_root,
        direct_process::signal_process,
    );
    #[cfg(not(target_os = "linux"))]
    tick_local_with_cleanup(connection, config, proc_root, &mut LocalUnlaunchedCleanup)
}

#[cfg(target_os = "linux")]
fn tick_local_with_signal<F>(
    connection: &Connection,
    config: &DaemonConfig,
    proc_root: &Path,
    signal: F,
) -> io::Result<Vec<DoctorEntry>>
where
    F: FnMut(&Path, u32, &Path, &direct_process::Process) -> io::Result<()>,
{
    let mut cleanup = LocalUnlaunchedCleanup {
        connection,
        config,
        proc_root,
        signal,
    };
    tick_local_with_cleanup(connection, config, proc_root, &mut cleanup)
}

fn tick_local_with_cleanup(
    connection: &Connection,
    config: &DaemonConfig,
    proc_root: &Path,
    cleanup: &mut dyn UnlaunchedCleanup,
) -> io::Result<Vec<DoctorEntry>> {
    let mut entries = clean_unlaunched_incidents(connection, cleanup, unix_now())?;
    let leases = thala_store::facts::load_uid_leases(connection, false)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let has_leases = !leases.is_empty();
    for lease in leases {
        let identity_safe = config
            .uid_pools
            .get(&lease.pool)
            .is_some_and(|pool| pool.contains(&(lease.uid, lease.gid)))
            && lease_identity_safe(config, lease.uid, lease.gid)
            && ![config.judgment_uid, config.judgment_proxy_uid]
                .into_iter()
                .flatten()
                .any(|(uid, _)| uid == lease.uid);
        let reason = if !identity_safe {
            "租約不在池內或與受保護身分重疊".to_owned()
        } else {
            match local_hold_reason(connection, config, proc_root, &lease, &mut entries)? {
                Some(reason) => reason,
                None => continue,
            }
        };
        entries.push(DoctorEntry {
            kind: DoctorKind::UidLeaseHeld,
            claim: claim_for(config, &lease.job),
            job: Some(lease.job),
            detail: format!("UID {}：{}", lease.uid, reason),
        });
    }
    if !has_leases {
        return Ok(entries);
    }
    if let Err(error) = crate::cred_grant::retry_revoke(connection, config) {
        let remaining = thala_store::facts::load_uid_leases(connection, false)
            .map_err(|error| io::Error::other(error.to_string()))?;
        for lease in remaining {
            entries.push(DoctorEntry {
                kind: DoctorKind::UidLeaseHeld,
                claim: claim_for(config, &lease.job),
                job: Some(lease.job),
                detail: format!("UID {}：憑證撤銷重試失敗：{error}", lease.uid),
            });
        }
    }
    Ok(entries)
}

#[cfg(target_os = "linux")]
fn local_hold_reason(
    connection: &Connection,
    config: &DaemonConfig,
    proc_root: &Path,
    lease: &thala_domain::job::UidLeaseRecord,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<Option<String>> {
    local_recover_at(
        connection,
        config,
        proc_root,
        lease,
        doctor,
        direct_process::signal_process,
    )
}

#[cfg(target_os = "linux")]
fn local_recover_at(
    connection: &Connection,
    config: &DaemonConfig,
    proc_root: &Path,
    lease: &thala_domain::job::UidLeaseRecord,
    doctor: &mut Vec<DoctorEntry>,
    mut signal: impl FnMut(&Path, u32, &Path, &direct_process::Process) -> io::Result<()>,
) -> io::Result<Option<String>> {
    use direct_process::{classify_processes_at, deployment_cgroup_at, ProcessClass};
    let Some(group) = deployment_cgroup_at(proc_root) else {
        return Ok(Some("無法取得部署 cgroup".to_owned()));
    };
    let processes = match classify_processes_at(proc_root, lease.uid, &group) {
        Ok(processes) => processes,
        Err(error) => return Ok(Some(format!("無法掃描程序：{error}"))),
    };
    if let Some(process) = processes.iter().find(|p| p.class == ProcessClass::Outside) {
        return Ok(Some(format!("部署外程序 PID {}", process.pid)));
    }
    let tree_exit = tree_exit_recorded(connection, &lease.job)?;
    if !tree_exit || processes.is_empty() {
        clear_grace(&lease.job);
    } else if grace_elapsed(&lease.job, config.straggler_grace_secs) {
        for process in processes.iter().filter(|p| p.class == ProcessClass::Inside) {
            if let Err(error) = signal(proc_root, lease.uid, &group, process) {
                return Ok(Some(format!("等待程序結束，送訊號失敗：{error}")));
            }
        }
    }
    if tree_exit && processes.is_empty() && lease.processes_cleared_seq.is_none() {
        record_agent_exited_digest_at_tree_exit(connection, config, &lease.job);
        if let Err(error) = restore_lease_object_group(config, lease) {
            record_lease_held(
                config,
                &lease.job,
                &format!("修復 attempt object 群組失敗：{error}"),
            );
            return Ok(Some("等待收取或程序清除".to_owned()));
        }
        thala_store::write::mark_uid_processes_cleared(connection, &lease.job)
            .map_err(io::Error::other)?;
        return Ok(Some("等待收取或程序清除".to_owned()));
    }
    if !processes.is_empty() {
        return Ok(Some("等待程序結束".to_owned()));
    }
    if !tree_exit {
        return Ok(Some("等待程序樹退出".to_owned()));
    }
    if lease.processes_cleared_seq.is_some() && !job_collected(connection, &lease.job)? {
        answer_harvest_digest_requests(connection, config, &lease.job);
    }
    if !job_collected(connection, &lease.job)? || !processes_cleared(connection, &lease.job)? {
        return Ok(Some("等待收取或程序清除".to_owned()));
    }
    match cleanup_lease(connection, config, lease, doctor, true) {
        Ok(reason) => Ok(reason),
        Err(error) => Ok(Some(format!("清理失敗：{error}"))),
    }
}

#[cfg(not(target_os = "linux"))]
fn local_hold_reason(
    _connection: &Connection,
    _config: &DaemonConfig,
    _proc_root: &Path,
    _lease: &thala_domain::job::UidLeaseRecord,
    _doctor: &mut Vec<DoctorEntry>,
) -> io::Result<Option<String>> {
    Ok(Some("無法取得部署 cgroup".to_owned()))
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_set_live_pids(pids: Option<Vec<u32>>) {
    FAKE_PIDS.with_borrow_mut(|slot| *slot = pids);
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_set_unkillable_pids(pids: impl IntoIterator<Item = u32>) {
    UNKILLABLE_PIDS.with_borrow_mut(|slot| *slot = pids.into_iter().collect());
}

/// P12：本執行緒下一次刪除待清理區項目（搬移後立即刪除或 tick 開頭的 sweep）在刪除前回錯。
#[cfg(any(test, feature = "test-support"))]
pub fn test_fail_next_build_cache_remove() {
    FAIL_NEXT_BUILD_CACHE_REMOVE.with(|slot| slot.set(true));
}

/// P12：本執行緒下一次把 builder target 搬進待清理區時，在 rename 之前回錯（模擬 EXDEV 等失敗）。
#[cfg(any(test, feature = "test-support"))]
pub fn test_fail_next_build_cache_rename() {
    FAIL_NEXT_BUILD_CACHE_RENAME.with(|slot| slot.set(true));
}

/// P12：本執行緒驗證待清理區上層時，檢查到 `boundary`（含）為止，不再往上走到 `/`。
#[cfg(any(test, feature = "test-support"))]
pub fn test_set_build_cache_trust_boundary(boundary: Option<PathBuf>) {
    BUILD_CACHE_TRUST_BOUNDARY.with_borrow_mut(|slot| *slot = boundary);
}

/// P12：本執行緒驗證待清理區時視為「daemon 自己」的 uid；`None` 回到實際 uid。
#[cfg(any(test, feature = "test-support"))]
pub fn test_set_build_cache_daemon_uid(uid: Option<u32>) {
    BUILD_CACHE_DAEMON_UID.with(|slot| slot.set(uid));
}

/// 清理失敗：照舊寫 stderr 與 daemon-doctor.json，並放進本輪 tick 的回傳值交給 daemon 發布。
fn report_cleanup_failure(
    config: &DaemonConfig,
    doctor: &mut Vec<DoctorEntry>,
    kind: DoctorKind,
    job: Option<&JobRef>,
    detail: String,
) {
    match job {
        Some(job) => eprintln!("[thala] {}@{}: {detail}", job.job, job.attempt),
        None => eprintln!("[thala] {detail}"),
    }
    let entry = DoctorEntry {
        kind,
        claim: job.and_then(|job| claim_for(config, job)),
        job: job.cloned(),
        detail,
    };
    append_doctor_entry(config, entry.clone());
    if !doctor.contains(&entry) {
        doctor.push(entry);
    }
}

fn recover_one(
    connection: &Connection,
    config: &DaemonConfig,
    lease: &thala_domain::job::UidLeaseRecord,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    let job = &lease.job;
    if !lease_identity_safe(config, lease.uid, lease.gid) {
        record_lease_held(config, job, "租約 UID 與受保護身分重疊，拒絕回收");
        return Ok(());
    }
    let tree_exit = tree_exit_recorded(connection, job)?;
    let mut pids = live_pids(lease.uid)?;
    if !tree_exit || pids.is_empty() {
        clear_grace(job);
    } else if grace_elapsed(job, config.straggler_grace_secs) {
        kill_uid(lease.uid);
        pids = live_pids(lease.uid)?;
        if pids.is_empty() {
            clear_grace(job);
        }
    }
    if tree_exit && pids.is_empty() && lease.processes_cleared_seq.is_none() {
        if let Some(entry) = record_agent_exited_at_tree_exit(connection, config, job)? {
            // 探針因 EAGAIN 暫緩：不寫清除標記、租約保持持有；其他租約照常回收，下個 tick 重跑。
            if !doctor.contains(&entry) {
                doctor.push(entry);
            }
            return Ok(());
        }
        record_agent_exited_digest_at_tree_exit(connection, config, job);
        if let Err(error) = restore_lease_object_group(config, lease) {
            record_lease_held(
                config,
                job,
                &format!("修復 attempt object 群組失敗：{error}"),
            );
            return Ok(());
        }
        thala_store::write::mark_uid_processes_cleared(connection, job)
            .map_err(io::Error::other)?;
    } else if tree_exit
        && pids.is_empty()
        && lease.processes_cleared_seq.is_some()
        && !job_collected(connection, job)?
    {
        // 清除標記在先前的 tick 已寫：對 Core 的每筆 harvest 前摘要請求以 root 視角重新計算並答覆（rv5 #2）。
        answer_harvest_digest_requests(connection, config, job);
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
    let _ = cleanup_lease(connection, config, lease, doctor, false)?;
    Ok(())
}

fn cleanup_lease(
    connection: &Connection,
    config: &DaemonConfig,
    lease: &thala_domain::job::UidLeaseRecord,
    doctor: &mut Vec<DoctorEntry>,
    local: bool,
) -> io::Result<Option<String>> {
    let job = &lease.job;
    crate::cred_grant::revoke(connection, config, job)?;
    if !crate::cred_grant::revoked(connection, job)? {
        record_lease_held(config, job, "憑證撤銷尚未完成");
        return Ok(Some("憑證撤銷尚未完成".to_owned()));
    }
    let harness_config_root = crate::harness_config::config_root_for(config, job);
    match fs::symlink_metadata(&harness_config_root) {
        Ok(_) => {
            if let Err(error) = fs::remove_dir_all(&harness_config_root) {
                report_cleanup_failure(
                    config,
                    doctor,
                    DoctorKind::HarnessConfigWriteFailed,
                    Some(job),
                    format!("harness-config 根目錄清理失敗：{error}"),
                );
                if local {
                    return Ok(Some(format!("harness-config 根目錄清理失敗：{error}")));
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            report_cleanup_failure(
                config,
                doctor,
                DoctorKind::HarnessConfigWriteFailed,
                Some(job),
                format!("harness-config 根目錄清理失敗：{error}"),
            );
            if local {
                return Ok(Some(format!("harness-config 根目錄清理失敗：{error}")));
            }
        }
    }
    // P12（R96）：job 已收取，worktree 摘要都已算完；先把 builder 的建置快取搬出 worktree 再刪，
    // 然後才把 worktree 交還 Core（也省掉對 target 的遞迴 chown）。失敗只記 doctor，不擋租約釋放，
    // 也不得以 `?` 傳回而中斷同一輪其他租約的回收。
    if lease.pool == UidPoolKind::Builder {
        if let Err(error) = reclaim_worktree_build_cache(connection, config, job, doctor) {
            report_cleanup_failure(
                config,
                doctor,
                DoctorKind::WorktreeCleanupFailed,
                Some(job),
                format!("builder worktree target 回收失敗：{error}"),
            );
        }
    }
    let (core_uid, core_gid) = config.core_uid.unwrap_or((lease.uid, lease.gid));
    set_worktree_identity(connection, config, job, core_uid, core_gid)?;
    let key = attempt_key(job);
    crate::skills::remove_skill_mount(&Path::new(&config.paths.skill_mount_root).join(&key))?;
    remove_child(&Path::new(&config.paths.job_home_root).join(&key))?;
    remove_child(&Path::new(&config.paths.job_tmp_root).join(&key))?;
    remove_child(&Path::new(&config.paths.attempt_objects_root).join(&key))?;
    if lease.pool == UidPoolKind::CandidateTest {
        remove_child(&Path::new(&config.paths.candidate_test_root).join(&key))?;
    }
    if cleanup_pending(config, lease, &key) {
        record_lease_held(config, job, "可寫路徑或殘留尚未清完，租約保持");
        return Ok(Some("可寫路徑或殘留尚未清完".to_owned()));
    }
    thala_store::write::release_uid_lease(connection, job, "cleanup complete")
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(None)
}

/// ISO-4：一個從未 launch（runtime 欄位全 NULL）、帶尚未清理隔離事故的 attempt，是未啟動事故清理的單位。
struct UnlaunchedIncidentAttempt {
    job: JobRef,
    claim: ClaimId,
    /// 尚無 cleanup 證據的事故（依偵測序）；全部步驟成功後逐筆寫入清理證據。
    pending: Vec<String>,
    /// 最早一筆事故的偵測時間；doctor 的持有時長由此起算。
    detected_unix: u64,
    local_gate: bool,
    /// 該 attempt 未釋放的 UID 租約；沒有就沒有可歸屬於它的 UID，不終止任何程序。
    lease: Option<thala_domain::job::UidLeaseRecord>,
}

/// ISO-4 未啟動事故清理的步驟，依 [`UnlaunchedCleanupStep::ORDER`] 執行，任一步失敗即停。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnlaunchedCleanupStep {
    ConfirmNeverSpawned,
    StopUidProcesses,
    RevokeCredentials,
    RestoreWorktreeIdentity,
    RemoveWritablePaths,
}

impl UnlaunchedCleanupStep {
    const ORDER: [Self; 5] = [
        Self::ConfirmNeverSpawned,
        Self::StopUidProcesses,
        Self::RevokeCredentials,
        Self::RestoreWorktreeIdentity,
        Self::RemoveWritablePaths,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::ConfirmNeverSpawned => "確認沒有 spawn",
            Self::StopUidProcesses => "終止租約 UID 的程序",
            Self::RevokeCredentials => "撤銷憑證",
            Self::RestoreWorktreeIdentity => "復原 worktree 身分",
            Self::RemoveWritablePaths => "清理 HOME／TMP／attempt objects／candidate",
        }
    }
}

/// 未啟動事故清理各步驟的執行者：root daemon 用 [`RootUnlaunchedCleanup`]，單元測試注入假步驟。
trait UnlaunchedCleanup {
    fn run(
        &mut self,
        step: UnlaunchedCleanupStep,
        attempt: &UnlaunchedIncidentAttempt,
    ) -> io::Result<()>;
}

/// 本輪回傳給 daemon doctor 的未啟動事故 hold 描述前綴。
const UNLAUNCHED_HOLD_PREFIX: &str = "未啟動隔離事故清理未完成，UID 租約保持：";

/// ISO-4（容器模式，root daemon 週期執行）：從未 launch 的事故 attempt，在它的事故全部有 owner 裁決後，依序
/// 確認沒有 spawn、終止租約 UID 的程序並確認消失、撤銷憑證、復原 worktree 身分、清理 HOME／TMP／attempt
/// objects／candidate；全部成功才逐筆寫清理證據（最後一筆時 store 釋放 UID）。任一步失敗即停在該步，UID 保持
/// 持有，記 stderr 並回傳 doctor 條目（原因與持有時長），下一輪重試。未裁決時不動現場，供 owner 檢查。
/// 已 launch 的 attempt 走 [`recover_one`]；本流程不寫 process_tree_exits。
fn clean_unlaunched_incidents(
    connection: &Connection,
    cleanup: &mut dyn UnlaunchedCleanup,
    now_unix: u64,
) -> io::Result<Vec<DoctorEntry>> {
    let mut doctor_entries = Vec::new();
    for attempt in unlaunched_incident_attempts(connection)? {
        let result = UnlaunchedCleanupStep::ORDER
            .into_iter()
            .try_for_each(|step| {
                cleanup
                    .run(step, &attempt)
                    .map_err(|error| (step.label(), error))
            })
            .and_then(|()| {
                record_unlaunched_cleanup(connection, &attempt, now_unix)
                    .map_err(|error| ("寫入清理證據", error))
            });
        match result {
            Ok(()) => {}
            Err((step, error)) => {
                let held = now_unix.saturating_sub(attempt.detected_unix);
                let detail = format!(
                    "{UNLAUNCHED_HOLD_PREFIX}事故 {}；{step}失敗：{error}；自事故偵測起已持有 {held} 秒",
                    attempt.pending.join("、")
                );
                eprintln!(
                    "[thala] UID lease held for {}@{}: {detail}",
                    attempt.job.job, attempt.job.attempt
                );
                doctor_entries.push(DoctorEntry {
                    kind: DoctorKind::UidLeaseHeld,
                    claim: Some(attempt.claim.clone()),
                    job: Some(attempt.job.clone()),
                    detail,
                });
            }
        }
    }
    Ok(doctor_entries)
}

/// 尚有事故未清理、事故全部已裁決、且從未 launch 的 attempt（依最早事故的偵測序）。
fn unlaunched_incident_attempts(
    connection: &Connection,
) -> io::Result<Vec<UnlaunchedIncidentAttempt>> {
    let store = |error: thala_store::connection::StoreError| io::Error::other(error.to_string());
    let unresolved = thala_store::facts::load_unresolved_isolation_incidents(connection)
        .map_err(store)?
        .into_iter()
        .map(|incident| incident.1)
        .collect::<BTreeSet<_>>();
    sync_isolation_incident_suspension(connection, !unresolved.is_empty(), unix_now())
        .map_err(store)?;
    let leases = thala_store::facts::load_uid_leases(connection, false).map_err(store)?;
    let mut attempts: Vec<UnlaunchedIncidentAttempt> = Vec::new();
    for (incident, job, claim, _, _, _, detected_unix, _) in
        thala_store::facts::load_isolation_incidents_pending_cleanup(connection).map_err(store)?
    {
        if let Some(attempt) = attempts.iter_mut().find(|attempt| attempt.job == job) {
            attempt.pending.push(incident);
            attempt.detected_unix = attempt.detected_unix.min(detected_unix);
            continue;
        }
        // 未裁決（含同 attempt 其他 phase 的事故）：保持現場；owner 長時間未裁決時持有屬預期。
        if unresolved.contains(&job) {
            continue;
        }
        let Some(local_gate) = never_launched(connection, &job)? else {
            continue;
        };
        let lease = leases.iter().find(|lease| lease.job == job).cloned();
        attempts.push(UnlaunchedIncidentAttempt {
            job,
            claim,
            pending: vec![incident],
            detected_unix,
            local_gate,
            lease,
        });
    }
    Ok(attempts)
}

/// Keep the trial suspension span aligned with unresolved isolation incidents (I-2).
/// Other open causes absorb the incident suspension until a later daemon tick.
fn sync_isolation_incident_suspension(
    connection: &Connection,
    has_unresolved_incidents: bool,
    now_unix: u64,
) -> Result<(), thala_store::connection::StoreError> {
    use thala_domain::trial::SuspensionCauseKind;

    let Some((freeze, _)) = thala_store::facts::load_active_measurement_freeze(connection)? else {
        return Ok(());
    };
    let spans = thala_store::facts::load_suspension_spans(connection, &freeze.freeze_digest)?;
    let open = spans
        .iter()
        .find(|(_, _, _, ended_unix)| ended_unix.is_none());

    if has_unresolved_incidents {
        // Any cause already suspending the trial absorbs this incident interval.
        if open.is_some() {
            return Ok(());
        }
        let started = thala_store::write::start_suspension_if_none(
            connection,
            SuspensionCauseKind::IsolationIncident,
            "存在尚未裁決的隔離事故",
            now_unix,
        );
        return match started {
            Ok(_) => Ok(()),
            Err(start_error) => {
                // A concurrent tick may have opened another cause, or the active freeze may
                // have been superseded after our read. Treat those races as already handled.
                let Some((active, _)) =
                    thala_store::facts::load_active_measurement_freeze(connection)?
                else {
                    return Ok(());
                };
                if thala_store::facts::load_suspension_spans(connection, &active.freeze_digest)?
                    .iter()
                    .any(|(_, _, _, ended_unix)| ended_unix.is_none())
                {
                    Ok(())
                } else {
                    Err(start_error)
                }
            }
        };
    }

    if let Some((span_id, cause, _, _)) = open {
        if *cause == SuspensionCauseKind::IsolationIncident {
            thala_store::write::end_suspension(
                connection,
                span_id,
                "所有隔離事故均已裁決",
                None,
                now_unix,
            )?;
        }
    }
    Ok(())
}

/// 從未 launch（runtime 欄位全 NULL）時回 `Some(是否為 local gate)`；已有 runtime 紀錄或沒有 job 列回 `None`。
fn never_launched(connection: &Connection, job: &JobRef) -> io::Result<Option<bool>> {
    let model: Option<(String, String)> = connection
        .query_row(
            "SELECT agent_harness, agent_model FROM jobs
             WHERE job_id = ?1 AND attempt = ?2 AND runtime_instance_id IS NULL AND pid IS NULL
               AND process_start_time IS NULL AND process_group_id IS NULL AND nonce IS NULL
               AND launched_unix IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(model.map(|(harness, model)| {
        thala_domain::authorization::AgentModel { harness, model }.is_local_gate()
    }))
}

fn record_unlaunched_cleanup(
    connection: &Connection,
    attempt: &UnlaunchedIncidentAttempt,
    now_unix: u64,
) -> io::Result<()> {
    let uid = attempt.lease.as_ref().map_or_else(
        || "無現役租約".to_owned(),
        |lease| format!("UID {}", lease.uid),
    );
    let detail = format!(
        "root daemon 未啟動事故清理完成（{uid}）：已確認沒有 spawn、程序已清空、憑證已撤銷、\
         worktree 身分已復原、HOME／TMP／attempt objects／candidate 已清理"
    );
    for incident in &attempt.pending {
        thala_store::write::record_isolation_cleanup(connection, incident, &detail, now_unix)
            .map_err(|error| io::Error::other(error.to_string()))?;
    }
    Ok(())
}

/// root daemon 的未啟動事故清理步驟（容器模式）。
struct RootUnlaunchedCleanup<'a> {
    connection: &'a Connection,
    config: &'a DaemonConfig,
}

impl UnlaunchedCleanup for RootUnlaunchedCleanup<'_> {
    fn run(
        &mut self,
        step: UnlaunchedCleanupStep,
        attempt: &UnlaunchedIncidentAttempt,
    ) -> io::Result<()> {
        let (connection, config) = (self.connection, self.config);
        match step {
            UnlaunchedCleanupStep::ConfirmNeverSpawned => {
                confirm_never_spawned(connection, config, attempt)
            }
            UnlaunchedCleanupStep::StopUidProcesses => stop_unlaunched_uid(config, attempt),
            UnlaunchedCleanupStep::RevokeCredentials => {
                crate::cred_grant::revoke(connection, config, &attempt.job)?;
                if crate::cred_grant::revoked(connection, &attempt.job)? {
                    Ok(())
                } else {
                    Err(io::Error::other("憑證撤銷尚未完成"))
                }
            }
            UnlaunchedCleanupStep::RestoreWorktreeIdentity => match config
                .core_uid
                .or_else(|| attempt.lease.as_ref().map(|lease| (lease.uid, lease.gid)))
            {
                Some((uid, gid)) => {
                    let scoped =
                        crate::launch::claim_repo_config(connection, config, &attempt.claim)?;
                    set_worktree_identity(connection, &scoped, &attempt.job, uid, gid)
                }
                None => Ok(()),
            },
            UnlaunchedCleanupStep::RemoveWritablePaths => remove_unlaunched_paths(config, attempt),
        }
    }
}

/// Local 未啟動清理。
#[cfg(target_os = "linux")]
struct LocalUnlaunchedCleanup<'a, F> {
    connection: &'a Connection,
    config: &'a DaemonConfig,
    proc_root: &'a Path,
    signal: F,
}

#[cfg(target_os = "linux")]
impl<F> UnlaunchedCleanup for LocalUnlaunchedCleanup<'_, F>
where
    F: FnMut(&Path, u32, &Path, &direct_process::Process) -> io::Result<()>,
{
    fn run(
        &mut self,
        step: UnlaunchedCleanupStep,
        attempt: &UnlaunchedIncidentAttempt,
    ) -> io::Result<()> {
        use direct_process::{classify_processes_at, deployment_cgroup_at, ProcessClass};
        if step != UnlaunchedCleanupStep::StopUidProcesses {
            return RootUnlaunchedCleanup {
                connection: self.connection,
                config: self.config,
            }
            .run(step, attempt);
        }
        let group = deployment_cgroup_at(self.proc_root)
            .ok_or_else(|| io::Error::other("無法取得部署 cgroup"))?;
        let Some(lease) = &attempt.lease else {
            return Ok(());
        };
        if !lease_identity_safe(self.config, lease.uid, lease.gid) {
            return Err(io::Error::other("租約 UID 與受保護身分重疊，拒絕清理"));
        }
        let processes = classify_processes_at(self.proc_root, lease.uid, &group)?;
        if let Some(process) = processes.iter().find(|p| p.class == ProcessClass::Outside) {
            return Err(io::Error::other(format!("部署外程序 PID {}", process.pid)));
        }
        for process in processes.iter().filter(|p| p.class == ProcessClass::Inside) {
            (self.signal)(self.proc_root, lease.uid, &group, process)?;
        }
        let remaining = classify_processes_at(self.proc_root, lease.uid, &group)?;
        if remaining.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "UID {} 仍有程序：{:?}",
                lease.uid,
                remaining.iter().map(|p| p.pid).collect::<Vec<_>>()
            )))
        }
    }
}

/// 非 Linux 無法驗證部署 cgroup。
#[cfg(not(target_os = "linux"))]
struct LocalUnlaunchedCleanup;

#[cfg(not(target_os = "linux"))]
impl UnlaunchedCleanup for LocalUnlaunchedCleanup {
    fn run(
        &mut self,
        _step: UnlaunchedCleanupStep,
        _attempt: &UnlaunchedIncidentAttempt,
    ) -> io::Result<()> {
        Err(io::Error::other("無法取得部署 cgroup"))
    }
}

/// 確認沒有 spawn：仍為 Ready、runtime 欄位全 NULL、沒有 launch 中登記與程序樹退出列，且 launch 準備已整份
/// 封存（runtime 目錄、HOME、skill mount，local gate 另含 candidate-test 目錄都不在原位；封存由 launch 或
/// rediscover 完成，封存未完成前不刪任何東西，以免事故證據被當成可寫目錄清掉）。
fn confirm_never_spawned(
    connection: &Connection,
    config: &DaemonConfig,
    attempt: &UnlaunchedIncidentAttempt,
) -> io::Result<()> {
    let row: Option<(String, Option<i64>, bool)> = connection
        .query_row(
            "SELECT j.state, j.launch_pending_seq,
                    EXISTS(SELECT 1 FROM process_tree_exits e
                           WHERE e.job_id = j.job_id AND e.attempt = j.attempt)
             FROM jobs j
             WHERE j.job_id = ?1 AND j.attempt = ?2 AND j.runtime_instance_id IS NULL
               AND j.pid IS NULL AND j.process_start_time IS NULL AND j.process_group_id IS NULL
               AND j.nonce IS NULL AND j.launched_unix IS NULL",
            params![attempt.job.job.as_ref(), attempt.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let Some((state, pending, exited)) = row else {
        return Err(io::Error::other(
            "job 已有 runtime 紀錄，不是未啟動 attempt",
        ));
    };
    if state != "ready" {
        return Err(io::Error::other(format!("job 狀態為 {state}，不是 Ready")));
    }
    if pending.is_some() {
        return Err(io::Error::other(
            "launch 中登記尚未清除，無法確認沒有 spawn",
        ));
    }
    if exited {
        return Err(io::Error::other("已有程序樹退出列"));
    }
    let key = attempt_key(&attempt.job);
    let mut live = vec![
        Path::new(&config.paths.runtime_root).join(format!("job-{key}")),
        Path::new(&config.paths.job_home_root).join(&key),
        Path::new(&config.paths.skill_mount_root).join(&key),
    ];
    if attempt.local_gate {
        live.push(Path::new(&config.paths.candidate_test_root).join(&key));
    }
    for path in live {
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "launch 準備尚未封存：{}",
                    path.display()
                )))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// 終止租約 UID 下的程序（BeforeAgent 探針子程序等）並確認消失；受保護身分一律拒絕。
fn stop_unlaunched_uid(
    config: &DaemonConfig,
    attempt: &UnlaunchedIncidentAttempt,
) -> io::Result<()> {
    let Some(lease) = &attempt.lease else {
        return Ok(());
    };
    if !lease_identity_safe(config, lease.uid, lease.gid) {
        return Err(io::Error::other("租約 UID 與受保護身分重疊，拒絕清理"));
    }
    if !live_pids(lease.uid)?.is_empty() {
        kill_uid(lease.uid);
    }
    let pids = live_pids(lease.uid)?;
    if pids.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "UID {} 仍有程序：{pids:?}",
            lease.uid
        )))
    }
}

/// 清理 attempt 的可寫目錄與唯讀 skill mount，並確認租約 UID 已無殘留。
fn remove_unlaunched_paths(
    config: &DaemonConfig,
    attempt: &UnlaunchedIncidentAttempt,
) -> io::Result<()> {
    let key = attempt_key(&attempt.job);
    let paths = [
        &config.paths.job_home_root,
        &config.paths.job_tmp_root,
        &config.paths.attempt_objects_root,
        &config.paths.candidate_test_root,
    ]
    .map(|root| Path::new(root).join(&key));
    for path in &paths {
        remove_child(path)?;
    }
    let skill_mount = Path::new(&config.paths.skill_mount_root).join(&key);
    crate::skills::remove_skill_mount(&skill_mount)?;
    let pending = match &attempt.lease {
        Some(lease) => cleanup_pending(config, lease, &key),
        None => {
            paths.iter().any(|path| fs::symlink_metadata(path).is_ok())
                || fs::symlink_metadata(skill_mount).is_ok()
        }
    };
    if pending {
        Err(io::Error::other("可寫路徑或殘留尚未清完"))
    } else {
        Ok(())
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// M5 WP8 第四次審查 #1a：程序樹結束點（root daemon，清除標記之前）以租約 UID 跑 `AgentExited` 探針。
/// rv5 #5：探針失敗不寫 probe 列，改把拒收（`probe_rejected`）或其他失敗（`probe_error`）寫成 `agent_exited`
/// 隔離事故（store 事實，doctor 每輪由 `isolation_run::store_derived_doctor_entries` 重建，不碰共用
/// `daemon-doctor.json`）。review6 #1（F-ISO10、§9.1 第 6 點）：探針列已寫入（本 tick 或先前 tick）時以兩個
/// 檢查點判定，`Leak`／`Residue`／`Missing`／`Diverged` 同樣寫成 `agent_exited` 事故（kind 依判定），使 job
/// suspect、claim 受阻、容器全域停派，等 owner 裁決。事故寫入失敗回 `Err`，呼叫者不寫清除標記、下個 tick
/// 重試（已有列時不重跑探針、只重判），以免失敗事實遺失；harvest 另由同一批列判定（fail-closed）。
///
/// 決議 #96：探針的行程／執行緒建立因 EAGAIN 失敗（主機暫時無法建立行程）不是隔離失效：不寫事故、不寫探針列，
/// 回 `Ok(Some(doctor))` 讓呼叫者暫緩該租約（不寫清除標記、租約保持持有），下個 tick 重跑探針；
/// 重跑的結果照上述規則判定。
#[cfg(unix)]
fn record_agent_exited_at_tree_exit(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<Option<DoctorEntry>> {
    let (kind, reason) = match crate::isolation_run::record_agent_exited_once(
        connection, config, job,
    ) {
        Ok(_) => {
            let verdict = crate::isolation_run::job_isolation_verdict(connection, job);
            let Some((kind, detail)) = crate::isolation_run::verdict_incident(&verdict) else {
                return Ok(None);
            };
            eprintln!(
                "[thala] tree-exit AgentExited isolation verdict for {}@{}: {verdict:?}",
                job.job, job.attempt
            );
            (kind, format!("agent-exited 隔離判定：{detail}"))
        }
        Err(error) => {
            eprintln!(
                "[thala] tree-exit AgentExited probe failed for {}@{}: {error}",
                job.job, job.attempt
            );
            if error.is_resource_unavailable() {
                return Ok(Some(DoctorEntry {
                        kind: thala_domain::projection::DoctorKind::UidLeaseHeld,
                        claim: claim_of_job(connection, job).ok(),
                        job: Some(job.clone()),
                        detail: format!(
                            "agent-exited 探針暫緩：{}@{} 遇 EAGAIN（{error}）；租約保留，下個 tick 重跑探針",
                            job.job, job.attempt
                        ),
                    }));
            }
            // §9.1(2)：schema 外輸出為 `ProbeResultRejected`（與 BeforeAgent 同語意）；其餘失敗為探針缺列。
            let kind = if matches!(error, crate::isolation_run::ProbeError::Rejected(_)) {
                "probe_rejected"
            } else {
                "probe_error"
            };
            (kind, format!("agent-exited 探針失敗：{error}"))
        }
    };
    let claim = claim_of_job(connection, job)?;
    thala_store::write::record_isolation_incident(
        connection,
        job,
        &claim,
        "agent_exited",
        kind,
        &reason,
        unix_now(),
    )
    .map(|_| None)
    .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(unix)]
fn claim_of_job(connection: &Connection, job: &JobRef) -> io::Result<ClaimId> {
    connection
        .query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get::<_, String>(0),
        )
        .map(ClaimId::from)
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(not(unix))]
fn record_agent_exited_at_tree_exit(
    _connection: &Connection,
    _config: &DaemonConfig,
    _job: &JobRef,
) -> io::Result<Option<DoctorEntry>> {
    Ok(None)
}

/// M5 WP8 第四次審查 #2a：程序樹結束點（root daemon，清除標記之前）以 root 視角計算 `AgentExited`
/// worktree 摘要。非 root 的 Core 讀不到 0700 job HOME 與 0600 worktree 檔，所以摘要改在此寫入 store，
/// harvest 只讀結果。冪等（`record_checkpoint` 已有列即保留）；失敗只記 stderr、不寫列，
/// 缺列由 `BeforeHarvest` 判 `WorktreeChanged`（fail-closed）。
fn record_agent_exited_digest_at_tree_exit(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) {
    if let Err(error) = try_record_agent_exited_digest(connection, config, job) {
        eprintln!(
            "[thala] tree-exit AgentExited worktree digest failed for {}@{}: {error}",
            job.job, job.attempt
        );
    }
}

/// M5 WP8 rv5 #2：程序已清除、job 尚未 collected 時，對 Core 寫下的每筆 harvest 前摘要請求以 root 視角重新計算並答覆。
/// 不再於 `AgentExited` 後的背景 tick 預先寫 `BeforeHarvest`（那是快取，會讓 harvest 接受摘要完成後才發生的改動）。
/// 摘要失敗寫持久化的 `failed` 答覆；store 寫入失敗只記 stderr，請求仍待答，下個 tick 重試。
pub fn answer_harvest_digest_requests(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) {
    let pending = match thala_store::facts::pending_harvest_digest_requests(connection) {
        Ok(pending) => pending,
        Err(error) => {
            eprintln!("[thala] pending harvest digest requests unreadable: {error}");
            return;
        }
    };
    for (_, seq) in pending.into_iter().filter(|(pending, _)| pending == job) {
        if let Err(error) = try_answer_harvest_digest_request(connection, config, job, seq) {
            eprintln!(
                "[thala] harvest digest answer failed for {}@{} request {seq}: {error}",
                job.job, job.attempt
            );
        }
    }
}

fn try_answer_harvest_digest_request(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    request_seq: u32,
) -> io::Result<()> {
    let path: Option<String> = connection
        .query_row(
            "SELECT path FROM worktrees WHERE job_id=?1 AND attempt=?2 AND deleted_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(io::Error::other)?;
    let unsafe_detail = path.as_deref().and_then(|path| {
        crate::launch::unsafe_worktree_path_detail(&config.paths.worktree_root, path)
    });
    let worktree = match (&path, &unsafe_detail) {
        (None, _) => Err("job 沒有登記中的 worktree"),
        (Some(_), Some(detail)) => Err(detail.as_str()),
        (Some(path), None) => Ok(Path::new(path.as_str())),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    crate::worktree_digest::answer_harvest_request(
        connection,
        job,
        request_seq,
        worktree,
        Path::new(&config.paths.state_dir),
        now,
    )
}

fn try_record_agent_exited_digest(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<()> {
    try_record_digest(
        connection,
        config,
        job,
        thala_domain::intervention::JobCheckpointKind::AgentExited,
    )
}

fn try_record_digest(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    checkpoint: thala_domain::intervention::JobCheckpointKind,
) -> io::Result<()> {
    let path: Option<String> = connection
        .query_row(
            "SELECT path FROM worktrees WHERE job_id=?1 AND attempt=?2 AND deleted_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(io::Error::other)?;
    let Some(path) = path else { return Ok(()) };
    if let Some(detail) =
        crate::launch::unsafe_worktree_path_detail(&config.paths.worktree_root, &path)
    {
        return Err(io::Error::other(detail));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    crate::worktree_digest::record_checkpoint(
        connection,
        job,
        checkpoint,
        Path::new(&path),
        Path::new(&config.paths.state_dir),
        now,
    )
}

fn lease_identity_safe(config: &DaemonConfig, uid: u32, gid: u32) -> bool {
    uid != 0
        && uid == gid
        && ![
            config.core_uid,
            config.discovery_uid,
            config.forge_uid,
            config.release_probe_uid,
        ]
        .into_iter()
        .flatten()
        .any(|(protected, _)| uid == protected)
}

/// 該 attempt 未刪除的 worktree，已驗證為 `<root>/<claim>/<job>/<attempt>` 且每一層都是真目錄。
/// 沒有 worktree 列、或任一層不存在時回 `None`；路徑不安全、與 job 不符或含 symlink 時回錯。
fn leased_worktree_path(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<Option<PathBuf>> {
    let path: Option<String> = connection
        .query_row(
            "SELECT path FROM worktrees WHERE job_id=?1 AND attempt=?2 AND deleted_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(io::Error::other)?;
    let Some(path) = path else { return Ok(None) };
    let worktree = Path::new(&path);
    if let Some(detail) =
        crate::launch::unsafe_worktree_path_detail(&config.paths.worktree_root, &path)
    {
        return Err(io::Error::other(detail));
    }
    let claim: String = connection
        .query_row(
            "SELECT claim_id FROM jobs WHERE job_id=?1 AND attempt=?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .map_err(io::Error::other)?;
    let root = Path::new(&config.paths.worktree_root);
    let expected = root
        .join(claim)
        .join(job.job.as_ref())
        .join(job.attempt.to_string());
    if worktree != expected {
        return Err(io::Error::other(
            "leased worktree identity does not match job",
        ));
    }
    // lstat every managed layer, including missing leaves; no canonicalization through links.
    let mut cursor = root.to_path_buf();
    for component in std::iter::once(None).chain(
        worktree
            .strip_prefix(root)
            .map_err(io::Error::other)?
            .components()
            .map(Some),
    ) {
        if let Some(component) = component {
            cursor.push(component);
        }
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => {
                return Err(io::Error::other(
                    "leased worktree contains a symlink or non-directory",
                ))
            }
        }
    }
    Ok(Some(worktree.to_path_buf()))
}

/// P12（R96）：builder 租約釋放前回收 worktree 內 cargo 的建置快取 `target/`。
/// 呼叫端保證程序樹已退出、UID 沒有存活程序、job 已收取（`AgentExited`／`BeforeHarvest` 摘要都已算完）。
/// 只處理 `CACHEDIR.TAG` 帶 cargo 簽章的真目錄；不跟隨 symlink，不刪 worktree 本身、不寫 `worktrees` 表。
/// 先以 rename 原子搬進 root 管理的待清理區，再刪除：刪到一半中斷或失敗時，剩下的內容留在待清理區，
/// 由下一輪 tick 開頭的 sweep 續清，不再依賴可能已先被刪掉的簽章。rename 失敗（含 EXDEV）不在原地刪。
fn reclaim_worktree_build_cache(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    let Some(worktree) = leased_worktree_path(connection, config, job)? else {
        return Ok(());
    };
    let target = worktree.join("target");
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    if !cargo_cachedir_tag_present(&target.join("CACHEDIR.TAG"))? {
        return Ok(());
    }
    let reclaim_root = build_cache_reclaim_root(config, true, doctor)
        .map_err(|error| io::Error::new(error.kind(), format!("待清理區不可用：{error}")))?
        .ok_or_else(|| io::Error::other("待清理區不可用"))?;
    let staged = reclaim_root.join(format!(
        "{}.{:x}-{}-{}",
        attempt_key(job),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id(),
        BUILD_CACHE_RECLAIM_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ));
    match fs::symlink_metadata(&staged) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => return Err(io::Error::other("待清理區的目的名稱已存在")),
        Err(error) => return Err(error),
    }
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_NEXT_BUILD_CACHE_RENAME.with(|slot| slot.replace(false)) {
        return Err(io::Error::other(
            "搬到待清理區失敗：injected build cache rename failure",
        ));
    }
    fs::rename(&target, &staged)
        .map_err(|error| io::Error::new(error.kind(), format!("搬到待清理區失敗：{error}")))?;
    remove_staged_build_cache(&staged).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "待清理區刪除失敗，下一輪 sweep 重試：{}：{error}",
                staged.display()
            ),
        )
    })
}

/// 待清理區：worktree root 的上一層加固定名稱。使用前（搬入與 sweep）先驗證待清理區的每一層上層
/// （[`verify_build_cache_reclaim_ancestors`]），再驗證待清理區本身：必須是 daemon 自己擁有的真目錄；
/// 只有 mode 不是 0700 時就地修正並寫 doctor（建立與 chmod 之間中斷留下的狀態）。不存在時 `create`
/// 才建立（只有 root daemon 會寫入，所以 sweep 不看簽章）。
fn build_cache_reclaim_root(
    config: &DaemonConfig,
    create: bool,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<Option<PathBuf>> {
    let root = Path::new(&config.paths.worktree_root)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.join(BUILD_CACHE_RECLAIM_DIR))
        .ok_or_else(|| io::Error::other("worktree root 沒有上一層目錄"))?;
    match fs::symlink_metadata(&root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    verify_build_cache_reclaim_ancestors(&root)?;
    let metadata = match fs::symlink_metadata(&root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            };
            #[cfg(not(unix))]
            let builder = fs::DirBuilder::new();
            builder.create(&root)?;
            fs::symlink_metadata(&root)?
        }
        Err(error) => return Err(error),
    };
    prepare_build_cache_reclaim_root(config, &root, &metadata, doctor)?;
    Ok(Some(root))
}

fn prepare_build_cache_reclaim_root(
    config: &DaemonConfig,
    root: &Path,
    metadata: &fs::Metadata,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::other(format!("{} 不是真目錄", root.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if Some(metadata.uid()) != build_cache_daemon_uid() {
            return Err(io::Error::other(format!(
                "{} 的擁有者 uid {} 不是 daemon 自己",
                root.display(),
                metadata.uid()
            )));
        }
        let mode = metadata.mode() & 0o7777;
        if mode != 0o700 {
            // 擁有者正確、真目錄、上層只有 root 能改：只差權限時就地修正，不永久拒用。
            set_mode(root, 0o700)?;
            let repaired = fs::symlink_metadata(root)?;
            if !repaired.is_dir()
                || repaired.file_type().is_symlink()
                || repaired.mode() & 0o7777 != 0o700
            {
                return Err(io::Error::other(format!(
                    "{} 的權限無法修正為 0700",
                    root.display()
                )));
            }
            report_cleanup_failure(
                config,
                doctor,
                DoctorKind::WorktreeCleanupFailed,
                None,
                format!(
                    "builder target 待清理區 {} 的權限為 {mode:04o}，已修正為 0700",
                    root.display()
                ),
            );
        }
    }
    #[cfg(not(unix))]
    let _ = (config, doctor);
    Ok(())
}

/// P12（sol 審查 H1）：從待清理區的上一層一路 lstat 到 `/`，每一層都必須是真目錄（不是 symlink）、
/// 擁有者是 root 或 daemon 自己、沒有 group／other 寫入權限。這樣只有 root 能改動這條路徑，
/// 驗證之後以路徑重新解析時不會被其他 UID 置換。任何一層不符就回錯，指出是哪一層。
fn verify_build_cache_reclaim_ancestors(root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // 相對路徑的上層只走得到 cwd，無法一路驗證到 `/`：直接拒用。
        if !root.is_absolute() {
            return Err(io::Error::other(format!(
                "待清理區的路徑 {} 不是絕對路徑",
                root.display()
            )));
        }
        #[cfg(any(test, feature = "test-support"))]
        let boundary = BUILD_CACHE_TRUST_BOUNDARY.with_borrow(Clone::clone);
        for layer in root.ancestors().skip(1) {
            let metadata = fs::symlink_metadata(layer).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("待清理區的上層 {}：{error}", layer.display()),
                )
            })?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(io::Error::other(format!(
                    "待清理區的上層 {} 是 symlink 或不是目錄",
                    layer.display()
                )));
            }
            if metadata.uid() != 0 && Some(metadata.uid()) != build_cache_daemon_uid() {
                return Err(io::Error::other(format!(
                    "待清理區的上層 {} 的擁有者 uid {} 不是 root 或 daemon",
                    layer.display(),
                    metadata.uid()
                )));
            }
            if metadata.mode() & 0o022 != 0 {
                return Err(io::Error::other(format!(
                    "待清理區的上層 {} 可被 group 或 other 寫入（mode {:04o}）",
                    layer.display(),
                    metadata.mode() & 0o7777
                )));
            }
            #[cfg(any(test, feature = "test-support"))]
            if boundary.as_deref() == Some(layer) {
                break;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

/// 視為 daemon 自己的 uid。測試可覆寫，用來在非 root 環境模擬擁有者不符。
#[cfg(unix)]
fn build_cache_daemon_uid() -> Option<u32> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(uid) = BUILD_CACHE_DAEMON_UID.with(std::cell::Cell::get) {
        return Some(uid);
    }
    current_uid()
}

/// 刪除待清理區的一個項目，不跟隨 symlink（std 的 remove_dir_all 不跟隨目錄內的 symlink）。
fn remove_staged_build_cache(path: &Path) -> io::Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_NEXT_BUILD_CACHE_REMOVE.with(|slot| slot.replace(false)) {
        return Err(io::Error::other("injected build cache removal failure"));
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// P12：每次 tick 開頭清掉待清理區的殘留（刪到一半中斷、刪除失敗）。待清理區不存在就略過；
/// 本身不可信或任一項刪除失敗都寫 doctor，下一輪再試，不中斷 tick。
fn sweep_build_cache_reclaim(config: &DaemonConfig, doctor: &mut Vec<DoctorEntry>) {
    let failure = |doctor: &mut Vec<DoctorEntry>, detail: String| {
        report_cleanup_failure(
            config,
            doctor,
            DoctorKind::WorktreeCleanupFailed,
            None,
            format!("builder target 待清理區清除失敗，下一輪重試：{detail}"),
        );
    };
    let root = match build_cache_reclaim_root(config, false, doctor) {
        Ok(Some(root)) => root,
        Ok(None) => return,
        Err(error) => {
            return report_cleanup_failure(
                config,
                doctor,
                DoctorKind::WorktreeCleanupFailed,
                None,
                format!("builder target 待清理區不可用，本輪不 sweep：{error}"),
            )
        }
    };
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) => return failure(doctor, format!("{}：{error}", root.display())),
    };
    for entry in entries {
        let result = entry.and_then(|entry| {
            let path = entry.path();
            remove_staged_build_cache(&path).map_err(|error| {
                io::Error::new(error.kind(), format!("{}：{error}", path.display()))
            })
        });
        if let Err(error) = result {
            failure(doctor, error.to_string());
        }
    }
}

/// `tag` 是一般檔（不是 symlink）且開頭為 cargo 的簽章。內容由 job 控制，只讀簽章長度的位元組。
fn cargo_cachedir_tag_present(tag: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(tag) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    use std::io::Read;
    let mut prefix = Vec::with_capacity(CARGO_CACHEDIR_TAG_SIGNATURE.len());
    options
        .open(tag)?
        .take(CARGO_CACHEDIR_TAG_SIGNATURE.len() as u64)
        .read_to_end(&mut prefix)?;
    Ok(prefix == CARGO_CACHEDIR_TAG_SIGNATURE)
}

fn set_worktree_identity(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    uid: u32,
    core_gid: u32,
) -> io::Result<()> {
    let Some(worktree) = leased_worktree_path(connection, config, job)? else {
        return Ok(());
    };
    let worktree = worktree.as_path();
    // Before launch the pointer was created by the trusted worktree adapter. At cleanup never
    // follow a job-rewritten pointer: find admin directories by their unique leased owner instead.
    #[cfg(unix)]
    let lease_uid = active_lease_identity(connection, job)?.map(|(uid, _)| uid);
    let shared_admin = Path::new(&config.repo_dir).join(".git/worktrees");
    if let Ok(entries) = fs::read_dir(&shared_admin) {
        for entry in entries {
            let _entry = entry?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let metadata = _entry.path().symlink_metadata()?;
                let selected = Some(metadata.uid()) == lease_uid;
                let pointer = fs::read_to_string(worktree.join(".git")).unwrap_or_default();
                let launch_admin = pointer
                    .trim()
                    .strip_prefix("gitdir: ")
                    .is_some_and(|path| Path::new(path) == _entry.path());
                if metadata.is_dir() && (selected || (Some(uid) == lease_uid && launch_admin)) {
                    own_private_tree(&_entry.path(), uid, core_gid)?;
                }
            }
        }
    }
    // Only Git admin/object directories need group inheritance for atomic Git writes.
    // Ordinary checkout directories must not turn a requested private 0700 output
    // into 02700; keep their existing effective production permission contract.
    own_private_tree_mode(worktree, uid, core_gid, 0o750)
}

// Git's explicit sharedRepository=0640 preserves group-read on files, but when it
// creates a fanout directory it strips inherited setgid. Prepare the complete bounded
// object layout before the leased UID runs so every new object inherits Core's gid.
// No job is live here (lease_apply checks this), and no substituted link is followed.
fn prepare_object_directories(root: &Path, uid: u32, gid: u32) -> io::Result<()> {
    for name in (0..=255)
        .map(|byte| format!("{byte:02x}"))
        .chain(["pack".to_owned(), "info".to_owned()])
    {
        let path = root.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(io::Error::other(
                    "attempt object directory is not a real directory",
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&path)?,
            Err(error) => return Err(error),
        }
        best_effort_owner(&path, uid, gid)?;
        set_mode(&path, 0o2750)?;
    }
    Ok(())
}

fn restore_lease_object_group(
    config: &DaemonConfig,
    lease: &thala_domain::job::UidLeaseRecord,
) -> io::Result<()> {
    let root = Path::new(&config.paths.attempt_objects_root).join(attempt_key(&lease.job));
    let gid = config.core_uid.map(|(_, gid)| gid).unwrap_or(lease.gid);
    restore_attempt_object_group(&root, lease.uid, gid)
}

fn restore_attempt_object_group(root: &Path, uid: u32, core_gid: u32) -> io::Result<()> {
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.is_dir() => return Ok(()),
        Ok(_) => {}
    }
    for name in (0..=255)
        .map(|byte| format!("{byte:02x}"))
        .chain(["pack".to_owned(), "info".to_owned()])
    {
        let path = root.join(name);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&path)?;
                best_effort_owner(&path, uid, core_gid)?;
            }
            Err(error) => return Err(error),
            Ok(metadata) if !metadata.is_dir() => continue,
            Ok(_) =>
            {
                #[cfg(unix)]
                if current_uid() == Some(0) {
                    std::os::unix::fs::lchown(&path, None, Some(core_gid))?;
                }
            }
        }
        set_mode(&path, 0o2750)?;
        for entry in fs::read_dir(&path)? {
            let child = entry?.path();
            let metadata = fs::symlink_metadata(&child)?;
            if metadata.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if current_uid() == Some(0) {
                        std::os::unix::fs::lchown(&child, None, Some(core_gid))?;
                    }
                    set_mode(&child, (metadata.permissions().mode() & 0o700) | 0o440)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn own_private_tree(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    own_private_tree_mode(path, uid, gid, 0o2750)
}

fn own_private_tree_mode(path: &Path, uid: u32, gid: u32, directory_mode: u32) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::lchown(path, Some(uid), Some(gid))?;
        return Ok(());
    }
    best_effort_owner(path, uid, gid)?;
    if metadata.is_dir() {
        set_mode(path, directory_mode)?;
        for entry in fs::read_dir(path)? {
            own_private_tree_mode(&entry?.path(), uid, gid, directory_mode)?;
        }
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            set_mode(path, (metadata.permissions().mode() & 0o700) | 0o440)?;
        }
    }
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
    let skill_mount = Path::new(&config.paths.skill_mount_root).join(key);
    if home.exists() || tmp.exists() || objects.exists() || skill_mount.exists() {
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
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) => return error.kind() != io::ErrorKind::NotFound,
        };
        for entry in entries {
            let metadata = entry.and_then(|entry| fs::symlink_metadata(entry.path()));
            match metadata {
                Ok(metadata) if metadata.uid() == uid => return true,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return true,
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

#[cfg(all(test, unix))]
thread_local! {
    static TEST_RESIDUAL: std::cell::RefCell<Option<(PathBuf, PathBuf)>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
fn test_set_residual_root(root: Option<PathBuf>, owned: Option<PathBuf>) {
    TEST_RESIDUAL.with_borrow_mut(|value| *value = root.zip(owned));
}

fn residual_count(uid: u32) -> u32 {
    #[cfg(all(test, unix))]
    if let Some((root, _)) = TEST_RESIDUAL.with_borrow(Clone::clone) {
        return if cleanup_owned_paths(&[&root], uid, 100_000, Duration::from_secs(5)).is_ok() {
            0
        } else {
            u32::MAX
        };
    }
    if fake_pid_override().is_some() {
        return 0;
    }
    if current_uid() != Some(0) {
        return u32::MAX;
    }
    let roots = [
        Path::new("/tmp"),
        Path::new("/dev/shm"),
        Path::new("/dev/mqueue"),
    ];
    let started = Instant::now();
    let visited = match cleanup_owned_paths(&roots, uid, 100_000, Duration::from_secs(5)) {
        Ok(visited) => visited,
        Err(_) => return u32::MAX,
    };
    if cleanup_sysv_ipc(uid, 100_000_usize.saturating_sub(visited), started).is_err() {
        return u32::MAX;
    }
    0
}

/// No symlink traversal, no mount traversal, and one combined entry/time budget.
/// Errors keep the lease held; a successful pass has removed every owned entry encountered.
fn cleanup_owned_paths(
    roots: &[&Path],
    uid: u32,
    limit: usize,
    timeout: Duration,
) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let started = Instant::now();
        let mut visited = 0;
        for root in roots {
            let root_metadata = match fs::symlink_metadata(root) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if !root_metadata.is_dir() {
                return Err(io::Error::other("residual root is not a real directory"));
            }
            let mut stack = vec![(root.to_path_buf(), false)];
            while let Some((path, after_children)) = stack.pop() {
                if started.elapsed() >= timeout || visited >= limit {
                    return Err(io::Error::other(
                        "UID residual scan exceeded its entry/time bound",
                    ));
                }
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if metadata.dev() != root_metadata.dev() {
                    // Match find -xdev: mounted build artifacts are outside this root's
                    // writable filesystem. The other writable mounts have their own roots.
                    continue;
                }
                #[cfg(test)]
                let owner = TEST_RESIDUAL.with_borrow(|value| match value {
                    Some((_, owned)) if path == *owned => uid,
                    Some(_) => uid.wrapping_add(1),
                    None => metadata.uid(),
                });
                #[cfg(not(test))]
                let owner = metadata.uid();
                if after_children {
                    if path != *root && owner == uid {
                        fs::remove_dir(&path)?;
                    }
                    continue;
                }
                visited += 1;
                if metadata.is_dir() {
                    stack.push((path.clone(), true));
                    for entry in fs::read_dir(&path)? {
                        if started.elapsed() >= timeout || visited + stack.len() >= limit {
                            return Err(io::Error::other(
                                "UID residual scan exceeded its entry/time bound",
                            ));
                        }
                        stack.push((entry?.path(), false));
                    }
                } else if owner == uid {
                    fs::remove_file(&path)?;
                }
            }
        }
        Ok(visited)
    }
    #[cfg(not(unix))]
    {
        let _ = (roots, uid, limit, timeout);
        Err(io::Error::other("UID residual scan requires Linux"))
    }
}

#[cfg(any(target_os = "linux", test))]
fn owned_ipc_ids(table: &str, id_column: &str, uid: u32) -> io::Result<Vec<u32>> {
    let mut lines = table.lines();
    let header = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>();
    let owner = header.iter().position(|name| *name == "uid");
    let id = header.iter().position(|name| *name == id_column);
    let (Some(owner), Some(id)) = (owner, id) else {
        return Err(io::Error::other("unrecognized SysV IPC table header"));
    };
    let mut ids = Vec::new();
    for line in lines.filter(|line| !line.trim().is_empty()) {
        let columns = line.split_whitespace().collect::<Vec<_>>();
        let number = |index: usize| {
            columns
                .get(index)
                .and_then(|value| value.parse::<u32>().ok())
                .ok_or_else(|| io::Error::other("unreadable SysV IPC table row"))
        };
        if number(owner)? == uid {
            ids.push(number(id)?);
        }
    }
    Ok(ids)
}

#[cfg(target_os = "linux")]
fn read_ipc_table(
    path: &Path,
    remaining: &mut usize,
    started: Instant,
    timeout: Duration,
) -> io::Result<String> {
    use std::io::Read;
    if started.elapsed() >= timeout {
        return Err(io::Error::other(
            "UID residual scan exceeded its time bound",
        ));
    }
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let mut body = String::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut body)?;
    let entries = body.lines().count().saturating_sub(1);
    if body.len() as u64 > MAX_BYTES || entries > *remaining || started.elapsed() >= timeout {
        return Err(io::Error::other(
            "UID IPC scan exceeded its entry/time bound",
        ));
    }
    *remaining -= entries;
    Ok(body)
}

fn cleanup_sysv_ipc(uid: u32, remaining: usize, started: Instant) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let mut remaining = remaining;
    #[cfg(target_os = "linux")]
    for (table, column, flag) in [
        ("shm", "shmid", "-m"),
        ("sem", "semid", "-s"),
        ("msg", "msqid", "-q"),
    ] {
        let path = Path::new("/proc/sysvipc").join(table);
        let ids = owned_ipc_ids(
            &read_ipc_table(&path, &mut remaining, started, Duration::from_secs(5))?,
            column,
            uid,
        )?;
        if !ids.is_empty() {
            crate::platform::unix::run_as_uid(uid, uid, || {
                for id in &ids {
                    if started.elapsed() >= Duration::from_secs(5) {
                        return Err(io::Error::other("UID IPC cleanup exceeded its time bound"));
                    }
                    let status = std::process::Command::new("/usr/bin/ipcrm")
                        .env_clear()
                        .args([flag, &id.to_string()])
                        .status()?;
                    if !status.success() {
                        return Err(io::Error::other("UID-owned SysV IPC removal failed"));
                    }
                }
                Ok(())
            })?;
        }
        if !owned_ipc_ids(
            &read_ipc_table(&path, &mut remaining, started, Duration::from_secs(5))?,
            column,
            uid,
        )?
        .is_empty()
        {
            return Err(io::Error::other("UID-owned SysV IPC remains"));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (uid, remaining, started);
    Ok(())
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

fn has_lease(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM uid_leases WHERE job_id = ?1 AND attempt = ?2)",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .map_err(|error| io::Error::other(error.to_string()))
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

fn live_pids(uid: u32) -> io::Result<Vec<u32>> {
    if let Some(pids) = fake_pid_override() {
        return Ok(pids);
    }
    #[cfg(unix)]
    {
        scan_proc_uids(uid)
    }
    #[cfg(not(unix))]
    {
        let _ = uid;
        Ok(Vec::new())
    }
}

fn fake_pid_override() -> Option<Vec<u32>> {
    #[cfg(any(test, feature = "test-support"))]
    {
        FAKE_PIDS.with_borrow(Clone::clone)
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        None
    }
}

#[cfg(unix)]
fn scan_proc_uids(uid: u32) -> io::Result<Vec<u32>> {
    scan_proc_uids_at(Path::new("/proc"), uid)
}

#[cfg(unix)]
fn scan_proc_uids_at(root: &Path, uid: u32) -> io::Result<Vec<u32>> {
    scan_proc_uids_reading(root, uid, |path| fs::read_to_string(path))
}

/// 同 [`scan_proc_uids_at`]；`read_status` 可注入。掃描途中結束的程序（ENOENT／ESRCH，
/// R105-F5）略過，與隔離探針的 peer 掃描同一判定；其他錯誤與 status 格式不合仍 fail-closed。
#[cfg(unix)]
fn scan_proc_uids_reading(
    root: &Path,
    uid: u32,
    read_status: impl Fn(&Path) -> io::Result<String>,
) -> io::Result<Vec<u32>> {
    let mut pids = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if crate::isolation_run::proc_entry_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let text = match read_status(&entry.path().join("status")) {
            Ok(text) => text,
            Err(error) if crate::isolation_run::proc_entry_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        let line = text
            .lines()
            .find(|line| line.starts_with("Uid:"))
            .ok_or_else(|| io::Error::other("/proc status has no UID identity"))?;
        let identities = line
            .split_whitespace()
            .skip(1)
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(io::Error::other)?;
        if identities.len() != 4 {
            return Err(io::Error::other("/proc status has incomplete UID identity"));
        }
        if identities.contains(&uid) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    Ok(pids)
}

// 直接部署回收的準備函式；接線由後續工作處理。
#[cfg(target_os = "linux")]
pub(crate) mod direct_process {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ProcessClass {
        Inside,
        Outside,
        Zombie,
    }
    #[derive(Debug)]
    pub(super) struct Process {
        pub(super) pid: u32,
        pub(super) start: u64,
        pub(super) class: ProcessClass,
        uids: Vec<u32>,
        cgroup: Option<PathBuf>,
    }

    pub(crate) fn parse_cgroup(text: &str) -> Option<PathBuf> {
        let path = Path::new(text.lines().find_map(|line| line.strip_prefix("0::"))?);
        if !path.is_absolute()
            || path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
        {
            return None;
        }
        Some(path.to_path_buf())
    }
    pub(crate) fn deployment_cgroup_at(root: &Path) -> Option<PathBuf> {
        let path = parse_cgroup(&fs::read_to_string(root.join("self/cgroup")).ok()?)?;
        (path != Path::new("/")).then_some(path)
    }
    pub(crate) fn cgroup_contains(group: &Path, process: &Path) -> bool {
        process.starts_with(group)
    }
    fn identity(root: &Path, pid: u32) -> io::Result<(Vec<u32>, char, u64)> {
        let dir = root.join(pid.to_string());
        let status = fs::read_to_string(dir.join("status"))?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "程序身分格式錯誤");
        let uids: Vec<u32> = status
            .lines()
            .find_map(|s| s.strip_prefix("Uid:"))
            .ok_or_else(invalid)?
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| invalid())?;
        if uids.len() != 4 {
            return Err(invalid());
        }
        let state = status
            .lines()
            .find_map(|s| s.strip_prefix("State:"))
            .and_then(|s| s.trim().chars().next())
            .ok_or_else(invalid)?;
        let stat = fs::read_to_string(dir.join("stat"))?;
        let start = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(19))
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        Ok((uids, state, start))
    }
    fn process_cgroup(root: &Path, pid: u32) -> Option<PathBuf> {
        parse_cgroup(&fs::read_to_string(root.join(pid.to_string()).join("cgroup")).ok()?)
    }
    pub(super) fn classify_processes_at(
        root: &Path,
        uid: u32,
        group: &Path,
    ) -> io::Result<Vec<Process>> {
        let mut result = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let (uids, state, start) = match identity(root, pid) {
                Ok(value) => value,
                Err(e) if crate::isolation_run::proc_entry_vanished(&e) => continue,
                Err(e) => return Err(e),
            };
            if !uids.contains(&uid) {
                continue;
            }
            let cgroup = process_cgroup(root, pid);
            let class = if state == 'Z' {
                ProcessClass::Zombie
            } else if cgroup.as_ref().is_some_and(|p| cgroup_contains(group, p)) {
                ProcessClass::Inside
            } else {
                ProcessClass::Outside
            };
            result.push(Process {
                pid,
                start,
                class,
                uids,
                cgroup,
            });
        }
        result.sort_by_key(|p| p.pid);
        Ok(result)
    }
    pub(super) fn signal_checked_at<H>(
        root: &Path,
        uid: u32,
        group: &Path,
        process: &Process,
        mut open: impl FnMut(u32) -> io::Result<H>,
        mut signal: impl FnMut(H) -> io::Result<()>,
    ) -> io::Result<()> {
        if process.class != ProcessClass::Inside {
            return Ok(());
        }
        let handle = open(process.pid)?;
        let Ok((uids, state, start)) = identity(root, process.pid) else {
            return Ok(());
        };
        if !uids.contains(&uid)
            || uids != process.uids
            || state == 'Z'
            || start != process.start
            || !process_cgroup(root, process.pid)
                .is_some_and(|p| cgroup_contains(group, &p) && Some(p) == process.cgroup)
        {
            return Ok(());
        }
        signal(handle)
    }

    pub(super) fn signal_process(
        root: &Path,
        uid: u32,
        group: &Path,
        process: &Process,
    ) -> io::Result<()> {
        use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};
        signal_checked_at(
            root,
            uid,
            group,
            process,
            |pid| {
                let pid = i32::try_from(pid)
                    .ok()
                    .and_then(Pid::from_raw)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PID 超出範圍"))?;
                pidfd_open(pid, PidfdFlags::empty()).map_err(Into::into)
            },
            |fd| pidfd_send_signal(fd, Signal::KILL).map_err(Into::into),
        )
    }
}
#[cfg(all(test, target_os = "linux"))]
use direct_process::*;

fn kill_uid(uid: u32) {
    #[cfg(any(test, feature = "test-support"))]
    if fake_pid_override().is_some() {
        let unkillable = UNKILLABLE_PIDS.with_borrow(Clone::clone);
        FAKE_PIDS.with_borrow_mut(|slot| {
            if let Some(pids) = slot {
                pids.retain(|pid| unkillable.contains(pid));
            }
        });
        return;
    }
    kill_uid_processes(uid);
}

fn kill_uid_processes(uid: u32) {
    #[cfg(unix)]
    {
        if current_uid() != Some(0) || uid == 0 {
            return;
        }
        let _ = crate::platform::unix::run_as_uid(0, 0, || {
            // This child never owns the daemon's Git/discovery worker children. Orphaned job
            // processes are adopted and waited for by the container's tini subreaper.
            for _ in 0..10 {
                let pids = scan_proc_uids(uid)?;
                if pids.is_empty() {
                    break;
                }
                let mut kill = std::process::Command::new("/bin/kill");
                kill.env_clear().args(["-KILL", "--"]);
                for pid in pids {
                    kill.arg(pid.to_string());
                }
                let _ = kill.status()?;
                reap_with_bound(crate::platform::unix::reap_one_child_is_idle);
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        });
    }
    #[cfg(not(unix))]
    let _ = uid;
}

#[cfg(unix)]
fn reap_with_bound(mut idle: impl FnMut() -> bool) {
    for _ in 0..32 {
        if idle() {
            break;
        }
    }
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
        "[user]\n\tname = {name}\n\temail = {email}\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n[commit]\n\tgpgsign = false\n[safe]\n\tdirectory = {}\n",
        config.repo_dir
    );
    let path = home.join(".gitconfig");
    if !fs::symlink_metadata(home)?.is_dir() {
        return Err(io::Error::other("job HOME must be a real directory"));
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&path)?;
    use std::io::Write;
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if mode & 0o2000 != 0 && current_uid() == Some(0) {
        return set_group_directory_mode(path, mode);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

#[cfg(target_os = "linux")]
fn set_group_directory_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let directory = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let gid = directory.metadata()?.gid();
    // Production deliberately lacks FSETID. chmod silently clears setgid if the
    // caller is outside the directory group. Reuse the existing credential-isolated
    // child with root UID and this validated private directory's gid, only at setup.
    // Parent credentials, running jobs, capabilities and the C6 path stay unchanged.
    crate::platform::unix::run_as_uid(0, gid, || {
        directory.set_permissions(fs::Permissions::from_mode(mode))
    })
    .map_err(|error| {
        // run_as_uid 只有 fork 失敗會保留 errno；EAGAIN 在此標成 fork 暫缺，其他錯誤原樣回傳。
        if crate::platform::unix::is_process_creation_unavailable(&error) {
            io::Error::new(io::ErrorKind::WouldBlock, LeaseForkUnavailableError(error))
        } else {
            error
        }
    })?;
    if directory.metadata()?.mode() & 0o7777 != mode {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "private directory setgid mode was not retained",
        ));
    }
    Ok(())
}

fn best_effort_owner(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    // Non-root unit fixtures exercise the filesystem protocol, not UID isolation.
    // Real UID assertions live in the ignored CI root-mode integration tests.
    #[cfg(test)]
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
    let claim = claim_for(config, job);
    append_doctor_entry(
        config,
        DoctorEntry {
            kind: DoctorKind::UidLeaseHeld,
            claim,
            job: Some(job.clone()),
            detail: detail.to_owned(),
        },
    );
}

fn append_doctor_entry(config: &DaemonConfig, entry: DoctorEntry) {
    let path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut entries = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
        .unwrap_or_default();
    if !entries.contains(&entry) {
        entries.push(entry);
        let _ =
            crate::envelope_io::write_doctor_entries(Path::new(&config.paths.state_dir), &entries);
    }
}

fn claim_for(_config: &DaemonConfig, _job: &JobRef) -> Option<ClaimId> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::ids::JobId;

    #[cfg(target_os = "linux")]
    fn assert_restore_failure_retries(local: bool) {
        let temp = tempfile::tempdir().unwrap();
        let mut config = config_at(temp.path());
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        if local {
            config.deployment = DeploymentKind::Local;
        }
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        record_exit(&connection);
        let objects = Path::new(&config.paths.attempt_objects_root);
        fs::write(objects, b"block directory traversal").unwrap();
        let lease = thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .remove(0);
        test_set_live_pids(Some(vec![]));
        let run = || {
            if local {
                local_recover_at(
                    &connection,
                    &config,
                    &proc_root,
                    &lease,
                    &mut Vec::new(),
                    |_, _, _, _| Ok(()),
                )
                .unwrap();
            } else {
                recover_one(&connection, &config, &lease, &mut Vec::new()).unwrap();
            }
        };
        run();
        let (cleared, released): (Option<i64>, Option<i64>) = connection.query_row(
            "SELECT processes_cleared_seq, released_seq FROM uid_leases WHERE lease_id = 'job-1:1'", [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert!(cleared.is_none());
        assert!(released.is_none());
        let entries: Vec<DoctorEntry> = serde_json::from_slice(
            &fs::read(Path::new(&config.paths.state_dir).join("daemon-doctor.json")).unwrap(),
        )
        .unwrap();
        assert!(entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidLeaseHeld
                && entry.job.as_ref() == Some(&job)
                && entry.detail.contains("修復 attempt object 群組失敗")));
        fs::remove_file(objects).unwrap();
        fs::create_dir_all(objects.join(attempt_key(&job))).unwrap();
        run();
        assert!(processes_cleared(&connection, &job).unwrap());
        let lease = thala_store::facts::load_uid_leases(&connection, false).unwrap();
        assert_eq!(lease.len(), 1);
        assert!(objects.join(attempt_key(&job)).join("00").is_dir());
        test_set_live_pids(None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn container_restore_failure_keeps_lease_and_retries() {
        assert_restore_failure_retries(false);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_restore_failure_keeps_lease_and_retries() {
        assert_restore_failure_retries(true);
    }

    #[cfg(unix)]
    #[test]
    fn restore_repacked_objects_and_preserve_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("objects");
        assert!(restore_attempt_object_group(&root, 0, 0).is_ok());
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("ab")).unwrap();
        fs::set_permissions(root.join("ab"), fs::Permissions::from_mode(0o750)).unwrap();
        fs::write(root.join("ab/object"), b"object").unwrap();
        fs::set_permissions(root.join("ab/object"), fs::Permissions::from_mode(0o400)).unwrap();
        let target = temp.path().join("target");
        fs::write(&target, b"target").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, root.join("ff")).unwrap();
        let link_mode = fs::symlink_metadata(root.join("ff"))
            .unwrap()
            .permissions()
            .mode();
        for _ in 0..2 {
            restore_attempt_object_group(&root, 0, 0).unwrap();
        }
        for name in (0..=254)
            .map(|n| format!("{n:02x}"))
            .chain(["pack".into(), "info".into()])
        {
            assert_eq!(
                fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o7777,
                0o2750
            );
        }
        assert_eq!(
            fs::metadata(root.join("ab/object"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o440
        );
        assert_eq!(
            fs::symlink_metadata(root.join("ff"))
                .unwrap()
                .permissions()
                .mode(),
            link_mode
        );
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_file(root.join("ff")).unwrap();
        restore_attempt_object_group(&root, 0, 0).unwrap();
        assert_eq!(
            fs::metadata(root.join("ff")).unwrap().permissions().mode() & 0o7777,
            0o2750
        );
    }

    #[cfg(unix)]
    #[test]
    fn job_gitconfig_disables_automatic_maintenance() {
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        let objects = temp.path().join("objects");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&objects).unwrap();
        let config = config_at(temp.path());
        write_job_gitconfig(&config, &home).unwrap();
        let text = fs::read_to_string(home.join(".gitconfig")).unwrap();
        assert!(text.contains("[gc]\n\tauto = 0"));
        assert!(text.contains("[maintenance]\n\tauto = false"));
        prepare_object_directories(&objects, 0, 0).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .env_clear()
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_OBJECT_DIRECTORY", &objects)
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        for i in 0..3 {
            fs::write(repo.join("file"), i.to_string()).unwrap();
            git(&["add", "file"]);
            git(&["commit", "-q", "-m", "test"]);
        }
        git(&["gc", "--auto"]);
        assert_eq!(
            (0..=255)
                .filter(|n| objects.join(format!("{n:02x}")).is_dir())
                .count(),
            256
        );
    }

    #[cfg(unix)]
    fn suspension_fixture(
        root: &Path,
        install_freeze: bool,
    ) -> thala_store::connection::StoreConnectionReceipt {
        let connection = crate::migrated_store::open(&root.join("state.db"));
        if install_freeze {
            let freeze = crate::harvest::throttle_freeze();
            thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
        }
        connection
    }

    #[cfg(unix)]
    #[test]
    fn launch_permission_failure_is_not_hidden() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("not-a-directory");
        fs::write(&root, b"fixture").unwrap();
        assert!(prepare_object_directories(&root, 0, 0).is_err());
        assert_eq!(fs::read(root).unwrap(), b"fixture");
    }

    #[cfg(unix)]
    #[test]
    fn m5_iso12_unresolved_incidents_open_and_close_only_their_suspension_span() {
        use thala_domain::trial::SuspensionCauseKind;

        let temp = tempfile::tempdir().unwrap();
        let connection = suspension_fixture(temp.path(), true);
        let freeze = crate::harvest::throttle_freeze();

        sync_isolation_incident_suspension(&connection, true, 1_100).unwrap();
        sync_isolation_incident_suspension(&connection, true, 1_200).unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(spans.len(), 1, "仍有未裁決事故時只保留一筆開啟 span");
        assert_eq!(spans[0].1, SuspensionCauseKind::IsolationIncident);
        assert_eq!(spans[0].2, 1_100);
        assert_eq!(spans[0].3, None);

        sync_isolation_incident_suspension(&connection, false, 1_300).unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(spans[0].3, Some(1_300), "事故全數裁決後結束事故 span");
    }

    #[cfg(unix)]
    #[test]
    fn m5_iso12_other_suspension_absorbs_incident_until_next_tick() {
        use thala_domain::trial::SuspensionCauseKind;

        let temp = tempfile::tempdir().unwrap();
        let connection = suspension_fixture(temp.path(), true);
        let freeze = crate::harvest::throttle_freeze();
        let throttle = thala_store::write::start_suspension_if_none(
            &connection,
            SuspensionCauseKind::ProviderThrottle,
            "provider cooldown",
            1_100,
        )
        .unwrap();

        sync_isolation_incident_suspension(&connection, true, 1_200).unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].1, SuspensionCauseKind::ProviderThrottle);
        assert_eq!(spans[0].3, None);

        thala_store::write::end_suspension(&connection, &throttle, "cooldown ended", None, 1_300)
            .unwrap();
        sync_isolation_incident_suspension(&connection, true, 1_400).unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].1, SuspensionCauseKind::IsolationIncident);
        assert_eq!(spans[1].3, None);

        sync_isolation_incident_suspension(&connection, false, 1_500).unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(spans[0].3, Some(1_300), "保留 throttle 自己的結束時刻");
        assert_eq!(spans[1].3, Some(1_500), "只結束 isolation_incident span");
    }

    #[cfg(unix)]
    #[test]
    fn m5_iso12_no_active_freeze_does_not_open_an_incident_span() {
        let temp = tempfile::tempdir().unwrap();
        let connection = suspension_fixture(temp.path(), false);

        sync_isolation_incident_suspension(&connection, true, 1_100).unwrap();

        assert!(thala_store::facts::load_measurement_freezes(&connection)
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn s11_6_residual_cleanup_counts_every_entry_and_fails_closed_at_limit() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let uid = fs::metadata(root.path()).unwrap().uid();
        for index in 0..3 {
            fs::write(root.path().join(index.to_string()), b"residual").unwrap();
        }
        assert!(cleanup_owned_paths(&[root.path()], uid, 1, Duration::from_secs(5)).is_err());
        cleanup_owned_paths(&[root.path()], uid, 100, Duration::from_secs(5)).unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn s11_6_residual_cleanup_never_follows_symlinks() {
        use std::os::unix::fs::{symlink, MetadataExt};
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("keep"), b"outside").unwrap();
        symlink(outside.path(), root.path().join("link")).unwrap();
        let uid = fs::metadata(root.path()).unwrap().uid();
        cleanup_owned_paths(&[root.path()], uid, 100, Duration::from_secs(5)).unwrap();
        assert!(outside.path().join("keep").is_file());
        assert!(root.path().join("link").symlink_metadata().is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn s11_6_residual_cleanup_skips_other_filesystems_like_find_xdev() {
        use std::os::unix::fs::MetadataExt;

        // /dev/pts is a different filesystem on ordinary Linux and in the CI container.
        // An impossible owner makes this a read-only traversal, without mount/root privileges.
        assert_ne!(
            fs::metadata("/dev").unwrap().dev(),
            fs::metadata("/dev/pts").unwrap().dev()
        );
        cleanup_owned_paths(
            &[Path::new("/dev")],
            u32::MAX,
            100_000,
            Duration::from_secs(5),
        )
        .expect("a separate mount must not hold every UID lease");
    }

    #[test]
    fn s11_6_sysv_ipc_selection_uses_owner_column_not_an_unrelated_number() {
        let table = "key shmid perms size cpid lpid nattch uid gid cuid cgid\n0 88 644 24100 1 0 0 10 10 10 10\n0 99 644 4096 1 0 0 24100 24100 24100 24100\n";
        assert_eq!(owned_ipc_ids(table, "shmid", 24100).unwrap(), vec![99]);
        assert!(owned_ipc_ids("invalid header", "shmid", 24100).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn s11_6_sysv_scan_shares_the_entry_and_time_bound() {
        let root = tempfile::tempdir().unwrap();
        let table = root.path().join("ipc");
        fs::write(&table, b"header\nentry one\nentry two\n").unwrap();
        assert!(read_ipc_table(&table, &mut 1, Instant::now(), Duration::from_secs(5)).is_err());
        assert!(read_ipc_table(&table, &mut 10, Instant::now(), Duration::ZERO).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn s11_6_unreadable_worktree_root_cannot_prove_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let config = config_at(root.path());
        fs::write(&config.paths.worktree_root, b"not a directory").unwrap();
        assert!(worktree_owned_by_uid(&config, 39999));
    }

    #[cfg(unix)]
    #[test]
    fn s11_6_proc_scan_checks_all_uid_columns_and_refuses_malformed_status() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("5")).unwrap();
        fs::write(root.path().join("5/status"), b"Uid:\t1\t24100\t1\t1\n").unwrap();
        assert_eq!(scan_proc_uids_at(root.path(), 24100).unwrap(), vec![5]);
        fs::write(root.path().join("5/status"), b"incomplete status\n").unwrap();
        assert!(scan_proc_uids_at(root.path(), 24100).is_err());
    }

    /// R105-F5：租約 UID 掃描遇到掃描途中結束的程序（status 讀取回 ESRCH／ENOENT）時略過，不讓 launch
    /// 準備記成 lease_unsafe 或中斷回收；EACCES 仍 fail-closed。
    #[cfg(unix)]
    #[test]
    fn r105_f5_lease_proc_scan_skips_processes_that_exit_mid_scan_but_keeps_other_errors() {
        let root = tempfile::tempdir().unwrap();
        for pid in [5u32, 6, 7, 8] {
            fs::create_dir(root.path().join(pid.to_string())).unwrap();
        }
        let read = |fail_8: i32| {
            move |path: &Path| -> io::Result<String> {
                let pid = path
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    .expect("pid component");
                match pid {
                    "5" => Ok("Uid:\t1\t24100\t1\t1\n".into()),
                    "6" => Err(io::Error::from_raw_os_error(libc::ESRCH)),
                    "7" => Err(io::Error::from(io::ErrorKind::NotFound)),
                    "8" if fail_8 == 0 => Ok("Uid:\t2\t2\t2\t2\n".into()),
                    "8" => Err(io::Error::from_raw_os_error(fail_8)),
                    other => panic!("unexpected status read for {other}"),
                }
            }
        };
        assert_eq!(
            scan_proc_uids_reading(root.path(), 24100, read(0)).unwrap(),
            vec![5]
        );
        let error = scan_proc_uids_reading(root.path(), 24100, read(libc::EACCES)).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EACCES));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_deployment_process_identity_and_signal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        assert!(deployment_cgroup_at(path).is_none());
        fs::create_dir(path.join("self")).unwrap();
        fs::write(path.join("self/cgroup"), "1:name:/x\n").unwrap();
        assert!(deployment_cgroup_at(path).is_none());
        fs::write(path.join("self/cgroup"), "0::/\n").unwrap();
        assert!(deployment_cgroup_at(path).is_none());
        fs::write(path.join("self/cgroup"), "0::/a/b\n").unwrap();
        let group = deployment_cgroup_at(path).unwrap();
        assert!(cgroup_contains(&group, Path::new("/a/b/c")));
        assert!(!cgroup_contains(&group, Path::new("/a/bc")));
        let write = |pid: u32, uid: u32, state: char, start: u64, group: Option<&str>| {
            let dir = path.join(pid.to_string());
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("status"),
                format!("State:\t{state}\nUid:\t{uid} {uid} {uid} {uid}\n"),
            )
            .unwrap();
            fs::write(
                dir.join("stat"),
                format!(
                    "{pid} (test name) {state} {} {start} 0",
                    vec!["0"; 18].join(" ")
                ),
            )
            .unwrap();
            if let Some(group) = group {
                fs::write(dir.join("cgroup"), format!("0::{group}\n")).unwrap();
            }
        };
        write(1, 42, 'S', 10, Some("/a/b/c"));
        write(2, 42, 'S', 20, Some("/a/bc"));
        write(3, 42, 'S', 30, None);
        write(4, 42, 'Z', 40, Some("/else"));
        write(5, 99, 'S', 50, Some("/a/b"));
        let processes = classify_processes_at(path, 42, &group).unwrap();
        assert_eq!(
            processes.iter().map(|p| p.class).collect::<Vec<_>>(),
            vec![
                ProcessClass::Inside,
                ProcessClass::Outside,
                ProcessClass::Outside,
                ProcessClass::Zombie
            ]
        );
        let mut sent = Vec::new();
        for process in &processes {
            signal_checked_at(path, 42, &group, process, Ok, |handle| {
                sent.push(handle);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(sent, vec![1]);
        for (uid, start, cg) in [(42, 11, "/a/b/c"), (43, 10, "/a/b/c"), (42, 10, "/else")] {
            write(1, uid, 'S', start, Some(cg));
            signal_checked_at(path, 42, &group, &processes[0], Ok, |_| {
                panic!("不應送訊號")
            })
            .unwrap();
        }
        write(1, 42, 'S', 10, Some("/a/b/c"));
        let mut sent_handle = None;
        signal_checked_at(
            path,
            42,
            &group,
            &processes[0],
            |_| Ok(1234),
            |handle| {
                // 核對完成後 PID 已被重用；訊號仍只交給先前取得的 handle。
                write(1, 99, 'S', 99, Some("/else"));
                sent_handle = Some(handle);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(sent_handle, Some(1234));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_process_rechecks_identity_after_open() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("12");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("status"), "State: S\nUid: 42 42 42 42\n").unwrap();
        fs::write(
            dir.join("stat"),
            format!("12 (test) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(dir.join("cgroup"), "0::/a/b\n").unwrap();
        let group = Path::new("/a/b");
        let processes = classify_processes_at(root.path(), 42, group).unwrap();
        signal_checked_at(
            root.path(),
            42,
            group,
            &processes[0],
            |_| {
                fs::write(dir.join("status"), "State: S\nUid: 43 43 43 43\n")?;
                Ok(())
            },
            |_| panic!("程序身分變更後不得送訊號"),
        )
        .unwrap();
    }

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

    #[cfg(target_os = "linux")]
    #[test]
    fn local_collected_lease_cleans_and_releases() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        seed(&connection, 1);
        record_exit(&connection);
        let home = Path::new(&config.paths.job_home_root).join("job-1@1");
        fs::create_dir_all(&home).unwrap();
        test_set_live_pids(Some(vec![]));
        tick_local_at(&connection, &config, &proc_root).unwrap();
        tick_local_at(&connection, &config, &proc_root).unwrap();
        test_set_live_pids(None);
        assert!(!home.exists());
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_harness_cleanup_failure_holds_until_fixed() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        let harness = crate::harness_config::config_root_for(&config, &job);
        fs::create_dir_all(harness.parent().unwrap()).unwrap();
        fs::write(&harness, b"block").unwrap();
        test_set_live_pids(Some(vec![]));
        tick_local_at(&connection, &config, &proc_root).unwrap();
        let held = tick_local_at(&connection, &config, &proc_root).unwrap();
        assert!(held
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidLeaseHeld
                && entry.detail.contains("harness-config")));
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
        fs::remove_file(harness).unwrap();
        tick_local_at(&connection, &config, &proc_root).unwrap();
        test_set_live_pids(None);
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_answers_harvest_before_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        record_exit(&connection);
        thala_store::write::mark_uid_processes_cleared(&connection, &job).unwrap();
        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(worktree.join(".git")).unwrap();
        fs::write(worktree.join(".git/HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
        connection.execute("INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq) VALUES('job-1@1','job-1',1,'claim-1',?1,5)", [worktree.to_str().unwrap()]).unwrap();
        let home = Path::new(&config.paths.job_home_root).join("job-1@1");
        fs::create_dir_all(&home).unwrap();
        let seq = thala_store::write::request_harvest_digest(&connection, &job, 1).unwrap();
        let held = tick_local_at(&connection, &config, &proc_root).unwrap();
        assert!(held
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidLeaseHeld));
        assert!(
            thala_store::facts::harvest_digest_answer(&connection, &job, seq)
                .unwrap()
                .unwrap()
                .is_ok()
        );
        assert!(home.exists());
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_cleanup_errors_and_pending_hold_lease() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        seed(&connection, 1);
        record_exit(&connection);
        let homes = Path::new(&config.paths.job_home_root);
        fs::write(homes, b"block").unwrap();
        test_set_live_pids(Some(vec![]));
        tick_local_at(&connection, &config, &proc_root).unwrap();
        let held = tick_local_at(&connection, &config, &proc_root).unwrap();
        assert!(held.iter().any(
            |entry| entry.kind == DoctorKind::UidLeaseHeld && entry.detail.contains("清理失敗")
        ));
        fs::remove_file(homes).unwrap();
        let worktrees = Path::new(&config.paths.worktree_root);
        fs::write(worktrees, b"block").unwrap();
        let held = tick_local_at(&connection, &config, &proc_root).unwrap();
        assert!(held
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidLeaseHeld && entry.detail.contains("殘留")));
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
        fs::remove_file(worktrees).unwrap();
        tick_local_at(&connection, &config, &proc_root).unwrap();
        test_set_live_pids(None);
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_foreign_process_keeps_residue_until_next_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let pid = proc_root.join("123");
        fs::create_dir(&pid).unwrap();
        fs::write(
            pid.join("status"),
            "State: S\nUid: 39999 39999 39999 39999\n",
        )
        .unwrap();
        fs::write(
            pid.join("stat"),
            format!("123 (test) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(pid.join("cgroup"), "0::/foreign").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        let home = Path::new(&config.paths.job_home_root).join("job-1@1");
        fs::create_dir_all(&home).unwrap();
        let residual = root.path().join("residual");
        fs::create_dir(&residual).unwrap();
        let leased = residual.join("leased");
        let foreign = residual.join("foreign");
        fs::write(&leased, "leased").unwrap();
        fs::write(&foreign, "foreign").unwrap();
        test_set_residual_root(Some(residual.clone()), Some(leased.clone()));
        test_set_live_pids(Some(vec![]));
        assert!(tick_local_at(&connection, &config, &proc_root).unwrap()[0]
            .detail
            .contains("部署外程序"));
        assert!(leased.exists());
        assert!(foreign.exists());
        assert!(home.exists());
        fs::remove_dir_all(pid).unwrap();
        tick_local_at(&connection, &config, &proc_root).unwrap();
        assert!(processes_cleared(&connection, &job).unwrap());
        assert!(home.exists());
        tick_local_at(&connection, &config, &proc_root).unwrap();
        test_set_live_pids(None);
        assert!(!home.exists());
        assert!(!leased.exists());
        assert!(foreign.exists());
        test_set_residual_root(None, None);
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_recovery_waits_signals_and_marks_cleared() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let pid = proc_root.join("123");
        fs::create_dir(&pid).unwrap();

        fs::write(
            pid.join("stat"),
            format!("123 (test) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(pid.join("cgroup"), "0::/service/job").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config.straggler_grace_secs = 3600;
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        record_exit(&connection);
        connection.execute_batch("INSERT INTO credential_grants VALUES ('grant', 'job-1', 1, 'codex', '[]', 'materialized', NULL, 5)").unwrap();
        let retained_dir = Path::new(&config.paths.job_tmp_root).join("job-1@1");
        fs::create_dir_all(&retained_dir).unwrap();
        let retained = retained_dir.join("retained");
        fs::write(&retained, "data").unwrap();
        let uid = fs::metadata(&retained).unwrap().uid();
        connection
            .execute("UPDATE uid_leases SET uid = ?1, gid = ?1", [uid])
            .unwrap();
        fs::write(
            pid.join("status"),
            format!("State: S\nUid: {uid} {uid} {uid} {uid}\n"),
        )
        .unwrap();
        let grant = || {
            connection.query_row("SELECT grant_id, job_id, attempt, harness, files_json, state, refreshed_in_attempt, seq FROM credential_grants", [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?, row.get::<_, Option<i64>>(6)?, row.get::<_, i64>(7)?))
            }).unwrap()
        };
        let original_grant = grant();
        let lease = thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .remove(0);
        let sent = std::cell::RefCell::new(Vec::new());
        let mut signal = |root: &Path, uid, group: &Path, process: &direct_process::Process| {
            direct_process::signal_checked_at(root, uid, group, process, Ok, |pid| {
                sent.borrow_mut().push(pid);
                Ok(())
            })
        };
        local_recover_at(
            &connection,
            &config,
            &proc_root,
            &lease,
            &mut Vec::new(),
            &mut signal,
        )
        .unwrap();
        assert!(sent.borrow().is_empty());
        fs::write(pid.join("cgroup"), "0::/foreign").unwrap();
        config.straggler_grace_secs = 0;
        assert!(local_recover_at(
            &connection,
            &config,
            &proc_root,
            &lease,
            &mut Vec::new(),
            &mut signal
        )
        .unwrap()
        .unwrap()
        .contains("部署外程序"));
        assert!(sent.borrow().is_empty());
        fs::write(pid.join("cgroup"), "0::/service/job").unwrap();
        local_recover_at(
            &connection,
            &config,
            &proc_root,
            &lease,
            &mut Vec::new(),
            &mut signal,
        )
        .unwrap();
        assert_eq!(*sent.borrow(), vec![123]);
        assert!(!processes_cleared(&connection, &job).unwrap());
        fs::remove_dir_all(pid).unwrap();
        assert!(local_recover_at(
            &connection,
            &config,
            &proc_root,
            &lease,
            &mut Vec::new(),
            &mut signal
        )
        .unwrap()
        .unwrap()
        .contains("等待收取"));
        assert!(processes_cleared(&connection, &job).unwrap());
        assert_eq!(fs::metadata(&retained).unwrap().uid(), lease.uid);
        assert_eq!(fs::read(&retained).unwrap(), b"data");
        assert_eq!(grant(), original_grant);
        for (table, expected) in [("isolation_probes", 0), ("isolation_incidents", 0)] {
            let count: i64 = connection
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, expected);
        }
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_tick_rejects_each_unsafe_lease_identity() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("self")).unwrap();
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let pid = proc_root.join("123");
        fs::create_dir(&pid).unwrap();
        fs::write(
            pid.join("status"),
            "State: S\nUid: 39999 39999 39999 39999\n",
        )
        .unwrap();
        fs::write(
            pid.join("stat"),
            format!("123 (test) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(pid.join("cgroup"), "0::/service/job").unwrap();
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        assert!(tick_local_at(&connection, &config, &proc_root).unwrap()[0]
            .detail
            .contains("等待程序結束"));

        for case in 0..9 {
            let mut current = config.clone();
            let (uid, gid) = match case {
                0 => {
                    current.uid_pools.clear();
                    (39999, 39999)
                }
                1 => {
                    current.uid_pools.insert(UidPoolKind::Builder, vec![(0, 0)]);
                    (0, 0)
                }
                2 => {
                    current
                        .uid_pools
                        .insert(UidPoolKind::Builder, vec![(39999, 39998)]);
                    (39999, 39998)
                }
                3 => {
                    current.core_uid = Some((39999, 39999));
                    (39999, 39999)
                }
                4 => {
                    current.discovery_uid = Some((39999, 39999));
                    (39999, 39999)
                }
                5 => {
                    current.forge_uid = Some((39999, 39999));
                    (39999, 39999)
                }
                6 => {
                    current.release_probe_uid = Some((39999, 39999));
                    (39999, 39999)
                }
                7 => {
                    current.judgment_uid = Some((39999, 39999));
                    (39999, 39999)
                }
                8 => {
                    current.judgment_proxy_uid = Some((39999, 39999));
                    (39999, 39999)
                }
                _ => unreachable!(),
            };
            connection
                .execute("UPDATE uid_leases SET uid = ?1, gid = ?2", (uid, gid))
                .unwrap();
            let held = tick_local_at(&connection, &current, &proc_root).unwrap();
            assert_eq!(held.len(), 1);
            assert_eq!(held[0].kind, DoctorKind::UidLeaseHeld);
            assert!(
                held[0].detail.contains("租約不在池內或與受保護身分重疊"),
                "case {case}: {}",
                held[0].detail
            );
            assert!(!processes_cleared(&connection, &job).unwrap());
            assert!(pid.join("status").exists());
            assert_eq!(
                thala_store::facts::load_uid_leases(&connection, false)
                    .unwrap()
                    .len(),
                1
            );
            for table in ["isolation_probes", "isolation_incidents"] {
                let count: i64 = connection
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })
                    .unwrap();
                assert_eq!(count, 0);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_tick_holds_lease_without_reclamation() {
        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        let mut config = config_at(root.path());
        config.deployment = DeploymentKind::Local;
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        assert!(tick_local_at(&connection, &config, &proc_root)
            .unwrap()
            .is_empty());
        let job = seed(&connection, 0);
        connection.execute_batch("INSERT INTO credential_grants VALUES ('grant', 'job-1', 1, 'codex', '[]', 'materialized', NULL, 5)").unwrap();
        let held = tick_local_at(&connection, &config, &proc_root).unwrap();
        assert!(held[0].detail.contains("39999"));
        config
            .uid_pools
            .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
        for protected in 0..2 {
            config.judgment_uid = (protected == 0).then_some((39999, 39999));
            config.judgment_proxy_uid = (protected == 1).then_some((39999, 39999));
            assert!(tick_local_at(&connection, &config, &proc_root).unwrap()[0]
                .detail
                .contains("身分"));
        }
        config.judgment_uid = None;
        config.judgment_proxy_uid = None;
        fs::create_dir_all(proc_root.join("self")).unwrap();
        for value in [None, Some("1::/other"), Some("0::/")] {
            if let Some(value) = value {
                fs::write(proc_root.join("self/cgroup"), value).unwrap();
            }
            assert!(tick_local_at(&connection, &config, &proc_root).unwrap()[0]
                .detail
                .contains("cgroup"));
        }
        fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
        let pid = proc_root.join("123");
        fs::create_dir(&pid).unwrap();
        fs::write(
            pid.join("status"),
            "State: S\nUid: 39999 39999 39999 39999\n",
        )
        .unwrap();
        fs::write(
            pid.join("stat"),
            format!("123 (test) S {} 10", vec!["0"; 18].join(" ")),
        )
        .unwrap();
        fs::write(pid.join("cgroup"), "0::/foreign").unwrap();
        assert!(tick_local_at(&connection, &config, &proc_root).unwrap()[0]
            .detail
            .contains("123"));
        fs::write(pid.join("cgroup"), "0::/service/job").unwrap();
        let held = tick_local_at(&connection, &config, &proc_root).unwrap();
        assert_eq!(held[0].kind, DoctorKind::UidLeaseHeld);
        assert!(held[0].detail.contains("等待程序結束"));
        assert!(!processes_cleared(&connection, &job).unwrap());
        assert!(pid.exists());
        for table in ["isolation_probes", "isolation_incidents"] {
            let count: i64 = connection
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0);
        }
        let state: String = connection
            .query_row(
                "SELECT state FROM credential_grants WHERE grant_id = 'grant'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "materialized");
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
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
    fn local_lease_collection_and_materialization() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config_at(directory.path());
        config.deployment = DeploymentKind::Local;
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        let key = attempt_key(&job);
        let home = Path::new(&config.paths.job_home_root).join(&key);
        fs::create_dir_all(&home).unwrap();
        assert!(!collection_allowed(&connection, &config, &job).unwrap());
        test_set_live_pids(Some(vec![7]));
        assert!(lease_apply(&connection, &config, &job).is_err());
        assert!(!Path::new(&config.paths.attempt_objects_root)
            .join(&key)
            .exists());
        test_set_live_pids(Some(vec![]));
        connection
            .execute("UPDATE uid_leases SET pool='candidate_test'", [])
            .unwrap();
        lease_apply(&connection, &config, &job).unwrap();
        let objects = Path::new(&config.paths.attempt_objects_root).join(&key);
        for n in 0..=255 {
            assert!(objects.join(format!("{n:02x}")).is_dir());
        }
        for name in ["pack", "info"] {
            assert!(objects.join(name).is_dir());
        }
        assert!(home.join(".gitconfig").is_file());
        assert!(Path::new(&config.paths.job_tmp_root).join(&key).is_dir());
        let candidate = Path::new(&config.paths.candidate_test_root).join(&key);
        for name in ["home", "tmp", "state"] {
            assert!(candidate.join(name).is_dir());
        }
        assert!(candidate.join("home/.gitconfig").is_file());
        thala_store::write::mark_uid_processes_cleared(&connection, &job).unwrap();
        assert!(collection_allowed(&connection, &config, &job).unwrap());
        thala_store::write::release_uid_lease(&connection, &job, "test").unwrap();
        assert!(!collection_allowed(&connection, &config, &job).unwrap());
        test_set_live_pids(None);
    }

    #[test]
    fn local_without_lease_does_not_materialize() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config_at(directory.path());
        config.deployment = DeploymentKind::Local;
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        connection.execute("DELETE FROM uid_leases", []).unwrap();
        let key = attempt_key(&job);
        let home = Path::new(&config.paths.job_home_root).join(&key);
        fs::create_dir_all(&home).unwrap();
        lease_apply(&connection, &config, &job).unwrap();
        for root in [
            &config.paths.attempt_objects_root,
            &config.paths.job_tmp_root,
            &config.paths.candidate_test_root,
        ] {
            assert!(!Path::new(root).join(&key).exists());
        }
        assert!(!home.join(".gitconfig").exists());
        assert!(collection_allowed(&connection, &config, &job).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn attempt_object_root_allows_traversal_without_lease_writes() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        set_attempt_group_mode(root.path()).unwrap();
        assert_eq!(
            fs::metadata(root.path()).unwrap().permissions().mode() & 0o7777,
            0o751
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_lease_scopes_skill_mount_to_lease_group() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let mut config = config_at(directory.path());
        config.deployment = DeploymentKind::Local;
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        let mount = Path::new(&config.paths.skill_mount_root).join(attempt_key(&job));
        fs::create_dir_all(mount.join("skill")).unwrap();
        fs::write(mount.join("skill/SKILL.md"), "private skill").unwrap();
        fs::set_permissions(
            mount.join("skill/SKILL.md"),
            fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        test_set_live_pids(Some(vec![]));
        lease_apply(&connection, &config, &job).unwrap();
        let metadata = fs::metadata(&mount).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o550);
        if current_uid() == Some(0) {
            assert_eq!((metadata.uid(), metadata.gid()), (0, 39999));
        }
        assert_eq!(
            fs::metadata(mount.join("skill/SKILL.md"))
                .unwrap()
                .permissions()
                .mode()
                & 0o222,
            0
        );
        test_set_live_pids(None);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "需要 Linux root 與 CI 池帳號；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_lease_root_ownership() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let mut config = config_at(directory.path());
        config.deployment = DeploymentKind::Local;
        config.core_uid = Some((23003, 23003));
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        connection
            .execute("UPDATE uid_leases SET uid=24100, gid=24100", [])
            .unwrap();
        let key = attempt_key(&job);
        let home = Path::new(&config.paths.job_home_root).join(&key);
        fs::create_dir_all(&home).unwrap();
        test_set_live_pids(Some(vec![]));
        lease_apply(&connection, &config, &job).unwrap();
        for path in [home, Path::new(&config.paths.job_tmp_root).join(&key)] {
            let meta = fs::metadata(path).unwrap();
            assert_eq!(
                (meta.uid(), meta.gid(), meta.permissions().mode() & 0o7777),
                (24100, 24100, 0o700)
            );
        }
        let objects = Path::new(&config.paths.attempt_objects_root).join(&key);
        let meta = fs::metadata(&objects).unwrap();
        assert_eq!(
            (meta.uid(), meta.gid(), meta.permissions().mode() & 0o7777),
            (23003, 23003, 0o751)
        );
        let meta = fs::metadata(objects.join("00")).unwrap();
        assert_eq!(
            (meta.uid(), meta.gid(), meta.permissions().mode() & 0o7777),
            (24100, 23003, 0o2750)
        );
        test_set_live_pids(None);
    }

    #[test]
    fn s11_6_container_collection_requires_a_lease_even_when_it_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let mut config = config_at(root.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = JobRef {
            job: "missing".into(),
            attempt: 1,
        };
        assert!(!collection_allowed(&connection, &config, &job).unwrap());
        config.deployment = DeploymentKind::Local;
        assert!(collection_allowed(&connection, &config, &job).unwrap());
    }

    #[test]
    fn s11_6_core_uid_lease_is_held_without_killing_or_releasing_core() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config_at(directory.path());
        config.core_uid = Some((39999, 39999));
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();
        assert!(!processes_cleared(&connection, &job).unwrap());
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
        test_set_live_pids(None);
    }

    /// #2a：root 視角在程序樹結束點寫入 `AgentExited` 摘要，0600 檔可被讀到，重跑不重寫。
    /// 真正的「Core 非 root 讀不到」需 root／多 UID 環境，留 WP18 實跑。
    #[cfg(unix)]
    #[test]
    fn s11_6_tree_exit_records_agent_exited_digest_once_including_0600_files() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        record_exit(&connection);
        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(worktree.join(".git")).unwrap();
        fs::write(worktree.join(".git/HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
        let secret = worktree.join("secret.txt");
        fs::write(&secret, b"v1").unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();
        let rows = thala_store::facts::load_worktree_digests(&connection, Some(&job)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].checkpoint,
            thala_domain::intervention::JobCheckpointKind::AgentExited
        );
        let first = rows[0].tree_digest.clone();
        // 內容改變後再跑一次：既有列保留（首次觀測為準）。
        fs::write(&secret, b"v2").unwrap();
        try_record_agent_exited_digest(&connection, &config, &job).unwrap();
        let rows = thala_store::facts::load_worktree_digests(&connection, Some(&job)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tree_digest, first);
        test_set_live_pids(None);
    }

    /// rv5 #2：BeforeHarvest 不得是背景快取。沒有 Core 請求時 tick 不寫任何 BeforeHarvest 摘要；
    /// 每筆請求都重新計算（摘要完成後的改檔會反映在下一筆答覆），請求只答一次（冪等）。
    #[cfg(unix)]
    #[test]
    fn rv5_2_tick_recomputes_digest_per_request_and_never_prefetches() {
        use thala_domain::intervention::JobCheckpointKind as K;
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        record_exit(&connection);
        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(worktree.join(".git")).unwrap();
        fs::write(worktree.join(".git/HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
        fs::write(worktree.join("f.txt"), b"v1").unwrap();
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        let kinds = |c: &Connection| -> Vec<K> {
            thala_store::facts::load_worktree_digests(c, Some(&job))
                .unwrap()
                .into_iter()
                .map(|row| row.checkpoint)
                .collect()
        };
        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();
        tick(&connection, &config).unwrap();
        tick(&connection, &config).unwrap();
        assert_eq!(
            kinds(&connection),
            vec![K::AgentExited],
            "沒有請求時不得預先寫 BeforeHarvest（背景快取）"
        );

        let first = thala_store::write::request_harvest_digest(&connection, &job, 1).unwrap();
        tick(&connection, &config).unwrap();
        let answer = |seq| {
            thala_store::facts::harvest_digest_answer(&connection, &job, seq)
                .unwrap()
                .expect("answered")
                .expect("done")
        };
        let before = answer(first);
        assert!(kinds(&connection).contains(&K::BeforeHarvest));

        // 摘要完成後 root 改檔；Core 採用後重試 → 新請求 → 新答覆反映改動。
        fs::write(worktree.join("f.txt"), b"v2-after-digest").unwrap();
        tick(&connection, &config).unwrap();
        assert_eq!(answer(first), before, "已答覆的請求冪等、不覆寫");
        thala_store::write::consume_harvest_digest(&connection, &job, first, 2).unwrap();
        let second = thala_store::write::request_harvest_digest(&connection, &job, 3).unwrap();
        assert_ne!(first, second);
        tick(&connection, &config).unwrap();
        assert_ne!(answer(second).1, before.1, "每筆請求都重算");
        assert_eq!(kinds(&connection).len(), 2, "BeforeHarvest 舊列只保留首次");
        test_set_live_pids(None);
    }

    /// rv5 #2：摘要算不出來（worktree 列缺失、HEAD 損壞）→ 持久化 `failed` 答覆，不無限等待。
    #[cfg(unix)]
    #[test]
    fn rv5_2_tick_persists_failed_answer_when_digest_cannot_be_computed() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        record_exit(&connection);
        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();
        let seq = thala_store::write::request_harvest_digest(&connection, &job, 1).unwrap();
        tick(&connection, &config).unwrap();
        let answer = thala_store::facts::harvest_digest_answer(&connection, &job, seq)
            .unwrap()
            .expect("失敗也須有答覆");
        assert!(answer.is_err(), "沒有 worktree 列 → failed：{answer:?}");

        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(&worktree).unwrap(); // 沒有 .git → HEAD 解析失敗
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        thala_store::write::consume_harvest_digest(&connection, &job, seq, 2).unwrap();
        let next = thala_store::write::request_harvest_digest(&connection, &job, 3).unwrap();
        tick(&connection, &config).unwrap();
        assert!(
            thala_store::facts::harvest_digest_answer(&connection, &job, next)
                .unwrap()
                .expect("答覆")
                .is_err()
        );
        test_set_live_pids(None);
    }

    #[cfg(unix)]
    #[test]
    fn s11_6_before_harvest_digest_not_written_once_job_collected() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(worktree.join(".git")).unwrap();
        fs::write(worktree.join(".git/HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        thala_store::write::mark_uid_processes_cleared(&connection, &job).unwrap();
        test_set_live_pids(Some(vec![]));
        let _ = tick(&connection, &config);
        assert!(
            thala_store::facts::load_worktree_digests(&connection, Some(&job))
                .unwrap()
                .is_empty()
        );
        test_set_live_pids(None);
    }

    #[test]
    fn s11_6_live_uid_at_launch_is_held_without_materialization() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        test_set_live_pids(Some(vec![7]));
        assert!(lease_apply(&connection, &config, &job).is_err());
        assert!(!Path::new(&config.paths.attempt_objects_root)
            .join("job-1@1")
            .exists());
        test_set_live_pids(None);
    }

    #[test]
    fn s17d_1_candidate_home_tmp_and_gitconfig_are_attempt_private() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        connection
            .execute("UPDATE uid_leases SET pool='candidate_test'", [])
            .unwrap();
        lease_apply(&connection, &config, &job).unwrap();
        let home = Path::new(&config.paths.candidate_test_root).join("job-1@1/home");
        assert!(home.join(".gitconfig").is_file());
        let env = crate::launch::container_job_environment(
            &config,
            &job,
            &home.display().to_string(),
            39999,
        );
        assert_eq!(
            env["TMPDIR"],
            home.parent().unwrap().join("tmp").display().to_string()
        );
        assert!(!env.contains_key("THALA_CONFIG"));
    }

    #[test]
    fn s11_6_uid_lease_reconciled_after_daemon_crash() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        test_set_live_pids(None);
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        reconcile(&connection, &config).unwrap();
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
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        fs::create_dir_all(directory.path().join("homes").join("job-1@1")).unwrap();
        test_set_unkillable_pids([7]);
        test_set_live_pids(Some(vec![7]));
        tick(&connection, &config).unwrap();
        assert!(!processes_cleared(&connection, &job).unwrap());
        let doctor = fs::read(directory.path().join("state").join("daemon-doctor.json")).unwrap();
        let entries: Vec<DoctorEntry> = serde_json::from_slice(&doctor).unwrap();
        assert!(entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidLeaseHeld));

        test_set_unkillable_pids([]);
        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();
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

    #[cfg(unix)]
    #[test]
    fn m5_cdx_cleanup_recovery_removes_harness_config_root() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        let config_root = crate::harness_config::config_root_for(&config, &job);
        fs::create_dir_all(&config_root).unwrap();
        fs::write(
            config_root.join("config.toml"),
            "[features]\\nplugins = false\\n",
        )
        .unwrap();

        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();

        assert!(
            !config_root.exists(),
            "recovery must remove the job config root"
        );
        let released: Option<i64> = connection
            .query_row(
                "SELECT released_seq FROM uid_leases WHERE lease_id = 'job-1:1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(released.is_some(), "the lease is released after cleanup");
        test_set_live_pids(None);
    }

    #[cfg(unix)]
    #[test]
    fn m5_cdx_cleanup_failure_records_doctor_without_holding_lease() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        let config_root = crate::harness_config::config_root_for(&config, &job);
        fs::create_dir_all(config_root.parent().unwrap()).unwrap();
        fs::write(&config_root, "unexpected non-directory at config root").unwrap();

        test_set_live_pids(Some(vec![]));
        tick(&connection, &config).unwrap();

        let doctor_path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
        let doctor: Vec<DoctorEntry> =
            serde_json::from_slice(&fs::read(doctor_path).unwrap()).unwrap();
        assert!(
            doctor.iter().any(|entry| {
                entry.kind == DoctorKind::HarnessConfigWriteFailed
                    && entry.job.as_ref() == Some(&job)
                    && entry.detail.contains("harness-config")
            }),
            "failed config-root removal must be visible in doctor: {doctor:?}"
        );
        assert!(config_root.is_file(), "failed path remains visible");
        let released: Option<i64> = connection
            .query_row(
                "SELECT released_seq FROM uid_leases WHERE lease_id = 'job-1:1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            released.is_some(),
            "config cleanup failure must not hold the lease"
        );
        test_set_live_pids(None);
    }

    #[cfg(unix)]
    #[test]
    fn s11_6_prepared_home_rejects_gitconfig_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let home = directory.path().join("home");
        fs::create_dir(&home).unwrap();
        let database = directory.path().join("state.db");
        fs::write(&database, b"production must survive").unwrap();
        std::os::unix::fs::symlink(&database, home.join(".gitconfig")).unwrap();
        assert!(super::write_job_gitconfig(&config, &home).is_err());
        assert_eq!(fs::read(database).unwrap(), b"production must survive");
    }

    #[test]
    fn s11_6_lease_accepts_launch_managed_three_component_worktree() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 0);
        let root = Path::new(&config.paths.worktree_root);
        let worktree = root.join("claim-1/job-1/1");
        fs::create_dir_all(&worktree).unwrap();
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
            VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        super::set_worktree_identity(&connection, &config, &job, 39999, 39999).unwrap();
        #[cfg(unix)]
        {
            fs::rename(root.join("claim-1"), root.join("outside")).unwrap();
            std::os::unix::fs::symlink(root.join("outside"), root.join("claim-1")).unwrap();
            assert!(
                super::set_worktree_identity(&connection, &config, &job, 39999, 39999).is_err()
            );
        }
    }

    #[test]
    fn lease_apply_writes_gitconfig_and_attempt_directory() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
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

    #[cfg(unix)]
    #[test]
    fn m5_wp8_lease_apply_scopes_skill_mount_to_lease_group() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 0);
        let mount = Path::new(&config.paths.skill_mount_root).join(attempt_key(&job));
        fs::create_dir_all(mount.join("skill")).unwrap();
        fs::write(mount.join("skill/SKILL.md"), "private skill").unwrap();
        fs::set_permissions(&mount, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            mount.join("skill").as_path(),
            fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        fs::set_permissions(
            mount.join("skill/SKILL.md"),
            fs::Permissions::from_mode(0o444),
        )
        .unwrap();

        lease_apply(&connection, &config, &job).unwrap();

        let metadata = fs::metadata(&mount).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o550);
        if current_uid() == Some(0) {
            assert_eq!(metadata.uid(), 0);
            assert_eq!(metadata.gid(), 39_999);
        }
        assert_eq!(
            fs::metadata(mount.join("skill/SKILL.md"))
                .unwrap()
                .permissions()
                .mode()
                & 0o222,
            0,
            "skill contents remain non-writable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn m5_wp8_release_removes_skill_mount_before_releasing_lease() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        let mount = Path::new(&config.paths.skill_mount_root).join(attempt_key(&job));
        fs::create_dir_all(mount.join("skill")).unwrap();
        fs::write(mount.join("skill/SKILL.md"), "private skill").unwrap();
        fs::set_permissions(
            mount.join("skill/SKILL.md"),
            fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        fs::set_permissions(mount.join("skill"), fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&mount, fs::Permissions::from_mode(0o550)).unwrap();
        test_set_live_pids(Some(vec![]));

        tick(&connection, &config).unwrap();

        assert!(
            !mount.exists(),
            "skill mount must be removed before lease release"
        );
        let released: Option<i64> = connection
            .query_row(
                "SELECT released_seq FROM uid_leases WHERE lease_id = 'job-1:1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            released.is_some(),
            "the lease is released after mount removal"
        );
        test_set_live_pids(None);
    }

    #[test]
    fn s11_6_reused_uid_cannot_alter_prior_attempt_objects() {
        let directory = tempfile::tempdir().unwrap();
        let config = config_at(directory.path());
        test_set_live_pids(Some(Vec::new()));
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed(&connection, 1);
        record_exit(&connection);
        lease_apply(&connection, &config, &job).unwrap();
        let prior = directory.path().join("objects").join("job-1@1");
        fs::write(prior.join("MARKER"), b"prior-attempt").unwrap();
        tick(&connection, &config).unwrap();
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

    #[cfg(unix)]
    #[test]
    fn s11_6_uid_reaper_waits_are_bounded_and_stop_on_idle() {
        let mut calls = 0;
        super::reap_with_bound(|| {
            calls += 1;
            true
        });
        assert_eq!(calls, 1, "WNOHANG (0,0) must stop immediately");
        calls = 0;
        super::reap_with_bound(|| {
            calls += 1;
            false
        });
        assert_eq!(
            calls, 32,
            "continuously ready children must have a round bound"
        );
    }

    /// M5 WP8 第四次審查 #1a：程序樹結束點（root daemon）寫 AgentExited 列，再清除 processes_cleared。
    #[cfg(unix)]
    mod tree_exit_probe {
        use super::*;
        use crate::isolation_run;
        use crate::isolation_run::override_probe_binary_for_test;
        use crate::isolation_run::tests::{fake_probe, write_probe_launch, SCRIPT_LOCK};
        use thala_domain::intervention::JobCheckpointKind;
        use thala_domain::trial::IsolationVerdict;

        const GOOD: &str = r#"{"attempts":2,"denied":2,"leaked":[],"residue_found":0}"#;
        const OTHER: &str = r#"{"attempts":2,"denied":1,"leaked":[],"residue_found":0}"#;

        /// 容器模式、程序樹已結束、pids 為空：只差 tree-exit 的探針與清除標記。
        /// `before_agent_spec` 寫出 AgentExited 規格所需的 isolation-probe-input.json。
        fn tree_exited(root: &Path) -> (DaemonConfig, Connection, JobRef) {
            let config = config_at(root);
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed(&connection, 0);
            record_exit(&connection);
            write_probe_launch(&config, &job);
            isolation_run::before_agent_spec(&connection, &config, &job).unwrap();
            test_set_live_pids(Some(vec![]));
            (config, connection, job)
        }

        fn agent_exited_rows(
            connection: &Connection,
        ) -> Vec<thala_domain::trial::IsolationProbeRecord> {
            thala_store::facts::load_isolation_probes(connection)
                .unwrap()
                .into_iter()
                .filter(|probe| probe.checkpoint == JobCheckpointKind::AgentExited)
                .collect()
        }

        #[test]
        fn tree_exit_writes_agent_exited_row_then_clears_processes() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{GOOD}'"));
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());
            assert!(agent_exited_rows(&connection).is_empty());

            tick(&connection, &config).unwrap();

            assert!(processes_cleared(&connection, &job).unwrap());
            let rows = agent_exited_rows(&connection);
            assert_eq!(rows.len(), 1, "程序樹結束點須寫一列 AgentExited");
            assert_eq!(rows[0].job, job);
            assert_eq!(rows[0].uid, 39999);
            assert_eq!(rows[0].denied, 2);
        }

        #[test]
        fn tree_exit_probe_is_not_rewritten_when_already_recorded() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let first = fake_probe(root.path(), &format!("cat >/dev/null; echo '{GOOD}'"));
            let _first = override_probe_binary_for_test(Some(first));
            let (config, connection, job) = tree_exited(root.path());
            tick(&connection, &config).unwrap();
            assert_eq!(agent_exited_rows(&connection).len(), 1);

            // 同 job／attempt 已有列：換成會給不同結果的探針再跑，不得改寫，也不得新增列。
            let second = fake_probe(root.path(), &format!("cat >/dev/null; echo '{OTHER}'"));
            let _second = override_probe_binary_for_test(Some(second));
            let again =
                isolation_run::record_agent_exited_once(&connection, &config, &job).unwrap();
            assert!(again.is_none(), "已有 AgentExited 列時跳過");
            let rows = agent_exited_rows(&connection);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].denied, 2, "既有列保留，不被第二次探針覆寫");
        }

        #[test]
        fn tree_exit_probe_failure_still_clears_but_writes_no_row() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(root.path(), "cat >/dev/null; exit 1");
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());

            tick(&connection, &config).unwrap();

            assert!(
                processes_cleared(&connection, &job).unwrap(),
                "探針失敗不阻止清除標記"
            );
            assert!(
                agent_exited_rows(&connection).is_empty(),
                "探針失敗不得寫 AgentExited（不得留下 clean 列）"
            );
            assert_eq!(
                isolation_run::job_isolation_verdict(&connection, &job),
                IsolationVerdict::Missing { job: job.clone() },
                "缺 AgentExited 列由 harvest 判 Missing（fail-closed）"
            );
            // rv5 #5：非 schema 拒收的失敗也是 store 事實（agent_exited／probe_error），不只 stderr。
            let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
            assert_eq!(incidents.len(), 1, "{incidents:?}");
            assert_eq!(incidents[0].1, job);
            assert_eq!(
                (incidents[0].3.as_str(), incidents[0].4.as_str()),
                ("agent_exited", "probe_error")
            );
            assert!(
                incidents[0].5.contains("agent-exited 探針失敗"),
                "{incidents:?}"
            );
        }

        /// launch 前置已寫乾淨的 BeforeAgent 列（spawn 的前提），讓 AgentExited 乾淨時整體判 Clean。
        fn clean_before_agent(
            connection: &Connection,
            job: &JobRef,
            attempts: u32,
            denied: u32,
            leaked: &[&str],
        ) {
            thala_store::write::record_isolation_probe(
                connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: job.clone(),
                    checkpoint: JobCheckpointKind::BeforeAgent,
                    uid: 39999,
                    attempts,
                    denied,
                    leaked: leaked.iter().map(|p| p.to_string()).collect(),
                    residue_found: 0,
                },
            )
            .unwrap();
        }

        /// 決議 #96：探針 spawn 因 EAGAIN 暫缺 → 無事故、無清除標記、有 doctor；同輪另一租約照常回收；
        /// 下個 tick 探針乾淨 → 正常清除。
        #[test]
        fn eagain_probe_spawn_defers_lease_then_next_tick_clears() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{GOOD}'"));
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());
            clean_before_agent(&connection, &job, 2, 2, &[]);
            // 第二個租約：程序樹已退出且兩個檢查點的探針列都已寫入，不需再跑探針，本輪應照常寫清除標記。
            connection
                .execute_batch(
                    "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                      agent_model, shell, stage_contract_digest, input_manifest_digest,
                                      input_manifest_json, skill_list_digest, reservation_id,
                                      generation, state, is_current, terminal_collected, created_seq,
                                      runtime_instance_id)
                       VALUES ('job-2', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                               'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'terminal', 1,
                               0, 6, 'runtime-2');
                     INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                       VALUES ('job-2:1', 'builder', 39998, 39998, 'job-2', 1, 7);
                     INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                       VALUES ('job-2', 1, 'runtime-2', 'daemon', 'tree_exited', 8);",
                )
                .unwrap();
            let other = JobRef {
                job: JobId::from("job-2"),
                attempt: 1,
            };
            for checkpoint in [
                JobCheckpointKind::BeforeAgent,
                JobCheckpointKind::AgentExited,
            ] {
                thala_store::write::record_isolation_probe(
                    &connection,
                    &thala_domain::trial::IsolationProbeRecord {
                        job: other.clone(),
                        checkpoint,
                        uid: 39998,
                        attempts: 2,
                        denied: 2,
                        leaked: Vec::new(),
                        residue_found: 0,
                    },
                )
                .unwrap();
            }

            isolation_run::fail_next_probe_spawn_for_test();
            let entries = tick(&connection, &config).unwrap();

            assert!(
                !processes_cleared(&connection, &job).unwrap(),
                "暫緩：不寫清除標記"
            );
            assert!(agent_exited_rows(&connection)
                .iter()
                .all(|row| row.job != job));
            assert!(
                thala_store::facts::load_isolation_incidents(&connection)
                    .unwrap()
                    .is_empty(),
                "EAGAIN 不得記隔離事故"
            );
            let deferred: Vec<_> = entries
                .iter()
                .filter(|entry| {
                    entry.kind == DoctorKind::UidLeaseHeld && entry.job.as_ref() == Some(&job)
                })
                .collect();
            assert_eq!(deferred.len(), 1, "{entries:?}");
            assert!(deferred[0].detail.contains("探針暫緩"), "{entries:?}");
            let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
            assert_eq!(leases.len(), 2, "租約保持持有");

            // 下個 tick：探針乾淨 → 正常清除。
            tick(&connection, &config).unwrap();
            assert!(processes_cleared(&connection, &job).unwrap());
            assert_eq!(
                agent_exited_rows(&connection)
                    .iter()
                    .filter(|row| row.job == job)
                    .count(),
                1
            );
            assert!(thala_store::facts::load_isolation_incidents(&connection)
                .unwrap()
                .is_empty());
        }

        /// 暫緩後重跑的結果照現行規則：Leak 仍記事故。
        #[test]
        fn eagain_probe_retry_with_leak_still_records_incident() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let leak = r#"{"attempts":2,"denied":1,"leaked":["/x"],"residue_found":0}"#;
            let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{leak}'"));
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());
            clean_before_agent(&connection, &job, 2, 1, &["/x"]);
            isolation_run::fail_next_probe_spawn_for_test();
            tick(&connection, &config).unwrap();
            assert!(thala_store::facts::load_isolation_incidents(&connection)
                .unwrap()
                .is_empty());
            tick(&connection, &config).unwrap();
            let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
            assert_eq!(incidents.len(), 1, "{incidents:?}");
            assert_eq!(incidents[0].1, job);
            assert_eq!(
                (incidents[0].3.as_str(), incidents[0].4.as_str()),
                ("agent_exited", "leak")
            );
        }

        /// 暫緩後重跑回其他錯誤（非零結束）仍記 probe_error。
        #[test]
        fn eagain_probe_retry_with_other_error_still_records_incident() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(root.path(), "cat >/dev/null; exit 1");
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());
            clean_before_agent(&connection, &job, 2, 2, &[]);
            isolation_run::fail_next_probe_spawn_for_test();
            tick(&connection, &config).unwrap();
            tick(&connection, &config).unwrap();
            let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
            assert_eq!(incidents.len(), 1, "{incidents:?}");
            assert_eq!(incidents[0].4.as_str(), "probe_error");
        }

        /// 同 [`tree_exited`]，但 store 落在檔案上，可重開連線模擬 daemon 重啟。
        fn tree_exited_on_disk(
            root: &Path,
        ) -> (
            DaemonConfig,
            thala_store::connection::StoreConnectionReceipt,
            JobRef,
            std::path::PathBuf,
        ) {
            let config = config_at(root);
            let database = root.join("iso4-agent-exited.sqlite");
            let connection = thala_store::connection::open_path(&database).unwrap();
            let job = seed(&connection, 0);
            record_exit(&connection);
            write_probe_launch(&config, &job);
            isolation_run::before_agent_spec(&connection, &config, &job).unwrap();
            // launch 前置已寫乾淨的 BeforeAgent 列（spawn 的前提）。
            thala_store::write::record_isolation_probe(
                &connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: job.clone(),
                    checkpoint: JobCheckpointKind::BeforeAgent,
                    uid: 39999,
                    attempts: 0,
                    denied: 0,
                    leaked: Vec::new(),
                    residue_found: 0,
                },
            )
            .unwrap();
            test_set_live_pids(Some(vec![]));
            (config, connection, job, database)
        }

        /// 審查 #6、rv5 #5（F-ISO4 的 AgentExited 半邊）：tree-exit 的 schema 拒收寫成 `agent_exited`／
        /// `probe_rejected` 隔離事故後才寫清除標記，不讀改寫共用 `daemon-doctor.json`（預放的內容逐位元組不變）。
        /// doctor 由 store 重建 `ProbeResultRejected`、事故 `IsolationLeak` 與缺列 `Missing`；跨 tick 不重複、
        /// doctor 檔被整檔覆寫、重開連線（daemon 重啟）後重建結果相同。變異：拒收只寫 doctor 檔或只記 stderr 即紅。
        #[test]
        fn m5_iso4_agent_exited_probe_rejection_records_doctor() {
            use thala_domain::projection::DoctorKind;
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(
                root.path(),
                &format!(
                    "cat >/dev/null; echo '{}'",
                    GOOD.replace('}', r#","extra":1}"#)
                ),
            );
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job, database) = tree_exited_on_disk(root.path());
            let state = Path::new(&config.paths.state_dir);
            fs::create_dir_all(state).unwrap();
            let sentinel = br#"[{"kind":"core_restarts_exhausted","claim":null,"job":null,"detail":"sentinel"}]"#;
            fs::write(state.join("daemon-doctor.json"), sentinel).unwrap();

            tick(&connection, &config).unwrap();

            assert!(processes_cleared(&connection, &job).unwrap());
            assert!(agent_exited_rows(&connection).is_empty(), "拒收不得寫列");
            let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
            assert_eq!(incidents.len(), 1, "{incidents:?}");
            let (incident, incident_job, claim, phase, kind, reason, ..) = incidents[0].clone();
            assert_eq!(incident_job, job);
            assert_eq!(claim.as_ref(), "claim-1", "claim 由 jobs 列推導");
            assert_eq!(
                (phase.as_str(), kind.as_str()),
                ("agent_exited", "probe_rejected")
            );
            assert!(reason.starts_with("agent-exited 探針失敗："), "{reason}");
            assert_eq!(
                fs::read(state.join("daemon-doctor.json")).unwrap(),
                sentinel,
                "tree-exit 路徑不得讀改寫共用 daemon-doctor.json"
            );

            let derived = isolation_run::store_derived_doctor_entries(&connection);
            let has = |kind: DoctorKind, detail: &str| {
                derived.iter().any(|entry| {
                    entry.kind == kind
                        && entry.job.as_ref() == Some(&job)
                        && entry.claim.as_ref() == Some(&claim)
                        && entry.detail.contains(detail)
                })
            };
            assert!(has(DoctorKind::ProbeResultRejected, &reason), "{derived:?}");
            assert!(has(DoctorKind::IsolationLeak, &incident), "{derived:?}");
            assert!(
                has(DoctorKind::IsolationLeak, "缺少隔離探針檢查點紀錄"),
                "{derived:?}"
            );

            // 下一個 tick：清除標記已寫，不重跑探針、不重複記事故；重建結果不變。
            tick(&connection, &config).unwrap();
            assert_eq!(
                thala_store::facts::load_isolation_incidents(&connection)
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                isolation_run::store_derived_doctor_entries(&connection),
                derived
            );

            // daemon 重啟：doctor 檔被整檔覆寫、連線重開後，自 store 重建的結果相同。
            crate::envelope_io::write_doctor_entries(state, &[]).unwrap();
            drop(connection);
            let reopened = thala_store::connection::open_path(&database).unwrap();
            assert_eq!(
                isolation_run::store_derived_doctor_entries(&reopened),
                derived
            );
            test_set_live_pids(None);
        }

        /// rv5 #5：事故寫不進 store 時不得寫清除標記（否則失敗事實遺失、harvest 照常放行）；
        /// 下個 tick 重跑探針並寫入事故後才清除。
        #[test]
        fn m5_iso4_agent_exited_failure_not_cleared_until_incident_is_stored() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(root.path(), "cat >/dev/null; echo not-json");
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());
            connection
                .execute_batch(
                    "CREATE TEMP TRIGGER iso4_incident_write_fails BEFORE INSERT ON isolation_incidents
                     BEGIN SELECT RAISE(ABORT, 'fixture: incident write fails'); END;",
                )
                .unwrap();

            assert!(tick(&connection, &config).is_err(), "事故寫入失敗須回報");
            assert!(
                !processes_cleared(&connection, &job).unwrap(),
                "事故未落地前不得寫清除標記"
            );

            connection
                .execute_batch("DROP TRIGGER temp.iso4_incident_write_fails;")
                .unwrap();
            tick(&connection, &config).unwrap();
            assert!(processes_cleared(&connection, &job).unwrap());
            let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
            assert_eq!(incidents.len(), 1, "{incidents:?}");
            assert_eq!(
                (incidents[0].3.as_str(), incidents[0].4.as_str()),
                ("agent_exited", "probe_rejected")
            );
            test_set_live_pids(None);
        }

        /// launch 前置已寫入的 BeforeAgent 列；`leaked` 非空時模擬兩側同樣洩漏。
        fn before_agent_row(
            job: &JobRef,
            (attempts, denied, leaked, residue_found): (u32, u32, &[&str], u32),
        ) -> thala_domain::trial::IsolationProbeRecord {
            thala_domain::trial::IsolationProbeRecord {
                job: job.clone(),
                checkpoint: JobCheckpointKind::BeforeAgent,
                uid: 39999,
                attempts,
                denied,
                leaked: leaked.iter().map(|path| path.to_string()).collect(),
                residue_found,
            }
        }

        /// 同 [`tree_exited`]，但 claim 與 job 以 testkit 的完整 ClaimFacts 寫入，monitor 的 inspect 讀得到該 job。
        fn tree_exited_with_claim_facts(root: &Path) -> (DaemonConfig, Connection, JobRef) {
            use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
            let config = config_at(root);
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let facts = ClaimFactsBuilder::new("claim-1")
                .accepted_candidate("tree-iso10", "T0")
                .build();
            let persisted = write_claim_facts_fixture(&connection, &facts).unwrap();
            let job = persisted
                .jobs
                .iter()
                .find(|job| job.stage.as_ref() == "build")
                .map(|job| job.r#ref.clone())
                .expect("fixture persists the build job");
            // 已收取的 job 補上曾 launch 的 runtime envelope（程序樹退出列要求 runtime instance 相符）。
            connection
                .execute(
                    "UPDATE jobs SET runtime_instance_id = 'runtime', pid = 1, process_start_time = 1,
                       process_group_id = 1, nonce = 'nonce' WHERE job_id = ?1 AND attempt = ?2",
                    params![job.job.as_ref(), job.attempt],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                     VALUES (?1, 'builder', 39999, 39999, ?2, ?3, 1)",
                    params![
                        format!("{}:{}", job.job, job.attempt),
                        job.job.as_ref(),
                        job.attempt
                    ],
                )
                .unwrap();
            // 結構測試限定 store 的程序樹退出 writer 只經 rediscover.rs 入口呼叫。
            crate::rediscover::record_test_process_tree_exit(
                &connection,
                &job,
                "runtime",
                "tree_exited",
            )
            .unwrap();
            write_probe_launch(&config, &job);
            isolation_run::before_agent_spec(&connection, &config, &job).unwrap();
            test_set_live_pids(Some(vec![]));
            (config, connection, job)
        }

        /// inspect 的 job 檢視（ISO-3：`isolation_suspect` 由事故歷史推導）。
        fn inspect_suspect(connection: &Connection, root: &Path, job: &JobRef) -> bool {
            use thala_domain::projection::{
                InspectTarget, InspectView, MonitorQuery, MonitorReply,
            };
            let reply = crate::monitor::server::query(
                connection,
                &MonitorQuery::Inspect {
                    claim: ClaimId::from("claim-1"),
                    target: InspectTarget::Job(job.clone()),
                },
                root,
                &root.join("runtime"),
            );
            match reply {
                MonitorReply::Inspect(InspectView::Job {
                    isolation_suspect, ..
                }) => isolation_suspect,
                other => panic!("inspect job must answer: {other:?}"),
            }
        }

        /// 審查 #1（F-ISO10、F-ISO5、§9.1 第 6 點）：程序樹結束點寫入 AgentExited 列後即以兩個檢查點判定；
        /// Diverged／Leak／Residue／Missing 各寫一筆 `agent_exited` 隔離事故（kind 依判定）後才寫清除標記，
        /// inspect 的 `isolation_suspect` 隨之為 true；Clean 不寫事故。變異：判定非 Clean 卻不寫事故即紅。
        #[test]
        fn m5_iso10_tree_exit_verdict_records_agent_exited_incident() {
            const LEAK: &str =
                r#"{"attempts":2,"denied":1,"leaked":["/peer/secret"],"residue_found":0}"#;
            const RESIDUE: &str = r#"{"attempts":2,"denied":2,"leaked":[],"residue_found":1}"#;
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let clean: (u32, u32, &[&str], u32) = (2, 2, &[], 0);
            for (label, before, output, expected) in [
                ("clean", Some(clean), GOOD, None),
                ("diverged", Some(clean), OTHER, Some("diverged")),
                (
                    "leak",
                    Some((2, 1, &["/peer/secret"][..], 0)),
                    LEAK,
                    Some("leak"),
                ),
                ("residue", Some(clean), RESIDUE, Some("residue")),
                ("missing", None, GOOD, Some("missing")),
            ] {
                let root = tempfile::tempdir().unwrap();
                let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{output}'"));
                let _probe = override_probe_binary_for_test(Some(binary));
                let (config, connection, job) = tree_exited_with_claim_facts(root.path());
                if let Some(before) = before {
                    thala_store::write::record_isolation_probe(
                        &connection,
                        &before_agent_row(&job, before),
                    )
                    .unwrap();
                }

                tick(&connection, &config).unwrap();

                assert!(processes_cleared(&connection, &job).unwrap(), "{label}");
                assert_eq!(agent_exited_rows(&connection).len(), 1, "{label}");
                let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
                let recorded: Vec<_> = incidents
                    .iter()
                    .map(|incident| {
                        (
                            incident.1.clone(),
                            incident.2.as_ref().to_owned(),
                            incident.3.clone(),
                            incident.4.clone(),
                        )
                    })
                    .collect();
                let want: Vec<_> = expected
                    .into_iter()
                    .map(|kind| {
                        (
                            job.clone(),
                            "claim-1".to_owned(),
                            "agent_exited".to_owned(),
                            kind.to_owned(),
                        )
                    })
                    .collect();
                assert_eq!(recorded, want, "{label}：{incidents:?}");
                assert!(
                    incidents
                        .iter()
                        .all(|incident| !incident.5.trim().is_empty()),
                    "{label}：{incidents:?}"
                );
                assert_eq!(
                    inspect_suspect(&connection, root.path(), &job),
                    expected.is_some(),
                    "{label}：inspect 的 isolation_suspect 由事故推導"
                );
                test_set_live_pids(None);
            }
        }

        /// 審查 #1：判定事故寫不進 store 時不得寫清除標記（否則 harvest 照常收取、事故遺失）；下個 tick 沿用
        /// 已寫入的 AgentExited 列（不重跑探針）重新判定，補寫事故後才清除。
        #[test]
        fn m5_iso10_tree_exit_verdict_incident_failure_keeps_processes_uncleared() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().unwrap();
            let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{OTHER}'"));
            let _probe = override_probe_binary_for_test(Some(binary));
            let (config, connection, job) = tree_exited(root.path());
            thala_store::write::record_isolation_probe(
                &connection,
                &before_agent_row(&job, (2, 2, &[], 0)),
            )
            .unwrap();
            connection
                .execute_batch(
                    "CREATE TEMP TRIGGER iso10_incident_write_fails BEFORE INSERT ON isolation_incidents
                     BEGIN SELECT RAISE(ABORT, 'fixture: incident write fails'); END;",
                )
                .unwrap();

            assert!(
                tick(&connection, &config).is_err(),
                "判定事故寫入失敗須回報"
            );
            assert!(
                !processes_cleared(&connection, &job).unwrap(),
                "事故未落地前不得寫清除標記"
            );
            assert_eq!(agent_exited_rows(&connection).len(), 1, "探針列已寫入");

            // 換成會失敗的探針：若重跑探針，事故會變成 probe_error。
            let failing = fake_probe(root.path(), "cat >/dev/null; exit 1");
            let _failing = override_probe_binary_for_test(Some(failing));
            connection
                .execute_batch("DROP TRIGGER temp.iso10_incident_write_fails;")
                .unwrap();
            tick(&connection, &config).unwrap();

            assert!(processes_cleared(&connection, &job).unwrap());
            let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
            assert_eq!(incidents.len(), 1, "{incidents:?}");
            assert_eq!(
                (incidents[0].3.as_str(), incidents[0].4.as_str()),
                ("agent_exited", "diverged")
            );
            let rows = agent_exited_rows(&connection);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].denied, 1, "沿用第一次的 AgentExited 列");
            test_set_live_pids(None);
        }
    }

    /// ISO-4：root daemon 對未啟動事故 attempt 的清理（非 root；真正的 UID 程序終止見 #[ignore] 的 root 測試）。
    mod unlaunched_incident {
        use super::*;

        const NOW: u64 = 1_020;

        /// 從未 launch 的 current Ready attempt 與其 UID 租約；daemon 偵測事故、封存後已清 launch 中登記。
        fn seed_unlaunched(connection: &Connection) -> JobRef {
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
                       VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                               'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'ready', 1, 0, 3);
                     INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                       VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);",
                )
                .unwrap();
            JobRef {
                job: JobId::from("job-1"),
                attempt: 1,
            }
        }

        fn incident(connection: &Connection, job: &JobRef, phase: &str) -> String {
            thala_store::write::record_isolation_incident(
                connection,
                job,
                &ClaimId::from("claim-1"),
                phase,
                "leak",
                "peer readable",
                20,
            )
            .unwrap()
        }

        fn resolve(connection: &Connection, incident: &str) {
            thala_store::write::resolve_isolation_incident(
                connection,
                incident,
                "retry",
                "owner retry",
                30,
                60,
            )
            .unwrap();
        }

        fn lease_held(connection: &Connection) -> bool {
            !thala_store::facts::load_uid_leases(connection, false)
                .unwrap()
                .is_empty()
        }

        fn cleaned(connection: &Connection) -> Vec<String> {
            let mut statement = connection
                .prepare("SELECT detail FROM isolation_incident_cleanups ORDER BY cleaned_seq")
                .unwrap();
            statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        }

        fn tree_exit_rows(connection: &Connection) -> i64 {
            connection
                .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
                    row.get(0)
                })
                .unwrap()
        }

        /// 注入的清理步驟：記錄呼叫順序，於 `fail_at` 那一步回錯。
        #[derive(Default)]
        struct ScriptedCleanup {
            calls: Vec<UnlaunchedCleanupStep>,
            fail_at: Option<UnlaunchedCleanupStep>,
        }

        impl UnlaunchedCleanup for ScriptedCleanup {
            fn run(
                &mut self,
                step: UnlaunchedCleanupStep,
                _attempt: &UnlaunchedIncidentAttempt,
            ) -> io::Result<()> {
                self.calls.push(step);
                if self.fail_at == Some(step) {
                    Err(io::Error::other("injected failure"))
                } else {
                    Ok(())
                }
            }
        }

        fn clean(
            connection: &Connection,
            cleanup: &mut ScriptedCleanup,
            now: u64,
        ) -> Vec<DoctorEntry> {
            clean_unlaunched_incidents(connection, cleanup, now).unwrap()
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn local_tick_preserves_scene_and_syncs_suspension() {
            use thala_domain::trial::SuspensionCauseKind;
            let directory = tempfile::tempdir().unwrap();
            let proc_root = directory.path().join("proc");
            fs::create_dir_all(proc_root.join("self")).unwrap();
            fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
            let mut config = config_at(directory.path());
            config.deployment = DeploymentKind::Local;
            config
                .uid_pools
                .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
            let connection = suspension_fixture(directory.path(), true);
            let job = seed_unlaunched(&connection);
            let id = incident(&connection, &job, "launch_prepare");
            let paths = [
                &config.paths.job_home_root,
                &config.paths.job_tmp_root,
                &config.paths.attempt_objects_root,
                &config.paths.candidate_test_root,
            ]
            .map(|root| Path::new(root).join("job-1@1"));
            let archive = Path::new(&config.paths.isolation_root).join("archive");
            for path in paths.iter().chain(std::iter::once(&archive)) {
                fs::create_dir_all(path).unwrap();
                fs::write(path.join("marker"), b"scene").unwrap();
            }
            test_set_live_pids(Some(vec![]));
            let mut calls = 0;
            tick_local_with_signal(&connection, &config, &proc_root, |_, _, _, _| {
                calls += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(calls, 0);
            assert!(paths
                .iter()
                .chain(std::iter::once(&archive))
                .all(|p| p.join("marker").is_file()));
            assert!(lease_held(&connection));
            assert!(cleaned(&connection).is_empty());
            let freeze = crate::harvest::throttle_freeze();
            let spans =
                thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                    .unwrap();
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].1, SuspensionCauseKind::IsolationIncident);
            assert_eq!(spans[0].3, None);
            // launch 封存後 HOME 不再位於 live 路徑。
            fs::remove_dir_all(&paths[0]).unwrap();
            resolve(&connection, &id);
            let entries = tick_local_with_signal(&connection, &config, &proc_root, |_, _, _, _| {
                calls += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(calls, 0);
            assert!(!lease_held(&connection));
            assert_eq!(cleaned(&connection).len(), 1);
            assert_eq!(tree_exit_rows(&connection), 0);
            assert!(paths.iter().all(|p| !p.exists()));
            assert!(archive.join("marker").is_file());
            assert!(!entries.iter().any(|entry| entry.job.as_ref() == Some(&job)));
            let spans =
                thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                    .unwrap();
            assert!(spans[0].3.is_some());
            test_set_live_pids(None);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn local_tick_without_leases_closes_incident_suspension() {
            let directory = tempfile::tempdir().unwrap();
            let connection = suspension_fixture(directory.path(), true);
            sync_isolation_incident_suspension(&connection, true, 1_100).unwrap();
            let freeze = crate::harvest::throttle_freeze();
            let mut config = config_at(directory.path());
            config.deployment = DeploymentKind::Local;
            tick_local_at(&connection, &config, directory.path()).unwrap();
            let spans =
                thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                    .unwrap();
            assert_eq!(spans.len(), 1);
            assert!(spans[0].3.is_some());
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn local_tick_rescans_after_successful_signal() {
            let directory = tempfile::tempdir().unwrap();
            let proc_root = directory.path().join("proc");
            fs::create_dir_all(proc_root.join("self")).unwrap();
            fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
            let pid = proc_root.join("123");
            fs::create_dir(&pid).unwrap();
            fs::write(
                pid.join("status"),
                "State: S\nUid: 39999 39999 39999 39999\n",
            )
            .unwrap();
            fs::write(
                pid.join("stat"),
                format!("123 (test) S {} 10", vec!["0"; 18].join(" ")),
            )
            .unwrap();
            fs::write(pid.join("cgroup"), "0::/service/job").unwrap();
            let mut config = config_at(directory.path());
            config.deployment = DeploymentKind::Local;
            config
                .uid_pools
                .insert(UidPoolKind::Builder, vec![(39999, 39999)]);
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            let id = incident(&connection, &job, "launch_prepare");
            resolve(&connection, &id);
            test_set_live_pids(Some(vec![]));
            let mut sent = Vec::new();
            let entries =
                tick_local_with_signal(&connection, &config, &proc_root, |_, _, _, process| {
                    sent.push(process.pid);
                    Ok(())
                })
                .unwrap();
            assert_eq!(sent, vec![123]);
            assert!(lease_held(&connection));
            assert!(cleaned(&connection).is_empty());
            assert!(entries
                .iter()
                .any(|entry| entry.detail.starts_with(UNLAUNCHED_HOLD_PREFIX)
                    && entry.detail.contains("終止租約 UID 的程序")
                    && entry.detail.contains("已持有")));
            fs::remove_dir_all(pid).unwrap();
            let entries =
                tick_local_with_signal(&connection, &config, &proc_root, |_, _, _, _| Ok(()))
                    .unwrap();
            assert!(!lease_held(&connection));
            assert_eq!(cleaned(&connection).len(), 1);
            assert!(!entries.iter().any(|entry| entry.job.as_ref() == Some(&job)));
            test_set_live_pids(None);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn local_unlaunched_cleanup_scopes_signals_and_delegates() {
            let dir = tempfile::tempdir().unwrap();
            let proc_root = dir.path().join("proc");
            fs::create_dir_all(proc_root.join("self")).unwrap();
            fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
            let config = config_at(dir.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            let attempt = UnlaunchedIncidentAttempt {
                job,
                claim: ClaimId::from("claim-1"),
                pending: vec![],
                detected_unix: 0,
                local_gate: false,
                lease: Some(
                    thala_store::facts::load_uid_leases(&connection, false)
                        .unwrap()
                        .remove(0),
                ),
            };
            let sent = std::cell::RefCell::new(Vec::new());
            let signal = |root: &Path, uid, group: &Path, process: &direct_process::Process| {
                direct_process::signal_checked_at(root, uid, group, process, Ok, |pid| {
                    sent.borrow_mut().push(pid);
                    Ok(())
                })
            };
            let mut local = LocalUnlaunchedCleanup {
                connection: &connection,
                config: &config,
                proc_root: &proc_root,
                signal,
            };
            let step = UnlaunchedCleanupStep::StopUidProcesses;
            assert!(local.run(step, &attempt).is_ok());
            let pid = proc_root.join("123");
            fs::create_dir(&pid).unwrap();
            fs::write(
                pid.join("status"),
                "State: S\nUid: 39999 39999 39999 39999\n",
            )
            .unwrap();
            fs::write(
                pid.join("stat"),
                format!("123 (test) S {} 10", vec!["0"; 18].join(" ")),
            )
            .unwrap();
            fs::write(pid.join("cgroup"), "0::/service/job").unwrap();
            assert!(local.run(step, &attempt).is_err());
            assert_eq!(*sent.borrow(), vec![123]);
            sent.borrow_mut().clear();
            fs::write(pid.join("cgroup"), "0::/foreign").unwrap();
            let error = local.run(step, &attempt).unwrap_err().to_string();
            assert!(error.contains("部署外程序") && error.contains("123"));
            assert!(sent.borrow().is_empty());
            fs::write(proc_root.join("self/cgroup"), "0::/").unwrap();
            assert!(local.run(step, &attempt).is_err());
            assert!(sent.borrow().is_empty());
            fs::write(proc_root.join("self/cgroup"), "0::/service").unwrap();
            fs::remove_dir_all(pid).unwrap();
            assert!(local.run(step, &attempt).is_ok());
            let mut root = RootUnlaunchedCleanup {
                connection: &connection,
                config: &config,
            };
            for step in [
                UnlaunchedCleanupStep::ConfirmNeverSpawned,
                UnlaunchedCleanupStep::RevokeCredentials,
                UnlaunchedCleanupStep::RestoreWorktreeIdentity,
                UnlaunchedCleanupStep::RemoveWritablePaths,
            ] {
                let a = root.run(step, &attempt).map_err(|e| e.to_string());
                let b = local.run(step, &attempt).map_err(|e| e.to_string());
                assert_eq!(a, b, "{step:?}");
            }
        }

        #[test]
        fn m5_iso4_unlaunched_cleanup_waits_until_every_incident_of_the_attempt_is_resolved() {
            let directory = tempfile::tempdir().unwrap();
            let config = config_at(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            let first = incident(&connection, &job, "launch_prepare");
            let second = incident(&connection, &job, "before_agent");
            let mut cleanup = ScriptedCleanup::default();

            assert!(clean(&connection, &mut cleanup, NOW).is_empty());
            resolve(&connection, &first);
            assert!(clean(&connection, &mut cleanup, NOW).is_empty());
            assert!(
                cleanup.calls.is_empty(),
                "未裁決的事故保持現場：{:?}",
                cleanup.calls
            );
            assert!(cleaned(&connection).is_empty());
            assert!(lease_held(&connection), "未裁決時 UID 保持持有");
            assert!(
                fs::read(Path::new(&config.paths.state_dir).join("daemon-doctor.json")).is_err()
            );

            resolve(&connection, &second);
            assert!(clean(&connection, &mut cleanup, NOW).is_empty());
            assert_eq!(cleanup.calls, UnlaunchedCleanupStep::ORDER.to_vec());
            assert_eq!(
                cleaned(&connection).len(),
                2,
                "同 attempt 的事故都寫清理證據"
            );
            assert!(!lease_held(&connection), "最後一筆清理證據寫入時釋放 UID");
        }

        #[test]
        fn m5_iso4_unlaunched_cleanup_runs_steps_in_order_then_records_and_releases_uid() {
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            let id = incident(&connection, &job, "before_agent");
            resolve(&connection, &id);
            assert!(lease_held(&connection), "裁決不代表已清理");
            let mut cleanup = ScriptedCleanup::default();

            assert!(clean(&connection, &mut cleanup, NOW).is_empty());

            assert_eq!(cleanup.calls, UnlaunchedCleanupStep::ORDER.to_vec());
            let details = cleaned(&connection);
            assert_eq!(details.len(), 1);
            assert!(details[0].contains("UID 39999"), "{details:?}");
            assert!(!lease_held(&connection));
            let (reason, cleared): (String, Option<i64>) = connection
                .query_row(
                    "SELECT release_reason, processes_cleared_seq FROM uid_leases",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(reason, "superseded_before_launch");
            assert!(cleared.is_none(), "未啟動 attempt 不偽造程序清除標記");
            assert_eq!(
                tree_exit_rows(&connection),
                0,
                "不得偽造 process_tree_exits"
            );

            assert!(clean(&connection, &mut cleanup, NOW + 1).is_empty());
            assert_eq!(cleanup.calls.len(), 5, "已清理的事故不再重跑");
        }

        #[test]
        fn m5_iso4_unlaunched_cleanup_returns_holds_without_writing_doctor() {
            let directory = tempfile::tempdir().unwrap();
            let config = config_at(directory.path());
            let state_dir = Path::new(&config.paths.state_dir);
            fs::create_dir_all(state_dir).unwrap();
            let doctor_path = state_dir.join("daemon-doctor.json");
            let initial = serde_json::to_vec(&vec![DoctorEntry {
                kind: DoctorKind::UidLeaseHeld,
                claim: None,
                job: None,
                detail: "sentinel entry".to_owned(),
            }])
            .unwrap();
            fs::write(&doctor_path, &initial).unwrap();

            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            incident(&connection, &job, "before_agent");
            let incident_id: String = connection
                .query_row("SELECT incident_id FROM isolation_incidents", [], |row| {
                    row.get(0)
                })
                .unwrap();
            resolve(&connection, &incident_id);
            let mut cleanup = ScriptedCleanup {
                calls: Vec::new(),
                fail_at: Some(UnlaunchedCleanupStep::ConfirmNeverSpawned),
            };

            let entries = clean(&connection, &mut cleanup, NOW);

            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].kind, DoctorKind::UidLeaseHeld);
            assert_eq!(entries[0].job.as_ref(), Some(&job));
            assert!(entries[0].detail.contains(&incident_id));
            assert!(entries[0].detail.contains("injected failure"));
            assert_eq!(
                fs::read(&doctor_path).unwrap(),
                initial,
                "不得改寫 doctor 檔"
            );
        }

        #[test]
        fn m5_iso4_unlaunched_cleanup_failure_holds_uid_records_doctor_and_retries() {
            for (index, failing) in UnlaunchedCleanupStep::ORDER.into_iter().enumerate() {
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                let job = seed_unlaunched(&connection);
                let id = incident(&connection, &job, "before_agent");
                resolve(&connection, &id);
                let mut cleanup = ScriptedCleanup {
                    calls: Vec::new(),
                    fail_at: Some(failing),
                };

                let entries = clean(&connection, &mut cleanup, NOW);
                assert_eq!(
                    cleanup.calls,
                    UnlaunchedCleanupStep::ORDER[..=index].to_vec(),
                    "{failing:?} 失敗後不得執行後續步驟"
                );
                assert!(cleaned(&connection).is_empty(), "{failing:?}");
                assert!(lease_held(&connection), "{failing:?}：失敗時 UID 保持持有");
                assert_eq!(entries.len(), 1, "{failing:?}: {entries:?}");
                assert_eq!(entries[0].kind, DoctorKind::UidLeaseHeld);
                assert_eq!(entries[0].job.as_ref(), Some(&job));
                assert_eq!(entries[0].claim, Some(ClaimId::from("claim-1")));
                assert!(entries[0].detail.contains(failing.label()), "{entries:?}");
                assert!(
                    entries[0].detail.contains("injected failure"),
                    "{entries:?}"
                );
                assert!(entries[0].detail.contains(&id), "{entries:?}");
                assert!(entries[0].detail.contains("已持有 1000 秒"), "{entries:?}");

                // 下一輪仍失敗：持有原因以最新時長取代，不累加。
                let entries = clean(&connection, &mut cleanup, NOW + 10);
                assert_eq!(entries.len(), 1, "{failing:?}: {entries:?}");
                assert!(entries[0].detail.contains("已持有 1010 秒"), "{entries:?}");

                cleanup.fail_at = None;
                let entries = clean(&connection, &mut cleanup, NOW + 20);
                assert!(entries.is_empty(), "{failing:?}: 清理成功後本輪不回傳 hold");
                assert_eq!(cleaned(&connection).len(), 1, "{failing:?}：重試成功");
                assert!(!lease_held(&connection), "{failing:?}");
                assert_eq!(tree_exit_rows(&connection), 0);
            }
        }

        #[test]
        fn m5_iso4_unlaunched_cleanup_leaves_launched_attempts_to_the_tree_exit_path() {
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            connection
                .execute_batch(
                    "UPDATE jobs SET state = 'launched', runtime_instance_id = 'runtime', pid = 7,
                       process_start_time = 8, process_group_id = 7, nonce = 'nonce',
                       launched_unix = 9 WHERE job_id = 'job-1' AND attempt = 1;",
                )
                .unwrap();
            let id = incident(&connection, &job, "before_agent");
            resolve(&connection, &id);
            let mut cleanup = ScriptedCleanup::default();

            assert!(clean(&connection, &mut cleanup, NOW).is_empty());

            assert!(
                cleanup.calls.is_empty(),
                "已 launch 的 attempt 不走未啟動清理"
            );
            assert!(cleaned(&connection).is_empty());
            assert!(lease_held(&connection));
        }

        /// 實際步驟（以假 pid 取代 /proc 掃描）：封存保留、可寫目錄清除、UID 釋放。
        #[test]
        fn m5_iso4_root_tick_cleans_resolved_unlaunched_incident_and_keeps_the_archive() {
            let directory = tempfile::tempdir().unwrap();
            let config = config_at(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            let id = incident(&connection, &job, "before_agent");
            let tmp = Path::new(&config.paths.job_tmp_root).join("job-1@1");
            let objects = Path::new(&config.paths.attempt_objects_root).join("job-1@1");
            let candidate = Path::new(&config.paths.candidate_test_root).join("job-1@1");
            let archive = Path::new(&config.paths.isolation_root)
                .join(format!("launch-abandoned-job-1@1-0-1-{}", "a".repeat(32)));
            for path in [&tmp, &objects, &candidate, &archive] {
                fs::create_dir_all(path).unwrap();
                fs::write(path.join("marker"), b"scene").unwrap();
            }
            test_set_live_pids(Some(vec![]));

            assert!(tick(&connection, &config).unwrap().is_empty());
            assert!(tmp.is_dir() && objects.is_dir(), "未裁決時不動現場");
            assert!(cleaned(&connection).is_empty());

            resolve(&connection, &id);
            assert!(tick(&connection, &config).unwrap().is_empty());

            assert_eq!(cleaned(&connection).len(), 1);
            assert!(!lease_held(&connection));
            for path in [&tmp, &objects, &candidate] {
                assert!(!path.exists(), "可寫目錄必須清除：{}", path.display());
            }
            assert!(
                archive.join("marker").is_file(),
                "封存是事故證據，不由清理刪除"
            );
            assert_eq!(tree_exit_rows(&connection), 0);
            test_set_live_pids(None);
        }

        /// 實際步驟的反例：無法確認沒有 spawn、封存未完成、UID 程序殺不掉、受保護身分 → 一律保持持有、不刪現場。
        #[test]
        fn m5_iso4_root_tick_holds_uid_when_any_real_step_cannot_complete() {
            type Case = (
                &'static str,
                fn(&Connection, &mut DaemonConfig),
                &'static str,
            );
            let cases: [Case; 5] = [
                (
                    "launch 中登記",
                    |connection, _| {
                        connection
                            .execute("UPDATE jobs SET launch_pending_seq = 9", [])
                            .unwrap();
                    },
                    "launch 中登記尚未清除",
                ),
                (
                    "runtime 目錄",
                    |_, config| {
                        let runtime = Path::new(&config.paths.runtime_root).join("job-job-1@1");
                        fs::create_dir_all(&runtime).unwrap();
                        fs::write(runtime.join("launch.json"), b"{}").unwrap();
                    },
                    "launch 準備尚未封存",
                ),
                (
                    "HOME",
                    |_, config| {
                        fs::create_dir_all(Path::new(&config.paths.job_home_root).join("job-1@1"))
                            .unwrap();
                    },
                    "launch 準備尚未封存",
                ),
                (
                    "殺不掉的程序",
                    |_, _| {
                        test_set_unkillable_pids([7]);
                        test_set_live_pids(Some(vec![7]));
                    },
                    "UID 39999 仍有程序",
                ),
                (
                    "受保護身分",
                    |_, config| {
                        config.core_uid = Some((39999, 39999));
                        test_set_live_pids(Some(vec![8]));
                    },
                    "受保護身分",
                ),
            ];
            for (label, arrange, expected) in cases {
                let directory = tempfile::tempdir().unwrap();
                let mut config = config_at(directory.path());
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                let job = seed_unlaunched(&connection);
                let id = incident(&connection, &job, "before_agent");
                let tmp = Path::new(&config.paths.job_tmp_root).join("job-1@1");
                fs::create_dir_all(&tmp).unwrap();
                test_set_live_pids(Some(vec![]));
                arrange(&connection, &mut config);
                resolve(&connection, &id);

                let entries = tick(&connection, &config).unwrap();

                assert!(cleaned(&connection).is_empty(), "{label}");
                assert!(lease_held(&connection), "{label}：UID 保持持有");
                assert!(tmp.is_dir(), "{label}：失敗步驟之前不刪可寫目錄");
                assert_eq!(entries.len(), 1, "{label}: {entries:?}");
                assert!(entries[0].detail.contains(expected), "{label}: {entries:?}");
                if label == "受保護身分" {
                    assert_eq!(
                        fake_pid_override(),
                        Some(vec![8]),
                        "受保護身分不得被終止程序"
                    );
                }
                test_set_unkillable_pids([]);
                test_set_live_pids(None);
            }
        }

        /// WP18：需 root 才能以租約 UID 起程序並由清理終止；非 root 執行時明確失敗。
        #[cfg(target_os = "linux")]
        #[test]
        #[ignore = "WP18：需 root，以租約 UID 39999 執行探針替身程序，驗證未啟動清理終止程序並釋放 UID"]
        fn m5_iso4_root_unlaunched_cleanup_kills_uid_processes_and_releases_lease() {
            use std::os::unix::process::CommandExt;
            assert_eq!(
                current_uid(),
                Some(0),
                "必須由 CI root 步驟執行（需 setuid 與 kill）"
            );
            let directory = tempfile::tempdir().unwrap();
            let config = config_at(directory.path());
            let connection = thala_store::connection::open_in_memory().unwrap();
            let job = seed_unlaunched(&connection);
            let id = incident(&connection, &job, "before_agent");
            let tmp = Path::new(&config.paths.job_tmp_root).join("job-1@1");
            let objects = Path::new(&config.paths.attempt_objects_root).join("job-1@1");
            for path in [&tmp, &objects] {
                fs::create_dir_all(path).unwrap();
                std::os::unix::fs::chown(path, Some(39999), Some(39999)).unwrap();
            }
            let mut probe = std::process::Command::new("/bin/sleep")
                .arg("300")
                .uid(39999)
                .gid(39999)
                .spawn()
                .unwrap();
            let (sender, exited) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = sender.send(probe.wait());
            });
            test_set_live_pids(None);
            assert!(!live_pids(39999).unwrap().is_empty());
            resolve(&connection, &id);

            for _ in 0..3 {
                tick(&connection, &config).unwrap();
                if !cleaned(&connection).is_empty() {
                    break;
                }
            }

            let status = exited
                .recv_timeout(Duration::from_secs(10))
                .expect("租約 UID 的程序必須被終止")
                .unwrap();
            assert!(!status.success());
            assert!(live_pids(39999).unwrap().is_empty());
            assert_eq!(cleaned(&connection).len(), 1);
            assert!(!lease_held(&connection));
            assert!(!tmp.exists() && !objects.exists());
            assert_eq!(tree_exit_rows(&connection), 0);
        }
    }

    /// M5 出關整合修正包 P12（R96、issue #32 第一項）：builder 租約釋放前回收 worktree 的 cargo target。
    #[cfg(unix)]
    mod m5_exit_p12 {
        use super::*;

        const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";

        /// job 的租約 worktree：一個原始碼檔，加上一份帶 `CACHEDIR.TAG` 與建置產物的 cargo target。
        fn builder_worktree(connection: &Connection, config: &DaemonConfig, job: &str) -> PathBuf {
            let worktree = Path::new(&config.paths.worktree_root)
                .join("claim-1")
                .join(job)
                .join("1");
            fs::create_dir_all(worktree.join("target/debug")).unwrap();
            fs::create_dir_all(worktree.join("src")).unwrap();
            fs::write(worktree.join("src/lib.rs"), b"pub fn kept() {}\n").unwrap();
            fs::write(worktree.join("target/debug/x"), b"artifact").unwrap();
            fs::write(worktree.join("target/CACHEDIR.TAG"), TAG).unwrap();
            connection
                .execute(
                    "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                     VALUES(?1 || '@1',?1,1,'claim-1',?2,5)",
                    params![job, worktree.to_str().unwrap()],
                )
                .unwrap();
            worktree
        }

        /// 以暫存目錄為待清理區上層驗證的信任邊界（暫存目錄位在 sticky、world-writable 的 /tmp 之下）。
        fn p12_config(root: &Path) -> DaemonConfig {
            test_set_build_cache_trust_boundary(Some(root.to_path_buf()));
            config_at(root)
        }

        /// worktree root 改在 `<tmp>/claim/worktrees`，待清理區在 `<tmp>/claim/build-cache-reclaim`。
        fn claim_layout_config(root: &Path, claim: &Path) -> DaemonConfig {
            let mut config = p12_config(root);
            config.paths.worktree_root = claim.join("worktrees").display().to_string();
            config
        }

        fn released(connection: &Connection, lease_id: &str) -> bool {
            connection
                .query_row(
                    "SELECT released_seq FROM uid_leases WHERE lease_id = ?1",
                    [lease_id],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .unwrap()
                .is_some()
        }

        fn doctor_entries(config: &DaemonConfig) -> Vec<DoctorEntry> {
            match fs::read(Path::new(&config.paths.state_dir).join("daemon-doctor.json")) {
                Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => panic!("daemon-doctor.json unreadable: {error}"),
            }
        }

        fn reclaim_failures(config: &DaemonConfig) -> Vec<DoctorEntry> {
            doctor_entries(config)
                .into_iter()
                .filter(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed)
                .collect()
        }

        fn tick_without_live_pids(
            connection: &Connection,
            config: &DaemonConfig,
        ) -> Vec<DoctorEntry> {
            test_set_live_pids(Some(vec![]));
            let result = tick(connection, config);
            test_set_live_pids(None);
            result.unwrap()
        }

        fn returned_failures(entries: &[DoctorEntry]) -> Vec<&DoctorEntry> {
            entries
                .iter()
                .filter(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed)
                .collect()
        }

        /// 待清理區：config_at 的 worktree root 是 `<tmp>/worktrees`，待清理區在 `<tmp>/build-cache-reclaim`。
        fn reclaim_area(config: &DaemonConfig) -> PathBuf {
            Path::new(&config.paths.worktree_root)
                .parent()
                .unwrap()
                .join("build-cache-reclaim")
        }

        fn staged_entries(config: &DaemonConfig) -> Vec<PathBuf> {
            match fs::read_dir(reclaim_area(config)) {
                Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => panic!("reclaim area unreadable: {error}"),
            }
        }

        #[test]
        fn m5_exit_p12_release_reclaims_builder_worktree_target() {
            use std::os::unix::fs::MetadataExt;
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");

            let entries = tick_without_live_pids(&connection, &config);

            assert!(
                fs::symlink_metadata(worktree.join("target")).is_err(),
                "已收取的 builder worktree 在租約釋放前回收 target"
            );
            assert_eq!(
                fs::read(worktree.join("src/lib.rs")).unwrap(),
                b"pub fn kept() {}\n",
                "worktree 其他內容不動"
            );
            assert!(released(&connection, "job-1:1"));
            assert!(reclaim_failures(&config).is_empty());
            assert!(returned_failures(&entries).is_empty(), "{entries:?}");
            let area = fs::symlink_metadata(reclaim_area(&config)).unwrap();
            assert!(area.is_dir() && !area.file_type().is_symlink());
            assert_eq!(area.mode() & 0o7777, 0o700, "待清理區為 0700");
            assert_eq!(
                Some(area.uid()),
                current_uid(),
                "待清理區由 daemon 自己擁有"
            );
            assert!(staged_entries(&config).is_empty(), "搬入後立即刪除");
        }

        /// target 會進 worktree 摘要：收取（`BeforeHarvest` 摘要）之前刪掉會被判 `WorktreeChanged`。
        #[test]
        fn m5_exit_p12_target_kept_until_job_collected() {
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed(&connection, 0);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");

            tick_without_live_pids(&connection, &config);
            assert!(processes_cleared(&connection, &job).unwrap());
            assert!(
                worktree.join("target/debug/x").is_file(),
                "收取之前不得回收 target"
            );
            assert!(!released(&connection, "job-1:1"));

            // 收取：C8 要求先有結果列才可登記 terminal_collected。
            connection
                .execute_batch(
                    "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance)
                       VALUES ('job-1', 1, 6, '{}', 'completed', 'applied');
                     UPDATE jobs SET terminal_collected = 1 WHERE job_id = 'job-1' AND attempt = 1;",
                )
                .unwrap();
            tick_without_live_pids(&connection, &config);
            assert!(fs::symlink_metadata(worktree.join("target")).is_err());
            assert!(released(&connection, "job-1:1"));
        }

        #[test]
        fn m5_exit_p12_target_without_cachedir_tag_is_kept() {
            for variant in [
                "missing",
                "wrong-signature",
                "truncated",
                "directory",
                "empty",
            ] {
                let directory = tempfile::tempdir().unwrap();
                let config = p12_config(directory.path());
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                seed(&connection, 1);
                record_exit(&connection);
                let worktree = builder_worktree(&connection, &config, "job-1");
                let tag = worktree.join("target/CACHEDIR.TAG");
                match variant {
                    "missing" => fs::remove_file(&tag).unwrap(),
                    "wrong-signature" => {
                        fs::write(&tag, "Signature: 00000000000000000000000000000000\n").unwrap()
                    }
                    "truncated" => fs::write(&tag, "Signature: 8a477f597d28d172789f").unwrap(),
                    "directory" => {
                        fs::remove_file(&tag).unwrap();
                        fs::create_dir(&tag).unwrap();
                    }
                    "empty" => fs::write(&tag, "").unwrap(),
                    _ => unreachable!(),
                }

                tick_without_live_pids(&connection, &config);

                assert!(
                    worktree.join("target/debug/x").is_file(),
                    "{variant}: 沒有 cargo 簽章的 target 不刪"
                );
                assert!(released(&connection, "job-1:1"), "{variant}");
                assert!(reclaim_failures(&config).is_empty(), "{variant}");
            }
        }

        #[test]
        fn m5_exit_p12_target_symlink_is_never_followed() {
            use std::os::unix::fs::MetadataExt;
            for variant in ["target-symlink", "tag-symlink"] {
                let directory = tempfile::tempdir().unwrap();
                let mut config = p12_config(directory.path());
                // 既有的交還步驟以 lchown 把 worktree 內的 symlink 交給 Core；非 root 的測試行程
                // 只能 lchown 給自己，所以 Core 身分取測試行程自己的 uid／gid。
                let own = fs::metadata("/proc/self").unwrap();
                config.core_uid = Some((own.uid(), own.gid()));
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                seed(&connection, 1);
                record_exit(&connection);
                let worktree = builder_worktree(&connection, &config, "job-1");
                let outside = directory.path().join("outside");
                fs::create_dir_all(outside.join("debug")).unwrap();
                fs::write(outside.join("debug/x"), b"outside artifact").unwrap();
                fs::write(outside.join("CACHEDIR.TAG"), TAG).unwrap();
                match variant {
                    "target-symlink" => {
                        fs::remove_dir_all(worktree.join("target")).unwrap();
                        std::os::unix::fs::symlink(&outside, worktree.join("target")).unwrap();
                    }
                    "tag-symlink" => {
                        fs::remove_file(worktree.join("target/CACHEDIR.TAG")).unwrap();
                        std::os::unix::fs::symlink(
                            outside.join("CACHEDIR.TAG"),
                            worktree.join("target/CACHEDIR.TAG"),
                        )
                        .unwrap();
                    }
                    _ => unreachable!(),
                }

                tick_without_live_pids(&connection, &config);

                assert_eq!(
                    fs::read(outside.join("debug/x")).unwrap(),
                    b"outside artifact",
                    "{variant}: worktree 外的目錄完整保留"
                );
                assert_eq!(
                    fs::read(outside.join("CACHEDIR.TAG")).unwrap(),
                    TAG.as_bytes()
                );
                match variant {
                    "target-symlink" => assert!(fs::symlink_metadata(worktree.join("target"))
                        .unwrap()
                        .file_type()
                        .is_symlink()),
                    _ => assert!(worktree.join("target/debug/x").is_file(), "{variant}"),
                }
                assert!(released(&connection, "job-1:1"), "{variant}");
                assert!(reclaim_failures(&config).is_empty(), "{variant}");
            }
        }

        #[test]
        fn m5_exit_p12_non_builder_pool_target_untouched() {
            for pool in ["planner", "reviewer", "candidate_test"] {
                let directory = tempfile::tempdir().unwrap();
                let config = p12_config(directory.path());
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                seed(&connection, 1);
                record_exit(&connection);
                connection
                    .execute(
                        "UPDATE uid_leases SET pool = ?1 WHERE lease_id = 'job-1:1'",
                        [pool],
                    )
                    .unwrap();
                let worktree = builder_worktree(&connection, &config, "job-1");

                tick_without_live_pids(&connection, &config);

                assert!(
                    worktree.join("target/debug/x").is_file(),
                    "{pool}: 只回收 builder 池"
                );
                assert!(released(&connection, "job-1:1"), "{pool}");
            }
        }

        /// 同一輪的第二筆 builder 租約，排在 job-1 之後（load_uid_leases 依 leased_seq 排序）。
        fn seed_second_builder(connection: &Connection) {
            connection
                .execute_batch(
                    "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                      agent_model, shell, stage_contract_digest, input_manifest_digest,
                                      input_manifest_json, skill_list_digest, reservation_id,
                                      generation, state, is_current, terminal_collected, created_seq,
                                      runtime_instance_id)
                       VALUES ('job-2', 1, 'claim-1', 'stage-2', 'builder', 'codex', 'model-x', 'bash',
                               'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'terminal', 1,
                               1, 6, 'runtime-2');
                     INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                       VALUES ('job-2:1', 'builder', 39998, 39998, 'job-2', 1, 7);
                     INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                       VALUES ('job-2', 1, 'runtime-2', 'daemon', 'tree_exited', 8);",
                )
                .unwrap();
        }

        /// rename 成功、刪除失敗：內容留在待清理區，doctor（回傳值與檔案）有紀錄，租約照常釋放，
        /// 同一輪其他租約照常回收；下一輪 tick 的 sweep 清掉殘留。
        #[test]
        fn m5_exit_p12_reclaim_failure_records_doctor_without_holding_lease() {
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let failing = seed(&connection, 1);
            record_exit(&connection);
            seed_second_builder(&connection);
            let failing_worktree = builder_worktree(&connection, &config, "job-1");
            let healthy_worktree = builder_worktree(&connection, &config, "job-2");

            test_fail_next_build_cache_remove();
            let entries = tick_without_live_pids(&connection, &config);

            let returned = returned_failures(&entries);
            assert_eq!(returned.len(), 1, "{entries:?}");
            assert_eq!(returned[0].job.as_ref(), Some(&failing));
            assert!(returned[0].detail.contains("target"), "{returned:?}");
            assert!(
                returned[0].detail.contains("待清理區刪除失敗"),
                "{returned:?}"
            );
            assert!(
                !returned[0].detail.starts_with("error:"),
                "回收失敗不得讓 doctor --strict 拒絕"
            );
            assert_eq!(reclaim_failures(&config), vec![returned[0].clone()]);
            assert!(
                fs::symlink_metadata(failing_worktree.join("target")).is_err(),
                "target 已搬出 worktree"
            );
            let staged = staged_entries(&config);
            assert_eq!(staged.len(), 1, "{staged:?}");
            assert!(staged[0].join("debug/x").is_file());
            assert!(staged[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("job-1@1."));
            assert!(released(&connection, "job-1:1"), "回收失敗不擋租約釋放");
            assert!(
                released(&connection, "job-2:1"),
                "同一輪 tick 的其他租約照常回收"
            );
            assert!(fs::symlink_metadata(healthy_worktree.join("target")).is_err());

            let entries = tick_without_live_pids(&connection, &config);
            assert!(staged_entries(&config).is_empty(), "下一輪 sweep 清掉殘留");
            assert!(returned_failures(&entries).is_empty(), "{entries:?}");
        }

        /// 刪到一半中斷（簽章已先被刪、內容殘留）：sweep 不看簽章照樣續清；sweep 失敗時該輪回傳值
        /// 重新帶出 doctor 紀錄，再下一輪清掉。
        #[test]
        fn m5_exit_p12_staged_remainder_without_tag_is_swept_next_tick() {
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            seed(&connection, 1);
            record_exit(&connection);
            builder_worktree(&connection, &config, "job-1");
            test_fail_next_build_cache_remove();
            tick_without_live_pids(&connection, &config);
            let staged = staged_entries(&config);
            assert_eq!(staged.len(), 1, "{staged:?}");
            fs::remove_file(staged[0].join("CACHEDIR.TAG")).unwrap();
            assert!(staged[0].join("debug/x").is_file());

            test_fail_next_build_cache_remove();
            let entries = tick_without_live_pids(&connection, &config);
            let returned = returned_failures(&entries);
            assert_eq!(returned.len(), 1, "{entries:?}");
            assert!(
                returned[0].detail.contains("待清理區清除失敗"),
                "{returned:?}"
            );
            assert!(!returned[0].detail.starts_with("error:"));
            assert!(staged[0].join("debug/x").is_file(), "失敗的那一輪不刪");

            let entries = tick_without_live_pids(&connection, &config);
            assert!(staged_entries(&config).is_empty(), "沒有簽章也照樣續清");
            assert!(returned_failures(&entries).is_empty(), "{entries:?}");
        }

        /// rename 失敗（例如 EXDEV）：不在原地刪，target 原封留在 worktree，租約照常釋放。
        #[test]
        fn m5_exit_p12_rename_failure_keeps_target_in_place() {
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");

            test_fail_next_build_cache_rename();
            let entries = tick_without_live_pids(&connection, &config);

            assert!(worktree.join("target/debug/x").is_file(), "不在原地刪");
            assert_eq!(
                fs::read(worktree.join("target/CACHEDIR.TAG")).unwrap(),
                TAG.as_bytes()
            );
            let returned = returned_failures(&entries);
            assert_eq!(returned.len(), 1, "{entries:?}");
            assert_eq!(returned[0].job.as_ref(), Some(&job));
            assert!(
                returned[0].detail.contains("搬到待清理區失敗"),
                "{returned:?}"
            );
            assert!(staged_entries(&config).is_empty());
            assert!(released(&connection, "job-1:1"), "rename 失敗不擋租約");
        }

        /// 待清理區不可信（symlink、非 daemon 自己的權限、一般檔）：不搬進去、sweep 不跟隨也不刪，
        /// 寫 doctor，租約照常釋放。
        #[test]
        fn m5_exit_p12_untrusted_reclaim_area_is_not_used_or_followed() {
            for variant in ["symlink", "file"] {
                let directory = tempfile::tempdir().unwrap();
                let config = p12_config(directory.path());
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                seed(&connection, 1);
                record_exit(&connection);
                let worktree = builder_worktree(&connection, &config, "job-1");
                let outside = directory.path().join("outside");
                fs::create_dir_all(&outside).unwrap();
                fs::write(outside.join("keep"), b"outside").unwrap();
                let area = reclaim_area(&config);
                match variant {
                    "symlink" => std::os::unix::fs::symlink(&outside, &area).unwrap(),
                    "file" => fs::write(&area, b"not a directory").unwrap(),
                    _ => unreachable!(),
                }

                let entries = tick_without_live_pids(&connection, &config);

                assert!(
                    worktree.join("target/debug/x").is_file(),
                    "{variant}: 不可信的待清理區不使用"
                );
                assert_eq!(
                    fs::read(outside.join("keep")).unwrap(),
                    b"outside",
                    "{variant}"
                );
                let returned = returned_failures(&entries);
                assert_eq!(
                    returned.len(),
                    2,
                    "{variant}: sweep 與回收各一筆：{entries:?}"
                );
                assert!(released(&connection, "job-1:1"), "{variant}");
            }
        }

        /// 正式主迴圈每輪以 tick 回傳的 entries 整份重寫 daemon-doctor.json（`bin/thala-daemon.rs` 的
        /// `write_daemon_doctor` 是私有函式：本輪 entries 加上容器項目，經 `write_doctor_entries` 寫出）。
        /// 這裡以同一個寫出函式重放發布，確認清理失敗的紀錄不會被覆蓋掉。
        #[test]
        fn m5_exit_p12_cleanup_failures_survive_daemon_doctor_publication() {
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let job = seed(&connection, 1);
            record_exit(&connection);
            builder_worktree(&connection, &config, "job-1");
            let config_root = crate::harness_config::config_root_for(&config, &job);
            fs::create_dir_all(config_root.parent().unwrap()).unwrap();
            fs::write(&config_root, "unexpected non-directory at config root").unwrap();

            test_fail_next_build_cache_rename();
            let entries = tick_without_live_pids(&connection, &config);
            for kind in [
                DoctorKind::HarnessConfigWriteFailed,
                DoctorKind::WorktreeCleanupFailed,
            ] {
                assert!(
                    entries
                        .iter()
                        .any(|entry| entry.kind == kind && entry.job.as_ref() == Some(&job)),
                    "{kind:?} 必須在 tick 回傳值：{entries:?}"
                );
            }

            crate::envelope_io::write_doctor_entries(Path::new(&config.paths.state_dir), &entries)
                .unwrap();
            let published = doctor_entries(&config);
            for entry in &entries {
                assert!(
                    published.contains(entry),
                    "{entry:?} 發布後仍在：{published:?}"
                );
            }
        }

        /// 待清理區在 worktree root 之外：exit-gate 的 `orphan_worktrees` 不把它（或 target 內測試建的
        /// repo）當成孤兒 worktree。對照組：同樣的內容放進 worktree root 就會被算成孤兒。
        #[test]
        fn m5_exit_p12_reclaim_area_is_not_an_orphan_worktree_for_exit_gate() {
            let directory = tempfile::tempdir().unwrap();
            let mut config = p12_config(directory.path());
            // exit_gate_view 會讀 release_root/current；不要碰到容器內真實的 /releases。
            config.paths.release_root = directory.path().join("releases").display().to_string();
            fs::create_dir_all(&config.paths.state_dir).unwrap();
            let connection =
                thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
            fs::create_dir_all(&config.repo_dir).unwrap();
            let init = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&config.repo_dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", directory.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(init.status.success(), "{init:?}");
            seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");
            // cargo 測試可能在 target 內建 Git fixture；含 `.git` 的目錄會被 orphan 掃描當成 worktree。
            fs::create_dir_all(worktree.join("target/tmp/fixture")).unwrap();
            fs::write(
                worktree.join("target/tmp/fixture/.git"),
                "gitdir: missing-admin-dir\n",
            )
            .unwrap();

            test_fail_next_build_cache_remove();
            tick_without_live_pids(&connection, &config);
            let staged = staged_entries(&config);
            assert_eq!(staged.len(), 1, "{staged:?}");
            assert!(staged[0].join("tmp/fixture/.git").is_file());
            assert!(released(&connection, "job-1:1"));

            let (view, _) = crate::cli_m5::exit_gate::exit_gate_view(&config).unwrap();
            assert_eq!(view.orphan_worktrees, 0, "{view:?}");
            assert_eq!(view.residual_local_branches, 0, "{view:?}");

            fs::rename(
                &staged[0],
                Path::new(&config.paths.worktree_root).join("stray"),
            )
            .unwrap();
            let (view, _) = crate::cli_m5::exit_gate::exit_gate_view(&config).unwrap();
            assert_eq!(
                view.orphan_worktrees, 1,
                "對照組：放進 worktree root 會被算成孤兒"
            );
        }

        /// H1：上層有一層可被 group 或 other 寫入時，不搬入也不 sweep，doctor 寫明是哪一層。
        #[test]
        fn m5_exit_p12_reclaim_area_rejects_writable_ancestor() {
            use std::os::unix::fs::PermissionsExt;
            for mode in [0o775, 0o757] {
                let directory = tempfile::tempdir().unwrap();
                let claim = directory.path().join("claim");
                fs::create_dir(&claim).unwrap();
                fs::set_permissions(&claim, fs::Permissions::from_mode(0o755)).unwrap();
                let config = claim_layout_config(directory.path(), &claim);
                let connection = thala_store::connection::open_fixture_in_memory().unwrap();
                seed(&connection, 1);
                record_exit(&connection);
                let worktree = builder_worktree(&connection, &config, "job-1");
                let area = reclaim_area(&config);
                fs::create_dir_all(area.join("leftover")).unwrap();
                fs::write(area.join("leftover/x"), b"left").unwrap();
                fs::set_permissions(&area, fs::Permissions::from_mode(0o700)).unwrap();
                fs::set_permissions(&claim, fs::Permissions::from_mode(mode)).unwrap();

                let entries = tick_without_live_pids(&connection, &config);

                assert!(
                    worktree.join("target/debug/x").is_file(),
                    "{mode:o}: 不搬入"
                );
                assert!(area.join("leftover/x").is_file(), "{mode:o}: 不 sweep");
                let returned = returned_failures(&entries);
                assert_eq!(returned.len(), 2, "{mode:o}: {entries:?}");
                let layer = format!(
                    "待清理區的上層 {} 可被 group 或 other 寫入",
                    claim.display()
                );
                assert!(
                    returned.iter().all(|entry| entry.detail.contains(&layer)),
                    "{mode:o}: {returned:?}"
                );
                assert!(released(&connection, "job-1:1"), "{mode:o}: 不擋租約");
            }
        }

        /// H1：上層有一層是 symlink 時拒用。
        #[test]
        fn m5_exit_p12_reclaim_area_rejects_symlinked_ancestor() {
            use std::os::unix::fs::PermissionsExt;
            let directory = tempfile::tempdir().unwrap();
            let real = directory.path().join("claim-real");
            fs::create_dir(&real).unwrap();
            fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
            let claim = directory.path().join("claim");
            std::os::unix::fs::symlink(&real, &claim).unwrap();
            let config = claim_layout_config(directory.path(), &claim);
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");
            let area = real.join("build-cache-reclaim");
            fs::create_dir_all(area.join("leftover")).unwrap();
            fs::write(area.join("leftover/x"), b"left").unwrap();
            fs::set_permissions(&area, fs::Permissions::from_mode(0o700)).unwrap();

            let entries = tick_without_live_pids(&connection, &config);

            assert!(worktree.join("target/debug/x").is_file(), "不搬入");
            assert!(area.join("leftover/x").is_file(), "不 sweep");
            let returned = returned_failures(&entries);
            assert_eq!(returned.len(), 2, "{entries:?}");
            let layer = format!("待清理區的上層 {} 是 symlink", claim.display());
            assert!(
                returned.iter().all(|entry| entry.detail.contains(&layer)),
                "{returned:?}"
            );
            assert!(released(&connection, "job-1:1"));
        }

        /// H1：上層有一層的擁有者不是 root 也不是 daemon 時拒用。非 root 時把「daemon 自己的 uid」
        /// 覆寫成別的值；以 root 執行時把該層 chown 給一般 UID。
        #[test]
        fn m5_exit_p12_reclaim_area_rejects_foreign_owned_ancestor() {
            use std::os::unix::fs::PermissionsExt;
            let directory = tempfile::tempdir().unwrap();
            let claim = directory.path().join("claim");
            fs::create_dir(&claim).unwrap();
            fs::set_permissions(&claim, fs::Permissions::from_mode(0o755)).unwrap();
            let config = claim_layout_config(directory.path(), &claim);
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");
            if current_uid() == Some(0) {
                std::os::unix::fs::chown(&claim, Some(39990), Some(39990)).unwrap();
            } else {
                test_set_build_cache_daemon_uid(Some(u32::MAX - 7));
            }

            let entries = tick_without_live_pids(&connection, &config);
            test_set_build_cache_daemon_uid(None);

            assert!(worktree.join("target/debug/x").is_file(), "不搬入");
            assert!(
                fs::symlink_metadata(reclaim_area(&config)).is_err(),
                "不建立"
            );
            let returned = returned_failures(&entries);
            assert_eq!(returned.len(), 1, "{entries:?}");
            assert!(
                returned[0].detail.contains("不是 root 或 daemon"),
                "{returned:?}"
            );
            assert!(released(&connection, "job-1:1"));
        }

        /// H1：標準配置（上層為 root 或 daemon 擁有、0755）可以使用。
        #[test]
        fn m5_exit_p12_standard_layout_reclaim_area_is_usable() {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let directory = tempfile::tempdir().unwrap();
            let claim = directory.path().join("claim");
            fs::create_dir(&claim).unwrap();
            fs::set_permissions(&claim, fs::Permissions::from_mode(0o755)).unwrap();
            let config = claim_layout_config(directory.path(), &claim);
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");

            let entries = tick_without_live_pids(&connection, &config);

            assert!(fs::symlink_metadata(worktree.join("target")).is_err());
            assert!(returned_failures(&entries).is_empty(), "{entries:?}");
            let area = fs::symlink_metadata(claim.join("build-cache-reclaim")).unwrap();
            assert_eq!(area.mode() & 0o7777, 0o700);
            assert!(staged_entries(&config).is_empty());
            assert!(released(&connection, "job-1:1"));
        }

        /// H1：正式建置沒有信任邊界，一路驗證到 `/`；world-writable 的 /tmp 會被拒絕。
        #[test]
        fn m5_exit_p12_full_ancestor_walk_rejects_world_writable_tmp() {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            test_set_build_cache_trust_boundary(None);
            let tmp = Path::new("/tmp");
            match fs::symlink_metadata(tmp) {
                Ok(metadata)
                    if metadata.is_dir()
                        && !metadata.file_type().is_symlink()
                        && metadata.mode() & 0o002 != 0 => {}
                _ => {
                    eprintln!("/tmp 不是 world-writable 的真目錄，略過");
                    return;
                }
            }
            let Ok(directory) = tempfile::Builder::new().tempdir_in(tmp) else {
                eprintln!("無法在 /tmp 建立暫存目錄，略過");
                return;
            };
            let claim = directory.path().join("claim");
            fs::create_dir(&claim).unwrap();
            fs::set_permissions(&claim, fs::Permissions::from_mode(0o755)).unwrap();
            let error = verify_build_cache_reclaim_ancestors(&claim.join("build-cache-reclaim"))
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("待清理區的上層 /tmp 可被 group 或 other 寫入"),
                "{error}"
            );
        }

        /// H1：worktree root 是相對路徑時，上層走不到 `/`，待清理區直接拒用（不建立、不寫檔）。
        #[test]
        fn m5_exit_p12_relative_reclaim_area_is_rejected() {
            let directory = tempfile::tempdir().unwrap();
            let mut config = p12_config(directory.path());
            config.paths.worktree_root = "m5-exit-p12-relative-claim/worktrees".into();
            let mut doctor = Vec::new();
            let error = build_cache_reclaim_root(&config, true, &mut doctor).unwrap_err();
            assert!(error.to_string().contains("不是絕對路徑"), "{error}");
            assert!(doctor.is_empty());
            assert!(fs::symlink_metadata("m5-exit-p12-relative-claim").is_err());
        }

        /// M2：建立與 chmod 之間中斷留下擁有者正確的 0755 目錄：就地修正為 0700 並寫一筆紀錄，
        /// sweep 與回收照常進行，下一輪不再有紀錄。
        #[test]
        fn m5_exit_p12_interrupted_creation_mode_is_repaired() {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let directory = tempfile::tempdir().unwrap();
            let config = p12_config(directory.path());
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            seed(&connection, 1);
            record_exit(&connection);
            let worktree = builder_worktree(&connection, &config, "job-1");
            let area = reclaim_area(&config);
            fs::create_dir_all(area.join("leftover/debug")).unwrap();
            fs::write(area.join("leftover/debug/x"), b"left").unwrap();
            fs::set_permissions(&area, fs::Permissions::from_mode(0o755)).unwrap();

            let entries = tick_without_live_pids(&connection, &config);

            assert_eq!(
                fs::symlink_metadata(&area).unwrap().mode() & 0o7777,
                0o700,
                "就地修正為 0700"
            );
            let returned = returned_failures(&entries);
            assert_eq!(returned.len(), 1, "{entries:?}");
            assert!(
                returned[0].detail.contains("權限為 0755，已修正為 0700"),
                "{returned:?}"
            );
            assert!(!returned[0].detail.starts_with("error:"));
            assert!(staged_entries(&config).is_empty(), "sweep 與回收照常");
            assert!(fs::symlink_metadata(worktree.join("target")).is_err());
            assert!(released(&connection, "job-1:1"));

            let entries = tick_without_live_pids(&connection, &config);
            assert!(returned_failures(&entries).is_empty(), "{entries:?}");
        }
    }

    /// 決議 #96：只有 fork 呼叫點的 EAGAIN 會帶型別標記；其他來源的 errno 11 不被豁免。
    #[cfg(unix)]
    #[test]
    fn lease_fork_marker_is_typed_and_not_derived_from_errno_or_message() {
        let marked = io::Error::new(
            io::ErrorKind::WouldBlock,
            LeaseForkUnavailableError(io::Error::from_raw_os_error(libc::EAGAIN)),
        );
        assert!(is_lease_fork_unavailable(&marked));
        assert!(marked
            .to_string()
            .contains("Resource temporarily unavailable"));
        let plain = io::Error::from_raw_os_error(libc::EAGAIN);
        assert!(!is_lease_fork_unavailable(&plain));
        assert!(!is_lease_fork_unavailable(&io::Error::other(
            plain.to_string()
        )));
    }
}
