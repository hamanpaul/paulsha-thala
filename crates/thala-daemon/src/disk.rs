//! 磁碟水位 gate、doctor 的磁碟欄位與 `refs/thala/*` 盤點（規格 §11.2、O-19、D-9；WP13）。
//!
//! - 水位：每個可寫 volume 以 `statvfs` 取可用量；任一 ≤ `critical_bytes` → doctor `DiskCritical`，
//!   `critical_pauses_launch` 為真時開 `DiskCritical` dispatch gate（不 launch 新 job；執行中 job、收取、
//!   cleanup、retention 照常）；全部回到 critical 的 2 倍以上才自動關閉（遲滯）。介於 warn 與 critical
//!   之間只報 doctor `DiskWarn`。
//! - doctor 欄位：每 300 秒在背景執行緒計算 `volumes`（含 Thala 各區大小）、`worktree_bytes`（有上限的
//!   走訪：最多 200 萬個 inode 或 10 秒，超過回 `None` 並附原因）與 `thala_refs`。
//! - daemon 主迴圈經 `schedule::tick` 以 daemon 的連線與設定呼叫 [`tick`]（m4-g4-r2-rulings (e)）；
//!   daemon-doctor 輸出以 [`doctor_entries`] 彙整本模組、retention 與儲存故障閂的行程內項目。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension};
use thala_domain::ids::ClaimId;
use thala_domain::projection::{
    disk_condition, DiskWatermarkCondition, DoctorEntry, DoctorKind, DoctorView,
    ThalaRefResidueRecord, VolumeKind, VolumeUsageRecord,
};
use thala_domain::release::{DispatchGateReason, RefreshKind};

use crate::config::{DaemonConfig, DiskWatermarkRecord};

#[cfg(unix)]
#[path = "platform/unix_disk.rs"]
mod unix_disk;

/// 走訪上限：inode 數（§11.2）。
pub const WALK_MAX_INODES: u64 = 2_000_000;
/// 走訪上限：牆鐘時間（§11.2）。
pub const WALK_MAX_DURATION: Duration = Duration::from_secs(10);
/// doctor 磁碟欄位的計算週期（§11.2「daemon 每 300 秒計算一次」）。
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(300);
/// 水位 gate 的檢查週期。`statvfs` 很便宜，比 doctor 週期短，critical 才能及時停止 launch。
pub const WATERMARK_INTERVAL: Duration = Duration::from_secs(30);

const REF_PREFIX: &str = "refs/thala/";
const CANDIDATE_PREFIX: &str = "refs/thala/candidates";
const SHIP_PREFIX: &str = "refs/thala/ship";

static STATE: Mutex<DiskState> = Mutex::new(DiskState::new());

/// 有上限的目錄走訪：回傳一般檔案大小總和（不跟隨 symlink）。超過 inode 或時間上限時回 `Err(原因)`。
/// 根目錄不存在視為 0；走訪中消失或不可讀的子目錄略過。
pub fn bounded_tree_bytes(
    root: &Path,
    max_inodes: u64,
    max_duration: Duration,
) -> Result<u64, String> {
    let started = Instant::now();
    let metadata = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(format!("{}：{error}", root.display())),
    };
    if !metadata.is_dir() {
        return Ok(if metadata.is_file() {
            metadata.len()
        } else {
            0
        });
    }
    let mut bytes = 0_u64;
    let mut inodes = 0_u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        if started.elapsed() >= max_duration {
            return Err(time_limit_reason(root, max_duration));
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            if started.elapsed() >= max_duration {
                return Err(time_limit_reason(root, max_duration));
            }
            inodes = inodes.saturating_add(1);
            if inodes > max_inodes {
                return Err(format!(
                    "{} 的走訪超過 {max_inodes} 個 inode 上限",
                    root.display()
                ));
            }
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    bytes = bytes.saturating_add(metadata.len());
                }
            }
        }
    }
    Ok(bytes)
}

fn time_limit_reason(root: &Path, max_duration: Duration) -> String {
    format!(
        "{} 的走訪超過 {} 秒上限",
        root.display(),
        max_duration.as_secs_f64()
    )
}

/// 各 volume 的 `statvfs` 對象與 Thala 各區（runtime、job-homes、skill-cache、skill-mounts、tmp、
/// backups、releases）。Git 與 Skills 沒有 Thala 管理的清理區，`thala_bytes` 為 0。
pub fn volume_targets(config: &DaemonConfig) -> Vec<(VolumeKind, PathBuf, Vec<PathBuf>)> {
    let paths = &config.paths;
    let mut targets = vec![(
        VolumeKind::State,
        PathBuf::from(&paths.state_dir),
        vec![Path::new(&paths.state_dir).join("backups")],
    )];
    if config.repos.is_empty() {
        targets.push((VolumeKind::Git, PathBuf::from(&config.repo_dir), Vec::new()));
    } else {
        // 不可用的 checkout 已由逐 repo 派工檢查擋下。空的舊 repo_dir 不得進入量測。
        for repo in &config.repos {
            if config.for_repo(&repo.repo_id).is_ok() {
                targets.push((VolumeKind::Git, PathBuf::from(&repo.repo_dir), Vec::new()));
            }
        }
    }
    targets.extend([
        (
            VolumeKind::Claim,
            PathBuf::from(&paths.runtime_root),
            vec![
                PathBuf::from(&paths.runtime_root),
                PathBuf::from(&paths.job_home_root),
                PathBuf::from(&paths.skill_cache_root),
                PathBuf::from(&paths.skill_mount_root),
                PathBuf::from(&paths.job_tmp_root),
            ],
        ),
        (
            VolumeKind::Releases,
            PathBuf::from(&paths.release_root),
            vec![PathBuf::from(&paths.release_root)],
        ),
        (
            VolumeKind::Skills,
            PathBuf::from(&paths.skills_root),
            Vec::new(),
        ),
    ]);
    targets
}

/// 單一路徑所在檔案系統的 `(總量, 可用量)`。
pub fn statvfs_bytes(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        unix_disk::statvfs_bytes(path)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "volume statistics are available only on Unix deployments",
        ))
    }
}

/// 一個 Thala 區的大小：`(所在 volume, 區名, bytes)`；bytes 為 `None` 表示走訪超過上限。
type AreaBytes = (VolumeKind, String, Option<u64>);

/// 量測全部 volume。`walk_areas` 為假時只取 `statvfs`（`thala_bytes` 為 `None`）；量不到的 volume
/// （路徑不存在等）略過。
pub fn sample_volumes(config: &DaemonConfig, walk_areas: bool) -> Vec<VolumeUsageRecord> {
    measure_volumes(config, walk_areas).0
}

/// [`sample_volumes`] 加上各區明細（doctor 水位項目的「Thala 用量明細」）。
fn measure_volumes(
    config: &DaemonConfig,
    walk_areas: bool,
) -> (Vec<VolumeUsageRecord>, Vec<AreaBytes>) {
    let (volumes, areas, _) = probe_volumes(config, walk_areas, statvfs_bytes);
    (volumes, areas)
}

fn probe_volumes(
    config: &DaemonConfig,
    walk_areas: bool,
    mut stat: impl FnMut(&Path) -> io::Result<(u64, u64)>,
) -> (Vec<VolumeUsageRecord>, Vec<AreaBytes>, Vec<DoctorEntry>) {
    let mut volumes = Vec::new();
    let mut breakdown = Vec::new();
    let mut failures = Vec::new();
    for (volume, target, areas) in volume_targets(config) {
        let (total_bytes, available_bytes) = match stat(&target) {
            Ok(bytes) => bytes,
            Err(error) => {
                // 取樣途中消失的 checkout 仍局部處理。可派工卻讀不到水位，不能當成已回復。
                if volume == VolumeKind::Git {
                    if let Some(repo) = config.repos.iter().find(|repo| {
                        Path::new(&repo.repo_dir) == target
                            && config.for_repo(&repo.repo_id).is_ok()
                    }) {
                        failures.push(DoctorEntry {
                            kind: DoctorKind::DiskCritical,
                            claim: None,
                            job: None,
                            detail: format!(
                                "repo={} volume=git 無法量測可用空間：{error}",
                                repo.repo_id
                            ),
                        });
                    }
                }
                continue;
            }
        };
        let thala_bytes = if walk_areas {
            let (thala_bytes, mut areas) = walk_area_bytes(volume, &areas);
            breakdown.append(&mut areas);
            thala_bytes
        } else {
            None
        };
        volumes.push(VolumeUsageRecord {
            volume,
            total_bytes,
            available_bytes,
            thala_bytes,
        });
    }
    (volumes, breakdown, failures)
}

/// 同一 volume 的各區共用一個走訪時間上限；任一區超過上限時總和為 `None`。
fn walk_area_bytes(volume: VolumeKind, areas: &[PathBuf]) -> (Option<u64>, Vec<AreaBytes>) {
    let started = Instant::now();
    let mut seen = BTreeSet::new();
    let mut total = Some(0_u64);
    let mut breakdown = Vec::new();
    for area in areas {
        if !seen.insert(area.clone()) {
            continue;
        }
        let name = area.file_name().map_or_else(
            || area.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let remaining = WALK_MAX_DURATION.saturating_sub(started.elapsed());
        match bounded_tree_bytes(area, WALK_MAX_INODES, remaining) {
            Ok(bytes) => {
                total = total.map(|total| total.saturating_add(bytes));
                breakdown.push((volume, name, Some(bytes)));
            }
            Err(reason) => {
                eprintln!("{} warn disk area walk incomplete: {reason}", unix_now());
                total = None;
                breakdown.push((volume, name, None));
            }
        }
    }
    (total, breakdown)
}

/// 水位判定。回傳本次的 doctor 項目與 gate 的目標狀態（`Some(true)` 開、`Some(false)` 關、`None` 不變）。
///
/// 只看可寫 volume（Skills 是 host 唯讀 bind，不影響 launch 能否寫入）。開啟條件：任一可用量 ≤ critical
/// 且 `critical_pauses_launch`；關閉條件：全部可用量 ≥ 2 × critical（遲滯），或關閉了自動暫停。
pub(crate) fn evaluate_watermarks(
    volumes: &[VolumeUsageRecord],
    areas: &[AreaBytes],
    disk: &DiskWatermarkRecord,
    gate_open: bool,
) -> (Vec<DoctorEntry>, Option<bool>) {
    let watched = volumes
        .iter()
        .filter(|usage| usage.volume != VolumeKind::Skills)
        .collect::<Vec<_>>();
    let mut entries = Vec::new();
    let mut any_critical = false;
    for usage in &watched {
        let kind = match disk_condition(usage, disk.warn_bytes, disk.critical_bytes) {
            DiskWatermarkCondition::Normal => continue,
            DiskWatermarkCondition::Warn => DoctorKind::DiskWarn,
            DiskWatermarkCondition::Critical => {
                any_critical = true;
                DoctorKind::DiskCritical
            }
        };
        entries.push(DoctorEntry {
            kind,
            claim: None,
            job: None,
            detail: watermark_detail(usage, areas, disk),
        });
    }
    if watched.is_empty() {
        return (entries, None);
    }
    let recovered = watched
        .iter()
        .all(|usage| usage.available_bytes >= disk.critical_bytes.saturating_mul(2));
    let desired = if !disk.critical_pauses_launch {
        false
    } else if any_critical {
        true
    } else if recovered {
        false
    } else {
        gate_open
    };
    (entries, (desired != gate_open).then_some(desired))
}

fn watermark_detail(
    usage: &VolumeUsageRecord,
    areas: &[AreaBytes],
    disk: &DiskWatermarkRecord,
) -> String {
    let mut detail = format!(
        "volume={} 可用 {} / 總量 {} bytes（warn {}、critical {}）",
        volume_name(usage.volume),
        usage.available_bytes,
        usage.total_bytes,
        disk.warn_bytes,
        disk.critical_bytes
    );
    if let Some(thala_bytes) = usage.thala_bytes {
        detail.push_str(&format!("；Thala 各區合計 {thala_bytes} bytes"));
    }
    let breakdown = areas
        .iter()
        .filter(|(volume, _, _)| *volume == usage.volume)
        .map(|(_, name, bytes)| match bytes {
            Some(bytes) => format!("{name} {bytes}"),
            None => format!("{name} 走訪逾時"),
        })
        .collect::<Vec<_>>();
    if !breakdown.is_empty() {
        detail.push_str(&format!("（{}）", breakdown.join("、")));
    }
    if !disk.critical_pauses_launch {
        detail.push_str("；critical_pauses_launch=false，只告警");
    }
    detail
}

fn volume_name(volume: VolumeKind) -> &'static str {
    match volume {
        VolumeKind::State => "state",
        VolumeKind::Git => "git",
        VolumeKind::Claim => "claim",
        VolumeKind::Releases => "releases",
        VolumeKind::Skills => "skills",
    }
}

/// 整體水位（全部可寫 volume 中最差者）。
fn overall_condition(
    volumes: &[VolumeUsageRecord],
    disk: &DiskWatermarkRecord,
) -> DiskWatermarkCondition {
    volumes
        .iter()
        .filter(|usage| usage.volume != VolumeKind::Skills)
        .map(|usage| disk_condition(usage, disk.warn_bytes, disk.critical_bytes))
        .max()
        .unwrap_or(DiskWatermarkCondition::Normal)
}

/// `refs/thala/*` 盤點的結果：依前綴分組的計數、doctor 項目與 ship ref 數（併入暫存 ref 計數）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RefInventory {
    pub(crate) records: Vec<ThalaRefResidueRecord>,
    pub(crate) entries: Vec<DoctorEntry>,
    pub(crate) ship_refs: u32,
}

/// 盤點 `refs/thala/*`（§11.2）：`candidates` 的殘留＝不屬任何保留政策者（未登記或已記回收卻仍存在；
/// M4 只報數量與最早到期日，不回收，I4）；`ship` 的殘留＝claim 已結案（或不存在）仍存在者；未知前綴
/// 全部算殘留。每個殘留 ref 一筆 doctor `ThalaRefResidual`（列出 ref 與原因）。
pub(crate) fn thala_ref_inventory(
    connection: &Connection,
    references: &[String],
) -> Result<RefInventory, thala_store::connection::StoreError> {
    inventory_by_repo(
        connection,
        references.iter().map(|name| (None, name.as_str())),
        &[],
    )
}

fn inventory_by_repo<'a>(
    connection: &Connection,
    references: impl Iterator<Item = (Option<&'a str>, &'a str)>,
    repos: &[crate::config::RepoRegistrationRecord],
) -> Result<RefInventory, thala_store::connection::StoreError> {
    // 取消登記只保留歷史，不可把已移除的 checkout 算進現役盤點和最早到期日。
    let mut active_candidates = BTreeMap::new();
    let mut earliest_expiry = None;
    {
        let mut statement = connection.prepare(
            "SELECT r.ref_name, c.repo, r.retain_until_unix FROM candidate_refs r JOIN claims c ON r.claim_id = c.claim_id WHERE r.recycled_by IS NULL"
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(1)?;
            if repos.is_empty() || repos.iter().any(|r| r.repo_id == id) {
                active_candidates.insert(row.get::<_, String>(0)?, id);
                if let Some(expiry) = row.get::<_, Option<i64>>(2)? {
                    earliest_expiry =
                        Some(earliest_expiry.map_or(expiry, |old: i64| old.min(expiry)));
                }
            }
        }
    }
    let ship_claims = thala_store::facts::load_ship_refs(connection, false)?
        .into_iter()
        .map(|record| (record.reference, record.claim))
        .collect::<BTreeMap<_, _>>();

    let mut groups: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut entries = Vec::new();
    let mut ship_refs = 0_u32;
    for (repo_id, reference) in references {
        let Some(rest) = reference.strip_prefix(REF_PREFIX) else {
            continue;
        };
        let (prefix, residual) = if reference.starts_with(&format!("{CANDIDATE_PREFIX}/")) {
            let active = active_candidates
                .get(reference)
                .is_some_and(|owner| repo_id.map_or(true, |repo| owner == repo));
            let residual = (!active).then(|| {
                (
                    None,
                    "未登記於任何保留政策（未知或已記回收卻仍存在）".to_owned(),
                )
            });
            (CANDIDATE_PREFIX.to_owned(), residual)
        } else if reference.starts_with(&format!("{SHIP_PREFIX}/")) {
            ship_refs = ship_refs.saturating_add(1);
            let claim = ship_claims
                .get(reference)
                .cloned()
                .or_else(|| ship_ref_claim(reference));
            let residual = match &claim {
                Some(claim) => match claim_open(connection, claim, repo_id)? {
                    Some(true) => None,
                    Some(false) => Some((
                        Some(claim.clone()),
                        "claim 已結案，ship ref 仍存在".to_owned(),
                    )),
                    None => Some((Some(claim.clone()), "ship ref 所屬 claim 不存在".to_owned())),
                },
                None => Some((None, "無法判定 ship ref 所屬 claim".to_owned())),
            };
            (SHIP_PREFIX.to_owned(), residual)
        } else {
            let segment = rest.split('/').next().unwrap_or_default();
            (
                format!("{REF_PREFIX}{segment}"),
                Some((None, "未知的 refs/thala 前綴".to_owned())),
            )
        };
        let group = groups.entry(prefix).or_default();
        group.0 = group.0.saturating_add(1);
        if let Some((claim, reason)) = residual {
            group.1 = group.1.saturating_add(1);
            entries.push(DoctorEntry {
                kind: DoctorKind::ThalaRefResidual,
                claim,
                job: None,
                detail: match repo_id {
                    Some(id) => format!("repo={id} {reference}：{reason}"),
                    None => format!("{reference}：{reason}"),
                },
            });
        }
    }
    if !active_candidates.is_empty() {
        let mut detail = format!("candidate ref：{} 個", active_candidates.len());
        if let Some(expiry) = earliest_expiry {
            detail.push_str(&format!("，最早到期 {expiry}"));
        }
        entries.push(DoctorEntry {
            kind: DoctorKind::CandidateRefCount,
            claim: None,
            job: None,
            detail,
        });
    }
    let records = groups
        .into_iter()
        .map(|(prefix, (count, residual))| ThalaRefResidueRecord {
            prefix,
            count,
            residual,
        })
        .collect();
    Ok(RefInventory {
        records,
        entries,
        ship_refs,
    })
}

/// `refs/thala/ship/<claim>/<ship candidate>` 的 claim。
fn ship_ref_claim(reference: &str) -> Option<ClaimId> {
    let rest = reference.strip_prefix(&format!("{SHIP_PREFIX}/"))?;
    let (claim, ship) = rest.rsplit_once('/')?;
    (!claim.is_empty() && !ship.is_empty()).then(|| ClaimId::from(claim.to_owned()))
}

/// claim 是否仍 open；不存在回 `None`。
fn claim_open(
    connection: &Connection,
    claim: &ClaimId,
    repo_id: Option<&str>,
) -> Result<Option<bool>, thala_store::connection::StoreError> {
    Ok(connection
        .query_row(
            "SELECT closure_kind IS NULL FROM claims WHERE claim_id = ?1 AND (?2 IS NULL OR repo = ?2)",
            rusqlite::params![claim.as_ref(), repo_id],
            |row| row.get::<_, bool>(0),
        )
        .optional()?)
}

/// 背景量測的結果。
#[derive(Debug)]
struct SampleReport {
    volumes: Vec<VolumeUsageRecord>,
    areas: Vec<AreaBytes>,
    worktree_bytes: Result<u64, String>,
    refs: Result<RefInventory, String>,
}

fn collect_sample(config: &DaemonConfig) -> SampleReport {
    let (volumes, areas) = measure_volumes(config, true);
    let worktree_bytes = bounded_tree_bytes(
        Path::new(&config.paths.worktree_root),
        WALK_MAX_INODES,
        WALK_MAX_DURATION,
    );
    let refs = collect_refs(config);
    SampleReport {
        volumes,
        areas,
        worktree_bytes,
        refs,
    }
}

pub(crate) fn collect_refs(config: &DaemonConfig) -> Result<RefInventory, String> {
    let read_refs = |dir: &str| -> Result<Vec<String>, String> {
        let git = thala_git::cli::GitCli::open(dir).map_err(|error| error.to_string())?;
        Ok(git
            .for_each_ref(REF_PREFIX)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    };
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|error| error.to_string())?;
    if config.repos.is_empty() {
        return thala_ref_inventory(&connection, &read_refs(&config.repo_dir)?)
            .map_err(|error| error.to_string());
    }
    let mut refs = Vec::new();
    for repo in &config.repos {
        let result = config
            .for_repo(&repo.repo_id)
            .map_err(|error| error.to_string())
            .and_then(|scoped| read_refs(&scoped.repo_dir));
        match result {
            Ok(names) => refs.push((repo.repo_id.as_str(), names)),
            Err(error) => eprintln!(
                "{} repo={} 無法盤點 refs/thala：{error}",
                unix_now(),
                repo.repo_id
            ),
        }
    }
    let references = refs
        .iter()
        .flat_map(|(repo, names)| names.iter().map(move |name| (Some(*repo), name.as_str())));
    inventory_by_repo(&connection, references, &config.repos).map_err(|error| error.to_string())
}

/// 最新的 doctor 磁碟資料（行程內；monitor 在 daemon 行程內讀取）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DiskReport {
    pub(crate) volumes: Vec<VolumeUsageRecord>,
    pub(crate) areas: Vec<AreaBytes>,
    pub(crate) worktree_bytes: Option<u64>,
    pub(crate) refs: RefInventory,
    pub(crate) watermark_entries: Vec<DoctorEntry>,
    pub(crate) critical: bool,
}

#[derive(Debug)]
struct DiskState {
    last_watermark: Option<Instant>,
    last_sample: Option<Instant>,
    sample: Option<Receiver<SampleReport>>,
    finished: Option<SampleReport>,
    condition: Option<DiskWatermarkCondition>,
    report: Option<DiskReport>,
}

impl DiskState {
    const fn new() -> Self {
        Self {
            last_watermark: None,
            last_sample: None,
            sample: None,
            finished: None,
            condition: None,
            report: None,
        }
    }

    /// 不需要 DB 的部分：收下已完成的背景量測、到期時啟動下一次。回傳是否有需要 DB 的工作
    /// （寫入量測結果的刷新紀錄，或判定水位）。
    fn advance(&mut self, config: &DaemonConfig, now: Instant) -> bool {
        if let Some(receiver) = &self.sample {
            match receiver.try_recv() {
                Ok(sample) => {
                    self.finished = Some(sample);
                    self.sample = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.sample = None,
            }
        }
        if self.sample.is_none()
            && self.finished.is_none()
            && due(self.last_sample, SAMPLE_INTERVAL, now)
        {
            self.last_sample = Some(now);
            self.sample = spawn_sample(config.clone());
        }
        self.finished.is_some() || due(self.last_watermark, WATERMARK_INTERVAL, now)
    }
}

fn due(last: Option<Instant>, interval: Duration, now: Instant) -> bool {
    last.map_or(true, |previous| now.duration_since(previous) >= interval)
}

fn with_state<T>(action: impl FnOnce(&mut DiskState) -> T) -> T {
    let mut state = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    action(&mut state)
}

/// daemon 主迴圈經 `schedule::tick` 呼叫：收背景量測結果、到期時啟動新的背景量測（每 300 秒）、到期時
/// 判定水位並開關 `DiskCritical` gate（每 30 秒）。錯誤只記錄、不向上傳（磁碟量測不得讓主迴圈中止）。
pub fn tick(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let now = Instant::now();
    with_state(|state| {
        state.advance(config, now);
        if let Some(sample) = state.finished.take() {
            apply_sample(state, connection, config, sample, unix_now());
        }
        if due(state.last_watermark, WATERMARK_INTERVAL, now) {
            state.last_watermark = Some(now);
            let (volumes, _, failures) = probe_volumes(config, false, statvfs_bytes);
            if let Err(error) = apply_probes(state, connection, &config.disk, volumes, failures) {
                eprintln!("{} warn disk watermark update failed: {error}", unix_now());
                let _ = crate::storage_fault::daemon_result(Err::<(), _>(error), config);
            }
        }
    });
    Ok(())
}

fn spawn_sample(config: DaemonConfig) -> Option<Receiver<SampleReport>> {
    let (sender, receiver) = mpsc::channel();
    match thread::Builder::new()
        .name("thala-disk-sample".to_owned())
        .spawn(move || {
            let _ = sender.send(collect_sample(&config));
        }) {
        Ok(_) => Some(receiver),
        Err(error) => {
            eprintln!(
                "{} warn disk sample thread spawn failed: {error}",
                unix_now()
            );
            None
        }
    }
}

fn apply_sample(
    state: &mut DiskState,
    connection: &Connection,
    config: &DaemonConfig,
    sample: SampleReport,
    now_unix: u64,
) {
    let report = state.report.get_or_insert_with(DiskReport::default);
    // 背景量測同時帶 statvfs 與 Thala 各區大小；走訪逾時的 volume 照實為 None。
    let volumes = sample.volumes;
    let freshness_error = volumes.is_empty().then(|| "沒有可量測的 volume".to_owned());
    if !volumes.is_empty() {
        report.volumes = volumes;
        report.areas = sample.areas;
    }
    report.worktree_bytes = match sample.worktree_bytes {
        Ok(bytes) => Some(bytes),
        Err(reason) => {
            eprintln!("{now_unix} warn worktree_bytes unavailable: {reason}");
            None
        }
    };
    match sample.refs {
        Ok(refs) => report.refs = refs,
        Err(error) => eprintln!("{now_unix} warn refs/thala inventory failed: {error}"),
    }
    if let Err(error) = thala_store::write::record_refresh_freshness(
        connection,
        RefreshKind::DiskSample,
        now_unix,
        freshness_error.as_deref(),
    ) {
        eprintln!("{now_unix} warn disk sample freshness write failed: {error}");
        let _ = crate::storage_fault::daemon_result(
            Err::<(), _>(io::Error::other(error.to_string())),
            config,
        );
    }
}

#[cfg(test)]
fn apply_watermarks(
    state: &mut DiskState,
    connection: &Connection,
    disk: &DiskWatermarkRecord,
    volumes: Vec<VolumeUsageRecord>,
) -> io::Result<()> {
    apply_probes(state, connection, disk, volumes, Vec::new())
}

/// 套用一次水位判定：開關 gate、在整體水位改變時寫 `DiskAlert` 通知、更新行程內報告。`volumes` 是
/// 只含 `statvfs` 的快速量測；Thala 各區大小沿用最近一次背景量測。
fn apply_probes(
    state: &mut DiskState,
    connection: &Connection,
    disk: &DiskWatermarkRecord,
    mut volumes: Vec<VolumeUsageRecord>,
    failures: Vec<DoctorEntry>,
) -> io::Result<()> {
    if volumes.is_empty() && failures.is_empty() {
        return Ok(());
    }
    let gate_open = thala_store::facts::load_open_dispatch_gates(connection)
        .map_err(|error| io::Error::other(error.to_string()))?
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::DiskCritical);
    let report = state.report.get_or_insert_with(DiskReport::default);
    for usage in &mut volumes {
        usage.thala_bytes = report
            .volumes
            .iter()
            .find(|previous| previous.volume == usage.volume)
            .and_then(|previous| previous.thala_bytes);
    }
    let (mut entries, mut change) = evaluate_watermarks(&volumes, &report.areas, disk, gate_open);
    let condition = if failures.is_empty() {
        overall_condition(&volumes, disk)
    } else {
        entries.extend(failures);
        change = (gate_open != disk.critical_pauses_launch).then_some(disk.critical_pauses_launch);
        DiskWatermarkCondition::Critical
    };
    if let Some(open) = change {
        crate::gates::set_gate(connection, "DiskCritical", open)?;
    }
    report.volumes = volumes;
    report.critical = condition == DiskWatermarkCondition::Critical || change.unwrap_or(gate_open);
    report.watermark_entries = entries;
    let changed = match state.condition.replace(condition) {
        Some(previous) => previous != condition,
        None => condition != DiskWatermarkCondition::Normal,
    };
    if changed {
        if let Err(error) = thala_store::write::insert_notification(connection, None, "disk_alert")
        {
            eprintln!(
                "{} warn disk alert notification failed: {error}",
                unix_now()
            );
        }
    }
    Ok(())
}

/// 容器內可用量是否處於 critical（或 `DiskCritical` gate 開啟中）；retention 據此提高執行頻率。
pub fn critical_active() -> bool {
    with_state(|state| state.report.as_ref().is_some_and(|report| report.critical))
}

/// 最新的磁碟報告（monitor 在 daemon 行程內讀取）。
pub(crate) fn latest_report() -> Option<DiskReport> {
    with_state(|state| state.report.clone())
}

/// daemon 的行程內 doctor 項目（磁碟水位、`refs/thala` 殘留、retention 失敗、儲存故障）。daemon 主迴圈
/// 併入 `daemon-doctor.json`（m4-g4-r2-rulings (e)，與 `container::doctor_entry()` 並列）。
pub fn doctor_entries() -> Vec<DoctorEntry> {
    let mut entries = Vec::new();
    if let Some(report) = latest_report() {
        entries.extend(report.watermark_entries);
        entries.extend(report.refs.entries);
    }
    entries.extend(crate::retention::doctor_entries());
    entries.extend(crate::storage_fault::doctor_entry());
    entries
}

/// 把最新的磁碟報告填進 doctor view：`volumes`、`worktree_bytes`、`thala_refs`，暫存 ref 計數納入 ship
/// ref（§11.2）。doctor 項目已經由 `daemon-doctor.json` 進入 view，這裡不重複加入。
pub(crate) fn fill_doctor_view(view: &mut DoctorView) {
    if let Some(report) = latest_report() {
        view.volumes = report.volumes;
        view.worktree_bytes = report.worktree_bytes;
        view.thala_refs = report.refs.records;
        view.temporary_refs = view.temporary_refs.saturating_add(report.refs.ship_refs);
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(all(test, unix))]
#[path = "../tests/m7_repo_disk/daemon.rs"]
mod m7_repo_disk;

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::release::launch_allowed;
    use thala_store::connection::open_in_memory;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn usage(volume: VolumeKind, available_gib: u64) -> VolumeUsageRecord {
        VolumeUsageRecord {
            volume,
            total_bytes: 500 * GIB,
            available_bytes: available_gib * GIB,
            thala_bytes: Some(GIB),
        }
    }

    fn watermarks(pauses: bool) -> DiskWatermarkRecord {
        DiskWatermarkRecord {
            warn_bytes: 100 * GIB,
            critical_bytes: 10 * GIB,
            critical_pauses_launch: pauses,
        }
    }

    fn gate_open(connection: &Connection) -> bool {
        thala_store::facts::load_dispatch_gates(connection)
            .unwrap()
            .iter()
            .any(|gate| {
                gate.reason == DispatchGateReason::DiskCritical && gate.closed_seq.is_none()
            })
    }

    #[test]
    fn s17f_5_disk_warn_only_reports() {
        let connection = open_in_memory().unwrap();
        let mut state = DiskState::new();
        let volumes = vec![usage(VolumeKind::State, 500), usage(VolumeKind::Claim, 50)];

        let (entries, change) = evaluate_watermarks(&volumes, &[], &watermarks(true), false);
        assert_eq!(change, None, "warn never opens the gate");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, DoctorKind::DiskWarn);
        assert!(entries[0].detail.contains("volume=claim"));

        apply_watermarks(&mut state, &connection, &watermarks(true), volumes).unwrap();
        assert!(!gate_open(&connection), "launch continues under warn");
        assert!(launch_allowed(
            &thala_store::facts::load_dispatch_gates(&connection).unwrap()
        ));
        let report = state.report.unwrap();
        assert!(!report.critical);
        assert_eq!(report.watermark_entries[0].kind, DoctorKind::DiskWarn);
    }

    #[test]
    fn s17f_5_disk_critical_opens_gate_and_hysteresis_closes_at_twice_critical() {
        let connection = open_in_memory().unwrap();
        let mut state = DiskState::new();
        let disk = watermarks(true);

        apply_watermarks(
            &mut state,
            &connection,
            &disk,
            vec![usage(VolumeKind::Claim, 5)],
        )
        .unwrap();
        assert!(gate_open(&connection), "critical pauses launch");
        assert!(!launch_allowed(
            &thala_store::facts::load_dispatch_gates(&connection).unwrap()
        ));
        assert!(state.report.as_ref().unwrap().critical);
        assert!(state
            .report
            .as_ref()
            .unwrap()
            .watermark_entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::DiskCritical));

        // Between critical and 2 × critical the gate stays open (no flapping).
        apply_watermarks(
            &mut state,
            &connection,
            &disk,
            vec![usage(VolumeKind::Claim, 15)],
        )
        .unwrap();
        assert!(gate_open(&connection));

        apply_watermarks(
            &mut state,
            &connection,
            &disk,
            vec![usage(VolumeKind::Claim, 20)],
        )
        .unwrap();
        assert!(!gate_open(&connection), "2 × critical closes the gate");

        // The read-only skills bind never opens the gate.
        apply_watermarks(
            &mut state,
            &connection,
            &disk,
            vec![usage(VolumeKind::Skills, 1), usage(VolumeKind::Claim, 400)],
        )
        .unwrap();
        assert!(!gate_open(&connection));
        let notifications: i64 = connection
            .query_row(
                "SELECT count(*) FROM notifications WHERE kind = 'disk_alert'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(notifications, 3, "critical, warn, normal transitions");
    }

    #[test]
    fn s17f_5_critical_pauses_launch_false_reports_without_gate() {
        let connection = open_in_memory().unwrap();
        let mut state = DiskState::new();
        let disk = watermarks(false);
        apply_watermarks(
            &mut state,
            &connection,
            &disk,
            vec![usage(VolumeKind::State, 1)],
        )
        .unwrap();
        assert!(
            !gate_open(&connection),
            "only reports when pauses are disabled"
        );
        let entries = &state.report.as_ref().unwrap().watermark_entries;
        assert_eq!(entries[0].kind, DoctorKind::DiskCritical);
        assert!(entries[0].detail.contains("critical_pauses_launch=false"));

        // A gate left open from an earlier configuration is closed.
        crate::gates::set_gate(&connection, "DiskCritical", true).unwrap();
        let (_, change) = evaluate_watermarks(&[usage(VolumeKind::State, 1)], &[], &disk, true);
        assert_eq!(change, Some(false));
    }

    #[test]
    fn s17f_5_worktree_bytes_walk_bounded() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("worktrees");
        let mut expected = 0_u64;
        for directory in 0..20 {
            let nested = root.join(format!("wt-{directory}")).join("src");
            fs::create_dir_all(&nested).unwrap();
            for file in 0..10 {
                let bytes = vec![b'x'; directory * 10 + file + 1];
                expected += bytes.len() as u64;
                fs::write(nested.join(format!("f{file}.txt")), bytes).unwrap();
            }
        }
        assert_eq!(
            bounded_tree_bytes(&root, WALK_MAX_INODES, WALK_MAX_DURATION),
            Ok(expected),
            "exact apparent size under the limits"
        );

        let started = Instant::now();
        let inode_limited = bounded_tree_bytes(&root, 50, WALK_MAX_DURATION).unwrap_err();
        assert!(inode_limited.contains("inode"), "{inode_limited}");
        let time_limited = bounded_tree_bytes(&root, WALK_MAX_INODES, Duration::ZERO).unwrap_err();
        assert!(time_limited.contains("秒"), "{time_limited}");
        assert!(
            started.elapsed() < WALK_MAX_DURATION,
            "a bounded walk returns instead of blocking the daemon"
        );
        assert_eq!(
            bounded_tree_bytes(&temporary.path().join("missing"), 1, Duration::ZERO),
            Ok(0)
        );
    }

    #[cfg(unix)]
    #[test]
    fn s17f_5_sample_volumes_reports_statvfs_and_thala_area_bytes() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        for name in ["state/backups", "runtime", "homes", "cache", "mounts"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("runtime/terminal.json"), vec![b'r'; 300]).unwrap();
        fs::write(root.join("state/backups/one.sqlite"), vec![b'b'; 700]).unwrap();
        let config = test_config(root);
        let volumes = sample_volumes(&config, true);
        let claim = volumes
            .iter()
            .find(|usage| usage.volume == VolumeKind::Claim)
            .expect("claim volume measured");
        assert!(claim.total_bytes > 0 && claim.available_bytes <= claim.total_bytes);
        assert_eq!(claim.thala_bytes, Some(300));
        let state = volumes
            .iter()
            .find(|usage| usage.volume == VolumeKind::State)
            .unwrap();
        assert_eq!(state.thala_bytes, Some(700));
        assert!(
            !volumes
                .iter()
                .any(|usage| usage.volume == VolumeKind::Releases),
            "missing release root is skipped"
        );
        let quick = sample_volumes(&config, false);
        assert!(quick.iter().all(|usage| usage.thala_bytes.is_none()));

        // The per-area breakdown is what the operator cleans by (runbook J7).
        let (volumes, areas) = measure_volumes(&config, true);
        assert!(areas.contains(&(VolumeKind::Claim, "runtime".to_owned(), Some(300))));
        assert!(areas.contains(&(VolumeKind::State, "backups".to_owned(), Some(700))));
        let mut low = volumes
            .into_iter()
            .find(|usage| usage.volume == VolumeKind::Claim)
            .unwrap();
        low.available_bytes = 1;
        let (entries, _) =
            evaluate_watermarks(&[low], &areas, &DiskWatermarkRecord::default(), false);
        assert_eq!(entries[0].kind, DoctorKind::DiskCritical);
        assert!(
            entries[0].detail.contains("runtime 300"),
            "{}",
            entries[0].detail
        );
        assert!(
            !entries[0].detail.contains("backups"),
            "only the volume's own areas"
        );
    }

    #[cfg(unix)]
    #[test]
    fn s17f_5_disk_sample_runs_in_background_and_records_freshness() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        for name in ["state", "runtime", "worktrees/wt-1"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("worktrees/wt-1/file.txt"), vec![b'w'; 123]).unwrap();
        let config = test_config(root);
        let connection = open_in_memory().unwrap();
        let mut state = DiskState::new();
        let started = Instant::now();

        assert!(
            state.advance(&config, started),
            "the first watermark check is due"
        );
        assert!(state.sample.is_some(), "the sample runs on its own thread");
        let deadline = Instant::now() + Duration::from_secs(120);
        while state.finished.is_none() {
            assert!(
                Instant::now() < deadline,
                "background sample did not finish"
            );
            thread::sleep(Duration::from_millis(20));
            state.advance(&config, started);
        }
        assert!(state.sample.is_none());
        let sample = state.finished.take().unwrap();
        assert_eq!(sample.worktree_bytes, Ok(123));
        assert!(sample.refs.is_err(), "this fixture has no repository");

        apply_sample(&mut state, &connection, &config, sample, 500);
        let report = state.report.as_ref().unwrap();
        assert_eq!(report.worktree_bytes, Some(123));
        assert!(report
            .volumes
            .iter()
            .any(|usage| usage.volume == VolumeKind::State));
        let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
        assert!(freshness.iter().any(
            |record| record.kind == RefreshKind::DiskSample && record.last_ok_unix == Some(500)
        ));

        state.advance(&config, started + Duration::from_secs(1));
        assert!(
            state.sample.is_none(),
            "the next sample waits for the interval"
        );
        state.advance(&config, started + SAMPLE_INTERVAL);
        assert!(
            state.sample.is_some(),
            "a new sample starts after the interval"
        );
    }

    #[cfg(unix)]
    #[test]
    fn s17f_5_doctor_counts_thala_ref_residue_by_prefix() {
        let temporary = tempfile::tempdir().unwrap();
        let repo = temporary.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", temporary.path().join("gitconfig"))
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        let head = git(&["rev-parse", "HEAD"]).trim().to_owned();

        let connection = open_in_memory().unwrap();
        let open_facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &open_facts).unwrap();
        let open_claim = open_facts.claim.id.to_string();
        connection
            .execute(
                "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                   target_branch, spec_id, spec_version, workflow_identity, authorization_version,
                   created_seq, closure_kind, closure_json, closure_seq)
                 SELECT 'claim-closed-ship', 'claim-closed-ship', NULL, issue_ref, repo,
                   target_branch, spec_id, spec_version, workflow_identity, authorization_version,
                   created_seq + 1, 'reject', '{\"reason\":\"fixture\"}', 999
                 FROM claims WHERE claim_id = ?1",
                [&open_claim],
            )
            .unwrap();
        for reference in [
            format!("refs/thala/ship/{open_claim}/ship-open"),
            "refs/thala/ship/claim-closed-ship/ship-closed".to_owned(),
            format!("refs/thala/candidates/{open_claim}/candidate-unregistered"),
            "refs/thala/mystery/leftover".to_owned(),
            "refs/thala/mystery/another".to_owned(),
        ] {
            git(&["update-ref", &reference, &head]);
        }
        let references = thala_git::cli::GitCli::open(&repo)
            .unwrap()
            .for_each_ref(REF_PREFIX)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        assert_eq!(references.len(), 5);

        let inventory = thala_ref_inventory(&connection, &references).unwrap();
        let by_prefix = inventory
            .records
            .iter()
            .map(|record| (record.prefix.as_str(), (record.count, record.residual)))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            by_prefix.get(SHIP_PREFIX),
            Some(&(2, 1)),
            "closed claim's ship ref only"
        );
        assert_eq!(by_prefix.get(CANDIDATE_PREFIX), Some(&(1, 1)));
        assert_eq!(
            by_prefix.get("refs/thala/mystery"),
            Some(&(2, 2)),
            "unknown prefix is all residue"
        );
        assert_eq!(inventory.ship_refs, 2);
        let residual = inventory
            .entries
            .iter()
            .filter(|entry| entry.kind == DoctorKind::ThalaRefResidual)
            .collect::<Vec<_>>();
        assert_eq!(residual.len(), 4);
        assert!(residual.iter().any(|entry| {
            entry
                .detail
                .starts_with("refs/thala/ship/claim-closed-ship/ship-closed")
                && entry.claim.as_ref().map(ClaimId::as_ref) == Some("claim-closed-ship")
        }));
        assert!(
            !residual
                .iter()
                .any(|entry| entry.detail.contains("ship-open")),
            "an open claim's ship ref is not residue"
        );

        let mut view = thala_store::facts::load_doctor_facts(&connection).unwrap();
        let base_temporary = view.temporary_refs;
        with_state(|state| {
            state.report = Some(DiskReport {
                refs: inventory.clone(),
                worktree_bytes: Some(7),
                ..DiskReport::default()
            })
        });
        fill_doctor_view(&mut view);
        let daemon_entries = doctor_entries();
        with_state(|state| state.report = None);
        assert!(
            daemon_entries
                .iter()
                .any(|entry| entry.kind == DoctorKind::ThalaRefResidual),
            "daemon-doctor.json carries the residue entries"
        );
        assert_eq!(
            view.temporary_refs,
            base_temporary + 2,
            "ship refs count as temporary refs"
        );
        assert_eq!(view.thala_refs, inventory.records);
        assert_eq!(view.worktree_bytes, Some(7));
    }

    #[cfg(unix)]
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
