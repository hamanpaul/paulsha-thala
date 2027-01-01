//! retention 與 log 輪替（規格 §11.3、G-16、L2768；WP13）。
//!
//! 規則：只刪「確定已沒有任何人需要」的東西；判定不了（DB 讀不到、找不到 job 列、`current` 讀不到、
//! skill 清單載入失敗）一律保留。每次刪除失敗 → doctor `RetentionFailed`、下一輪重試；retention 的錯誤
//! 永不向上傳、不中止 tick；`DiskCritical` 時提高執行頻率（[`RETENTION_INTERVAL_DISK_CRITICAL`]）。
//!
//! 本模組負責 runtime 目錄、Local 部署的 job HOME／TMPDIR、skill mount、skill cache entry、
//! `/state/backups`、release 目錄、通知 compaction 與 `--log-file` 的寫入與輪替。通知 compaction 在
//! daemon 端執行（m4-g4-r1-rulings (d)）：monitor server 以 [`SubscriptionCursor`] 在記憶體登錄目前連線
//! 訂閱的 cursor（不持久化），其最小值即保護起點。容器模式的 job HOME、TMPDIR、candidate-test 目錄由
//! UID 租約釋放前清理（WP8，§8.1），不在此處理；容器模式另回收已清理完畢的未啟動隔離事故封存（ISO-4，
//! 事故列本身永不刪）；candidate ref 不回收（I4）；ship ref 由 worktree 對帳回收（§10.4）。

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Display;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::digest::Digest;
use thala_domain::ids::JobId;
use thala_domain::job::JobRef;
use thala_domain::projection::{DoctorEntry, DoctorKind, MonitorCursor};
use thala_domain::release::PromotionStateKind;

use crate::config::{DaemonConfig, DeploymentKind};

#[cfg(unix)]
#[path = "platform/unix_log.rs"]
mod unix_log;
#[cfg(windows)]
#[path = "platform/windows_log.rs"]
mod windows_log;

/// 一般情況的 retention 週期。
pub const RETENTION_INTERVAL: Duration = Duration::from_secs(300);
/// `DiskCritical` 時的 retention 週期（§11.3「在 DiskCritical 時提高執行頻率」）。
pub const RETENTION_INTERVAL_DISK_CRITICAL: Duration = Duration::from_secs(30);
/// Local 部署的 job HOME、TMPDIR 在收取後保留的秒數（§11.3：收取後 1 小時）。
pub const LOCAL_JOB_DIRECTORY_GRACE_SECS: u64 = 3_600;
/// skill cache entry 未被引用後保留的秒數（§11.3：30 天）。
pub const SKILL_CACHE_UNREFERENCED_SECS: u64 = 30 * 86_400;
/// 除 current、前一個與進行中 promotion 引用者之外保留的最近 release 數（§11.3）。
pub const RELEASE_KEEP_RECENT: usize = 3;
/// 通知的保留期（§11.3：7 天）。
pub const NOTIFICATION_RETENTION_SECS: u64 = 7 * 86_400;
/// 行程結束時等待 `--log-file` 轉接執行緒寫完剩餘輸出的上限。
const LOG_FILE_FINISH_TIMEOUT: Duration = Duration::from_secs(2);

/// retention 對象的類別（CLI 預覽與 doctor 說明用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Category {
    RuntimeDirectory,
    JobDirectory,
    SkillMount,
    SkillCache,
    Backup,
    Release,
    IsolationArchive,
}

impl Category {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::RuntimeDirectory => "runtime 目錄",
            Self::JobDirectory => "job HOME／TMPDIR",
            Self::SkillMount => "skill mount",
            Self::SkillCache => "skill cache entry",
            Self::Backup => "備份",
            Self::Release => "release 目錄",
            Self::IsolationArchive => "隔離事故封存",
        }
    }
}

type Remover<'a> = dyn FnMut(Category, &Path) -> io::Result<()> + 'a;

struct Pass<'a, 'b> {
    connection: &'a Connection,
    config: &'a DaemonConfig,
    now_unix: u64,
    remove: &'a mut Remover<'b>,
    failures: Vec<DoctorEntry>,
}

impl Pass<'_, '_> {
    fn fail(&mut self, category: Category, path: &Path, job: Option<JobRef>, detail: impl Display) {
        self.failures.push(DoctorEntry {
            kind: DoctorKind::RetentionFailed,
            claim: None,
            job,
            detail: format!("{}：{}：{detail}", category.label(), path.display()),
        });
    }

    fn delete(&mut self, category: Category, path: &Path, job: Option<JobRef>) -> bool {
        match (self.remove)(category, path) {
            Ok(()) => true,
            Err(error) => {
                self.fail(category, path, job, error);
                false
            }
        }
    }
}

/// 執行一次 retention。`remove` 執行實際刪除（daemon 傳 [`remove_path`]；CLI 預覽傳記錄用的閉包）。
/// 回傳本輪的 doctor `RetentionFailed` 項目；任何錯誤都不中止整輪。
pub(crate) fn run_pass(
    connection: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
    remove: &mut Remover<'_>,
) -> Vec<DoctorEntry> {
    let mut pass = Pass {
        connection,
        config,
        now_unix,
        remove,
        failures: Vec::new(),
    };
    runtime_directories(&mut pass);
    if config.deployment == DeploymentKind::Local {
        local_job_directories(&mut pass);
    }
    skill_mounts(&mut pass);
    skill_cache(&mut pass);
    backups(&mut pass);
    releases(&mut pass);
    isolation_archives(&mut pass);
    pass.failures
}

/// 沒有事故的放棄 launch：claim 結案超過 `retention_secs` 後刪除封存（#218）。
///
/// ISO-4：有事故時，未啟動、事故全部已有 owner 裁決與 cleanup 紀錄、且 UID 租約已釋放的 attempt，其封存
/// （`isolation_root` 下的 `launch-abandoned-<job>@<attempt>-<序>-<pid>-<nonce>`）在最後一筆 cleanup 後超過
/// `retention_secs` 才刪。事故列、裁決與清理紀錄 append-only，永不刪；封存只由本規則回收，與 root daemon 對
/// 可寫目錄（HOME／TMP／attempt objects／candidate，見 `uid_lease`）的清理分開。只有 resolution、或只有
/// runtime 為 NULL 都不構成回收條件：仍有未裁決或未清理的事故、launch 中登記、已有 runtime 紀錄或程序樹退出列者
/// 一律保留。Local 部署不回收有事故的封存。
fn isolation_archives(pass: &mut Pass<'_, '_>) {
    let root = PathBuf::from(&pass.config.paths.isolation_root);
    let attempts = match reclaimable_attempts(pass.connection, pass.config.deployment) {
        Ok(attempts) => attempts,
        Err(error) => {
            pass.fail(Category::IsolationArchive, &root, None, error);
            return;
        }
    };
    let due = attempts
        .into_iter()
        .filter(|(_, cleaned)| cleaned.saturating_add(pass.config.retention_secs) <= pass.now_unix)
        .map(|(job, _)| job)
        .collect::<Vec<_>>();
    if due.is_empty() {
        return;
    }
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            pass.fail(Category::IsolationArchive, &root, None, error);
            return;
        }
    };
    let mut archives = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                pass.fail(Category::IsolationArchive, &root, None, error);
                return;
            }
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if let Some(job) = due.iter().find(|job| is_launch_archive_of(&name, job)) {
            archives.push((job.clone(), entry.path()));
        }
    }
    archives.sort_by(|left, right| left.1.cmp(&right.1));
    for (job, path) in archives {
        pass.delete(Category::IsolationArchive, &path, Some(job));
    }
}

/// 回收條件成立的 attempt，與其最後一筆 cleanup 或 claim 結案的時間（unix 秒）。
fn reclaimable_attempts(
    connection: &Connection,
    deployment: DeploymentKind,
) -> rusqlite::Result<Vec<(JobRef, u64)>> {
    // 較早結案的 claim 沒有結案時間，視為已過保留期。
    let mut statement = connection.prepare(
        "SELECT j.job_id, j.attempt,
                CASE WHEN COUNT(i.incident_id) = 0 THEN COALESCE(MAX(k.closure_unix), 0)
                     ELSE MAX(c.cleaned_unix) END
         FROM jobs j
         JOIN claims k ON k.claim_id = j.claim_id
         LEFT JOIN isolation_incidents i ON i.job_id = j.job_id AND i.attempt = j.attempt
         LEFT JOIN isolation_incident_resolutions r ON r.incident_id = i.incident_id
         LEFT JOIN isolation_incident_cleanups c ON c.incident_id = i.incident_id
         WHERE j.state = 'ready' AND j.launch_pending_seq IS NULL
           AND j.runtime_instance_id IS NULL AND j.pid IS NULL AND j.process_start_time IS NULL
           AND j.process_group_id IS NULL AND j.nonce IS NULL AND j.launched_unix IS NULL
           AND NOT EXISTS (SELECT 1 FROM process_tree_exits e
                           WHERE e.job_id = j.job_id AND e.attempt = j.attempt)
           AND NOT EXISTS (SELECT 1 FROM uid_leases l
                           WHERE l.job_id = j.job_id AND l.attempt = j.attempt
                             AND l.released_seq IS NULL)
         GROUP BY j.job_id, j.attempt
         HAVING CASE WHEN COUNT(i.incident_id) = 0 THEN MAX(k.closure_kind) IS NOT NULL
                ELSE ?1 AND COUNT(r.incident_id) = COUNT(*) AND COUNT(c.incident_id) = COUNT(*) END
         ORDER BY j.job_id, j.attempt",
    )?;
    let rows = statement.query_map([deployment == DeploymentKind::Container], |row| {
        Ok((
            JobRef {
                job: JobId::from(row.get::<_, String>(0)?),
                attempt: row.get(1)?,
            },
            row.get::<_, i64>(2)?,
        ))
    })?;
    rows.map(|row| row.map(|(job, cleaned)| (job, u64::try_from(cleaned).unwrap_or(u64::MAX))))
        .collect()
}

/// `name` 是否為 `job` 的放棄 launch 封存（`launch::isolate_paths` 的命名）。其餘名稱一律不碰。
fn is_launch_archive_of(name: &str, job: &JobRef) -> bool {
    let Some(rest) = name.strip_prefix(&format!("launch-abandoned-{}@{}-", job.job, job.attempt))
    else {
        return false;
    };
    let mut parts = rest.splitn(3, '-');
    let (Some(index), Some(pid), Some(nonce)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    digits(index)
        && digits(pid)
        && nonce.len() == 32
        && nonce
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `runtime/job-<id>@<attempt>/`：job 已收取、有退出列、收取後超過 `retention_secs` 才刪（C8 需要
/// 未收取或無退出列者的證據）。收取時間沒有持久化欄位，以目錄內最新的修改時間為下界（收取一定晚於
/// wrapper 最後一次寫入）。
fn runtime_directories(pass: &mut Pass<'_, '_>) {
    let root = PathBuf::from(&pass.config.paths.runtime_root);
    let retention = pass.config.retention_secs;
    for_each_collected_directory(pass, Category::RuntimeDirectory, &root, "job-", retention);
}

/// Local 部署的 job HOME 與 TMPDIR：收取後 1 小時（憑證在收取時已撤銷）。
fn local_job_directories(pass: &mut Pass<'_, '_>) {
    for root in [
        PathBuf::from(&pass.config.paths.job_home_root),
        PathBuf::from(&pass.config.paths.job_tmp_root),
    ] {
        for_each_collected_directory(
            pass,
            Category::JobDirectory,
            &root,
            "",
            LOCAL_JOB_DIRECTORY_GRACE_SECS,
        );
    }
}

/// skill mount：收取後即刪（執行中不刪）。
fn skill_mounts(pass: &mut Pass<'_, '_>) {
    let root = PathBuf::from(&pass.config.paths.skill_mount_root);
    for_each_collected_directory(pass, Category::SkillMount, &root, "", 0);
}

fn for_each_collected_directory(
    pass: &mut Pass<'_, '_>,
    category: Category,
    root: &Path,
    prefix: &str,
    grace_secs: u64,
) {
    let directories = match job_directories(root, prefix) {
        Ok(directories) => directories,
        Err(error) => {
            pass.fail(category, root, None, error);
            return;
        }
    };
    for (job, path) in directories {
        match collected_with_exit(pass.connection, &job) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                pass.fail(category, &path, Some(job), error);
                continue;
            }
        }
        if grace_secs > 0 {
            match newest_modified_unix(&path) {
                Ok(reference) if reference.saturating_add(grace_secs) <= pass.now_unix => {}
                Ok(_) => continue,
                Err(error) => {
                    pass.fail(category, &path, Some(job), error);
                    continue;
                }
            }
        }
        pass.delete(category, &path, Some(job));
    }
}

/// `root` 下名稱為 `<prefix><job>@<attempt>` 的真實目錄（symlink 與其他名稱略過）。
fn job_directories(root: &Path, prefix: &str) -> io::Result<Vec<(JobRef, PathBuf)>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(job) = entry
            .file_name()
            .to_str()
            .and_then(|name| parse_job_directory(name, prefix))
        else {
            continue;
        };
        if entry.file_type()?.is_dir() {
            directories.push((job, entry.path()));
        }
    }
    directories.sort_by(|left, right| left.1.cmp(&right.1));
    Ok(directories)
}

fn parse_job_directory(name: &str, prefix: &str) -> Option<JobRef> {
    let (job, attempt) = name.strip_prefix(prefix)?.rsplit_once('@')?;
    let attempt = attempt
        .parse::<u32>()
        .ok()
        .filter(|attempt| *attempt >= 1)?;
    (!job.is_empty()).then(|| JobRef {
        job: JobId::from(job.to_owned()),
        attempt,
    })
}

/// job 已收取且有 process-tree 退出列；找不到 job 列回 `false`（保留）。
fn collected_with_exit(connection: &Connection, job: &JobRef) -> rusqlite::Result<bool> {
    connection
        .query_row(
            "SELECT j.terminal_collected = 1 AND EXISTS(
                 SELECT 1 FROM process_tree_exits e
                 WHERE e.job_id = j.job_id AND e.attempt = j.attempt)
             FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map(|value| value.unwrap_or(false))
}

/// 目錄本身與其直接子項中最新的修改時間（unix 秒）。讀不到時間者視為「現在之後」（保留）。
fn newest_modified_unix(path: &Path) -> io::Result<u64> {
    let mut newest = modified_unix(&fs::symlink_metadata(path)?);
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            if let Ok(metadata) = entry.metadata() {
                newest = newest.max(modified_unix(&metadata));
            }
        }
    }
    Ok(newest)
}

fn modified_unix(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(u64::MAX, |duration| duration.as_secs())
}

/// skill cache entry：不在目前清單、未被 retention 期內任何 job 的清單引用、且 30 天未更新才刪
/// （X6：保留 job 必須可重新 materialize）。「retention 期內的 job」取寬鬆的超集合：未收取、所屬 claim
/// 未結案，或 runtime 目錄仍在者。
fn skill_cache(pass: &mut Pass<'_, '_>) {
    let root = PathBuf::from(&pass.config.paths.skill_cache_root);
    let referenced = match referenced_skill_digests(pass.connection, pass.config) {
        Ok(referenced) => referenced,
        Err(error) => {
            pass.fail(Category::SkillCache, &root, None, error);
            return;
        }
    };
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            pass.fail(Category::SkillCache, &root, None, error);
            return;
        }
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let Some(digest) = entry.file_name().to_str().and_then(parse_digest) else {
            continue;
        };
        if referenced.contains(&digest) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if metadata.is_dir()
            && modified_unix(&metadata).saturating_add(SKILL_CACHE_UNREFERENCED_SECS)
                <= pass.now_unix
        {
            candidates.push(entry.path());
        }
    }
    candidates.sort_unstable();
    for path in candidates {
        pass.delete(Category::SkillCache, &path, None);
    }
}

fn parse_digest(name: &str) -> Option<Digest> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

fn referenced_skill_digests(
    connection: &Connection,
    config: &DaemonConfig,
) -> Result<BTreeSet<Digest>, String> {
    let sql_error = |error: rusqlite::Error| format!("讀取 skill 清單引用失敗：{error}");
    let mut lists = BTreeSet::new();
    if let Some(latest) = connection
        .query_row(
            "SELECT body_digest FROM snapshots s WHERE kind = 'skill_list'
               AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
             ORDER BY observed_seq DESC, snapshot_id DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sql_error)?
    {
        lists.insert(latest);
    }
    let mut statement = connection
        .prepare(
            "SELECT j.job_id, j.attempt, j.skill_list_digest, j.terminal_collected = 1,
                    c.closure_kind IS NULL
             FROM jobs j JOIN claims c ON c.claim_id = j.claim_id",
        )
        .map_err(sql_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, bool>(4)?,
            ))
        })
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)?;
    let runtime_root = Path::new(&config.paths.runtime_root);
    for (job, attempt, list, collected, claim_open) in rows {
        let runtime_present =
            fs::symlink_metadata(runtime_root.join(format!("job-{job}@{attempt}"))).is_ok();
        if !collected || claim_open || runtime_present {
            lists.insert(list);
        }
    }
    let mut digests = BTreeSet::new();
    for list in lists {
        let digest =
            parse_digest(&list).ok_or_else(|| format!("skill 清單 digest 無效：{list}"))?;
        match thala_store::facts::load_skill_list_by_digest(connection, &digest) {
            Ok(Some(snapshot)) => {
                digests.extend(snapshot.entries.into_iter().map(|entry| entry.digest))
            }
            Ok(None) => return Err(format!("skill 清單 {list} 無法載入，略過 skill cache 清理")),
            Err(error) => return Err(format!("skill 清單 {list} 載入失敗：{error}")),
        }
    }
    Ok(digests)
}

/// 進行中（未到 Healthy、RolledBack、Refused）的 promotion。
fn in_progress(state: PromotionStateKind) -> bool {
    !matches!(
        state,
        PromotionStateKind::Healthy | PromotionStateKind::RolledBack | PromotionStateKind::Refused
    )
}

/// `/state/backups` 的共用保留判定（retention 與 release 的 retain_backups 共用）：只看 `*.sqlite`
/// 一般檔（`symlink_metadata`，不跟隨連結，讀不到 metadata 的略過），超過 `backup_keep` 份時由舊到新
/// 逐一交給 `delete`，直到剩 `backup_keep` 份；進行中 promotion 引用的備份不交出（§9.5）。
/// `delete` 回報該檔的處理結果（[`BackupOutcome`]）：已刪與判定選中但呼叫端不刪都計入剩餘數（走訪在與
/// retention 相同的位置停止），刪除失敗不計；目錄不存在視為沒有備份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackupOutcome {
    /// 已刪除。
    Deleted,
    /// 判定選中但呼叫端不刪（例如沒有 promotion 紀錄）；仍算已處理。
    Declined,
    /// 刪除失敗；不計入剩餘數。
    Failed,
}

pub(crate) fn prune_backups(
    connection: &rusqlite::Connection,
    config: &crate::config::DaemonConfig,
    mut delete: impl FnMut(&Path) -> BackupOutcome,
) -> io::Result<()> {
    let directory = Path::new(&config.paths.state_dir).join("backups");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "sqlite")
        {
            files.push((modified_unix(&metadata), path));
        }
    }
    let keep = usize::try_from(config.backup_keep).unwrap_or(usize::MAX);
    if files.len() <= keep {
        return Ok(());
    }
    let referenced = thala_store::facts::load_release_promotions(connection)
        .map_err(io::Error::other)?
        .into_iter()
        .filter(|promotion| in_progress(promotion.state))
        .filter_map(|promotion| promotion.backup)
        .filter_map(|backup| Path::new(&backup).file_name().map(|name| name.to_owned()))
        .collect::<BTreeSet<OsString>>();
    files.sort_unstable();
    let mut remaining = files.len();
    for (_, path) in files {
        if remaining <= keep {
            break;
        }
        if path
            .file_name()
            .is_some_and(|name| referenced.contains(name))
        {
            continue;
        }
        if delete(&path) != BackupOutcome::Failed {
            remaining -= 1;
        }
    }
    Ok(())
}

/// `/state/backups`：呼叫共用判定 [`prune_backups`]。
fn backups(pass: &mut Pass<'_, '_>) {
    let directory = Path::new(&pass.config.paths.state_dir).join("backups");
    let (connection, config) = (pass.connection, pass.config);
    let mut failed = Vec::new();
    let result = prune_backups(connection, config, |path| {
        match (pass.remove)(Category::Backup, path) {
            Ok(()) => BackupOutcome::Deleted,
            Err(error) => {
                failed.push((path.to_path_buf(), error));
                BackupOutcome::Failed
            }
        }
    });
    for (path, error) in failed {
        pass.fail(Category::Backup, &path, None, error);
    }
    if let Err(error) = result {
        pass.fail(Category::Backup, &directory, None, error);
    }
}

/// release 目錄：current、前一個、進行中 promotion 引用者與最近 3 個（依安裝序）一律保留；沒有
/// `release_records` 列的目錄來源不明，保留；`current` 讀不到時整步略過。
fn releases(pass: &mut Pass<'_, '_>) {
    let root = PathBuf::from(&pass.config.paths.release_root);
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            pass.fail(Category::Release, &root, None, error);
            return;
        }
    };
    let mut directories = BTreeMap::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with("build-") && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            directories.insert(name, entry.path());
        }
    }
    if directories.is_empty() {
        return;
    }
    let current_link = root.join("current");
    let current = match fs::read_link(&current_link) {
        Ok(target) => match target.file_name().and_then(|name| name.to_str()) {
            Some(name) => name.to_owned(),
            None => {
                pass.fail(Category::Release, &current_link, None, "current 指向無效");
                return;
            }
        },
        Err(error) => {
            pass.fail(
                Category::Release,
                &current_link,
                None,
                format!("無法判定 current，略過 release 清理：{error}"),
            );
            return;
        }
    };
    let promotions = match thala_store::facts::load_release_promotions(pass.connection) {
        Ok(promotions) => promotions,
        Err(error) => {
            pass.fail(Category::Release, &root, None, error);
            return;
        }
    };
    let installed = match installed_releases(pass.connection) {
        Ok(installed) => installed,
        Err(error) => {
            pass.fail(Category::Release, &root, None, error);
            return;
        }
    };
    let mut protected = BTreeSet::from([current.clone()]);
    if let Some(previous) = promotions
        .iter()
        .rev()
        .find(|promotion| {
            promotion.to.0 == current && promotion.state != PromotionStateKind::Refused
        })
        .and_then(|promotion| promotion.from.clone())
    {
        protected.insert(previous.0);
    }
    for promotion in promotions
        .iter()
        .filter(|promotion| in_progress(promotion.state))
    {
        protected.insert(promotion.to.0.clone());
        if let Some(from) = &promotion.from {
            protected.insert(from.0.clone());
        }
    }
    let mut recent = directories
        .keys()
        .filter_map(|name| installed.get(name).map(|seq| (*seq, name.clone())))
        .collect::<Vec<_>>();
    recent.sort_by(|left, right| right.cmp(left));
    protected.extend(
        recent
            .into_iter()
            .take(RELEASE_KEEP_RECENT)
            .map(|(_, name)| name),
    );
    for (name, path) in directories {
        if protected.contains(&name) || !installed.contains_key(&name) {
            continue;
        }
        pass.delete(Category::Release, &path, None);
    }
}

fn installed_releases(connection: &Connection) -> rusqlite::Result<BTreeMap<String, i64>> {
    let mut statement =
        connection.prepare("SELECT release_id, installed_seq FROM release_records")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    rows.collect()
}

/// `--log-file` 超過 `max_bytes` 時輪替成 `<檔名>.1`（只留一份，覆寫舊的 `.1`）；回傳是否輪替。
/// 寫入端必須在輪替後重新開檔（以 append 模式開著的舊描述元會繼續寫進 `.1`）。
pub fn rotate_log_file(path: &Path, max_bytes: u64) -> io::Result<bool> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() <= max_bytes {
        return Ok(false);
    }
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    fs::rename(path, PathBuf::from(rotated))?;
    Ok(true)
}

/// 實際刪除：目錄先用 `remove_dir_all`，權限不足時再清除唯讀目錄；其他以 `remove_file`，已不存在視為成功。
pub(crate) fn remove_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => match fs::remove_dir_all(path) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                crate::skills::remove_readonly_tree(path)
            }
            result => result,
        },
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

struct RetentionState {
    last_run: Option<Instant>,
    entries: Vec<DoctorEntry>,
    worker: Option<mpsc::Receiver<Vec<DoctorEntry>>>,
}

static STATE: Mutex<RetentionState> = Mutex::new(RetentionState {
    last_run: None,
    entries: Vec::new(),
    worker: None,
});

fn with_state<T>(action: impl FnOnce(&mut RetentionState) -> T) -> T {
    let mut state = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    action(&mut state)
}

fn current_interval() -> Duration {
    if crate::disk::critical_active() {
        RETENTION_INTERVAL_DISK_CRITICAL
    } else {
        RETENTION_INTERVAL
    }
}

/// Queue retention on a dedicated worker. Its own connection is held only during the pass;
/// the daemon keeps polling and previous doctor failures stay visible until the retry finishes.
pub fn tick(_connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let config = config.clone();
    tick_with_work(Instant::now(), move || {
        let mut entries = Vec::new();
        let outcome = (|| -> io::Result<()> {
            let connection = thala_store::connection::open_checked(
                Path::new(&config.paths.state_db),
                &crate::cli::current_schema_range(),
                true,
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
            entries = run_pass(&connection, &config, unix_now(), &mut |_, path| {
                remove_path(path)
            });
            compact_notifications(&connection, protection_start(), unix_now())
                .map_err(|error| io::Error::other(error.to_string()))?;
            Ok(())
        })();
        if let Err(error) = &outcome {
            entries.push(retention_error(format!("retention：{error}")));
        }
        let _ = crate::storage_fault::daemon_result(outcome, &config);
        entries
    });
    Ok(())
}

fn retention_error(detail: String) -> DoctorEntry {
    DoctorEntry {
        kind: DoctorKind::RetentionFailed,
        claim: None,
        job: None,
        detail,
    }
}

fn tick_with_work(now: Instant, work: impl FnOnce() -> Vec<DoctorEntry> + Send + 'static) {
    let interval = current_interval();
    with_state(|state| {
        if let Some(receiver) = &state.worker {
            match receiver.try_recv() {
                Ok(entries) => {
                    state.entries = entries;
                    state.worker = None;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    state.entries = vec![retention_error("retention worker stopped".into())];
                    state.worker = None;
                }
            }
        }
        if state
            .last_run
            .is_some_and(|previous| now.saturating_duration_since(previous) < interval)
        {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new()
            .name("thala-retention".into())
            .spawn(move || {
                let entries = work();
                for entry in &entries {
                    eprintln!("{} warn RetentionFailed {}", unix_now(), entry.detail);
                }
                let _ = sender.send(entries);
            }) {
            Ok(_) => {
                state.last_run = Some(now);
                state.worker = Some(receiver);
            }
            Err(error) => {
                state.entries = vec![retention_error(format!("retention worker：{error}"))]
            }
        }
    });
}

/// 通知 compaction（§11.3）：刪除 seq 小於保護起點（`protect_from`；`None`＝沒有有效訂閱）且超過
/// [`NOTIFICATION_RETENTION_SECS`] 的通知。過期 cursor 由 `events_after` 回 `CursorExpired`（M3 規則）。
pub(crate) fn compact_notifications(
    connection: &Connection,
    protect_from: Option<MonitorCursor>,
    now_unix: u64,
) -> Result<usize, thala_store::connection::StoreError> {
    thala_store::write::compact_notifications(
        connection,
        protect_from,
        now_unix.saturating_sub(NOTIFICATION_RETENTION_SECS),
    )
}

static SUBSCRIPTIONS: Mutex<BTreeMap<u64, MonitorCursor>> = Mutex::new(BTreeMap::new());
static NEXT_SUBSCRIPTION: AtomicU64 = AtomicU64::new(0);

fn with_subscriptions<T>(action: impl FnOnce(&mut BTreeMap<u64, MonitorCursor>) -> T) -> T {
    let mut subscriptions = SUBSCRIPTIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    action(&mut subscriptions)
}

/// monitor 一條訂閱連線在記憶體登錄的 cursor（m4-g4-r1-rulings (d)；不持久化、不新增表或檔案格式）。
/// 訂閱推進時以 [`SubscriptionCursor::advance`] 更新；drop（連線結束）即登出。
pub(crate) struct SubscriptionCursor {
    id: u64,
}

impl SubscriptionCursor {
    pub(crate) fn register(cursor: MonitorCursor) -> Self {
        let id = NEXT_SUBSCRIPTION.fetch_add(1, Ordering::Relaxed);
        with_subscriptions(|subscriptions| subscriptions.insert(id, cursor));
        Self { id }
    }

    pub(crate) fn advance(&self, cursor: MonitorCursor) {
        with_subscriptions(|subscriptions| subscriptions.insert(self.id, cursor));
    }
}

impl Drop for SubscriptionCursor {
    fn drop(&mut self) {
        with_subscriptions(|subscriptions| subscriptions.remove(&self.id));
    }
}

/// 通知 compaction 的保護起點：目前全部有效訂閱 cursor 的最小值；沒有訂閱時為 `None`。
pub(crate) fn protection_start() -> Option<MonitorCursor> {
    with_subscriptions(|subscriptions| subscriptions.values().min().copied())
}

#[allow(clippy::incompatible_msrv)]
struct LogFileTee {
    original: Option<fs::File>,
    writer: Option<io::PipeWriter>,
    finished: mpsc::Receiver<()>,
}

static LOG_FILE: Mutex<Option<LogFileTee>> = Mutex::new(None);

/// Core writes its own log and inherits the original stderr, never the daemon tee pipe.
pub fn configure_core_log(
    command: &mut std::process::Command,
    config: &DaemonConfig,
) -> io::Result<()> {
    let slot = LOG_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(original) = slot.as_ref().and_then(|tee| tee.original.as_ref()) {
        configure_core_log_to(command, config, original)?;
    }
    Ok(())
}

fn configure_core_log_to(
    command: &mut std::process::Command,
    config: &DaemonConfig,
    original: &fs::File,
) -> io::Result<()> {
    command
        .arg("--log-file")
        .arg(Path::new(&config.paths.state_dir).join("core.log"));
    command.stderr(std::process::Stdio::from(original.try_clone()?));
    Ok(())
}

/// `--log-file`（§3.9、§11.3）：本行程之後寫到 stderr 的內容照常寫 stderr（docker json-file 輪替），
/// 同時附加到 `path`；檔案超過 `max_bytes` 時輪替成 `<檔名>.1`（只留一份）。由 daemon 與 Core 的
/// `main` 在載入設定後呼叫一次；結束前呼叫 [`finish_log_file`] 寫完剩餘輸出。
#[allow(clippy::incompatible_msrv)]
pub fn install_log_file(path: &Path, max_bytes: u64) -> io::Result<()> {
    let mut slot = LOG_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "--log-file is already installed",
        ));
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    // 先確認檔案可寫，錯誤直接回給呼叫端（而不是在轉接執行緒裡默默失敗）。
    drop(open_log_file(path)?);
    let (reader, writer) = io::pipe()?;
    #[cfg(unix)]
    let original = {
        use std::os::fd::AsFd;
        unix_log::redirect_stderr(writer.as_fd())?
    };
    #[cfg(windows)]
    let original = {
        use std::os::windows::io::AsHandle;
        windows_log::redirect_stderr(writer.as_handle())?
    };
    let echo = original.try_clone()?;
    let (done, finished) = mpsc::channel();
    let log_path = path.to_path_buf();
    thread::Builder::new()
        .name("thala-log-file".to_owned())
        .spawn(move || {
            copy_log_stream(reader, echo, &log_path, max_bytes);
            let _ = done.send(());
        })?;
    *slot = Some(LogFileTee {
        original: Some(original),
        writer: Some(writer),
        finished,
    });
    Ok(())
}

/// 還原 stderr 並等待 `--log-file` 轉接執行緒寫完剩餘輸出（最多 [`LOG_FILE_FINISH_TIMEOUT`]；子行程
/// 仍持有轉接管線時不無限等待）。未安裝時不動作。
pub fn finish_log_file() {
    let Some(mut tee) = LOG_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
    else {
        return;
    };
    if let Some(original) = tee.original.take() {
        #[cfg(unix)]
        let restored = {
            use std::os::fd::AsFd;
            unix_log::replace_stderr(original.as_fd())
        };
        #[cfg(windows)]
        let restored = {
            use std::os::windows::io::AsHandle;
            windows_log::replace_stderr(original.as_handle())
        };
        if restored.is_err() {
            return;
        }
        // Windows 的 SetStdHandle 不複製 handle：還原後的 stderr 必須保持開啟到行程結束。
        std::mem::forget(original);
    }
    drop(tee.writer.take());
    let _ = tee.finished.recv_timeout(LOG_FILE_FINISH_TIMEOUT);
}

fn open_log_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().create(true).append(true).open(path)
}

/// 把 `reader` 的內容逐段寫到 `echo`（原本的 stderr）與 `path`；每段寫完後檢查是否超過 `max_bytes`，
/// 超過即輪替並重新開檔。任一端寫入失敗都不中止另一端；log 檔開不了時下一段再試。
fn copy_log_stream(mut reader: impl Read, mut echo: impl Write, path: &Path, max_bytes: u64) {
    let mut file = open_log_file(path).ok();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let chunk = &buffer[..read];
        let _ = echo.write_all(chunk);
        if file.is_none() {
            file = open_log_file(path).ok();
        }
        if let Some(open) = file.as_mut() {
            if open.write_all(chunk).is_err() {
                file = None;
            }
        }
        if rotate_log_file(path, max_bytes).unwrap_or(false) {
            file = open_log_file(path).ok();
        }
    }
    let _ = echo.flush();
}

/// 最近一輪的 doctor `RetentionFailed` 項目（下一輪重試成功即消失）。
pub fn doctor_entries() -> Vec<DoctorEntry> {
    with_state(|state| state.entries.clone())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_store::connection::open_in_memory;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    const DAY: u64 = 86_400;

    struct Fixture {
        _temporary: tempfile::TempDir,
        root: PathBuf,
        connection: Connection,
        config: DaemonConfig,
        claim: String,
        skill_list: Digest,
        skill: Digest,
    }

    impl Fixture {
        fn new() -> Self {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().to_path_buf();
            let connection = thala_store::connection::open_fixture_in_memory().unwrap();
            let facts = ClaimFactsBuilder::development_m3().build();
            write_claim_facts_fixture(&connection, &facts).unwrap();
            let plan = facts.plan.as_ref().unwrap();
            let skill =
                thala_store::facts::load_skill_list_by_digest(&connection, &plan.skill_list_digest)
                    .unwrap()
                    .expect("fixture skill list")
                    .entries[0]
                    .digest;
            let mut config = test_config(&root);
            config.retention_secs = 14 * DAY;
            Self {
                _temporary: temporary,
                root,
                connection,
                config,
                claim: facts.claim.id.to_string(),
                skill_list: plan.skill_list_digest,
                skill,
            }
        }

        /// 以 SQL 種入一個 job 列：`collected` 決定是否已收取，`exited` 決定是否有退出列。
        fn job(&self, job: &str, collected: bool, exited: bool) {
            let state = if collected { "terminal" } else { "launched" };
            self.connection
                .execute(
                    "INSERT INTO jobs(
                       job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                       shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                       skill_list_digest, reservation_id, generation, state, is_current,
                       terminal_collected, runtime_instance_id, pid, process_start_time,
                       process_group_id, nonce, created_seq, launched_unix, launch_pending_seq,
                       expected_build_id
                     ) VALUES (?1, 1, ?2, 'build', 'builder', 'codex', 'model',
                       'bash', 'stage-digest', 'input-digest', '{\"expected_build\":null}',
                       ?3, ?4, 1, ?5, 1, ?6, 'runtime-retention', 101, 202, 303, ?7, 100, 100,
                       NULL, NULL)",
                    params![
                        job,
                        self.claim,
                        self.skill_list.to_string(),
                        format!("reservation-{job}"),
                        state,
                        collected,
                        format!("nonce-{job}"),
                    ],
                )
                .unwrap();
            if exited {
                self.connection
                    .execute(
                        "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                         VALUES (?1, 1, 'runtime-retention', 'daemon', 'tree_exited', 101)",
                        [job],
                    )
                    .unwrap();
            }
        }

        fn directory(&self, relative: &str) -> PathBuf {
            let path = self.root.join(relative);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("marker.json"), b"{}").unwrap();
            path
        }

        /// ISO-4：從未 launch 的 current Ready attempt（runtime 欄位全 NULL；stage 以 job 名區分）。
        fn unlaunched(&self, job: &str) -> JobRef {
            self.connection
                .execute(
                    "INSERT INTO jobs(
                       job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                       shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                       skill_list_digest, reservation_id, generation, state, is_current,
                       terminal_collected, created_seq
                     ) VALUES (?1, 1, ?2, ?1, 'builder', 'codex', 'model', 'bash', 'stage-digest',
                       'input-digest', '{\"expected_build\":null}', ?3, ?4, 1, 'ready', 1, 0, 100)",
                    params![
                        job,
                        self.claim,
                        self.skill_list.to_string(),
                        format!("reservation-{job}"),
                    ],
                )
                .unwrap();
            JobRef {
                job: JobId::from(job.to_owned()),
                attempt: 1,
            }
        }

        fn incident(&self, job: &JobRef, phase: &str) -> String {
            thala_store::write::record_isolation_incident(
                &self.connection,
                job,
                &thala_domain::ids::ClaimId::from(self.claim.clone()),
                phase,
                "leak",
                "peer readable",
                10,
            )
            .unwrap()
        }

        fn resolve(&self, incident: &str) {
            thala_store::write::resolve_isolation_incident(
                &self.connection,
                incident,
                "retry",
                "owner retry",
                20,
                0,
            )
            .unwrap();
        }

        fn clean(&self, incident: &str, cleaned_unix: u64) {
            thala_store::write::record_isolation_cleanup(
                &self.connection,
                incident,
                "attempt cleaned",
                cleaned_unix,
            )
            .unwrap();
        }

        fn incident_rows(&self) -> i64 {
            self.connection
                .query_row(
                    "SELECT (SELECT count(*) FROM isolation_incidents)
                          + (SELECT count(*) FROM isolation_incident_resolutions)
                          + (SELECT count(*) FROM isolation_incident_cleanups)",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        }

        fn run(&self, now_unix: u64) -> (Vec<DoctorEntry>, Vec<(Category, PathBuf)>) {
            let mut removed = Vec::new();
            let failures = run_pass(
                &self.connection,
                &self.config,
                now_unix,
                &mut |category, path| {
                    removed.push((category, path.to_path_buf()));
                    remove_path(path)
                },
            );
            (failures, removed)
        }
    }

    #[cfg(unix)]
    #[test]
    fn readonly_skill_mounts_and_cache_are_retained_or_removed() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let fixture = Fixture::new();
        fixture.job("done", true, true);
        fixture.job("active", false, false);
        let source = fixture.root.join("source");
        let skill = source.join("gen-1/demo");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: demo\n---\n",
        )
        .unwrap();
        fs::write(source.join("gen-1/.complete"), b"ok").unwrap();
        symlink("gen-1", source.join("current")).unwrap();
        let cache = fixture.root.join("cache");
        let snapshot =
            crate::skills::scan_skill_root(&source, &cache, thala_domain::ids::Seq(1)).unwrap();
        let entry = cache.join(snapshot.entries[0].digest.to_string());
        let mounts = fixture.root.join("mounts");
        fs::create_dir_all(&mounts).unwrap();
        for name in ["done", "active"] {
            crate::skills::materialize_skills(
                &cache,
                &source,
                &mounts.join(format!("{name}@1")),
                JobRef {
                    job: JobId::from(name),
                    attempt: 1,
                },
                &snapshot,
            )
            .unwrap();
            assert_eq!(
                fs::metadata(mounts.join(format!("{name}@1/demo")))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o555
            );
        }
        let (failures, _) = fixture.run(unix_now() + 31 * DAY);
        let kept_mode = fs::metadata(mounts.join("active@1/demo"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let done_exists = mounts.join("done@1").exists();
        let cache_exists = entry.exists();
        crate::skills::remove_skill_mount(&mounts.join("active@1")).unwrap();
        if done_exists {
            crate::skills::remove_skill_mount(&mounts.join("done@1")).unwrap();
        }
        if cache_exists {
            crate::skills::remove_skill_mount(&entry).unwrap();
        }
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!done_exists);
        assert_eq!(kept_mode, 0o555);
        assert!(!cache_exists);
    }

    #[cfg(unix)]
    #[test]
    fn readonly_release_and_job_home_are_removed() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let fixture = Fixture::new();
        fixture.job("done", true, true);
        let home = fixture.directory("homes/done@1");
        let child = home.join("readonly");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("file"), b"data").unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o555)).unwrap();
        release_fixture(
            &fixture,
            &["build-a", "build-b", "build-c", "build-d", "build-e"],
        );
        symlink("build-e", fixture.root.join("releases/current")).unwrap();
        let old = fixture.root.join("releases/build-a");
        fs::set_permissions(&old, fs::Permissions::from_mode(0o555)).unwrap();
        let (failures, _) = fixture.run(unix_now() + 2 * 3600);
        let home_exists = home.exists();
        let old_exists = old.exists();
        if home_exists {
            crate::skills::remove_skill_mount(&home).unwrap();
        }
        if old_exists {
            crate::skills::remove_skill_mount(&old).unwrap();
        }
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!home_exists && !old_exists);
    }

    #[cfg(unix)]
    #[test]
    fn readonly_mount_does_not_change_external_links() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let fixture = Fixture::new();
        fixture.job("done", true, true);
        let mount = fixture.directory("mounts/done@1");
        let outside = fixture.root.join("outside");
        fs::create_dir(&outside).unwrap();
        let outside_mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
        let file = outside.join("file");
        fs::write(&file, b"external").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        fs::hard_link(&file, mount.join("hardlink")).unwrap();
        symlink(&file, mount.join("file-link")).unwrap();
        symlink(&outside, mount.join("dir-link")).unwrap();
        fs::set_permissions(&mount, fs::Permissions::from_mode(0o555)).unwrap();
        let (failures, _) = fixture.run(unix_now());
        let exists = mount.exists();
        if exists {
            crate::skills::remove_skill_mount(&mount).unwrap();
        }
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!exists);
        assert!(outside.is_dir());
        assert_eq!(
            fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
            outside_mode
        );
        assert_eq!(fs::read(&file).unwrap(), b"external");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o444
        );
    }

    #[test]
    fn s17f_retention_never_deletes_uncollected_runtime_dir() {
        let fixture = Fixture::new();
        fixture.job("job-uncollected", false, false);
        fixture.job("job-no-exit", true, false);
        fixture.job("job-done", true, true);
        let uncollected = fixture.directory("runtime/job-job-uncollected@1");
        let no_exit = fixture.directory("runtime/job-job-no-exit@1");
        let done = fixture.directory("runtime/job-job-done@1");
        let unknown = fixture.directory("runtime/job-not-in-db@1");

        let within = unix_now() + 13 * DAY;
        let (failures, removed) = fixture.run(within);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            removed.is_empty(),
            "nothing is past retention yet: {removed:?}"
        );

        let past = unix_now() + 15 * DAY;
        let (failures, removed) = fixture.run(past);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(removed, vec![(Category::RuntimeDirectory, done.clone())]);
        assert!(!done.exists());
        assert!(
            uncollected.exists(),
            "uncollected runtime evidence is kept (C8)"
        );
        assert!(
            no_exit.exists(),
            "a collected job without an exit row is kept"
        );
        assert!(
            unknown.exists(),
            "a directory without a job row is left to rediscovery"
        );
    }

    #[test]
    fn s17f_retention_keeps_cache_referenced_by_retained_jobs() {
        let mut fixture = Fixture::new();
        // A ten-day-old collected job whose runtime directory is still retained references the
        // fixture skill list; the current list (latest snapshot) is replaced by an empty one.
        fixture.job("job-ten-days", true, true);
        fixture.directory("runtime/job-job-ten-days@1");
        fixture
            .connection
            .execute(
                "UPDATE claims SET closure_kind = 'reject', closure_seq = 999,
                   closure_json = '{\"reason\":\"fixture\"}' WHERE claim_id = ?1",
                [&fixture.claim],
            )
            .unwrap();
        let empty = thala_domain::skill::SkillListSnapshot {
            entries: Vec::new(),
            scanned_seq: thala_domain::ids::Seq(10_000),
            source: None,
        };
        thala_store::write::insert_snapshot(
            &fixture.connection,
            &thala_domain::snapshot::Snapshot::new(
                thala_domain::snapshot::SnapshotKind::SkillList,
                thala_domain::ids::Seq(10_000),
                thala_domain::snapshot::SnapshotBody::SkillList(empty),
            )
            .unwrap(),
        )
        .unwrap();
        let referenced = fixture.directory(&format!("cache/{}", fixture.skill));
        let unreferenced = fixture.directory(&format!("cache/{}", Digest::of("skill:unused")));
        let not_a_digest = fixture.directory("cache/.tmp-123");
        // 假時鐘前進 31 天使 cache entry 超過 30 天；runtime 保留期設為 40 天，代表該 job（實際 10 天前收取）
        // 仍在 runtime 目錄保留期內。
        fixture.config.retention_secs = 40 * DAY;

        let (failures, removed) = fixture.run(unix_now() + 31 * DAY);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            referenced.exists(),
            "the retained job can still materialize its skills"
        );
        assert!(
            !unreferenced.exists(),
            "an unreferenced old entry is removed"
        );
        assert!(not_a_digest.exists(), "non-entry names are never touched");
        assert!(removed.contains(&(Category::SkillCache, unreferenced.clone())));
        assert!(!removed.iter().any(|(_, path)| path == &referenced));

        // Once the job's runtime directory is gone and its claim is closed, nothing references it.
        fs::remove_dir_all(fixture.root.join("runtime/job-job-ten-days@1")).unwrap();
        let (failures, _) = fixture.run(unix_now() + 31 * DAY);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!referenced.exists());
    }

    #[test]
    fn s17f_retention_failure_reports_and_retries() {
        let fixture = Fixture::new();
        fixture.job("job-locked", true, true);
        fixture.job("job-z-removable", true, true);
        let locked = fixture.directory("mounts/job-locked@1");
        let removable = fixture.directory("mounts/job-z-removable@1");
        fs::create_dir_all(&fixture.config.paths.state_dir).unwrap();
        fixture
            .connection
            .execute("VACUUM INTO ?1", [&fixture.config.paths.state_db])
            .unwrap();
        let config = fixture.config.clone();
        let failed_path = locked.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let now = Instant::now();
        tick_with_work(now, move || {
            let connection =
                thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
            run_pass(&connection, &config, unix_now(), &mut |_, path| {
                if path == failed_path {
                    started_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    remove_path(path)
                }
            })
        });
        assert!(
            now.elapsed() < Duration::from_millis(200),
            "retention must not block tick"
        );
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // While deletion is pending, polling tick must return without waiting for it.
        tick_with_work(now, || panic!("one retention worker at a time"));
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while doctor_entries().is_empty() && Instant::now() < deadline {
            tick_with_work(now, || panic!("must respect the retention interval"));
            thread::yield_now();
        }
        let failures = doctor_entries();
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].kind, DoctorKind::RetentionFailed);
        assert_eq!(
            failures[0].job.as_ref().map(|job| job.job.as_ref()),
            Some("job-locked")
        );
        assert!(locked.exists());
        assert!(
            !removable.exists(),
            "failure of the first target must not stop the second deletion"
        );

        let config = fixture.config.clone();
        let next = now + RETENTION_INTERVAL;
        tick_with_work(next, move || {
            let connection =
                thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
            run_pass(&connection, &config, unix_now(), &mut |_, path| {
                remove_path(path)
            })
        });
        assert!(
            !doctor_entries().is_empty(),
            "previous failures remain until retry completes"
        );
        while !doctor_entries().is_empty() && Instant::now() < deadline {
            tick_with_work(next, || panic!("must not start a duplicate retry"));
            thread::yield_now();
        }
        assert!(
            doctor_entries().is_empty(),
            "successful retry clears doctor entries"
        );
        assert!(!locked.exists());
    }

    #[test]
    fn s17f_retention_skill_mount_and_local_job_home_follow_collection() {
        let fixture = Fixture::new();
        fixture.job("job-running", false, false);
        fixture.job("job-collected", true, true);
        let running_mount = fixture.directory("mounts/job-running@1");
        let running_home = fixture.directory("homes/job-running@1");
        let collected_mount = fixture.directory("mounts/job-collected@1");
        let collected_home = fixture.directory("homes/job-collected@1");

        let (failures, _) = fixture.run(unix_now());
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            running_mount.exists() && running_home.exists(),
            "running job keeps both"
        );
        assert!(
            !collected_mount.exists(),
            "skill mount is removed right after collection"
        );
        assert!(
            collected_home.exists(),
            "Local job HOME waits one hour after collection"
        );

        let (failures, _) = fixture.run(unix_now() + LOCAL_JOB_DIRECTORY_GRACE_SECS + 60);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!collected_home.exists());
        assert!(running_home.exists());
    }

    /// `launch::isolate_paths` 對放棄 launch 的命名：`launch-abandoned-<job>@<attempt>-<序>-<pid>-<nonce>`。
    fn archive_name(job: &str, attempt: u32, index: u32) -> String {
        format!(
            "launch-abandoned-{job}@{attempt}-{index}-4242-{}",
            "0123456789abcdef".repeat(2)
        )
    }

    fn archive_removals(removed: &[(Category, PathBuf)]) -> Vec<PathBuf> {
        removed
            .iter()
            .filter(|(category, _)| *category == Category::IsolationArchive)
            .map(|(_, path)| path.clone())
            .collect()
    }

    #[test]
    fn m5_iso4_retention_reclaims_unlaunched_incident_archive_after_cleanup_and_retention() {
        let mut fixture = Fixture::new();
        let job = fixture.unlaunched("job-iso");
        let first = fixture.incident(&job, "launch_prepare");
        let second = fixture.incident(&job, "before_agent");
        fixture.resolve(&first);
        fixture.resolve(&second);
        let cleaned = unix_now();
        fixture.clean(&first, cleaned - DAY);
        fixture.clean(&second, cleaned);
        let archives = [
            fixture.directory(&format!("isolation/{}", archive_name("job-iso", 1, 0))),
            fixture.directory(&format!("isolation/{}", archive_name("job-iso", 1, 1))),
        ];
        let kept = [
            fixture.directory(&format!("isolation/{}", archive_name("job-other", 1, 0))),
            fixture.directory(&format!("isolation/{}", archive_name("job-iso", 2, 0))),
            fixture.directory(&format!("isolation/{}", archive_name("job-iso@1-x", 1, 0))),
            fixture.directory("isolation/launch-abandoned-job-iso@1-not-an-archive"),
            fixture.directory(&format!(
                "isolation/runtime-orphan-job-iso@1-0-4242-{}",
                "0123456789abcdef".repeat(2)
            )),
        ];
        let rows = fixture.incident_rows();
        let due = cleaned + fixture.config.retention_secs;

        // Local 部署維持原路徑：不回收隔離事故封存。
        let (failures, removed) = fixture.run(due + DAY);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(archive_removals(&removed).is_empty(), "{removed:?}");

        fixture.config.deployment = DeploymentKind::Container;
        let (failures, removed) = fixture.run(due - 1);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            archive_removals(&removed).is_empty(),
            "最後一筆 cleanup 後未滿 retention：{removed:?}"
        );

        let (failures, removed) = fixture.run(due);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(archive_removals(&removed), archives.to_vec());
        for archive in &archives {
            assert!(!archive.exists(), "{}", archive.display());
        }
        for path in &kept {
            assert!(
                path.exists(),
                "不屬於該 attempt 的封存不得刪：{}",
                path.display()
            );
        }
        assert_eq!(
            fixture.incident_rows(),
            rows,
            "事故列、裁決與清理紀錄永不刪"
        );
    }

    /// 沒有事故紀錄的放棄 launch 以前不會被清理，直接部署更是完全不掃描（#218）。
    #[test]
    fn abandoned_launch_without_incident_is_removed_after_claim_closes() {
        for deployment in [DeploymentKind::Local, DeploymentKind::Container] {
            let mut fixture = Fixture::new();
            fixture.config.deployment = deployment;
            fixture.unlaunched("job-plain");
            let job = fixture.unlaunched("job-incident");
            fixture.incident(&job, "launch_prepare");
            fixture.job("job-launched", true, true);
            let plain =
                fixture.directory(&format!("isolation/{}", archive_name("job-plain", 1, 0)));
            let kept = ["job-incident", "job-launched"]
                .map(|name| fixture.directory(&format!("isolation/{}", archive_name(name, 1, 0))));
            let closed = unix_now();

            let (failures, removed) = fixture.run(closed + DAY);
            assert!(failures.is_empty(), "{failures:?}");
            assert!(archive_removals(&removed).is_empty(), "claim 未結案");

            fixture
                .connection
                .execute(
                    "UPDATE claims SET closure_kind = 'reject', closure_seq = 999,
                       closure_json = '{\"reason\":\"fixture\"}', closure_unix = ?1",
                    [i64::try_from(closed).unwrap()],
                )
                .unwrap();
            let due = closed + fixture.config.retention_secs;
            assert!(archive_removals(&fixture.run(due - 1).1).is_empty());
            let (failures, removed) = fixture.run(due);
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(archive_removals(&removed), std::slice::from_ref(&plain));
            assert!(!plain.exists());
            assert!(kept.iter().all(|path| path.exists()));
        }
    }

    #[test]
    fn m5_iso4_retention_keeps_archive_unless_unlaunched_resolved_cleaned_and_released() {
        let mut fixture = Fixture::new();
        fixture.config.deployment = DeploymentKind::Container;
        let past = unix_now() - 60 * DAY;
        let mut names = Vec::new();

        // 只有 resolution，尚無 cleanup。
        let job = fixture.unlaunched("job-resolved-only");
        fixture.resolve(&fixture.incident(&job, "before_agent"));
        names.push("job-resolved-only");
        // 只有 cleanup，尚未裁決。
        let job = fixture.unlaunched("job-cleaned-only");
        fixture.clean(&fixture.incident(&job, "before_agent"), past);
        names.push("job-cleaned-only");
        // 同 attempt 兩筆事故都已裁決，只清了一筆。
        let job = fixture.unlaunched("job-partial");
        let first = fixture.incident(&job, "launch_prepare");
        let second = fixture.incident(&job, "before_agent");
        fixture.resolve(&first);
        fixture.resolve(&second);
        fixture.clean(&first, past);
        names.push("job-partial");
        // 已 launch（runtime 非 NULL）：resolution 與 cleanup 都在仍不回收。
        fixture.job("job-launched", false, false);
        let launched = JobRef {
            job: JobId::from("job-launched"),
            attempt: 1,
        };
        let id = fixture.incident(&launched, "before_agent");
        fixture.resolve(&id);
        fixture.clean(&id, past);
        names.push("job-launched");
        // launch 中登記未清除、UID 租約仍持有（cleanup 紀錄存在但 store 未釋放 UID）。
        let job = fixture.unlaunched("job-held");
        fixture
            .connection
            .execute_batch(
                "UPDATE jobs SET launch_pending_seq = 9000 WHERE job_id = 'job-held';
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-held:1', 'builder', 23001, 23001, 'job-held', 1, 9001);",
            )
            .unwrap();
        let id = fixture.incident(&job, "before_agent");
        fixture.resolve(&id);
        fixture.clean(&id, past);
        names.push("job-held");
        // 沒有事故的一般放棄 launch（runtime 為 NULL 本身不構成回收條件）。
        fixture.unlaunched("job-plain");
        names.push("job-plain");

        let archives = names
            .iter()
            .map(|name| fixture.directory(&format!("isolation/{}", archive_name(name, 1, 0))))
            .collect::<Vec<_>>();
        let (failures, removed) = fixture.run(unix_now() + 365 * DAY);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(archive_removals(&removed).is_empty(), "{removed:?}");
        for archive in &archives {
            assert!(archive.exists(), "{}", archive.display());
        }
    }

    #[test]
    fn s17f_retention_container_mode_leaves_job_home_to_lease_release() {
        let mut fixture = Fixture::new();
        fixture.config.deployment = DeploymentKind::Container;
        fixture.job("job-collected", true, true);
        let home = fixture.directory("homes/job-collected@1");
        let (failures, _) = fixture.run(unix_now() + 30 * DAY);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            home.exists(),
            "container job HOME is cleaned before lease release (WP8)"
        );
    }

    #[cfg(unix)]
    fn release_fixture(fixture: &Fixture, releases: &[&str]) {
        for (index, release) in releases.iter().enumerate() {
            fixture.directory(&format!("releases/{release}"));
            fixture
                .connection
                .execute(
                    "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                     VALUES (?1, '{}', 'sha', ?2)",
                    params![release, i64::try_from(index).unwrap() + 1],
                )
                .unwrap();
        }
    }

    #[cfg(unix)]
    fn promotion(
        fixture: &Fixture,
        id: &str,
        from: Option<&str>,
        to: &str,
        state: &str,
        backup: Option<&str>,
    ) {
        fixture
            .connection
            .execute(
                "INSERT INTO release_promotions(promotion_id, from_release, to_release, approved_sha256,
                   origin, state, backup_path, backup_sha256, reason, requested_seq, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, 'operator', ?5, ?6, NULL, NULL,
                   (SELECT count(*) + 1 FROM release_promotions), 1)",
                params![id, from, to, Digest::of("approved").to_string(), state, backup],
            )
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn s17f_retention_keeps_current_and_previous_release() {
        let fixture = Fixture::new();
        let releases = [
            "build-r1", "build-r2", "build-r3", "build-r4", "build-r5", "build-r6",
        ];
        release_fixture(&fixture, &releases);
        std::os::unix::fs::symlink("build-r2", fixture.root.join("releases/current")).unwrap();
        promotion(
            &fixture,
            "promote-1",
            Some("build-r1"),
            "build-r2",
            "healthy",
            None,
        );
        fixture.directory("releases/.staging-abc");

        let (failures, removed) = fixture.run(unix_now());
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            removed,
            vec![(Category::Release, fixture.root.join("releases/build-r3"))],
            "current, previous, and the three most recent releases stay"
        );
        for kept in [
            "build-r1",
            "build-r2",
            "build-r4",
            "build-r5",
            "build-r6",
            ".staging-abc",
            "current",
        ] {
            assert!(
                fs::symlink_metadata(fixture.root.join("releases").join(kept)).is_ok(),
                "{kept}"
            );
        }

        // An in-progress promotion protects both of its releases; without current nothing is removed.
        let second = Fixture::new();
        release_fixture(&second, &releases);
        std::os::unix::fs::symlink("build-r6", second.root.join("releases/current")).unwrap();
        promotion(
            &second,
            "promote-2",
            Some("build-r1"),
            "build-r2",
            "waiting_drain",
            None,
        );
        let (failures, removed) = second.run(unix_now());
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            removed,
            vec![(Category::Release, second.root.join("releases/build-r3"))]
        );

        let third = Fixture::new();
        release_fixture(&third, &releases);
        let (failures, removed) = third.run(unix_now());
        assert!(
            removed.is_empty(),
            "an unreadable current keeps every release"
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].kind, DoctorKind::RetentionFailed);
    }

    #[cfg(unix)]
    #[test]
    fn s17f_retention_backups_keep_three_not_in_use() {
        let fixture = Fixture::new();
        release_fixture(&fixture, &["build-a", "build-b"]);
        std::os::unix::fs::symlink("build-b", fixture.root.join("releases/current")).unwrap();
        let backups = fixture.root.join("state/backups");
        fs::create_dir_all(&backups).unwrap();
        let base = SystemTime::now() - Duration::from_secs(10 * DAY);
        let mut paths = Vec::new();
        for index in 0..5_u64 {
            let path = backups.join(format!("promote-{index}-build-a-to-build-b-{index}.sqlite"));
            let file = fs::File::create(&path).unwrap();
            file.set_modified(base + Duration::from_secs(index * DAY))
                .unwrap();
            paths.push(path);
        }
        fs::write(backups.join("notes.txt"), b"not a backup").unwrap();
        promotion(
            &fixture,
            "promote-0",
            Some("build-a"),
            "build-b",
            "backed_up",
            Some("backups/promote-0-build-a-to-build-b-0.sqlite"),
        );

        let (failures, removed) = fixture.run(unix_now());
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            removed,
            vec![
                (Category::Backup, paths[1].clone()),
                (Category::Backup, paths[2].clone()),
            ]
        );
        assert!(
            paths[0].exists(),
            "the in-progress promotion's backup is kept"
        );
        assert!(paths[3].exists() && paths[4].exists());
        assert!(backups.join("notes.txt").exists());
        let remaining = fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "sqlite")
            })
            .count();
        assert_eq!(remaining, 3);
    }

    /// 在 `fixture` 的 backups 目錄放 `layout`（檔名、第幾天、有無 promotion 紀錄），回傳各檔路徑。
    #[cfg(unix)]
    fn seed_backups(fixture: &Fixture, layout: &[(&str, u64, bool)]) -> Vec<PathBuf> {
        let backups = fixture.root.join("state/backups");
        fs::create_dir_all(&backups).unwrap();
        let base = SystemTime::now() - Duration::from_secs(100 * DAY);
        let mut paths = Vec::new();
        for (index, (name, day, recorded)) in layout.iter().enumerate() {
            let path = backups.join(name);
            let file = fs::File::create(&path).unwrap();
            file.set_modified(base + Duration::from_secs(day * DAY))
                .unwrap();
            if *recorded {
                promotion(
                    fixture,
                    &format!("seed-{index}"),
                    Some("build-a"),
                    "build-b",
                    "healthy",
                    Some(&format!("backups/{name}")),
                );
            }
            paths.push(path);
        }
        paths
    }

    #[cfg(unix)]
    fn backup_fixture(keep: u32, layout: &[(&str, u64, bool)]) -> (Fixture, Vec<PathBuf>) {
        let mut fixture = Fixture::new();
        fixture.config.backup_keep = keep;
        release_fixture(&fixture, &["build-a", "build-b"]);
        std::os::unix::fs::symlink("build-b", fixture.root.join("releases/current")).unwrap();
        let paths = seed_backups(&fixture, layout);
        (fixture, paths)
    }

    /// 等價性：migration 路徑（release::retain_backups）刪除的集合 = retention backups pass 會刪的集合
    /// 中有 promotion 紀錄的部分；各用一份獨立目錄。
    #[cfg(unix)]
    #[test]
    fn migration_backup_deletion_equals_recorded_part_of_retention_judgment() {
        type Layout<'a> = Vec<(&'a str, u64, bool)>;
        let cases: Vec<(u32, Layout)> = vec![
            // orphan 最舊：保存 2，retention 只選 orphan。
            (
                2,
                vec![
                    ("orphan.sqlite", 0, false),
                    ("r1.sqlite", 1, true),
                    ("r2.sqlite", 2, true),
                ],
            ),
            // 選中的檔同時含無紀錄與有紀錄。
            (
                1,
                vec![
                    ("o1.sqlite", 0, false),
                    ("r1.sqlite", 1, true),
                    ("o2.sqlite", 2, false),
                    ("r2.sqlite", 3, true),
                    ("r3.sqlite", 4, true),
                ],
            ),
            // 無紀錄的檔夾在中間與最新。
            (
                2,
                vec![
                    ("r1.sqlite", 0, true),
                    ("o1.sqlite", 1, false),
                    ("r2.sqlite", 2, true),
                    ("r3.sqlite", 3, true),
                    ("o2.sqlite", 4, false),
                ],
            ),
            // 保存數 0。
            (
                0,
                vec![
                    ("o1.sqlite", 0, false),
                    ("r1.sqlite", 1, true),
                    ("r2.sqlite", 2, true),
                ],
            ),
            // 數量未超過保存數：什麼都不刪。
            (5, vec![("o1.sqlite", 0, false), ("r1.sqlite", 1, true)]),
        ];
        for (keep, layout) in cases {
            let names = |dir: &Path| -> BTreeSet<String> {
                fs::read_dir(dir)
                    .unwrap()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            };
            let (migration, _) = backup_fixture(keep, &layout);
            let (judged, _) = backup_fixture(keep, &layout);
            let before = names(&migration.root.join("state/backups"));
            crate::release::retain_backups(&migration.connection, &migration.config).unwrap();
            let deleted: BTreeSet<String> = before
                .difference(&names(&migration.root.join("state/backups")))
                .cloned()
                .collect();
            let (failures, removed) = judged.run(unix_now());
            assert!(failures.is_empty(), "{failures:?}");
            let expected: BTreeSet<String> = removed
                .iter()
                .filter(|(category, _)| *category == Category::Backup)
                .map(|(_, path)| path.file_name().unwrap().to_string_lossy().into_owned())
                .filter(|name| layout.iter().any(|(n, _, recorded)| n == name && *recorded))
                .collect();
            assert_eq!(deleted, expected, "keep={keep} layout={layout:?}");
        }
    }

    #[test]
    fn s17f_retention_log_file_rotates_to_single_backup() {
        let temporary = tempfile::tempdir().unwrap();
        let log = temporary.path().join("daemon.log");
        assert!(
            !rotate_log_file(&log, 10).unwrap(),
            "missing log is not rotated"
        );
        fs::write(&log, vec![b'a'; 10]).unwrap();
        assert!(!rotate_log_file(&log, 10).unwrap(), "at the limit stays");
        fs::write(&log, vec![b'b'; 11]).unwrap();
        assert!(rotate_log_file(&log, 10).unwrap());
        assert!(!log.exists());
        fs::write(&log, vec![b'c'; 12]).unwrap();
        assert!(rotate_log_file(&log, 10).unwrap());
        let rotated = temporary.path().join("daemon.log.1");
        assert_eq!(
            fs::read(&rotated).unwrap(),
            vec![b'c'; 12],
            "only one rotated copy is kept"
        );
        assert_eq!(
            fs::read_dir(temporary.path()).unwrap().count(),
            1,
            "no second-generation file"
        );
    }

    #[allow(clippy::incompatible_msrv)]
    #[cfg(unix)]
    #[test]
    fn s17f_log_file_core_uses_original_stderr_and_its_own_path() {
        let directory = tempfile::tempdir().unwrap();
        let config = test_config(directory.path());
        let stderr_path = directory.path().join("original-stderr");
        let original = fs::File::create(&stderr_path).unwrap();
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "printf '%s' \"$*\"; printf core-stderr >&2", "core"]);
        configure_core_log_to(&mut command, &config, &original).unwrap();
        let output = command.output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("--log-file {}/core.log", config.paths.state_dir)
        );
        assert!(
            output.stderr.is_empty(),
            "Core stderr must not use the daemon pipe"
        );
        assert_eq!(fs::read(&stderr_path).unwrap(), b"core-stderr");
    }

    #[test]
    fn s17f_retention_log_file_tee_copies_stderr_and_rotates() {
        let temporary = tempfile::tempdir().unwrap();
        let log = temporary.path().join("core.log");
        let (reader, mut writer) = io::pipe().unwrap();
        let chunk = vec![b'x'; 40];
        let copier = {
            let log = log.clone();
            thread::spawn(move || {
                let mut echoed = Vec::new();
                copy_log_stream(reader, &mut echoed, &log, 100);
                echoed
            })
        };
        for _ in 0..3 {
            writer.write_all(&chunk).unwrap();
            writer.flush().unwrap();
            // Let each write arrive as its own chunk so the rotation point is deterministic.
            thread::sleep(Duration::from_millis(50));
        }
        drop(writer);
        let echoed = copier.join().unwrap();
        assert_eq!(echoed.len(), 120, "every byte still reaches stderr");
        let rotated = temporary.path().join("core.log.1");
        assert_eq!(
            fs::metadata(&rotated).unwrap().len(),
            120,
            "the file rotates once it passes the limit"
        );
        assert!(
            !log.exists() || fs::metadata(&log).unwrap().len() == 0,
            "a fresh log file starts after rotation"
        );

        // An unwritable log path never stops the stderr echo.
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"still echoed\n").unwrap();
        drop(writer);
        let mut echoed = Vec::new();
        copy_log_stream(
            reader,
            &mut echoed,
            &temporary.path().join("missing/dir/core.log"),
            100,
        );
        assert_eq!(echoed, b"still echoed\n");
    }

    fn seed_notifications(connection: &Connection, count: i64, created_at_core: i64) {
        for _ in 0..count {
            connection
                .execute(
                    "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
                     VALUES (NULL, 'claim_submitted', 1,
                       'compaction-' || (SELECT count(*) FROM notifications), ?1)",
                    [created_at_core],
                )
                .unwrap();
        }
    }

    fn notification_sequences(connection: &Connection) -> Vec<i64> {
        let mut statement = connection
            .prepare("SELECT notification_seq FROM notifications ORDER BY notification_seq")
            .unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[test]
    fn s15_notification_compaction_respects_active_cursor() {
        let connection = open_in_memory().unwrap();
        let now = 100 * DAY;
        let old = i64::try_from(now - NOTIFICATION_RETENTION_SECS - 60).unwrap();
        let recent = i64::try_from(now - 60).unwrap();
        seed_notifications(&connection, 90, old); // seq 1..=90：過保留期
        seed_notifications(&connection, 5, recent); // seq 91..=95：未過保留期
        seed_notifications(&connection, 20, old); // seq 96..=115：過保留期，cursor 之後的不得刪
        seed_notifications(&connection, 1, recent); // seq 116

        // Two live subscriptions in the monitor's in-memory registry; the protection start is the
        // smaller cursor. A finished subscription no longer protects anything.
        let ahead = SubscriptionCursor::register(MonitorCursor(5));
        let behind = SubscriptionCursor::register(MonitorCursor(100));
        ahead.advance(MonitorCursor(120));
        let finished = SubscriptionCursor::register(MonitorCursor(1));
        drop(finished);
        let protect = with_subscriptions(|subscriptions| {
            [ahead.id, behind.id]
                .iter()
                .filter_map(|id| subscriptions.get(id).copied())
                .min()
        });
        assert_eq!(protect, Some(MonitorCursor(100)));
        assert!(protection_start().is_some_and(|start| start <= MonitorCursor(100)));

        let deleted = compact_notifications(&connection, protect, now).unwrap();
        let mut expected = (91..=95).collect::<Vec<i64>>();
        expected.extend(100..=116);
        assert_eq!(notification_sequences(&connection), expected);
        assert_eq!(
            deleted,
            90 + 4,
            "only rows below the cursor and past retention go"
        );

        // The active cursor still replays every later event; an older cursor must re-query.
        let (events, _) =
            thala_store::facts::events_after(&connection, MonitorCursor(100), 100).unwrap();
        assert_eq!(
            events.first().map(|event| event.cursor),
            Some(MonitorCursor(101))
        );
        assert_eq!(events.len(), 16);
        assert!(matches!(
            thala_store::facts::events_after(&connection, MonitorCursor(50), 10),
            Err(thala_domain::projection::MonitorError::CursorExpired { .. })
        ));

        // Without any active subscription only the retention period applies.
        drop((ahead, behind));
        compact_notifications(&connection, None, now).unwrap();
        assert_eq!(
            notification_sequences(&connection),
            vec![91, 92, 93, 94, 95, 116]
        );
    }

    #[test]
    fn s17f_retention_parses_only_job_directory_names() {
        assert_eq!(
            parse_job_directory("job-build-1@2", "job-"),
            Some(JobRef {
                job: JobId::from("build-1"),
                attempt: 2
            })
        );
        assert_eq!(
            parse_job_directory("a@b@3", ""),
            Some(JobRef {
                job: JobId::from("a@b"),
                attempt: 3
            })
        );
        for name in ["job-x@0", "job-@1", "job-x", "other-x@1", "job-x@-1"] {
            assert_eq!(parse_job_directory(name, "job-"), None, "{name}");
        }
    }

    fn test_config(root: &Path) -> DaemonConfig {
        let path = |name: &str| root.join(name).to_string_lossy().into_owned();
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": path("state"),
                "state_db": path("state/state.db"),
                "runtime_root": path("runtime"),
                "worktree_root": path("worktrees"),
                "isolation_root": path("isolation"),
                "job_home_root": path("homes"),
                "skill_mount_root": path("mounts"),
                "skills_root": path("skills"),
                "skill_cache_root": path("cache"),
                "credential_source_home": path("credentials"),
                "monitor_endpoint": path("state/monitor.sock"),
                "release_root": path("releases"),
                "job_tmp_root": path("tmp")
            },
            "repo_dir": path("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .expect("deserialize minimal daemon config")
    }
}
