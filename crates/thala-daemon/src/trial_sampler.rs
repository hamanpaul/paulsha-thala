//! M5 試跑取樣器（trial sampler）：容器內 `/proc/net` 外連取樣（規格 §9.3 第 3 點、§13.4「取樣器」）。
//!
//! 每次取樣讀 `/proc/net/{tcp,tcp6,udp,udp6}` 的文字（含 TIME_WAIT 等狀態），uid 欄對得上 active 租約者
//! 歸因到該 job，其餘（uid 0 的 TIME_WAIT、judgment／proxy 等服務 UID）記 `job=None`，以時窗歸到容器層。
//! 取樣是歸因輔助，不是外連驗收的唯一必要證據；判定以 host 端紀錄為主（`thala_domain::trial::egress_verdict`）。
//! 每 2 秒的迴圈與 daemon 主迴圈接線歸 WP8-12。
//! launch 時的白名單解析紀錄（[`resolve_and_record_allowlist`]，寫入 store）與逐 job 的 egress 判定組裝
//! （[`job_egress_verdict`]）也在本模組；judgment／proxy 歸因（[`classify_judgment_rows`]）與容器層
//! 判定（[`container_egress_verdict`]）已在本模組落地（WP8-9）。
//!
//! WP4 提供試跑包絡自動觀測與暫停（規格 §9.6 第 4 點、§13.2 WP4）；
//! egress 取樣與 UID 探針由 WP8（`m5-isolation-egress`）接續交付。
//!
//! 跨包掛點交接：WP8 實作 egress 取樣與主迴圈單行呼叫時，應在取樣循環中保留呼叫
//! [`observe_envelope_tick`] 以完成 daemon 每五分鐘自動觀測與額度耗盡止血。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::Connection;
use thala_domain::agent::HarnessKind;
use thala_domain::ids::Seq;
use thala_domain::job::{JobRef, UidLeaseRecord};
use thala_domain::judgment_provider::{JudgmentProxyEventRecord, JEV_ENDPOINT_HOST};
use thala_domain::trial::EnvelopeUsageView;
use thala_domain::trial::{
    address_ip, address_port, docker_api_target, docker_probe_sample,
    egress_verdict_with_attribution, EgressHostEventRecord, EgressResolutionRecord,
    EgressSampleRecord, EgressVerdict, EgressVerdictRecord, JudgmentProxyFacts,
    DOCKER_PROBE_DNS_STATE,
};
use thala_store::connection::StoreError;

use crate::config::DaemonConfig;

/// R84：同一份 snapshot 只分組一次，保留每個 job／attempt 跨 session 的寫入順序。
/// 容器層以 None 獨立分組，報表的凍結時窗不適用於 doctor。
pub(crate) struct EgressHistory<'a>(BTreeMap<Option<&'a JobRef>, Vec<&'a EgressVerdictRecord>>);

impl<'a> EgressHistory<'a> {
    pub(crate) fn new(records: &'a [EgressVerdictRecord]) -> Self {
        let mut history = Self(BTreeMap::new());
        for record in records {
            history
                .0
                .entry(record.job.as_ref())
                .or_default()
                .push(record);
        }
        history
    }

    pub(crate) fn records<'b>(&'b self, job: Option<&'b JobRef>) -> &'b [&'a EgressVerdictRecord] {
        self.0.get(&job).map_or(&[], Vec::as_slice)
    }

    #[cfg(test)]
    pub(crate) fn blocking_subjects(self) -> BTreeSet<Option<&'a JobRef>> {
        self.0
            .into_iter()
            .filter_map(|(job, records)| {
                thala_domain::trial::egress_history_blocks(&records).then_some(job)
            })
            .collect()
    }

    pub(crate) fn container(&self, from: u64, to: u64) -> Vec<&'a EgressVerdictRecord> {
        self.records(None)
            .iter()
            .copied()
            .filter(|record| (from..=to).contains(&record.recorded_unix))
            .collect()
    }
}

/// `/proc/net` 一列解析後的私有表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcNetRow {
    proto: String,
    /// st 欄的狀態名（例如 `ESTABLISHED`、`TIME_WAIT`）；未知代碼保留十六進位原字串。
    state: String,
    /// uid 欄；無法解析時為 None（不歸因，仍寫列以保留證據）。
    uid: Option<u32>,
    local: String,
    remote: String,
}

/// 解析一份 `/proc/net/<proto>` 文字。標頭列與格式不符的列略過；資料列的欄位位置與核心輸出相同
/// （第 2 欄本地位址、第 3 欄遠端位址、第 4 欄 st、第 8 欄 uid）。無法解碼的位址保留原字串，
/// 判定端以 External 處理（fail-closed）。
pub(crate) fn parse_proc_net(proto: &str, text: &str) -> Vec<ProcNetRow> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // 資料列的第一欄為 "<序號>:"；標頭列（"sl"）不符合。
            if fields.len() < 8 || !fields[0].ends_with(':') {
                return None;
            }
            Some(ProcNetRow {
                proto: proto.to_owned(),
                state: state_name(fields[3]),
                uid: fields[7].parse().ok(),
                local: decode_addr(fields[1]),
                remote: decode_addr(fields[2]),
            })
        })
        .collect()
}

/// 寫入一批樣本（一次一批）。`enabled=false` 時不寫任何列（判定端因此得 `NoSamples`，不是 `Clean`）。
pub(crate) fn sample_once(
    connection: &Connection,
    enabled: bool,
    rows: &[ProcNetRow],
    leases: &[UidLeaseRecord],
    now_ms: u64,
) -> Result<usize, StoreError> {
    if !enabled {
        return Ok(0);
    }
    let samples = attribute_rows(rows, leases, now_ms, &BTreeSet::new());
    if samples.is_empty() {
        return Ok(0);
    }
    thala_store::write::record_egress_samples(connection, &samples)
}

/// 依 active 租約把列歸屬到 job（uid 只能對到一個 active 租約，歸因不會歧義）；`skip_uids` 內的 uid 不寫。
fn attribute_rows(
    rows: &[ProcNetRow],
    leases: &[UidLeaseRecord],
    now_ms: u64,
    skip_uids: &BTreeSet<u32>,
) -> Vec<EgressSampleRecord> {
    rows.iter()
        .filter(|row| !row.uid.is_some_and(|uid| skip_uids.contains(&uid)))
        .map(|row| EgressSampleRecord {
            job: row
                .uid
                .and_then(|uid| leases.iter().find(|lease| lease.uid == uid))
                .map(|lease| lease.job.clone()),
            proto: row.proto.clone(),
            socket_state: row.state.clone(),
            observed_unix_ms: now_ms,
            remote_addr: row.remote.clone(),
            uid: row.uid,
            local_addr: Some(row.local.clone()),
        })
        .collect()
}

/// 取樣一次：`text` 為 daemon 讀到的 `/proc/net/<proto>` 內容；讀取 active 租約、解析並寫入。
pub fn sample_proc_net(
    connection: &Connection,
    enabled: bool,
    proto: &str,
    text: &str,
    now_ms: u64,
) -> Result<usize, StoreError> {
    let leases = thala_store::facts::load_uid_leases(connection, false)?;
    sample_once(
        connection,
        enabled,
        &parse_proc_net(proto, text),
        &leases,
        now_ms,
    )
}

/// 取樣器主迴圈 tick 的節流狀態。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SamplerTickState {
    last_sample_unix: Option<u64>,
    last_witness_unix: Option<u64>,
    last_envelope_unix: Option<u64>,
}

static SAMPLER_STATE: OnceLock<Mutex<SamplerTickState>> = OnceLock::new();

/// 重置取樣器 tick 狀態（供測試注入）。
#[cfg(any(test, feature = "test-support"))]
pub fn reset_sampler_state_for_test() {
    let state = SAMPLER_STATE.get_or_init(|| Mutex::new(SamplerTickState::default()));
    if let Ok(mut lock) = state.lock() {
        *lock = SamplerTickState::default();
    }
    WORKER_HEARTBEAT_MS.store(0, std::sync::atomic::Ordering::Release);
    *TICK_TAKEOVER_LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// 讀取指定 proc net 目錄下（tcp, tcp6, udp, udp6）並寫入樣本（§9.3 第 3 點）。
/// 若某協定檔案不存在則跳過；檔案讀取失敗時記錄警告；最後將全部有效列寫入 store。
pub fn sample_proc_net_dir(
    connection: &Connection,
    enabled: bool,
    proc_net_dir: &Path,
    now_ms: u64,
) -> Result<usize, StoreError> {
    if !enabled {
        return Ok(0);
    }
    let leases = thala_store::facts::load_uid_leases(connection, false)?;
    let all_rows = read_proc_net_rows(proc_net_dir);
    sample_once(connection, enabled, &all_rows, &leases, now_ms)
}

fn read_proc_net_rows(proc_net_dir: &Path) -> Vec<ProcNetRow> {
    let mut all_rows = Vec::new();
    for proto in ["tcp", "tcp6", "udp", "udp6"] {
        let file = proc_net_dir.join(proto);
        match fs::read_to_string(&file) {
            Ok(text) => {
                all_rows.extend(parse_proc_net(proto, &text));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // 部分協定可能不存在（例如無 IPv6），允許跳過
            }
            Err(error) => {
                eprintln!("讀取 /proc/net 檔案失敗（{}）：{error}", file.display());
            }
        }
    }
    all_rows
}

/// 租約的識別：uid 對到的租約 id、job＋attempt 與租約序號（uid 被回收重用時其中必有一項不同）。
type LeaseIdentity<'a> = (&'a thala_domain::job::UidLeaseId, &'a JobRef, Seq);

fn lease_identities(leases: &[UidLeaseRecord]) -> BTreeMap<u32, LeaseIdentity<'_>> {
    leases
        .iter()
        .map(|lease| (lease.uid, (&lease.id, &lease.job, lease.leased_seq)))
        .collect()
}

/// 外連取樣的單批實作（取樣執行緒與 tick 共用）：讀 /proc/net 之前載入租約 L1，寫入交易內再載入 L2；
/// 只有 L1 與 L2 對同一 uid 指向同一租約（id、job＋attempt、租約序號）時才歸屬該 uid 的列。
/// 任何 uid 對照不一致（租約被釋放、換人或新出現）→ 這一批不寫、回 `Ok(None)`（呼叫端不得消耗節流窗）。
/// 寫入等待有上限 `max_wait`。
fn sample_proc_net_dir_checked(
    connection: &Connection,
    proc_net_dir: &Path,
    now_ms: u64,
    max_wait: std::time::Duration,
) -> Result<Option<usize>, StoreError> {
    let first = thala_store::facts::load_uid_leases(connection, false)?;
    let rows = read_proc_net_rows(proc_net_dir);
    #[cfg(test)]
    run_after_proc_read_hook();
    let changed = std::cell::Cell::new(false);
    let written = thala_store::write::record_egress_samples_checked(connection, max_wait, |tx| {
        let second = thala_store::facts::load_uid_leases(tx, false)?;
        let before = lease_identities(&first);
        let after = lease_identities(&second);
        let unstable = rows
            .iter()
            .filter_map(|row| row.uid)
            .any(|uid| before.get(&uid) != after.get(&uid));
        if unstable {
            changed.set(true);
            return Ok(Vec::new());
        }
        Ok(attribute_rows(&rows, &first, now_ms, &BTreeSet::new()))
    })?;
    Ok(if changed.get() { None } else { Some(written) })
}

#[cfg(test)]
type ProcReadHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
static AFTER_PROC_READ_HOOK: Mutex<Option<ProcReadHook>> = Mutex::new(None);

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn set_after_proc_read_hook_for_test(hook: Option<Box<dyn Fn() + Send + Sync>>) {
    *AFTER_PROC_READ_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook.map(std::sync::Arc::from);
}

/// hook 在 mutex 之外執行（hook 可以長時間停住，不能擋住其他執行緒設定或呼叫 hook）。
#[cfg(test)]
fn run_after_proc_read_hook() {
    let hook = AFTER_PROC_READ_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// 取樣器 tick 實作：以指定 proc 目錄與時鐘執行 2 秒節流取樣（§13.4 取樣器掛點）。
/// 只做外連取樣；包絡觀測由 [`sampler_tick`] 另外執行。
pub fn sampler_tick_with_dir(
    connection: &Connection,
    config: &DaemonConfig,
    proc_net_dir: &Path,
    now_unix: u64,
) {
    if let Err(error) = egress_sampler_tick_with_dir(connection, config, proc_net_dir, now_unix) {
        report_sampler_error(&error);
    }
}

/// 取樣寫入一批樣本的等待上限（取樣執行緒與 tick 側相同；寫鎖被佔住時略過這一次）。
const SAMPLER_WRITE_WAIT: std::time::Duration = std::time::Duration::from_millis(300);
/// 取樣執行緒心跳在這段時間內視為存活；存活時 tick 側完全不取樣。
const WORKER_HEARTBEAT_FRESH_MS: u64 = 5_000;

static MONO_EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
/// 取樣執行緒最後一次輪詢的 monotonic 毫秒（0＝沒有執行緒）。
static WORKER_HEARTBEAT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// monotonic 毫秒；加一小時的基底，讓測試能把心跳設成「很久以前」而不下溢。
fn mono_ms() -> u64 {
    let epoch = MONO_EPOCH.get_or_init(std::time::Instant::now);
    u64::try_from(epoch.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(3_600_000)
}

/// 取樣執行緒每次輪詢呼叫。
#[cfg(target_os = "linux")]
pub(crate) fn worker_heartbeat() {
    WORKER_HEARTBEAT_MS.store(mono_ms(), std::sync::atomic::Ordering::Release);
}

/// 取樣執行緒結束（含 panic）時呼叫：tick 側立即接手。
#[cfg(target_os = "linux")]
pub(crate) fn worker_heartbeat_clear() {
    WORKER_HEARTBEAT_MS.store(0, std::sync::atomic::Ordering::Release);
}

pub(crate) fn worker_alive() -> bool {
    let last = WORKER_HEARTBEAT_MS.load(std::sync::atomic::Ordering::Acquire);
    last != 0 && mono_ms().saturating_sub(last) < WORKER_HEARTBEAT_FRESH_MS
}

/// 測試用：把心跳設成 `age` 之前（`None`＝沒有執行緒）。
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn set_worker_heartbeat_age_for_test(age: Option<std::time::Duration>) {
    let value = age.map_or(0, |age| {
        mono_ms().saturating_sub(u64::try_from(age.as_millis()).unwrap_or(u64::MAX))
    });
    WORKER_HEARTBEAT_MS.store(value, std::sync::atomic::Ordering::Release);
}

fn sampler_state_guard(
    lock: &Mutex<SamplerTickState>,
    try_lock: bool,
) -> Option<std::sync::MutexGuard<'_, SamplerTickState>> {
    if try_lock {
        match lock.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        }
    } else {
        Some(
            lock.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

/// 節流：沒取樣過、時間倒退（`now < last`，時鐘回跳）或距上次 ≥ 2 秒都算到期。
fn sample_due(last: Option<u64>, now_unix: u64) -> bool {
    last.map_or(true, |last| {
        now_unix < last || now_unix.saturating_sub(last) >= 2
    })
}

/// `egress_sample_if_due` 的結果。
enum SampleStep {
    /// 真的取樣並寫入。
    Sampled,
    /// 沒到期、未啟用，或租約在取樣中途改變（這一批不寫、不消耗節流窗，下次輪詢立即重取）。
    Skipped,
    /// 拿不到共用狀態鎖（try-lock 失敗，通常是取樣執行緒正在取樣）。
    LockBusy,
}

/// 外連取樣的共同本體：以 `SAMPLER_STATE` 做 2 秒節流（同一個窗內只寫一批）。寫入等待有上限
/// [`SAMPLER_WRITE_WAIT`]。不做任何包絡、claim、job 動作。
fn egress_sample_if_due(
    connection: &Connection,
    config: &DaemonConfig,
    proc_net_dir: &Path,
    now_unix: u64,
    try_lock: bool,
) -> Result<SampleStep, StoreError> {
    if !config.egress_sampling {
        return Ok(SampleStep::Skipped);
    }
    let state = SAMPLER_STATE.get_or_init(|| Mutex::new(SamplerTickState::default()));
    let Some(mut guard) = sampler_state_guard(state, try_lock) else {
        return Ok(SampleStep::LockBusy);
    };
    if !sample_due(guard.last_sample_unix, now_unix) {
        return Ok(SampleStep::Skipped);
    }
    let previous = guard.last_sample_unix;
    guard.last_sample_unix = Some(now_unix);
    match sample_proc_net_dir_checked(
        connection,
        proc_net_dir,
        now_unix.saturating_mul(1000),
        SAMPLER_WRITE_WAIT,
    )? {
        Some(_) => Ok(SampleStep::Sampled),
        None => {
            guard.last_sample_unix = previous;
            Ok(SampleStep::Skipped)
        }
    }
}

/// tick 側專用的節流狀態（只有 tick 側使用，不經 `SAMPLER_STATE`）：上次接手取樣的 unix 秒。
static TICK_TAKEOVER_LAST: Mutex<Option<u64>> = Mutex::new(None);

/// 接手路徑：worker 心跳已過期、而且共用狀態鎖被（卡住的）worker 持有時，tick 側不經共用鎖直接取樣。
/// 節流用 tick 側自己的狀態（距上次接手 ≥ 2 秒或時間倒退才取）；寫入仍是 300 ms 有界寫入與租約 L1／L2 重驗。
///
/// 取捨（owner 裁決）：卡住的 worker 之後若恢復並提交它那一批，同一個 2 秒窗可能出現兩批（重複列）。
/// 這只發生在 worker 持鎖卡住超過 5 秒的異常情況；重複列不影響 job 歸屬與判定。刻意不把讀取移出共用鎖、
/// 也不引入世代或占用期限機制。
fn egress_takeover_sample(
    connection: &Connection,
    proc_net_dir: &Path,
    now_unix: u64,
) -> Result<bool, StoreError> {
    let mut last = TICK_TAKEOVER_LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !sample_due(*last, now_unix) {
        return Ok(false);
    }
    let previous = *last;
    *last = Some(now_unix);
    match sample_proc_net_dir_checked(
        connection,
        proc_net_dir,
        now_unix.saturating_mul(1000),
        SAMPLER_WRITE_WAIT,
    )? {
        Some(_) => Ok(true),
        None => {
            *last = previous;
            Ok(false)
        }
    }
}

/// Core tick 側的外連取樣：取樣執行緒存活（心跳在 5 秒內）時完全不取樣；否則（沒有執行緒、卡住、
/// panic 後等待重啟、非 linux）才取樣。先 try-lock 共用狀態；心跳已過期而鎖仍被持有（worker 持鎖卡住）時
/// 走 [`egress_takeover_sample`]，不會因為共用鎖而停採。寫入等待與執行緒相同（300 ms）。
pub fn egress_sampler_tick_with_dir(
    connection: &Connection,
    config: &DaemonConfig,
    proc_net_dir: &Path,
    now_unix: u64,
) -> Result<bool, StoreError> {
    if worker_alive() {
        return Ok(false);
    }
    match egress_sample_if_due(connection, config, proc_net_dir, now_unix, true)? {
        SampleStep::Sampled => Ok(true),
        SampleStep::Skipped => Ok(false),
        SampleStep::LockBusy => {
            if !config.egress_sampling || worker_alive() {
                return Ok(false);
            }
            egress_takeover_sample(connection, proc_net_dir, now_unix)
        }
    }
}

/// 取樣執行緒用的「只做外連取樣」入口：阻塞取得狀態鎖。不含包絡觀測，
/// 也不會改 claim／job／包絡／暫停／witness 設定。
#[cfg(target_os = "linux")]
pub(crate) fn egress_sampler_worker_tick(
    connection: &Connection,
    config: &DaemonConfig,
    proc_net_dir: &Path,
    now_unix: u64,
) -> Result<bool, StoreError> {
    Ok(matches!(
        egress_sample_if_due(connection, config, proc_net_dir, now_unix, false)?,
        SampleStep::Sampled
    ))
}

/// §13.4「取樣器」：daemon 主迴圈單行呼叫（WP8 實作）。
pub fn sampler_tick(connection: &Connection, config: &DaemonConfig, now_unix: u64) {
    #[cfg(target_os = "linux")]
    {
        sampler_tick_with_dir(connection, config, Path::new("/proc/net"), now_unix);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (connection, config, now_unix);
    }
    if let Err(error) = observe_envelope_tick(connection, config, now_unix) {
        static LAST_ERROR: Mutex<Option<u64>> = Mutex::new(None);
        if let Ok(mut last) = LAST_ERROR.lock() {
            if envelope_error_due(&mut last, now_unix) {
                eprintln!("Trial envelope observation failed: {error}");
            }
        }
    }
}

/// 取樣錯誤寫 stderr；同一種訊息每 60 秒最多一次。
pub(crate) fn report_sampler_error(error: &StoreError) {
    static LAST_ERRORS: Mutex<BTreeMap<String, std::time::Instant>> = Mutex::new(BTreeMap::new());
    let Ok(mut last) = LAST_ERRORS.lock() else {
        return;
    };
    let message = error.to_string();
    let now = std::time::Instant::now();
    let due = last.get(&message).map_or(true, |at| {
        now.duration_since(*at) >= std::time::Duration::from_secs(60)
    });
    if due {
        if last.len() >= 32 {
            last.retain(|_, at| now.duration_since(*at) < std::time::Duration::from_secs(60));
        }
        eprintln!("Egress sampler failed: {message}");
        last.insert(message, now);
    }
}

fn envelope_error_due(last: &mut Option<u64>, now: u64) -> bool {
    if last.map_or(true, |previous| now.saturating_sub(previous) >= 60) {
        *last = Some(now);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod p13_error_tests {
    #[test]
    fn envelope_error_is_rate_limited() {
        let mut last = None;
        assert!(super::envelope_error_due(&mut last, 100));
        assert!(!super::envelope_error_due(&mut last, 101));
        assert!(!super::envelope_error_due(&mut last, 159));
        assert!(super::envelope_error_due(&mut last, 160));
    }
}

/// local gate job 的空白名單解析紀錄（rv5 #3）：同 job attempt 已有紀錄 → 冪等。
pub fn record_empty_allowlist(
    connection: &Connection,
    job: &JobRef,
    now_unix: u64,
) -> io::Result<()> {
    let record = EgressResolutionRecord {
        job: job.clone(),
        // 契約凍結：`HarnessKind` 沒有 local 變體；gate 以空 hosts／ips 辨識，harness 欄僅為佔位。
        harness: HarnessKind::Codex,
        hosts: BTreeSet::new(),
        ips: BTreeSet::new(),
        unresolved: Vec::new(),
        recorded_unix: now_unix,
        recorded_seq: Seq(0),
    };
    thala_store::write::record_egress_resolution(connection, &record)
        .map(|_| ())
        .map_err(|error| io::Error::other(error.to_string()))
}

/// launch 時把 `egress_allowlist[harness]` 的主機名解析成 IP 集合並寫入 store 的 `egress_resolutions`（§9.3 第 2 點）。
///
/// 容器 UidSeparated 下 Core 非 root，解析紀錄由 root daemon 寫入 store、Core 只讀（WP8 第四次審查裁決）。
/// DNS 失敗不讓 launch 失敗：該主機記入 `unresolved`、不貢獻任何 IP（判定端因此對無 SNI 的連線 fail-closed）。
/// 同一 job attempt 已有紀錄（launch 重試）→ 沿用既有紀錄的 IP 集合，不重新解析。
/// store 寫入失敗回傳 `Err`，由呼叫端 fail-closed 拒絕 launch。
pub fn resolve_and_record_allowlist(
    connection: &Connection,
    config: &DaemonConfig,
    harness: HarnessKind,
    job: &JobRef,
    now_unix: u64,
) -> io::Result<BTreeSet<String>> {
    let store_error = |error: StoreError| io::Error::other(error.to_string());
    if let Some(existing) = thala_store::facts::load_egress_resolutions(connection, Some(job))
        .map_err(store_error)?
        .into_iter()
        .next()
    {
        return Ok(existing.ips);
    }
    let hosts: BTreeSet<String> = config
        .egress_allowlist
        .get(&harness)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut ips = BTreeSet::new();
    let mut unresolved = Vec::new();
    for host in &hosts {
        let found: Vec<String> = match (host.as_str(), 443_u16).to_socket_addrs() {
            Ok(addresses) => addresses.map(|address| address.ip().to_string()).collect(),
            Err(_) => Vec::new(),
        };
        if found.is_empty() {
            unresolved.push(host.clone());
        }
        ips.extend(found);
    }
    let record = EgressResolutionRecord {
        job: job.clone(),
        harness,
        hosts,
        ips,
        unresolved,
        recorded_unix: now_unix,
        recorded_seq: Seq(0),
    };
    let written =
        thala_store::write::record_egress_resolution(connection, &record).map_err(store_error)?;
    Ok(written.ips)
}

/// 讀取 host 端 egress 紀錄目錄（容器內唯讀掛載，`$THALA_HOST_ROOT/audit/egress`）下所有 `*.jsonl`，
/// 依檔名排序後逐行解析。目錄不存在 → 空集合（判定端得 `NoHostEvidence`）；任一行解析失敗 → `Err`，
/// 呼叫端必須把它當成沒有 host 紀錄（fail-closed），不得略過該行後判 Clean。
pub fn load_host_events(dir: &Path) -> io::Result<Vec<EgressHostEventRecord>> {
    let mut events = Vec::new();
    visit_host_events(dir, &mut |event| events.push(event))?;
    Ok(events)
}

// 草稿預檢仍須解析每一行，但不需要在完整性核對前再保留一份事件清單。
pub(crate) fn visit_host_events(
    dir: &Path,
    visit: &mut dyn FnMut(EgressHostEventRecord),
) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect();
    files.sort_unstable();
    for file in files {
        let text = fs::read_to_string(&file)?;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let event: EgressHostEventRecord = serde_json::from_str(line).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("host egress 紀錄解析失敗（{}）：{error}", file.display()),
                )
            })?;
            visit(event);
        }
    }
    Ok(())
}

/// 正式證據入口：完整性與時間覆蓋必須一起驗證。
#[derive(serde::Deserialize)]
pub struct CaptureIntegrityRecord {
    pub version: u32,
    pub session: String,
    pub boot_id: String,
    pub container_id: String,
    pub container_ip: String,
    pub processes: Vec<(u32, String)>,
    pub started_unix_ms: u64,
    pub checked_unix_ms: u64,
    pub ended_unix_ms: Option<u64>,
    pub invalid: Vec<String>,
    pub events_sha256: Option<String>,
    pub events_digest: Option<String>,
}

impl CaptureIntegrityRecord {
    pub fn valid_events(
        &self,
        events: &[EgressHostEventRecord],
        window: [u64; 2],
        require_stop: bool,
    ) -> bool {
        self.covers(window, require_stop)
            && self.events_digest.as_deref().is_some_and(|expected| {
                thala_domain::digest::Digest::of_slice(events).matches_hex(expected)
            })
            && events.iter().all(|event| event.session == self.session)
    }

    pub fn covers(&self, window: [u64; 2], require_stop: bool) -> bool {
        self.version == 1
            && !self.session.is_empty()
            && !self.boot_id.is_empty()
            && !self.container_id.is_empty()
            && self.container_id != "unavailable"
            && self.container_ip.parse::<std::net::Ipv4Addr>().is_ok()
            && !self.processes.is_empty()
            && self
                .processes
                .iter()
                .all(|(pid, start)| *pid > 0 && !start.is_empty())
            && self.invalid.is_empty()
            && self.started_unix_ms <= window[0]
            && window[0] < window[1]
            && self.checked_unix_ms >= window[1]
            && (!require_stop || self.ended_unix_ms.is_some_and(|end| end >= window[1]))
    }
}

/// R101-F15：相鄰兩段 capture session 的串接紀錄（`<next>.jsonl.chain.json`）。
///
/// `upgrade-image`／`rollback-image` 在 Drain 生效、active job＝0 時正常停止舊 session，新容器就緒後
/// 對新容器身分啟動新 session，並由 host 寫下本紀錄。紀錄只是「這兩段是同一凍結的接續」的宣告；
/// 空檔是否可信不看紀錄內容，一律由 DB 重新證明（[`drained_gap_proven`]）。`drain_basis` 只是 host 當時
/// 讀到的 Drain 狀態線索，不參與判定。
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureChainRecord {
    pub version: u32,
    pub reason: String,
    pub previous_session: String,
    pub previous_ended_unix_ms: u64,
    pub previous_container_id: String,
    pub session: String,
    pub started_unix_ms: u64,
    pub container_id: String,
    #[serde(default)]
    pub drain_basis: serde_json::Value,
    pub recorded_unix_ms: u64,
}

impl CaptureChainRecord {
    /// 紀錄必須與兩份收據逐值相符；兩段都正常結束且 valid、同一 boot；空檔 `[prev_end, next_start]`
    /// 由 `gap_proven` 證明。任何一項不成立都不得接續。
    pub fn joins(
        &self,
        previous: &CaptureIntegrityRecord,
        next: &CaptureIntegrityRecord,
        gap_proven: &dyn Fn(u64, u64) -> bool,
    ) -> bool {
        let Some(ended) = previous.ended_unix_ms else {
            return false;
        };
        self.version == 1
            && matches!(self.reason.as_str(), "upgrade-image" | "rollback-image")
            && self.previous_session == previous.session
            && self.previous_ended_unix_ms == ended
            && self.previous_container_id == previous.container_id
            && self.session == next.session
            && self.started_unix_ms == next.started_unix_ms
            && self.container_id == next.container_id
            && previous.boot_id == next.boot_id
            && previous.invalid.is_empty()
            && next.invalid.is_empty()
            && next.started_unix_ms >= ended
            && gap_proven(ended, next.started_unix_ms)
    }
}

/// R101-F15：經 stdin 交付的一段 session（`trial egress-verdict` 的串接輸入）。
pub struct CaptureChainView<'a> {
    pub session: &'a str,
    pub events: &'a [EgressHostEventRecord],
    pub integrity: &'a CaptureIntegrityRecord,
    /// 與前一段的串接紀錄；第一段必須沒有，其後每段都必須有。
    pub link: Option<&'a CaptureChainRecord>,
}

/// R101-F15：由舊到新的多段 session 是否構成一份完整、可用於判定的證據。每段的收據與事件摘要都要吻合；
/// 非最後一段必須已正常結束；相鄰兩段由串接紀錄＋ `gap_proven`（DB 排空證明）接起來；第一段涵蓋
/// `window` 起點，最後一段的最新有效觀察涵蓋 `window` 終點。單段不走這裡。
pub fn capture_chain_valid(
    parts: &[CaptureChainView<'_>],
    window: [u64; 2],
    gap_proven: &dyn Fn(u64, u64) -> bool,
) -> bool {
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return false;
    };
    if parts.len() < 2 || window[0] >= window[1] {
        return false;
    }
    for (index, part) in parts.iter().enumerate() {
        let is_last = index + 1 == parts.len();
        let end = if is_last {
            part.integrity.checked_unix_ms
        } else {
            match part.integrity.ended_unix_ms {
                Some(end) => end,
                None => return false,
            }
        };
        if part.integrity.session != part.session
            || !part.integrity.valid_events(
                part.events,
                [part.integrity.started_unix_ms, end],
                !is_last,
            )
        {
            return false;
        }
        let joined = match (index, part.link) {
            (0, None) => true,
            (0, Some(_)) | (_, None) => false,
            (_, Some(link)) => link.joins(parts[index - 1].integrity, part.integrity, gap_proven),
        };
        if !joined {
            return false;
        }
    }
    first.integrity.started_unix_ms <= window[0] && last.integrity.checked_unix_ms >= window[1]
}

/// R101-F15：空檔 `[from_ms, to_ms]` 的排空證明（只讀 DB）。三項必須同時成立，任何缺漏一律「證不出來」：
///
/// 1. 單一 `reason='drain'` 的 gate 涵蓋整段空檔（關了再開不算）。`dispatch_gates` 只有序號，時間取自
///    同序號的 `dispatch_gate_changed` 通知的 `created_at_core`（秒）；通知缺列（例如被 compaction 刪除）
///    即不可證。開啟時間保守地視為該秒結束；關閉時間保守地視為該秒最早可能的時刻
///    （`closed*1000`），所以解除與空檔尾端同一秒時無法證明，一律拒絕（host 在新 session 就緒後會
///    等過一秒才解除 Drain）。
/// 2. 沒有任何 job 區間與空檔重疊：區間為 `[launched_unix*1000, terminal_unix*1000+999]`（未終止則無上界；
///    `state='launched'` 但沒有 launched_unix 視為起點未知）。全部 `jobs` 都計，不限凍結範圍。
/// 3. DB 讀取失敗視為證不出來。
pub fn drained_gap_proven(connection: &Connection, from_ms: u64, to_ms: u64) -> bool {
    drained_gap_proven_inner(connection, from_ms, to_ms).unwrap_or(false)
}

fn drained_gap_proven_inner(
    connection: &Connection,
    from_ms: u64,
    to_ms: u64,
) -> rusqlite::Result<bool> {
    if to_ms < from_ms {
        return Ok(false);
    }
    let seconds = |value: Option<i64>| value.and_then(|v| u64::try_from(v).ok());
    let mut gates = connection.prepare(
        "SELECT g.closed_seq IS NULL,
            (SELECT MAX(n.created_at_core) FROM notifications n
              WHERE n.kind = 'dispatch_gate_changed' AND n.cursor_seq = g.opened_seq),
            (SELECT MIN(n.created_at_core) FROM notifications n
              WHERE n.kind = 'dispatch_gate_changed' AND n.cursor_seq = g.closed_seq)
         FROM dispatch_gates g WHERE g.reason = 'drain'",
    )?;
    let rows = gates
        .query_map([], |row| {
            Ok((
                row.get::<_, bool>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let covered = rows.into_iter().any(|(still_open, opened, closed)| {
        let Some(opened) = seconds(opened) else {
            return false;
        };
        opened.saturating_mul(1000).saturating_add(1000) <= from_ms
            && (still_open
                || seconds(closed).is_some_and(|closed| closed.saturating_mul(1000) >= to_ms))
    });
    if !covered {
        return Ok(false);
    }
    let mut jobs = connection.prepare(
        "SELECT j.launched_unix, c.terminal_unix
         FROM jobs j LEFT JOIN job_result_clock c USING(job_id, attempt)
         WHERE j.launched_unix IS NOT NULL OR j.state = 'launched'",
    )?;
    let rows = jobs
        .query_map([], |row| {
            Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(!rows.into_iter().any(|(launched, terminal)| {
        let start = seconds(launched).map(|s| s.saturating_mul(1000));
        let end = seconds(terminal).map(|t| t.saturating_mul(1000).saturating_add(999));
        start.map_or(true, |start| start <= to_ms) && end.map_or(true, |end| end >= from_ms)
    }))
}

pub fn load_host_events_checked(
    dir: &Path,
    window: [u64; 2],
) -> io::Result<Vec<EgressHostEventRecord>> {
    load_host_events_inner(dir, window, None)
}

/// R101-F15：與 [`load_host_events_checked`] 相同的完整性要求，另接受同一凍結內由串接紀錄連起來的
/// 多段 session；每個空檔都必須由 `connection` 的 DB 證明（[`drained_gap_proven`]）。單一 session 的行為與
/// 舊入口完全相同。
pub fn load_host_events_chained(
    dir: &Path,
    window: [u64; 2],
    connection: &Connection,
) -> io::Result<Vec<EgressHostEventRecord>> {
    let prove = |from: u64, to: u64| drained_gap_proven(connection, from, to);
    load_host_events_inner(dir, window, Some(&prove))
}

fn load_host_events_inner(
    dir: &Path,
    window: [u64; 2],
    gap_proven: Option<&dyn Fn(u64, u64) -> bool>,
) -> io::Result<Vec<EgressHostEventRecord>> {
    use sha2::{Digest as _, Sha256};
    use std::io::BufRead;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "host capture 完整性或時間覆蓋不足",
        )
    };
    // 封存後尚未接續的升級／回滾：最後一段不是在 T4 正常停止，不得定稿。
    if fs::symlink_metadata(dir.join(".chain-pending.json")).is_ok() {
        return Err(invalid());
    }
    struct Loaded {
        meta: CaptureIntegrityRecord,
        range: [u64; 2],
        link: Option<CaptureChainRecord>,
    }
    let mut loaded = Vec::new();
    let mut paths = fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort_unstable();
    let mut events = Vec::new();
    for path in paths {
        if path.extension().map_or(true, |e| e != "jsonl") {
            continue;
        }
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(invalid());
        }
        let meta: CaptureIntegrityRecord =
            serde_json::from_slice(&fs::read(format!("{}.integrity.json", path.display()))?)
                .map_err(|_| invalid())?;
        let range = [
            meta.started_unix_ms,
            meta.ended_unix_ms.ok_or_else(invalid)?,
        ];
        if !meta.covers(range, true)
            || path.file_stem().and_then(|s| s.to_str()) != Some(meta.session.as_str())
        {
            return Err(invalid());
        }
        for source in ["conntrack", "docker0"] {
            let stderr = format!("{}.{source}.stderr", path.display());
            if !fs::read(&stderr)?.is_empty() || Path::new(&format!("{stderr}.pending")).exists() {
                return Err(invalid());
            }
        }
        // 同一次讀取保留原始換行供檔案摘要核對，解析後的事件則另驗證 JSON 摘要。
        let start = events.len();
        let mut reader = io::BufReader::new(fs::File::open(&path)?);
        let mut raw = Sha256::new();
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            if reader.read_until(b'\n', &mut bytes)? == 0 {
                break;
            }
            raw.update(&bytes);
            if let Ok(line) = std::str::from_utf8(&bytes) {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(event) = serde_json::from_str(line) {
                    events.push(event);
                    continue;
                }
            }
            // 原先先讀完整份檔案，後段 I/O 錯誤優先於解析錯誤。
            io::copy(&mut reader, &mut io::sink())?;
            return Err(invalid());
        }
        if !meta.valid_events(&events[start..], range, true)
            || meta.events_sha256.as_deref() != Some(format!("{:x}", raw.finalize()).as_str())
        {
            return Err(invalid());
        }
        let link_path = format!("{}.chain.json", path.display());
        let link = match fs::symlink_metadata(&link_path) {
            Ok(kind) if kind.is_file() => Some(
                serde_json::from_slice::<CaptureChainRecord>(&fs::read(&link_path)?)
                    .map_err(|_| invalid())?,
            ),
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        loaded.push(Loaded { meta, range, link });
    }
    // 依開始時間排列相鄰關係。沒有串接紀錄時，身分（boot／container／IP）必須全部相同（P13 G4）；
    // 有串接紀錄時，紀錄、兩份收據與 DB 排空證明必須全部成立，否則整份證據無效。
    let mut order: Vec<usize> = (0..loaded.len()).collect();
    order.sort_by(|a, b| {
        (loaded[*a].range[0], &loaded[*a].meta.session)
            .cmp(&(loaded[*b].range[0], &loaded[*b].meta.session))
    });
    let identity = |l: &Loaded| {
        (
            l.meta.boot_id.clone(),
            l.meta.container_id.clone(),
            l.meta.container_ip.clone(),
        )
    };
    let mut end = window[0];
    let mut reached_previous = false;
    for (position, index) in order.iter().enumerate() {
        let current = &loaded[*index];
        let previous = position.checked_sub(1).map(|p| &loaded[order[p]]);
        let linked = match (previous, &current.link) {
            (None, None) => false,
            (None, Some(_)) => return Err(invalid()),
            (Some(previous), None) => {
                if identity(previous) != identity(current) {
                    return Err(invalid());
                }
                false
            }
            (Some(previous), Some(link)) => {
                let prove = gap_proven.ok_or_else(invalid)?;
                if !link.joins(&previous.meta, &current.meta, prove) {
                    return Err(invalid());
                }
                true
            }
        };
        let reached = current.range[0] <= end || (linked && reached_previous);
        if reached {
            end = end.max(current.range[1]);
        }
        reached_previous = reached;
    }
    if window[0] >= window[1] || end < window[1] {
        return Err(invalid());
    }
    Ok(events)
}

/// §9.3(6)：provider（JEV）端點主機。正式入口、evidence-draft 與 finalize 三個判定呼叫點共用這一份
/// （實作期修訂：原本三處各自定義）。
pub fn egress_provider_hosts() -> BTreeSet<String> {
    BTreeSet::from([JEV_ENDPOINT_HOST.to_owned()])
}

/// §9.3(7)：daemon 主體的基本外連主機（JEV＋forge 的 `api.github.com`），三個判定呼叫點共用。
/// 容器層判定另併入各 harness 白名單（R65，見 [`container_egress_verdict`]）。
pub fn egress_daemon_hosts() -> BTreeSet<String> {
    let mut hosts = egress_provider_hosts();
    hosts.insert(FORGE_HOST.to_owned());
    hosts
}

/// forge UID 的白名單主機（§9.3(2)「forge UID＝`api.github.com`」）。
const FORGE_HOST: &str = "api.github.com";

// 服務帳號 UID（discovery、forge、release-probe、judgment、judgment-proxy）由 `DaemonConfig::service_uid_set`
// 提供；它們的樣本是「不是 job」的明確 owner（實作期修訂 F3b(i)）。

/// 連線關閉後由核心持有的 socket 狀態（uid 欄為 0）。同一條連線上 job 自身 UID 的樣本優先於這些
/// root 樣本（實作期修訂 F3b(ii)）；root 的其他狀態（仍在使用的 socket）照舊視為無法唯一歸因。
const CLOSED_CONNECTION_STATES: [&str; 6] = [
    "TIME_WAIT",
    "FIN_WAIT1",
    "FIN_WAIT2",
    "CLOSING",
    "LAST_ACK",
    "CLOSE",
];

/// daemon 的 docker API 探針（M4 D-12，每 `docker_probe_secs`）：`getent ahosts host.docker.internal`
/// 與閘道 2375／2376 的 TCP（埠見 `thala_domain::trial::DOCKER_API_PORTS`）。
const DOCKER_PROBE_QNAME: &str = "host.docker.internal";

/// 取樣週期（§9.3(3)）：樣本與 host 事件相距不超過此值才視為同一個 socket。
const SAMPLE_PERIOD_MS: u64 = 2_000;

/// R83（M5 出關整合修正包 P8a）：探針 DNS 時窗前後的容差（毫秒），取一個取樣週期（與 `sample_matches` 相同）。
const DOCKER_PROBE_DNS_SLACK_MS: u64 = SAMPLE_PERIOD_MS;

/// R83（sol 審查 F1）：探針 TCP 時窗尾端的容差（毫秒），與代理事件對 host 事件的容差相同（§9.3(6)，500 ms），
/// 涵蓋 conntrack 事件被 host 擷取讀到的延遲。
const DOCKER_PROBE_TCP_SLACK_MS: u64 = 500;

/// R83：DNS 事件是否落在探針樣本的時窗 `[樣本時間 − 容差, 樣本時間 + 探針期限 + 容差]`。樣本時間是探針在
/// 同步寫入 store 之前取的毫秒時鐘；之後的 `getent` 在該輪探針期限內啟動與結束（寫入用掉期限就不啟動）。
/// DNS 拿不到本地埠，只能對時窗；它的目的埠是 53，不是 host 保護類目標，豁免與否只影響揭露。
fn probe_dns_window(sampled_ms: u64) -> RangeInclusive<u64> {
    sampled_ms.saturating_sub(DOCKER_PROBE_DNS_SLACK_MS)
        ..=sampled_ms
            .saturating_add(crate::container::DOCKER_PROBE_DEADLINE_MS)
            .saturating_add(DOCKER_PROBE_DNS_SLACK_MS)
}

/// R83（sol 審查 F1）：TCP 事件是否落在探針樣本的時窗 `[樣本時間, 樣本時間 + 送出上限 + 容差]`。樣本時間取在
/// bind 之後、寫樣本之前；SYN 在樣本時間之後、送出上限之內送出（超過就不送），conntrack NEW 在 SYN 時記錄，
/// host 與容器共用同一個核心時鐘，所以不往前涵蓋。探針 socket 在時窗內一直握住該本地埠
/// （`container::DOCKER_PROBE_HOLD_MS`），時窗內同一個來源 `IP:port` 只可能是探針本身。
fn probe_tcp_window(sampled_ms: u64) -> RangeInclusive<u64> {
    sampled_ms
        ..=sampled_ms
            .saturating_add(crate::container::DOCKER_PROBE_SEND_LIMIT_MS)
            .saturating_add(DOCKER_PROBE_TCP_SLACK_MS)
}

/// 時間已排序，找到第一筆不早於起點的紀錄就足以判斷是否有對應事件。
fn has_event_at(times: &[u64], window: RangeInclusive<u64>) -> bool {
    let start = times.partition_point(|t| t < window.start());
    times.get(start).is_some_and(|t| t <= window.end())
}

// 同一組位址的每個事件時刻只需一筆證據。依樣本寫入順序核對，時鐘倒退也適用。
#[derive(Default)]
struct ProbeTimes {
    stamps: Vec<u64>,
    // 尚無證據的索引指向自己，已有證據的索引向右跳過已核對的區段。尾端多留一格。
    next: Vec<usize>,
}

impl ProbeTimes {
    fn cover_probe_times(&mut self, window: RangeInclusive<u64>) -> bool {
        let mut i = self.stamps.partition_point(|t| t < window.start());
        if !self.stamps.get(i).is_some_and(|t| t <= window.end()) {
            return false;
        }
        if self.next.is_empty() {
            self.next.extend(0..=self.stamps.len());
        }
        let mut found = false;
        while self.stamps.get(i).is_some_and(|t| t <= window.end()) {
            if self.next[i] == i {
                self.next[i] += 1;
                found = true;
            }
            // 壓縮路徑，避免大量重疊探針反覆走訪同一批時刻。
            self.next[i] = self.next[self.next[i]];
            i = self.next[i];
        }
        found
    }
}

/// 事件的 SNI，其次 DNS 查詢名。
fn event_host(event: &EgressHostEventRecord) -> Option<&str> {
    event.sni.as_deref().or(event.dns_qname.as_deref())
}

/// 依取樣結果判定的事件持有者。
#[derive(Clone, Copy)]
enum EventOwner<'a> {
    /// 唯一一個 job 的租約 UID 持有。
    Job(&'a JobRef),
    /// 服務 UID 持有（且沒有 job 樣本）：不是 job（F3b(i)）。
    Service,
    /// 沒有樣本、只有 root 的已關閉連線樣本、缺 local_addr 的舊樣本、多個持有者或 root 仍在使用的 socket。
    Unowned,
}

/// 樣本與事件是否為同一個 socket：協定相容、遠端相同、容器端位址相同（舊樣本缺 local_addr 時不比對）、
/// 樣本在 `window` 內且距事件不超過一個取樣週期。
#[cfg(test)]
fn sample_matches(
    sample: &EgressSampleRecord,
    event: &EgressHostEventRecord,
    window: (u64, u64),
) -> bool {
    sample_matches_at(sample, sample.observed_unix_ms, event, window)
}

fn sample_matches_at(
    sample: &EgressSampleRecord,
    at: u64,
    event: &EgressHostEventRecord,
    window: (u64, u64),
) -> bool {
    (window.0..=window.1).contains(&at)
        // §9.3(3) 每 2 秒取樣：整個時窗中重用同一五元組不足以證明事件 owner。
        && at.abs_diff(event.observed_unix_ms) <= SAMPLE_PERIOD_MS
        && sample.remote_addr == event.remote_addr
        && matches!(
            (sample.proto.as_str(), event.proto.as_str()),
            ("tcp" | "tcp6", "tcp") | ("udp" | "udp6", "udp")
        )
        && sample
            .local_addr
            .as_ref()
            .map_or(true, |local| local == &event.container_addr)
}

/// 依遠端位址索引的樣本：每次判定建一次，事件只比對同遠端位址的樣本（正式資料約 14 萬筆樣本、8 千筆事件）。
/// R83：daemon docker 探針的樣本不是 `/proc/net` 取樣，不放進這裡（否則 uid 0 的探針列會把同一 socket 判成
/// 無主、擴散到所有 job）；探針樣本另由 [`DockerProbeEvidence`] 索引。
struct SampleIndex<'a>(BTreeMap<&'a str, RemoteSamples<'a>>);

#[derive(Default)]
struct RemoteSamples<'a> {
    samples: Vec<(u64, &'a EgressSampleRecord)>,
    order: EventOrder,
}

impl<'a> SampleIndex<'a> {
    fn new(samples: &'a [EgressSampleRecord]) -> Self {
        Self::with_repeats(samples, &[])
    }

    fn with_repeats(samples: &'a [EgressSampleRecord], repeats: &[(usize, usize, u64)]) -> Self {
        let mut index = BTreeMap::new();
        let mut add = |sample: &'a EgressSampleRecord, at| {
            let group = index
                .entry(sample.remote_addr.as_str())
                .or_insert_with(RemoteSamples::default);
            group.samples.push((at, sample));
        };
        let mut repeats = repeats.iter().peekable();
        for (i, sample) in samples.iter().enumerate() {
            if !docker_probe_sample(sample) {
                add(sample, sample.observed_unix_ms);
            }
            while let Some(&(_, source, at)) = repeats.next_if(|&&(after, _, _)| after == i) {
                add(&samples[source], at);
            }
        }
        for group in index.values_mut() {
            group.order = EventOrder::by_time(&group.samples, |s| s.0);
        }
        Self(index)
    }

    /// 依實際取樣時刻配對，保留每次寫入的順序。回傳的紀錄只供讀取 socket 和持有者。
    fn matching<'s>(
        &'s self,
        event: &'s EgressHostEventRecord,
        window: (u64, u64),
    ) -> impl Iterator<Item = &'a EgressSampleRecord> + 's {
        let matches = self
            .0
            .get(event.remote_addr.as_str())
            .map_or(&[][..], |group| {
                let samples = &group.samples;
                if samples.len() <= 8 {
                    return samples.as_slice();
                }
                // 同時受 job 時窗與取樣週期限制。即使時鐘倒退，結果仍按寫入順序。
                let at = event.observed_unix_ms;
                let from = window.0.max(at.saturating_sub(SAMPLE_PERIOD_MS));
                let to = window.1.min(at.saturating_add(SAMPLE_PERIOD_MS));
                let range = group.order.time_range(samples, (from, to), 0, |s| s.0);
                &samples[range]
            });
        matches.iter().filter_map(move |&(at, sample)| {
            sample_matches_at(sample, at, event, window).then_some(sample)
        })
    }
}

/// 先掃完所有匹配的樣本再決定持有者（實作期修訂 F3b）：不因第一筆沒有 owner 的樣本就判為無主。
fn event_owner<'a>(
    event: &EgressHostEventRecord,
    samples: &SampleIndex<'a>,
    window: (u64, u64),
    service_uids: &BTreeSet<u32>,
) -> EventOwner<'a> {
    let mut job_owner: Option<&JobRef> = None;
    let mut service = false;
    for sample in samples.matching(event, window) {
        if sample.local_addr.is_none() {
            // 舊樣本缺來源位址：無法排除其他 job。
            return EventOwner::Unowned;
        }
        match (&sample.job, sample.uid) {
            (Some(owner), _) => {
                if job_owner.is_some_and(|previous| previous != owner) {
                    return EventOwner::Unowned;
                }
                job_owner = Some(owner);
            }
            (None, Some(uid)) if service_uids.contains(&uid) => service = true,
            (None, Some(0)) if CLOSED_CONNECTION_STATES.contains(&sample.socket_state.as_str()) => {
            }
            // root 仍在使用的 socket、租約已結束的 job UID、uid 欄無法解析：無法唯一歸因。
            _ => return EventOwner::Unowned,
        }
    }
    match (job_owner, service) {
        (Some(owner), false) => EventOwner::Job(owner),
        (None, true) => EventOwner::Service,
        // job 與服務 UID 同時持有同一五元組：歧義。
        (Some(_), true) | (None, false) => EventOwner::Unowned,
    }
}

/// 是否有 job 的租約 UID 持有此事件的 socket（不限時窗；距事件不超過一個取樣週期）。
fn held_by_job(event: &EgressHostEventRecord, samples: &SampleIndex<'_>) -> bool {
    samples.matching(event, (0, u64::MAX)).any(|sample| {
        sample.job.is_some() && sample.local_addr.as_deref() == Some(event.container_addr.as_str())
    })
}

/// R83（M5 出關整合修正包 P8a）：daemon docker API 探針自己寫入 `egress_samples` 的正面證據
/// （`container::probe_tick` 寫入；`socket_state` 為 [`thala_domain::trial::DOCKER_PROBE_TCP_STATE`]／[`DOCKER_PROBE_DNS_STATE`]）。
struct DockerProbeEvidence<'a> {
    /// TCP：本地與遠端位址都必須相同，且樣本為 TCP。
    tcp: BTreeMap<(&'a str, &'a str), Vec<u64>>,
    dns: Vec<u64>,
}

impl<'a> DockerProbeEvidence<'a> {
    fn new(samples: &'a [EgressSampleRecord]) -> Self {
        let mut tcp = BTreeMap::<_, Vec<_>>::new();
        let mut dns = Vec::new();
        for sample in samples.iter().filter(|sample| docker_probe_sample(sample)) {
            if sample.socket_state == DOCKER_PROBE_DNS_STATE {
                dns.push(sample.observed_unix_ms);
            } else if matches!(sample.proto.as_str(), "tcp" | "tcp6") {
                if let Some(local) = sample.local_addr.as_deref() {
                    tcp.entry((local, sample.remote_addr.as_str()))
                        .or_default()
                        .push(sample.observed_unix_ms);
                }
            }
        }
        dns.sort_unstable();
        for times in tcp.values_mut() {
            times.sort_unstable();
        }
        Self { tcp, dns }
    }

    // 探針時窗的兩端皆隨取樣時間遞增（飽和時持平），同一位址重用時也只需核對一筆。
    fn matches(times: &[u64], event: u64, window: impl Fn(u64) -> RangeInclusive<u64>) -> bool {
        let start = times.partition_point(|&t| *window(t).end() < event);
        times
            .get(start)
            .is_some_and(|&t| window(t).contains(&event))
    }

    fn tcp_matches(&self, event: &EgressHostEventRecord) -> bool {
        self.tcp
            .get(&(event.container_addr.as_str(), event.remote_addr.as_str()))
            .is_some_and(|times| Self::matches(times, event.observed_unix_ms, probe_tcp_window))
    }

    fn dns_window(&self, event: &EgressHostEventRecord) -> bool {
        Self::matches(&self.dns, event.observed_unix_ms, probe_dns_window)
    }
}

/// daemon 的 docker API 探針（實作期修訂 F1；owner R83 改為需要正面證據）。事件形狀相符之外，還必須對到
/// daemon 探針自己寫入的樣本，才豁免：
/// - 無 SNI、遠端埠 53、查詢名 `host.docker.internal` 的 DNS：事件時間落在某次探針 DNS 時窗內；
/// - 無名的 TCP、遠端埠 2375／2376：有探針 TCP 樣本的本地位址等於事件的容器端位址、遠端相同、落在探針時窗內。
///
/// 只有形狀相符、沒有探針樣本（例如 job 在兩秒取樣間隔內結束的短連線）不豁免，回到 Unowned／job 歸屬判定。
/// job 的租約 UID 持有該 socket 時同樣不豁免（job 連 docker API 仍由 D-12 的 DockerApiReachable 與外連判定負責）。
fn docker_probe_event(
    event: &EgressHostEventRecord,
    samples: &SampleIndex<'_>,
    probes: &DockerProbeEvidence<'_>,
) -> bool {
    let evidenced = match (event.sni.as_deref(), event.dns_qname.as_deref()) {
        (None, Some(qname)) => {
            qname.eq_ignore_ascii_case(DOCKER_PROBE_QNAME)
                && address_port(&event.remote_addr) == Some(53)
                && probes.dns_window(event)
        }
        (None, None) => {
            event.proto == "tcp"
                && docker_api_target(&event.remote_addr)
                && probes.tcp_matches(event)
        }
        _ => false,
    };
    evidenced && !held_by_job(event, samples)
}

/// 各 harness 白名單的聯集（R64、R65）：全部 `egress_resolutions` 的主機名與解析 IP，加上 daemon 基本主機
/// 中的非 provider 者（forge 的 `api.github.com`）與呼叫端給的額外集合。provider 主機不在其中。
struct HarnessUnion {
    hosts: BTreeMap<String, Vec<u64>>,
    ips: BTreeSet<String>,
}

impl HarnessUnion {
    fn from_resolutions(resolutions: &[EgressResolutionRecord]) -> Self {
        let mut hosts: BTreeMap<_, Vec<u64>> = egress_daemon_hosts()
            .into_iter()
            .map(|host| (host, Vec::new()))
            .collect();
        let mut ips = BTreeSet::new();
        for resolution in resolutions {
            let at = resolution.recorded_unix.checked_mul(1_000);
            for host in &resolution.hosts {
                // 無法轉換的時間不能豁免 DNS，主機本身仍在白名單裡。
                hosts.entry(host.clone()).or_default().extend(at);
            }
            ips.extend(resolution.ips.iter().cloned());
        }
        for times in hosts.values_mut() {
            times.sort_unstable();
            times.dedup();
        }
        Self { hosts, ips }
    }

    /// 審查 #15：daemon 的 launch DNS 只比對查詢名與解析時間 ±5 秒，不豁免同名 TLS。
    fn daemon_dns_event(&self, event: &EgressHostEventRecord) -> bool {
        let (None, Some(name)) = (&event.sni, &event.dns_qname) else {
            return false;
        };
        let at = event.observed_unix_ms;
        self.hosts.get(name).is_some_and(|times| {
            let start = times.partition_point(|t| *t < at.saturating_sub(5_000));
            times.get(start).is_some_and(|t| at.abs_diff(*t) <= 5_000)
        })
    }

    /// 有名稱者依名稱比對（provider 主機一律不放行），無名稱者依解析 IP 比對。
    fn allows(
        &self,
        event: &EgressHostEventRecord,
        provider_hosts: &BTreeSet<String>,
        extra_hosts: &BTreeSet<String>,
    ) -> bool {
        match event_host(event) {
            Some(host) if provider_hosts.contains(host) => false,
            Some(host) => self.hosts.contains_key(host) || extra_hosts.contains(host),
            None => self.ips.contains(address_ip(&event.remote_addr)),
        }
    }
}

/// NoSamples 只需要 job 與時刻。完整樣本則用於 socket 歸屬、探針與容器層的判斷。
pub(crate) struct EgressSamples {
    by_job: BTreeMap<JobRef, Vec<u64>>,
    records: Vec<EgressSampleRecord>,
    // 依寫入順序保存（排在哪筆完整紀錄後、共用哪筆紀錄、實際取樣時刻）。
    repeats: Vec<(usize, usize, u64)>,
    judgment_uid: u32,
    container_window: (u64, u64),
}

impl EgressSamples {
    pub(crate) fn load<'a>(
        connection: &Connection,
        events: &[EgressHostEventRecord],
        judgment_uid: u32,
        container_window: (u64, u64),
        proxy_evidence: &JudgmentProxyFacts,
        windows: impl IntoIterator<Item = (&'a JobRef, (u64, u64))>,
    ) -> Result<Self, StoreError> {
        // 每個待判定時窗只需要一筆實際取樣時間來排除 NoSamples。
        let mut pending = BTreeMap::<_, Vec<_>>::new();
        for (job, window) in windows {
            pending.entry(job).or_default().push(window);
        }
        Self::collect(
            connection,
            events,
            judgment_uid,
            container_window,
            proxy_evidence,
            pending,
        )
    }

    fn collect(
        connection: &Connection,
        events: &[EgressHostEventRecord],
        judgment_uid: u32,
        container_window: (u64, u64),
        proxy_evidence: &JudgmentProxyFacts,
        mut pending: BTreeMap<&JobRef, Vec<(u64, u64)>>,
    ) -> Result<Self, StoreError> {
        // 以索引分開借用事件位址與可變時刻。樣本位址只在逐列讀取時有效。
        let mut times = BTreeMap::new();
        let mut groups = Vec::new();
        for event in events {
            // 沒有本地位址的舊樣本可匹配同一遠端的任何連線，仍須落在取樣時窗。
            for local in [Some(event.container_addr.as_str()), None] {
                let group = times
                    .entry((event.remote_addr.as_str(), local))
                    .or_insert_with(|| {
                        groups.push(ProbeTimes::default());
                        groups.len() - 1
                    });
                groups[*group].stamps.push(event.observed_unix_ms);
            }
        }
        for group in &mut groups {
            group.stamps.sort_unstable();
        }
        let mut by_job = BTreeMap::<JobRef, Vec<u64>>::new();
        let mut records = Vec::new();
        let mut repeats = Vec::new();
        let mut previous = vec![None::<usize>; groups.len()];
        let mut judgment_addrs = BTreeSet::new();
        let mut proxy_addrs = BTreeSet::new();
        let mut dns_times = None;
        thala_store::facts::visit_egress_samples(connection, |sample| {
            let at = sample.observed_unix_ms;
            // 探針只用來證明 host 事件在探針時窗內，沒有 job 或 UID 歸屬。
            // 名稱合併不改變事件的位址與時刻。DNS 共用時窗，TCP 另依位址配對。
            if docker_probe_sample(sample) {
                let relevant = if sample.socket_state == DOCKER_PROBE_DNS_STATE {
                    dns_times
                        .get_or_insert_with(|| {
                            let mut stamps: Vec<_> =
                                events.iter().map(|e| e.observed_unix_ms).collect();
                            stamps.sort_unstable();
                            ProbeTimes {
                                stamps,
                                next: Vec::new(),
                            }
                        })
                        .cover_probe_times(probe_dns_window(at))
                } else if matches!(sample.proto.as_str(), "tcp" | "tcp6") {
                    sample
                        .local_addr
                        .as_deref()
                        .and_then(|local| times.get(&(sample.remote_addr.as_str(), Some(local))))
                        .is_some_and(|&i| groups[i].cover_probe_times(probe_tcp_window(at)))
                } else {
                    false
                };
                if relevant {
                    records.push(sample.clone());
                }
                return;
            }
            if let Some(job) = &sample.job {
                if let Some(windows) = pending.get_mut(job) {
                    let before = windows.len();
                    windows.retain(|&(start, end)| !(start..=end).contains(&at));
                    if windows.len() != before {
                        by_job.entry(job.clone()).or_default().push(at);
                    }
                    if windows.is_empty() {
                        pending.remove(job);
                    }
                }
            }
            // 只排除 sample_matches 必然不匹配的時間或位址。協定和 job 時窗仍由原判定核對。
            let key = (sample.remote_addr.as_str(), sample.local_addr.as_deref());
            if let Some(&i) = times.get(&key).filter(|&&i| {
                has_event_at(
                    &groups[i].stamps,
                    at.saturating_sub(SAMPLE_PERIOD_MS)..=at.saturating_add(SAMPLE_PERIOD_MS),
                )
            }) {
                // 同一個 socket 上連續相同的 job 取樣只存一次字串。時刻、重複次數與
                // 順序仍逐筆保留。容器需要揭露的取樣須以原時刻判定，保留完整紀錄。
                if sample.job.is_some() && !proxy_evidence.disclose(judgment_uid, sample) {
                    if let Some(source) = previous[i] {
                        let first: &EgressSampleRecord = &records[source];
                        if sample.job == first.job
                            && sample.proto == first.proto
                            && sample.socket_state == first.socket_state
                            && sample.uid == first.uid
                        {
                            repeats.push((records.len() - 1, source, at));
                            return;
                        }
                    }
                    previous[i] = Some(records.len());
                }
            } else {
                // 無對應事件的取樣只參與容器判定。同一時窗內，判斷與代理各依遠端位址
                // 第一次違規的順序揭露。先核對代理 DNS 放行時窗，再依位址去重。
                if !(container_window.0..=container_window.1).contains(&at)
                    || !proxy_evidence.disclose(judgment_uid, sample)
                {
                    return;
                }
                let seen = if sample.uid == Some(judgment_uid) {
                    &mut judgment_addrs
                } else {
                    &mut proxy_addrs
                };
                if seen.contains(&sample.remote_addr) {
                    return;
                }
                seen.insert(sample.remote_addr.clone());
            }
            records.push(sample.clone());
        })?;
        Ok(Self {
            by_job,
            records,
            repeats,
            judgment_uid,
            container_window,
        })
    }
}

/// 各 job 共用的事實。時窗邊界可能改變持有者，不會改變同一事件的代理證據與白名單聯集。
#[derive(Clone, Copy)]
struct JobEvent<'a> {
    owner: EventOwner<'a>,
    proxy: Option<bool>,
    union_allows: bool,
}

const JOB_EVENT_WORK: usize = 500_000;

#[derive(Default)]
struct JobEventIndex<'a> {
    owned: BTreeMap<&'a JobRef, Vec<usize>>,
    // (事件位置、上一次等效事件的位置加一)，第一次出現時第二欄為零。
    shared: Vec<(usize, usize)>,
    // 相同事件的最大位置差。首次出現時，自開頭起算。
    max_gap: usize,
}

impl JobEventIndex<'_> {
    fn indices<'a>(
        &'a self,
        job: &JobRef,
        range: std::ops::Range<usize>,
        interior: impl Fn(usize) -> bool + 'a,
    ) -> impl Iterator<Item = usize> + 'a {
        // 時間有序時，若 i >= 起點 + max_gap，則前一筆位置 >= i - max_gap >= 起點。
        let shared_end = range.end.min(range.start.saturating_add(self.max_gap));
        let start = self.shared.partition_point(|&(i, _)| i < range.start);
        let mut shared = self.shared[start..]
            .iter()
            .take_while(move |&&(i, _)| i < shared_end)
            .filter_map(move |&(i, previous)| {
                // 只有相鄰兩筆等效事件的完整取樣都在時窗內，才能略過後一筆。
                (previous <= range.start || !interior(i) || !interior(previous - 1)).then_some(i)
            })
            .peekable();
        let owned = self.owned.get(job).map(Vec::as_slice).unwrap_or_default();
        let start = owned.partition_point(|&i| i < range.start);
        let mut owned = owned[start..]
            .iter()
            .copied()
            .take_while(move |&i| i < range.end)
            .peekable();
        // 依原序合併，保留同時發生的事件順序。
        std::iter::from_fn(move || match (shared.peek(), owned.peek()) {
            (Some(a), Some(b)) if a < b => shared.next(),
            (_, Some(_)) => owned.next(),
            _ => shared.next(),
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EventOrder {
    #[default]
    Ascending,
    Descending,
    Mixed,
}

impl EventOrder {
    fn by_time<T>(entries: &[T], at: impl Fn(&T) -> u64) -> Self {
        if entries.windows(2).all(|w| at(&w[0]) <= at(&w[1])) {
            Self::Ascending
        } else if entries.windows(2).all(|w| at(&w[0]) >= at(&w[1])) {
            Self::Descending
        } else {
            Self::Mixed
        }
    }

    fn range(
        self,
        events: &[EgressHostEventRecord],
        window: (u64, u64),
        margin: u64,
    ) -> std::ops::Range<usize> {
        self.time_range(events, window, margin, |e| e.observed_unix_ms)
    }

    fn time_range<T>(
        self,
        events: &[T],
        window: (u64, u64),
        margin: u64,
        at: impl Fn(&T) -> u64,
    ) -> std::ops::Range<usize> {
        let before = |e: &T| at(e).saturating_sub(margin) < window.0;
        let after = |e: &T| at(e).saturating_add(margin) > window.1;
        let (first, end) = match self {
            Self::Ascending => (
                events.partition_point(before),
                events.partition_point(|e| !after(e)),
            ),
            Self::Descending => (
                events.partition_point(after),
                events.partition_point(|e| !before(e)),
            ),
            Self::Mixed => return 0..events.len(),
        };
        first..end.max(first)
    }
}

/// 同一份 SQLite snapshot 的外連證據。樣本、解析與 host 名稱只組合一次，
/// 每個 job 仍各自套用它的時窗、白名單與 UID 歸屬規則。
pub(crate) struct EgressEvidence<'a> {
    samples: &'a EgressSamples,
    index: SampleIndex<'a>,
    probes: DockerProbeEvidence<'a>,
    resolutions: BTreeMap<&'a JobRef, &'a EgressResolutionRecord>,
    union: HarnessUnion,
    events: Vec<EgressHostEventRecord>,
    order: EventOrder,
    daemon_dns_times: Vec<u64>,
    job_events: OnceLock<Vec<Option<JobEvent<'a>>>>,
    job_event_index: OnceLock<JobEventIndex<'a>>,
    proxy_evidence: &'a JudgmentProxyFacts,
    provider_hosts: &'a BTreeSet<String>,
    service_uids: &'a BTreeSet<u32>,
}

impl<'a> EgressEvidence<'a> {
    pub(crate) fn new(
        samples: &'a EgressSamples,
        resolutions: &'a [EgressResolutionRecord],
        host_events: Cow<'_, [EgressHostEventRecord]>,
        proxy_evidence: &'a JudgmentProxyFacts,
        provider_hosts: &'a BTreeSet<String>,
        service_uids: &'a BTreeSet<u32>,
    ) -> Self {
        let mut events = join_connection_names(host_events);
        let union = HarnessUnion::from_resolutions(resolutions);
        let mut daemon_dns_times = Vec::new();
        events.retain(|event| {
            if union.daemon_dns_event(event) {
                daemon_dns_times.push(event.observed_unix_ms);
                return false;
            }
            true
        });
        let index = if samples.repeats.is_empty() {
            SampleIndex::new(&samples.records)
        } else {
            SampleIndex::with_repeats(&samples.records, &samples.repeats)
        };
        let probes = DockerProbeEvidence::new(&samples.records);
        Self {
            samples,
            index,
            probes,
            resolutions: resolutions.iter().map(|r| (&r.job, r)).collect(),
            union,
            job_events: OnceLock::new(),
            job_event_index: OnceLock::new(),
            order: EventOrder::by_time(&events, |e| e.observed_unix_ms),
            events,
            daemon_dns_times,
            proxy_evidence,
            provider_hosts,
            service_uids,
        }
    }

    /// 每個 job attempt 僅有一筆 launch 解析。local gate 只接受空白名單（rv5 #3）。
    pub(crate) fn resolved_verdict(
        &self,
        job: &JobRef,
        harness: &str,
        window: (u64, u64),
    ) -> Option<EgressVerdict> {
        let resolution = self.resolutions.get(job)?;
        if harness == "local" {
            return (resolution.hosts.is_empty() && resolution.ips.is_empty())
                .then(|| self.job_verdict(job, window, None));
        }
        if serde_json::to_value(resolution.harness).ok()?.as_str()? != harness {
            return None;
        }
        Some(self.job_verdict(job, window, Some((&resolution.hosts, &resolution.ips))))
    }

    /// 只把不可變的證據交給工作執行緒。按輸入順序收回判定，連線和寫入仍留在呼叫端。
    pub(crate) fn resolved_verdicts<'b>(
        &self,
        jobs: impl ExactSizeIterator<Item = (&'b JobRef, &'b str, Option<(u64, u64)>)>,
    ) -> Vec<Option<EgressVerdict>> {
        let resolve = |(job, harness, window): (&JobRef, &str, Option<(u64, u64)>)| {
            window.and_then(|w| self.resolved_verdict(job, harness, w))
        };
        // 工作量小時直接計算，不為少量事件建立執行緒。
        let work = jobs.len().saturating_mul(self.events.len()) / JOB_EVENT_WORK;
        let limit = work.min(jobs.len() / 16).min(16);
        if limit < 2 {
            return jobs.map(resolve).collect();
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(limit);
        if workers == 1 {
            return jobs.map(resolve).collect();
        }
        let jobs: Vec<_> = jobs.collect();
        let mut batches = jobs.chunks(jobs.len().div_ceil(workers));
        let first = batches.next().expect("至少兩批");
        std::thread::scope(|scope| {
            let pending: Vec<_> = batches
                .map(|batch| {
                    let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                        batch.iter().copied().map(resolve).collect::<Vec<_>>()
                    });
                    (batch, worker)
                })
                .collect();
            let mut results = Vec::with_capacity(jobs.len());
            results.extend(first.iter().copied().map(resolve));
            for (batch, worker) in pending {
                match worker {
                    Ok(handle) => results.extend(handle.join().expect("外連判定執行緒提前結束")),
                    Err(_) => results.extend(batch.iter().copied().map(resolve)),
                }
            }
            results
        })
    }

    fn job_event_owner(&self, event: &EgressHostEventRecord, window: (u64, u64)) -> EventOwner<'a> {
        match event_owner(event, &self.index, window, self.service_uids) {
            // provider 名稱即使由服務 UID 持有，仍須對到放行代理事件（§9.3(6)，涵蓋冒用端點）。
            EventOwner::Service
                if event_host(event).is_some_and(|host| self.provider_hosts.contains(host)) =>
            {
                EventOwner::Unowned
            }
            owner => owner,
        }
    }

    fn index_job_events(&self, facts: &[Option<JobEvent<'a>>]) -> JobEventIndex<'a> {
        let mut index = JobEventIndex::default();
        let mut last = BTreeMap::new();
        for (i, fact) in facts.iter().enumerate() {
            let Some(fact) = fact else { continue };
            let previous = match fact.owner {
                EventOwner::Unowned => {
                    // 所有 job 都放行的事件只需證明有 host 證據。其餘事件須比對
                    // 相同位址、主機名及代理決定，才能共用時窗內首次出現的判定。
                    let event = &self.events[i];
                    let key = (!fact.union_allows && fact.proxy != Some(true))
                        .then(|| (event.remote_addr.as_str(), event_host(event), fact.proxy));
                    last.insert(key, i + 1).unwrap_or(0)
                }
                // 亂序時邊界可能落在任何位置，全部保留給每個 job 重新判斷歸屬。
                _ if self.order == EventOrder::Mixed => 0,
                EventOwner::Job(owner) => {
                    index.owned.entry(owner).or_default().push(i);
                    continue;
                }
                EventOwner::Service => continue,
            };
            index.max_gap = index.max_gap.max(i + 1 - previous);
            index.shared.push((i, previous));
        }

        if self.order == EventOrder::Mixed {
            // 亂序時前一筆可能在時窗外，不能靠間距截斷。
            index.max_gap = facts.len();
        }
        index
    }

    fn job_events<'b>(
        &'b self,
        job: &'b JobRef,
        window: (u64, u64),
    ) -> impl Iterator<Item = (JobEvent<'a>, &'b EgressHostEventRecord)> {
        // 只算容器時不用準備 job 的證據。多個 job 共用一次核對，探針對所有 job 豁免。
        let facts = self.job_events.get_or_init(|| {
            let none = BTreeSet::new();
            self.events
                .iter()
                .map(|event| {
                    if docker_probe_event(event, &self.index, &self.probes) {
                        return None;
                    }
                    let proxy = self.proxy_evidence.allows(event, self.provider_hosts);
                    Some(JobEvent {
                        owner: self.job_event_owner(event, (0, u64::MAX)),
                        proxy,
                        union_allows: proxy.is_none()
                            && self.union.allows(event, self.provider_hosts, &none),
                    })
                })
                .collect()
        });
        let range = self.order.range(&self.events, window, 0);
        // 時窗兩側可能截掉取樣而改變歸屬。只有完整涵蓋取樣的區段才可略過其他 job 的事件。
        let middle = if range.len() < 64
            || self.resolutions.len() < 16
            || self.resolutions.len().saturating_mul(self.events.len()) < JOB_EVENT_WORK
        {
            range.end..range.end
        } else {
            let inner = self
                .order
                .range(&self.events[range.clone()], window, SAMPLE_PERIOD_MS);
            range.start + inner.start..range.start + inner.end
        };
        let interior = move |at: u64| {
            window.0 <= at.saturating_sub(SAMPLE_PERIOD_MS)
                && at.saturating_add(SAMPLE_PERIOD_MS) <= window.1
        };
        let covered = move |i: usize| {
            self.order != EventOrder::Mixed || interior(self.events[i].observed_unix_ms)
        };
        let end = middle.end;
        let index = (!middle.is_empty()).then(|| {
            self.job_event_index
                .get_or_init(|| self.index_job_events(facts))
        });
        (range.start..middle.start)
            .chain(
                index
                    .into_iter()
                    .flat_map(move |index| index.indices(job, middle.clone(), covered)),
            )
            .chain(end..range.end)
            .filter_map(move |i| {
                let event = &self.events[i];
                let at = event.observed_unix_ms;
                if self.order == EventOrder::Mixed && !(window.0..=window.1).contains(&at) {
                    return None;
                }
                let mut fact = facts[i]?;
                if !interior(at) {
                    fact.owner = self.job_event_owner(event, window);
                }
                Some((fact, event))
            })
    }

    /// local gate 沒有白名單，仍需檢查代理與無主事件，但不要求有 job 取樣。
    fn job_verdict(
        &self,
        job: &JobRef,
        window: (u64, u64),
        allowlist: Option<(&BTreeSet<String>, &BTreeSet<String>)>,
    ) -> EgressVerdict {
        let events = self.job_events(job, window).filter_map(|(fact, event)| {
            let unowned = match fact.owner {
                EventOwner::Job(owner) if job == owner => false,
                EventOwner::Unowned => true,
                EventOwner::Job(_) | EventOwner::Service => return None,
            };
            let allowed = fact.proxy.unwrap_or_else(|| {
                (unowned && fact.union_allows)
                    || allowlist.is_some_and(|(hosts, ips)| match event_host(event) {
                        Some(host) => hosts.contains(host),
                        None => ips.contains(address_ip(&event.remote_addr)),
                    })
            });
            Some((allowed, event))
        });
        if allowlist.is_none() {
            return thala_domain::trial::job_egress_violations(
                job,
                events.filter_map(|(allowed, event)| (!allowed).then_some(event)),
            );
        }
        egress_verdict_with_attribution(
            job,
            window,
            self.samples
                .by_job
                .get_key_value(job)
                .into_iter()
                .flat_map(|(owner, times)| times.iter().map(move |&at| (owner, at))),
            events,
            |allowed, _| allowed,
        )
    }

    pub(crate) fn container_verdict(
        &self,
        daemon_hosts: &BTreeSet<String>,
        job_windows: &[(JobRef, u64, u64)],
    ) -> Vec<EgressVerdict> {
        let window = self.samples.container_window;
        let mut verdicts = self.proxy_evidence.container_verdict(
            window,
            &self.events,
            &self.samples.records,
            self.provider_hosts,
            self.samples.judgment_uid,
            job_windows,
            |event| {
                docker_probe_event(event, &self.index, &self.probes)
                    || self.union.allows(event, self.provider_hosts, daemon_hosts)
            },
            |event| {
                matches!(
                    event_owner(event, &self.index, window, self.service_uids),
                    EventOwner::Service
                )
            },
        );
        // 只有 daemon DNS 時仍有容器證據；job 端則仍須有自己的 host 證據。
        if self
            .daemon_dns_times
            .iter()
            .any(|at| (window.0..=window.1).contains(at))
        {
            verdicts.retain(|verdict| *verdict != EgressVerdict::NoHostEvidence);
        }
        verdicts
    }
}

/// 逐 job 的外連判定：載入全部樣本，只保留「能歸到此 job」的 host 事件，交給 domain 的 [`egress_verdict_with_attribution`]。
///
/// 歸屬規則（§9.3(2)）：以協定、本地與遠端 IP:port、事件前後一個取樣週期內的樣本唯一歸因到 job；
/// job 自身 UID 的樣本優先於 root 的已關閉連線樣本，服務 UID 的樣本表示不是 job（F3b）。
/// 由此 job 持有的事件依此 job 的白名單判定；沒有明確 owner（缺 local_addr、歧義或無匹配樣本，例如短連線）的
/// 事件記到時窗內所有 active job，依各 harness 白名單聯集判定（R64）——聯集外的第三方仍是每個 job 的 Violation。
/// daemon 的 launch DNS（全部 `egress_resolutions` 的主機名與解析時間 ±5 秒）與對到探針樣本的 docker 探針（F1；R83）不歸到任何 job，
/// 也不算 job 的 host 證據。無 host 事件時判 `NoHostEvidence`、無此 job 樣本時判 `NoSamples`，兩者都不得當 `Clean`。
/// 資料庫讀取失敗回傳 `Err`，不轉成判定結果。
#[allow(clippy::too_many_arguments)]
pub fn job_egress_verdict_with_services(
    connection: &Connection,
    job: &JobRef,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    allowlist_hosts: &BTreeSet<String>,
    resolved_ips: &BTreeSet<String>,
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    service_uids: &BTreeSet<u32>,
) -> Result<EgressVerdict, StoreError> {
    let proxy_evidence: JudgmentProxyFacts = proxy_events.iter().collect();
    let samples = EgressSamples::load(
        connection,
        host_events,
        crate::config::CONTAINER_JUDGMENT_UID.0,
        window,
        &proxy_evidence,
        [(job, window)],
    )?;
    let resolutions = thala_store::facts::load_egress_resolutions(connection, None)?;
    Ok(EgressEvidence::new(
        &samples,
        &resolutions,
        host_events.into(),
        &proxy_evidence,
        provider_hosts,
        service_uids,
    )
    .job_verdict(job, window, Some((allowlist_hosts, resolved_ips))))
}

/// local gate job 沒有 harness 白名單（WP8 rv5 #3 裁決）：launch 以空 hosts／ips 的解析紀錄表示「白名單為空」。
/// 時窗內由 gate 持有的 host 外連 → `Violation`；沒有明確 owner 的事件依各 harness 白名單聯集判定（R64），
/// 聯集外 → `Violation`；JEV 代理流量（F4(c)，§9.3(6)）、daemon launch DNS 與對到探針樣本的 docker 探針（R83）不記到 gate。
/// 沒有任何違規 → `Clean`。缺解析紀錄由呼叫端判 `NoHostEvidence`。
pub fn gate_egress_verdict_with_services(
    connection: &Connection,
    job: &JobRef,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    service_uids: &BTreeSet<u32>,
) -> Result<EgressVerdict, StoreError> {
    let samples = EgressSamples::load(
        connection,
        host_events,
        crate::config::CONTAINER_JUDGMENT_UID.0,
        window,
        &JudgmentProxyFacts::default(),
        [],
    )?;
    let resolutions = thala_store::facts::load_egress_resolutions(connection, None)?;
    let proxy_evidence = thala_store::facts::load_judgment_proxy_evidence(connection)?;
    let provider_hosts = egress_provider_hosts();
    Ok(EgressEvidence::new(
        &samples,
        &resolutions,
        host_events.into(),
        &proxy_evidence,
        &provider_hosts,
        service_uids,
    )
    .job_verdict(job, window, None))
}

/// 容器層（daemon 主體）外連判定：載入全部樣本，交給 domain 的 [`JudgmentProxyFacts::container_verdict`]。
///
/// daemon 白名單＝`daemon_hosts` ∪ 各 harness 白名單聯集（R65：涵蓋 discovery 每 600 秒的 provider 連線；
/// 無名列以解析 IP 聯集比對）∪ 對到探針樣本的 docker 探針（F1；R83）。取樣確認由服務 UID 持有的事件（F3b(i)）即使落在 job
/// 時窗內也在這裡判定。provider 主機不因聯集放行，仍須對到放行代理事件。
#[allow(clippy::too_many_arguments)]
pub fn container_egress_verdict_with_services(
    connection: &Connection,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    daemon_hosts: &BTreeSet<String>,
    judgment_uid: u32,
    job_windows: &[(JobRef, u64, u64)],
    service_uids: &BTreeSet<u32>,
) -> Result<Vec<EgressVerdict>, StoreError> {
    let proxy_evidence: JudgmentProxyFacts = proxy_events.iter().collect();
    let samples = EgressSamples::load(
        connection,
        host_events,
        judgment_uid,
        window,
        &proxy_evidence,
        [],
    )?;
    let resolutions = thala_store::facts::load_egress_resolutions(connection, None)?;
    Ok(EgressEvidence::new(
        &samples,
        &resolutions,
        host_events.into(),
        &proxy_evidence,
        provider_hosts,
        service_uids,
    )
    .container_verdict(daemon_hosts, job_windows))
}

/// §9.3 第 6、7 點：以 `/proc/net` 列直接對 judgment UID 與代理 UID 進行外連歸因與違規判定。
/// - uid 等於 `judgment_uid`（23013）且 remote 非 loopback／unconnected → [`EgressVerdict::JudgmentProxyBypass`]
/// - uid 等於 `judgment_uid` 連 loopback → 無 verdict
/// - uid 等於 `proxy_uid`（23014）且 remote 等於某放行事件之 `upstream_remote_addr` → 無 verdict（歸代理）
/// - uid 等於 `proxy_uid` 且對不到任何放行事件 → [`EgressVerdict::Violation`]（job 為 None，UnexpectedEgress）
#[allow(dead_code)]
pub(crate) fn classify_judgment_rows(
    rows: &[ProcNetRow],
    proxy_events: &[JudgmentProxyEventRecord],
    judgment_uid: u32,
    proxy_uid: u32,
) -> Vec<EgressVerdict> {
    let allowed_upstreams: BTreeSet<&str> = proxy_events
        .iter()
        .filter(|proxy| proxy.refusal.is_none())
        .filter_map(|proxy| proxy.upstream_remote_addr.as_deref())
        .collect();

    let mut bypass_addrs = Vec::new();
    let mut violation_addrs = Vec::new();

    for row in rows {
        if is_loopback_or_unconnected(&row.remote) {
            continue;
        }
        match row.uid {
            Some(uid) if uid == judgment_uid => {
                push_unique(&mut bypass_addrs, &row.remote);
            }
            Some(uid) if uid == proxy_uid && !allowed_upstreams.contains(row.remote.as_str()) => {
                push_unique(&mut violation_addrs, &row.remote);
            }
            _ => {}
        }
    }

    let mut verdicts = Vec::new();
    if !bypass_addrs.is_empty() {
        verdicts.push(EgressVerdict::JudgmentProxyBypass {
            local_addrs: bypass_addrs,
            hosts: Vec::new(),
        });
    }
    if !violation_addrs.is_empty() {
        verdicts.push(EgressVerdict::Violation {
            job: None,
            remote_addrs: violation_addrs,
            hosts: Vec::new(),
        });
    }
    verdicts
}

/// 名稱證據可關聯到無名列的時間上限（毫秒）：ClientHello 通常緊接 conntrack NEW，TCP 重傳時可晚數秒。
const CONNECTION_NAME_LEAD_MS: u64 = 60_000;

/// 名稱證據可回溯的時間上限（毫秒；實作期修訂 F5）：UDP 來源埠數天後被重用時，舊查詢名不得接到新的無名列。
const CONNECTION_NAME_LOOKBACK_MS: u64 = 60_000;

/// 名稱證據（SNI，DNS 查詢名）的一組值。
type NameEvidence<'a> = (Option<&'a str>, Option<&'a str>);

fn named_event(event: &EgressHostEventRecord) -> bool {
    event.sni.is_some() || event.dns_qname.is_some()
}

/// finding #4：同一條連線的 conntrack 列（NEW／DESTROY，無名）與 tshark 列（ClientHello／DNS，有名）分開記錄。
/// 無名列若與同五元組（協定、容器端位址、遠端位址）的名稱證據關聯，改以該名稱取代；關聯規則（實作期修訂 F5）：
/// - 先取無名列前 [`CONNECTION_NAME_LOOKBACK_MS`]、後 [`CONNECTION_NAME_LEAD_MS`] 內的名稱證據；
/// - 都沒有時，TCP 只取最近一個較早的名稱（保留「沒看到 NEW 的 DESTROY」可在名稱之後很久才出現的情況），
///   UDP 不再回溯（來源埠重用會把舊查詢名接到新的查詢上）；
/// - 同五元組出現多個不同名稱時逐一保留，判定時每個名稱都必須放行（寧誤報）。
///
/// 沒有任何可關聯名稱者保留原列，仍依 IP 白名單判定，不因此被遮蔽。名稱列本身原樣保留。
fn join_connection_names(events: Cow<'_, [EgressHostEventRecord]>) -> Vec<EgressHostEventRecord> {
    // 全部已有名稱或全部無名時，不需要建立名稱索引。已讀入的事件可以直接交給判定端。
    let named = events.first().is_some_and(named_event);
    if events.iter().all(|event| named_event(event) == named) {
        return events.into_owned();
    }
    type Key<'a> = (&'a str, &'a str, &'a str);
    fn key(event: &EgressHostEventRecord) -> Key<'_> {
        (&event.proto, &event.container_addr, &event.remote_addr)
    }
    let name = |i: usize| -> NameEvidence<'_> {
        let event = &events[i];
        (event.sni.as_deref(), event.dns_qname.as_deref())
    };
    // 記錄首末時刻和原列位置。只合併時窗重疊且相鄰的同名列，保留末端供 TCP 回溯。
    let mut names: BTreeMap<Key<'_>, Vec<(u64, u64, usize)>> = BTreeMap::new();
    for (i, event) in events.iter().enumerate().filter(|(_, e)| named_event(e)) {
        let at = event.observed_unix_ms;
        names.entry(key(event)).or_default().push((at, at, i));
    }
    for evidence in names.values_mut() {
        evidence.sort_unstable_by_key(|(start, ..)| *start);
        evidence.dedup_by(|next, prev| {
            if next.0 - prev.1 > CONNECTION_NAME_LOOKBACK_MS + CONNECTION_NAME_LEAD_MS
                || name(next.2) != name(prev.2)
            {
                return false;
            }
            prev.1 = next.1;
            true
        });
    }
    let mut candidates = Vec::new();
    let mut last_window = &[][..];
    // 每列至多補一組名稱時，直接寫回原有事件，避免複製位址和 session。
    let mut updates = Vec::new();
    let mut joined = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let evidence = if named_event(event) {
            None
        } else {
            names.get(&key(event))
        };
        let Some(evidence) = evidence else {
            if !joined.is_empty() {
                joined.push(event.clone());
            }
            continue;
        };
        let at = event.observed_unix_ms;
        let earliest = at.saturating_sub(CONNECTION_NAME_LOOKBACK_MS);
        let latest = at.saturating_add(CONNECTION_NAME_LEAD_MS);
        let mut start = evidence.partition_point(|(_, last, _)| *last < earliest);
        let end = evidence.partition_point(|(first, ..)| *first <= latest);
        if start == end && start > 0 && event.proto == "tcp" {
            // 最近一個時間點可以有多筆不同名稱，須全部保留。
            let last = evidence[start - 1].1;
            start = evidence[..start].partition_point(|(_, seen, _)| *seen < last);
        }
        // 同一段證據直接沿用已排序去重的名稱。
        let window = &evidence[start..end];
        if !std::ptr::eq(last_window, window) {
            candidates.clear();
            candidates.extend(window.iter().map(|&(_, _, index)| name(index)));
            candidates.sort_unstable();
            candidates.dedup();
            last_window = window;
        }
        match candidates.as_slice() {
            [] if joined.is_empty() => continue,
            [] => joined.push(event.clone()),
            &[(sni, dns_qname)] if joined.is_empty() => {
                updates.push((i, sni.map(str::to_owned), dns_qname.map(str::to_owned)));
            }
            matches => {
                // 遇到首筆多名事件才展開輸出。之前的列位置不變。
                if joined.is_empty() {
                    joined.reserve(events.len());
                    joined.extend_from_slice(&events[..i]);
                }
                for &(sni, dns_qname) in matches {
                    joined.push(EgressHostEventRecord {
                        sni: sni.map(str::to_owned),
                        dns_qname: dns_qname.map(str::to_owned),
                        ..event.clone()
                    });
                }
            }
        }
    }
    if joined.is_empty() {
        joined = events.into_owned();
    }
    for (i, sni, dns_qname) in updates {
        joined[i].sni = sni;
        joined[i].dns_qname = dns_qname;
    }
    joined
}

fn state_name(code: &str) -> String {
    let name = match code.to_ascii_uppercase().as_str() {
        "01" => "ESTABLISHED",
        "02" => "SYN_SENT",
        "03" => "SYN_RECV",
        "04" => "FIN_WAIT1",
        "05" => "FIN_WAIT2",
        "06" => "TIME_WAIT",
        "07" => "CLOSE",
        "08" => "CLOSE_WAIT",
        "09" => "LAST_ACK",
        "0A" => "LISTEN",
        "0B" => "CLOSING",
        "0C" => "NEW_SYN_RECV",
        _ => return code.to_owned(),
    };
    name.to_owned()
}

/// `HEX:HEX` → `ip:port` 或 `[v6]:port`；無法解碼時回傳原字串。
fn decode_addr(token: &str) -> String {
    let Some((ip_hex, port_hex)) = token.rsplit_once(':') else {
        return token.to_owned();
    };
    let Ok(port) = u16::from_str_radix(port_hex, 16) else {
        return token.to_owned();
    };
    match ip_hex.len() {
        8 => decode_v4(ip_hex).map(|ip| format!("{ip}:{port}")),
        32 => decode_v6(ip_hex).map(|ip| format!("[{ip}]:{port}")),
        _ => None,
    }
    .unwrap_or_else(|| token.to_owned())
}

/// `/proc/net` 的每個 32 位元字以小端列印：列印字串是網路位元組的逆序。
fn decode_v4(hex: &str) -> Option<Ipv4Addr> {
    let mut bytes = hex_bytes(hex)?;
    if bytes.len() != 4 {
        return None;
    }
    bytes.reverse();
    Some(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]))
}

fn decode_v6(hex: &str) -> Option<Ipv6Addr> {
    let raw = hex_bytes(hex)?;
    if raw.len() != 16 {
        return None;
    }
    let mut out = [0u8; 16];
    for (chunk, dst) in raw.chunks(4).zip(out.chunks_mut(4)) {
        dst[0] = chunk[3];
        dst[1] = chunk[2];
        dst[2] = chunk[1];
        dst[3] = chunk[0];
    }
    Some(Ipv6Addr::from(out))
}

fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
        .collect()
}

fn push_unique(collection: &mut Vec<String>, item: &str) {
    if !collection.iter().any(|existing| existing == item) {
        collection.push(item.to_owned());
    }
}

#[allow(dead_code)]
fn is_loopback_or_unconnected(addr: &str) -> bool {
    let host = if let Some(rest) = addr.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        match addr.rsplit_once(':') {
            Some((ip, _)) if !ip.contains(':') => ip,
            _ => addr,
        }
    };
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_loopback() || v4.is_unspecified(),
        Ok(std::net::IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                v4.is_loopback() || v4.is_unspecified()
            } else {
                v6.is_loopback() || v6.is_unspecified()
            }
        }
        Err(_) => false,
    }
}

/// §9.6 第 4 點：daemon 取樣器週期性執行的試跑包絡自動觀測與暫停。
/// 跨包掛點：由 WP4 交付實作，由 WP8（或 daemon 排程）在主迴圈每 tick 呼叫。
pub fn observe_envelope_tick(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    crate::cli_m5::trial_envelope::daemon_envelope_tick(conn, config, now_unix)
}

/// 以容器預設服務 UID 集合判定 job 外連（沒有設定檔可讀的離線報告路徑）；有設定時用 [`job_egress_verdict_with_services`]。
#[allow(clippy::too_many_arguments)]
pub fn job_egress_verdict(
    connection: &Connection,
    job: &JobRef,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    allowlist_hosts: &BTreeSet<String>,
    resolved_ips: &BTreeSet<String>,
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
) -> Result<EgressVerdict, StoreError> {
    job_egress_verdict_with_services(
        connection,
        job,
        window,
        host_events,
        allowlist_hosts,
        resolved_ips,
        proxy_events,
        provider_hosts,
        &crate::config::container_default_service_uids(),
    )
}

/// 以容器預設服務 UID 集合判定 gate 外連；有設定時用 [`gate_egress_verdict_with_services`]。
pub fn gate_egress_verdict(
    connection: &Connection,
    job: &JobRef,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
) -> Result<EgressVerdict, StoreError> {
    gate_egress_verdict_with_services(
        connection,
        job,
        window,
        host_events,
        &crate::config::container_default_service_uids(),
    )
}

/// 以容器預設服務 UID 集合判定容器層外連；有設定時用 [`container_egress_verdict_with_services`]。
#[allow(clippy::too_many_arguments)]
pub fn container_egress_verdict(
    connection: &Connection,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    daemon_hosts: &BTreeSet<String>,
    judgment_uid: u32,
    job_windows: &[(JobRef, u64, u64)],
) -> Result<Vec<EgressVerdict>, StoreError> {
    container_egress_verdict_with_services(
        connection,
        window,
        host_events,
        proxy_events,
        provider_hosts,
        daemon_hosts,
        judgment_uid,
        job_windows,
        &crate::config::container_default_service_uids(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::ids::Seq;
    use thala_domain::judgment_provider::JudgmentProxyRefusalReason;

    #[test]
    fn history_keeps_session_order_attempts_and_inclusive_container_window() {
        let first = JobRef {
            job: "job".into(),
            attempt: 1,
        };
        let next = JobRef {
            job: "job".into(),
            attempt: 2,
        };
        let record = |n, job: Option<&JobRef>| EgressVerdictRecord {
            session: format!("s{n}"),
            job: job.cloned(),
            egress_suspect: true,
            verdict: EgressVerdict::Clean,
            recorded_unix: n,
            recorded_seq: Seq(n),
        };
        let records = [
            record(1, None),
            record(2, Some(&first)),
            record(3, None),
            record(4, Some(&next)),
            EgressVerdictRecord {
                verdict: EgressVerdict::Violation {
                    job: Some(first.clone()),
                    remote_addrs: vec!["203.0.113.9:443".into()],
                    hosts: vec![],
                },
                ..record(5, Some(&first))
            },
            record(6, None),
            record(7, None),
        ];
        let history = EgressHistory::new(&records);
        assert_eq!(history.records(Some(&first)), [&records[1], &records[4]]);
        assert_eq!(history.container(3, 6), [&records[2], &records[5]]);
        assert!(history.container(6, 3).is_empty());
        assert_eq!(
            history.blocking_subjects(),
            BTreeSet::from([None, Some(&next)])
        );
    }

    fn host_event(at: u64) -> EgressHostEventRecord {
        EgressHostEventRecord {
            observed_unix_ms: at,
            container_addr: "172.17.0.2:40000".into(),
            remote_addr: "203.0.113.9:443".into(),
            proto: "tcp".into(),
            sni: None,
            dns_qname: None,
            session: "unit".into(),
        }
    }

    #[test]
    fn docker_probe_matching_preserves_both_ends_at_clock_limits() {
        for at in [0, 1, 10_000, u64::MAX - 1, u64::MAX] {
            let mut event = host_event(at);
            let sample = EgressSampleRecord {
                job: None,
                proto: "tcp6".into(),
                socket_state: "docker-probe".into(),
                observed_unix_ms: at,
                remote_addr: event.remote_addr.clone(),
                uid: Some(0),
                local_addr: Some(event.container_addr.clone()),
            };
            let samples = [
                sample.clone(),
                EgressSampleRecord {
                    socket_state: "docker-probe-dns".into(),
                    ..sample
                },
            ];
            let probes = DockerProbeEvidence::new(&samples);
            for delta in [-2001, -2000, -1, 0, 1500, 1501, 5000, 5001] {
                let time = at.saturating_add_signed(delta);
                event.observed_unix_ms = time;
                let offset = i128::from(time) - i128::from(at);
                assert_eq!(probes.tcp_matches(&event), (0..=1500).contains(&offset));
                assert_eq!(probes.dns_window(&event), (-2000..=5000).contains(&offset));
            }
        }
    }

    #[test]
    fn probe_times_match_a_linear_scan_in_any_order() {
        let mut times = ProbeTimes {
            stamps: (0..4096).map(|i| i / 2).chain([u64::MAX]).collect(),
            next: Vec::new(),
        };
        let mut pending = times.stamps.clone();
        for i in (0..512_u64)
            .map(|i| i.wrapping_mul(911) % 2048)
            .chain([u64::MAX, 0, u64::MAX])
        {
            let window = i.saturating_sub(i % 7)..=i.saturating_add(i % 43);
            let before = pending.len();
            pending.retain(|t| !window.contains(t));
            assert_eq!(times.cover_probe_times(window), pending.len() < before);
        }
        assert_eq!(times.cover_probe_times(0..=u64::MAX), !pending.is_empty());
        assert!(!times.cover_probe_times(0..=u64::MAX));
    }

    #[test]
    fn overlapping_probes_keep_the_first_evidence_for_each_address_and_time() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE egress_samples (sample_id INTEGER PRIMARY KEY, job_id, attempt, proto,
                socket_state, observed_unix_ms, remote_addr, uid, local_addr);
             INSERT INTO egress_samples VALUES
             (1, NULL, NULL, 'udp', 'docker-probe', 10000, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (2, NULL, NULL, 'tcp', 'docker-probe', 10000, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (3, NULL, NULL, 'tcp', 'docker-probe', 9500, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (4, NULL, NULL, 'tcp6', 'docker-probe', 9000, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (5, NULL, NULL, 'tcp', 'docker-probe', 10000, '203.0.113.9:443', 0, 'other'),
             (6, NULL, NULL, 'udp', 'docker-probe-dns', 10500, 'dns', 0, NULL),
             (7, NULL, NULL, 'udp', 'docker-probe-dns', 10000, 'dns', 0, NULL);",
        ).unwrap();
        let mut other = host_event(10_000);
        other.container_addr = "other".into();
        let events = [
            host_event(10_000),
            host_event(9_500),
            other,
            host_event(10_000),
        ];
        let samples = EgressSamples::load(
            &db,
            &events,
            31_001,
            (0, 60_000),
            &JudgmentProxyFacts::default(),
            [],
        )
        .unwrap();
        let rows = thala_store::facts::load_egress_samples(&db).unwrap();
        assert_eq!(
            samples.records.iter().collect::<Vec<_>>(),
            [&rows[1], &rows[2], &rows[4], &rows[5]]
        );
        let probes = DockerProbeEvidence::new(&samples.records);
        for event in events {
            assert!(probes.tcp_matches(&event));
            assert!(probes.dns_window(&event));
        }
    }

    #[test]
    fn docker_probe_selection_keeps_evidence_in_any_order_and_decodes_every_row() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE egress_samples (sample_id INTEGER PRIMARY KEY, job_id, attempt, proto,
                socket_state, observed_unix_ms, remote_addr, uid, local_addr);
             INSERT INTO egress_samples VALUES
             (1, NULL, NULL, 'tcp6', 'docker-probe', 30000, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (2, NULL, NULL, 'tcp', 'docker-probe', 8500, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (3, NULL, NULL, 'tcp', 'docker-probe', 8499, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (4, NULL, NULL, 'tcp', 'docker-probe', 10001, '203.0.113.9:443', 0, '172.17.0.2:40000'),
             (5, NULL, NULL, 'tcp', 'docker-probe', 9000, '203.0.113.9:443', 0, NULL),
             (6, NULL, NULL, 'tcp', 'docker-probe', 9000, '203.0.113.9:443', 0, 'other'),
             (7, NULL, NULL, 'tcp', 'docker-probe', 9000, 'other', 0, '172.17.0.2:40000'),
             (8, NULL, NULL, 'udp', 'docker-probe-dns', 32000, 'dns', 0, NULL),
             (9, NULL, NULL, 'udp', 'docker-probe-dns', 32001, 'dns', 0, NULL),
             (10, NULL, NULL, 'udp', 'docker-probe-dns', 5000, 'dns', 0, NULL),
             (11, NULL, NULL, 'udp', 'docker-probe-dns', 4999, 'dns', 0, NULL),
             (12, 'job', 1, 'tcp', 'docker-probe', 60000, 'other', 24100, 'local'),
             (13, NULL, NULL, 'udp', 'docker-probe', 60000, '203.0.113.9:443', 0, '172.17.0.2:40000');",
        ).unwrap();
        let job = JobRef {
            job: "job".into(),
            attempt: 1,
        };
        let load = |events: &[EgressHostEventRecord]| {
            EgressSamples::load(
                &db,
                events,
                31_001,
                (0, 70_000),
                &JudgmentProxyFacts::default(),
                [(&job, (60_000, 60_000))],
            )
        };
        let empty = load(&[]).unwrap();
        assert!(empty.records.is_empty());
        assert_eq!(empty.by_job[&job], [60_000]);
        let events = [
            host_event(30_000),
            host_event(10_000),
            host_event(10_000),
            host_event(60_000),
        ];
        let selected = load(&events).unwrap();
        let probes = DockerProbeEvidence::new(&selected.records);
        for event in &events[..3] {
            assert!(probes.tcp_matches(event));
            assert!(probes.dns_window(event));
        }
        assert!(!probes.tcp_matches(&events[3]));
        assert!(!probes.dns_window(&events[3]));
        assert_eq!(probes.dns, [5000, 32_000]);
        assert_eq!(probes.tcp.len(), 1);
        assert_eq!(probes.tcp.values().next().unwrap(), &[8500, 30_000]);
        db.execute("INSERT INTO egress_samples VALUES (14, NULL, NULL, 'tcp', 'docker-probe', -1, 'other', 0, NULL)", []).unwrap();
        assert!(load(&[]).is_err());
    }

    #[test]
    fn repeated_job_samples_preserve_time_order_ownership_and_disclosure() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE egress_samples (sample_id INTEGER PRIMARY KEY, job_id, attempt, proto, socket_state,
             observed_unix_ms, remote_addr, uid, local_addr);",
        ).unwrap();
        let events = [host_event(4_000), host_event(10_000), host_event(12_001)];
        // 同時刻、回撥、另一筆取樣穿插、不同持有者、無來源位址與可揭露的 UID。
        for (at, owner, uid, local) in [
            (2_000, "job", 24_100, true),
            (4_000, "old", 24_102, false),
            (12_000, "job", 24_100, true),
            (10_000, "job", 24_100, true),
            (10_000, "job", 24_100, true),
            (10_001, "other", 24_101, true),
            (11_000, "job", 24_100, true),
            (10_000, "job", 31_001, true),
            (10_000, "job", 31_001, true),
            (10_002, "job", 23_014, true),
            (10_002, "job", 23_014, true),
            (12_000, "old", 24_102, false),
        ] {
            db.execute(
                "INSERT INTO egress_samples VALUES (NULL, ?1, 1, 'tcp', 'ESTABLISHED', ?2, ?3, ?4, ?5)",
                rusqlite::params![owner, at, &events[0].remote_addr, uid, local.then_some(&events[0].container_addr)],
            ).unwrap();
        }
        let job = JobRef {
            job: "job".into(),
            attempt: 1,
        };
        let windows = [
            (0, 20_000),
            (2_001, 12_000),
            (10_000, 10_000),
            (10_001, 11_000),
            (12_000, 12_000),
            (12_001, 20_000),
        ];
        let proxy = JudgmentProxyFacts::default();
        let selected = EgressSamples::load(
            &db,
            &events,
            31_001,
            windows[0],
            &proxy,
            windows.map(|w| (&job, w)),
        )
        .unwrap();
        let all = EgressSamples {
            records: thala_store::facts::load_egress_samples(&db).unwrap(),
            repeats: Vec::new(),
            by_job: selected.by_job.clone(),
            judgment_uid: selected.judgment_uid,
            container_window: selected.container_window,
        };
        assert_eq!(selected.repeats.len(), 4);
        assert_eq!(
            selected.records.len() + selected.repeats.len(),
            all.records.len()
        );
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        let evidence =
            |s| EgressEvidence::new(s, &[], events.as_slice().into(), &proxy, &hosts, &services);
        let a = evidence(&selected);
        let b = evidence(&all);
        for w in windows {
            for event in &events {
                let owners = |e: &EgressEvidence<'_>| {
                    e.index
                        .matching(event, w)
                        .map(|s| (s.job.clone(), s.uid, s.local_addr.is_some()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(owners(&a), owners(&b), "{event:?} {w:?}");
            }
            let allowed = Some((&hosts, &hosts));
            assert_eq!(
                a.job_verdict(&job, w, allowed),
                b.job_verdict(&job, w, allowed)
            );
        }
        assert_eq!(
            a.container_verdict(&hosts, &[]),
            b.container_verdict(&hosts, &[])
        );
    }

    #[test]
    fn sample_presence_matches_all_rows_for_every_requested_window() {
        let proxy_evidence = JudgmentProxyFacts::default();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE egress_samples (sample_id INTEGER PRIMARY KEY, job_id, attempt, proto, socket_state,
                observed_unix_ms, remote_addr, uid, local_addr);
             INSERT INTO egress_samples VALUES
             (1, 'job', 1, 'tcp', 'ESTABLISHED', 999, 'other', 24100, NULL),
             (2, 'job', 1, 'tcp', 'ESTABLISHED', 3100, 'other', 24100, NULL),
             (3, 'job', 2, 'tcp', 'ESTABLISHED', 1000, 'other', 24101, NULL),
             (4, 'job', 1, 'tcp', 'ESTABLISHED', 2000, 'other', 24100, NULL),
             (5, 'job', 1, 'tcp', 'ESTABLISHED', 2001, 'other', 24100, NULL);",
        ).unwrap();
        let job = JobRef {
            job: "job".into(),
            attempt: 1,
        };
        let windows = [
            (1000, 2000),
            (2000, 3000),
            (3100, 3100),
            (1000, 1000),
            (3000, 2999),
        ];
        let events = [host_event(1000), host_event(2000), host_event(3100)];
        let all = thala_store::facts::load_egress_samples(&db).unwrap();
        let selected = EgressSamples::load(
            &db,
            &events,
            31_001,
            (0, 20_000),
            &proxy_evidence,
            windows.map(|w| (&job, w)),
        )
        .unwrap();
        // 同一筆取樣可以證明兩個重疊時窗，其他 attempt 不得補位。
        assert_eq!(selected.by_job[&job], [3100, 2000]);
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        let evidence = EgressEvidence::new(
            &selected,
            &[],
            events.as_slice().into(),
            &proxy_evidence,
            &hosts,
            &services,
        );
        for window in windows {
            assert_eq!(
                evidence.job_verdict(&job, window, Some((&hosts, &hosts))),
                thala_domain::trial::egress_verdict(
                    &job,
                    window,
                    &all,
                    &events,
                    &hosts,
                    &hosts,
                    &[],
                    &hosts
                ),
                "{window:?}"
            );
        }
    }

    #[test]
    fn sample_selection_preserves_presence_legacy_and_unmatched_service_evidence() {
        let proxy_evidence = JudgmentProxyFacts::default();
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(
            "CREATE TABLE egress_samples (sample_id INTEGER PRIMARY KEY, job_id, attempt, proto, socket_state,
                observed_unix_ms, remote_addr, uid, local_addr);
             INSERT INTO egress_samples VALUES
             (1, 'job', 1, 'tcp', 'ESTABLISHED', 10000, '203.0.113.8:443', 24100, 'other'),
             (2, NULL, NULL, 'tcp', 'ESTABLISHED', 8000, '203.0.113.9:443', 24101, '172.17.0.2:40000'),
             (3, NULL, NULL, 'tcp', 'ESTABLISHED', 7999, '203.0.113.9:443', 24101, '172.17.0.2:40000'),
             (4, NULL, NULL, 'tcp', 'ESTABLISHED', 10100, '203.0.113.9:443', 0, NULL),
             (5, NULL, NULL, 'tcp', 'ESTABLISHED', 11000, '203.0.113.7:443', 31001, 'other'),
             (6, NULL, NULL, 'tcp', 'ESTABLISHED', 11001, '203.0.113.6:443', 23014, 'other'),
             (7, NULL, NULL, 'udp', 'docker-probe-dns', 10000, '127.0.0.1:53', 0, 'other');",
        ).unwrap();
        let job = JobRef {
            job: "job".into(),
            attempt: 1,
        };
        let events = [host_event(10_000)];
        let selected = EgressSamples::load(
            &connection,
            &events,
            31_001,
            (0, 20_000),
            &proxy_evidence,
            [(&job, (0, 20_000))],
        )
        .unwrap();
        let all = thala_store::facts::load_egress_samples(&connection).unwrap();
        assert_eq!(
            selected.records.iter().collect::<Vec<_>>(),
            [&all[1], &all[3], &all[4], &all[5], &all[6]]
        );
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        let evidence = EgressEvidence::new(
            &selected,
            &[],
            events.as_slice().into(),
            &proxy_evidence,
            &hosts,
            &services,
        );
        let window = (0, 20_000);
        assert_eq!(
            evidence.job_verdict(&job, window, Some((&hosts, &hosts))),
            thala_domain::trial::egress_verdict(
                &job,
                window,
                &all,
                &events,
                &hosts,
                &hosts,
                &[],
                &hosts
            )
        );
        assert_eq!(
            evidence.container_verdict(&hosts, &[]),
            thala_domain::trial::container_egress_verdict(
                window,
                &events,
                &all,
                &[],
                &hosts,
                &hosts,
                31_001,
                &[]
            )
        );
        // 同時刻的第二個 socket 仍有獨立的歸屬，只有 job 是否曾取樣的判斷能共用。
        connection.execute("INSERT INTO egress_samples VALUES (8, 'job', 1, 'tcp', 'ESTABLISHED', 10000, '203.0.113.9:443', 24100, '172.17.0.2:40000')", []).unwrap();
        let multiple = EgressSamples::load(
            &connection,
            &events,
            31_001,
            (0, 20_000),
            &proxy_evidence,
            [(&job, (0, 20_000))],
        )
        .unwrap();
        assert_eq!(multiple.by_job[&job], [10_000]);
        assert_eq!(multiple.records.len(), selected.records.len() + 1);
        assert_eq!(multiple.records.last().unwrap().job.as_ref(), Some(&job));
        // 即使位址不可能匹配事件，也須先拒收無效時間。
        connection.execute("INSERT INTO egress_samples VALUES (9, NULL, NULL, 'tcp', 'ESTABLISHED', -1, 'unrelated', 0, 'other')", []).unwrap();
        assert!(EgressSamples::load(
            &connection,
            &events,
            31_001,
            (0, 20_000),
            &proxy_evidence,
            [(&job, (0, 20_000))]
        )
        .is_err());
    }

    #[test]
    fn unmatched_judgment_samples_keep_each_uid_and_recheck_dns_time() {
        let db = thala_store::connection::open_in_memory().unwrap();
        let sample = |at, uid, remote: &str| EgressSampleRecord {
            job: None,
            proto: "udp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: at,
            remote_addr: remote.into(),
            uid: Some(uid),
            local_addr: Some("172.17.0.2:40000".into()),
        };
        let all = [
            sample(999, 31_001, "192.0.2.1:443"),
            sample(1_000, 31_001, "192.0.2.1:443"),
            sample(2_000, 31_001, "192.0.2.1:443"),
            sample(3_000, 23_014, "192.0.2.1:443"),
            sample(4_000, 23_014, "192.0.2.2:53"),
            sample(4_001, 23_014, "192.0.2.2:53"),
            sample(4_200, 23_014, "127.0.0.1:123"),
            sample(4_300, 31_001, "[::ffff:127.0.0.1]:123"),
            sample(4_400, 31_001, "[::]:0"),
            sample(9_001, 23_014, "192.0.2.3:443"),
            sample(9_000, 23_014, "192.0.2.4:443"),
            sample(5_000, 23_014, "192.0.2.4:443"),
            sample(5_000, 23_014, "invalid"),
        ];
        thala_store::write::record_egress_samples(&db, &all).unwrap();
        let window = (1_000, 9_000);
        let proxies = [sample_proxy_event("dns", None, None)];
        let proxy_evidence: JudgmentProxyFacts = proxies.iter().collect();
        let selected = EgressSamples::load(&db, &[], 31_001, window, &proxy_evidence, []).unwrap();
        assert_eq!(
            selected.records.iter().collect::<Vec<_>>(),
            [&all[1], &all[3], &all[5], &all[10], &all[12]]
        );
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        let evidence = EgressEvidence::new(
            &selected,
            &[],
            Vec::new().into(),
            &proxy_evidence,
            &hosts,
            &services,
        );
        assert_eq!(
            evidence.container_verdict(&hosts, &[]),
            thala_domain::trial::container_egress_verdict(
                window,
                &[],
                &all,
                &proxies,
                &hosts,
                &hosts,
                31_001,
                &[],
            )
        );
        // 能比對 socket 的樣本仍參與歸屬，即使在容器時窗外或指向本機。
        let mut event = host_event(4_200);
        event.remote_addr = "127.0.0.1:123".into();
        event.proto = "udp".into();
        let selected =
            EgressSamples::load(&db, &[event], 31_001, (0, 0), &proxy_evidence, []).unwrap();
        assert_eq!(selected.records, all[6..7]);
    }

    #[test]
    fn launch_dns_preserves_name_time_and_sni_boundaries() {
        let resolution = |seconds, name: &str| EgressResolutionRecord {
            job: JobRef {
                job: "job".into(),
                attempt: 1,
            },
            harness: HarnessKind::Claude,
            hosts: BTreeSet::from([name.to_owned()]),
            ips: BTreeSet::new(),
            unresolved: Vec::new(),
            recorded_unix: seconds,
            recorded_seq: Seq(1),
        };
        let records = [
            resolution(500, "a.example"),
            resolution(0, "a.example"),
            resolution(100, "a.example"),
            resolution(100, "a.example"),
            resolution(u64::MAX, "overflow.example"),
        ];
        let union = HarnessUnion::from_resolutions(&records);
        for name in ["a.example", "A.example", FORGE_HOST, "overflow.example"] {
            for at in [
                0,
                5_000,
                5_001,
                94_999,
                95_000,
                105_000,
                105_001,
                500_000,
                u64::MAX,
            ] {
                let mut event = host_event(at);
                event.dns_qname = Some(name.into());
                let expected = name == "a.example"
                    && [0, 100_000, 500_000]
                        .iter()
                        .any(|&t| at.abs_diff(t) <= 5_000);
                assert_eq!(union.daemon_dns_event(&event), expected, "{name} at {at}");
                event.sni = Some(name.into());
                assert!(!union.daemon_dns_event(&event));
            }
        }
        assert!(union.hosts.contains_key("overflow.example"));
    }

    #[test]
    fn batched_verdicts_match_individual_results_in_request_order() {
        let proxy_evidence = JudgmentProxyFacts::default();
        let job = JobRef {
            job: "j".into(),
            attempt: 1,
        };
        let missing = JobRef {
            job: "j".into(),
            attempt: 2,
        };
        let resolutions = [EgressResolutionRecord {
            job: job.clone(),
            harness: HarnessKind::Claude,
            hosts: BTreeSet::new(),
            ips: BTreeSet::new(),
            unresolved: Vec::new(),
            recorded_unix: 0,
            recorded_seq: Seq(1),
        }];
        let samples = EgressSamples {
            by_job: BTreeMap::from([(job.clone(), vec![17])]),
            records: Vec::new(),
            repeats: Vec::new(),
            judgment_uid: 31_001,
            container_window: (0, u64::MAX),
        };
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        let events: Vec<_> = (0..8192).map(|i| host_event(i / 2)).collect();
        let evidence = EgressEvidence::new(
            &samples,
            &resolutions,
            events.into(),
            &proxy_evidence,
            &hosts,
            &services,
        );
        // 257 筆與 8192 個事件超過平行處理門檻，最後一批不足整批。
        let jobs: Vec<_> = (0..257)
            .map(|i| match i % 7 {
                0 => (&missing, "claude", Some((0, 32))),
                1 => (&job, "codex", Some((0, 32))),
                2 => (&job, "claude", None),
                3 => (&job, "local", Some((i, i + 2))),
                4 => (&job, "claude", Some((32, 0))),
                5 => (&job, "claude", Some((i + 18, i + 21))),
                _ => (&job, "claude", Some((17, 17 + i))),
            })
            .collect();
        let expected: Vec<_> = jobs
            .iter()
            .map(|&(job, harness, window)| {
                window.and_then(|w| evidence.resolved_verdict(job, harness, w))
            })
            .collect();
        assert!(expected.contains(&Some(EgressVerdict::NoSamples)));
        assert!(expected.contains(&Some(EgressVerdict::NoHostEvidence)));
        assert!(expected
            .iter()
            .any(|v| matches!(v, Some(EgressVerdict::Violation { .. }))));
        assert_eq!(evidence.resolved_verdicts(jobs.iter().copied()), expected);
    }

    #[test]
    fn indexed_job_events_match_full_scans_at_both_window_edges() {
        let job = |attempt| JobRef {
            job: "job".into(),
            attempt,
        };
        let resolutions: Vec<_> = (1..=512)
            .map(|i| EgressResolutionRecord {
                job: job(i),
                harness: HarnessKind::Claude,
                hosts: BTreeSet::from(["allowed.example".into()]),
                ips: BTreeSet::new(),
                unresolved: Vec::new(),
                recorded_unix: 0,
                recorded_seq: Seq(1),
            })
            .collect();
        let proxy = JudgmentProxyFacts::default();
        let providers = BTreeSet::from(["provider.example".into()]);
        let services = BTreeSet::from([23_014]);
        let max = u64::MAX;
        let times = [0, 1, 2_000, 4_000, 10_000, 14_000, 20_000, max - 1, max];
        let mut samples = EgressSamples {
            by_job: BTreeMap::from([(job(1), times.to_vec()), (job(2), times.to_vec())]),
            records: Vec::new(),
            repeats: Vec::new(),
            judgment_uid: 23_013,
            container_window: (0, max),
        };
        let mut events = Vec::new();
        for at in times {
            for i in 0..128 {
                let mut event = host_event(at);
                let kind = if at == 20_000 { 5 } else { i % 6 };
                event.remote_addr = format!("203.0.113.{kind}:443");
                event.sni = Some(match kind {
                    2 => "provider.example".into(),
                    5 => "allowed.example".into(),
                    _ => format!("blocked-{kind}.example"),
                });
                if i < 6 && kind < 4 {
                    let sample = EgressSampleRecord {
                        job: (kind < 2).then(|| job(kind + 1)),
                        proto: event.proto.clone(),
                        socket_state: "ESTABLISHED".into(),
                        observed_unix_ms: at,
                        remote_addr: event.remote_addr.clone(),
                        uid: Some(if kind < 2 { 24_100 + kind } else { 23_014 }),
                        local_addr: Some(event.container_addr.clone()),
                    };
                    // 同一 socket 在時窗外有另一個持有者，截斷時須重新決定歸屬。
                    if kind == 0 && (at == 1 || at == 10_000 || at == max - 1) {
                        samples.records.push(EgressSampleRecord {
                            job: Some(job(2)),
                            observed_unix_ms: if at == max - 1 {
                                max
                            } else {
                                at.saturating_sub(2_000)
                            },
                            ..sample.clone()
                        });
                    }
                    samples.records.push(sample);
                }
                events.push(event);
            }
        }
        for order in [
            EventOrder::Ascending,
            EventOrder::Descending,
            EventOrder::Mixed,
        ] {
            match order {
                EventOrder::Ascending => {}
                EventOrder::Descending => events.reverse(),
                EventOrder::Mixed => events.swap(0, 700),
            }
            let indexed = EgressEvidence::new(
                &samples,
                &resolutions,
                events.as_slice().into(),
                &proxy,
                &providers,
                &services,
            );
            // 同一白名單聯集，要求另一份證據逐筆依原序核對時窗。
            let mut scan = EgressEvidence::new(
                &samples,
                &resolutions[..3],
                events.as_slice().into(),
                &proxy,
                &providers,
                &services,
            );
            scan.order = EventOrder::Mixed;
            assert!(indexed.order == order);
            if order != EventOrder::Mixed {
                // 小時窗先直接執行，同一份證據在後續大時窗才需要索引。
                let window = (16_000, 17_000);
                assert_eq!(
                    indexed.job_verdict(&job(1), window, None),
                    scan.job_verdict(&job(1), window, None)
                );
                assert!(indexed.job_event_index.get().is_none());
            }
            for window in [
                (0, max),
                (1, max - 1),
                (0, 0),
                (2_000, 14_000),
                (8_000, 12_000),
                (8_001, 12_000),
                (17_000, 23_000),
                (max, max),
                (1, 0),
                (2, 19_999),
                (12_000, max - 1),
                (16_000, 17_000),
            ] {
                for attempt in 1..=3 {
                    for list in [None, Some((&resolutions[0].hosts, &resolutions[0].ips))] {
                        assert_eq!(
                            indexed.job_verdict(&job(attempt), window, list),
                            scan.job_verdict(&job(attempt), window, list),
                            "attempt {attempt}, {window:?}",
                        );
                    }
                }
            }
            let index = indexed.job_event_index.get().unwrap();
            assert!(scan.job_event_index.get().is_none());
            if order != EventOrder::Mixed {
                assert_eq!(index.owned.len(), 2);
                assert!(index.max_gap < events.len());
                assert!(index.shared.iter().any(|&(_, previous)| previous > 0));
            }
        }
    }

    #[test]
    fn job_events_preserve_order_ties_and_empty_windows() {
        let job = JobRef {
            job: "j".into(),
            attempt: 1,
        };
        let proxy_evidence = JudgmentProxyFacts::default();
        let samples = EgressSamples {
            by_job: BTreeMap::new(),
            records: Vec::new(),
            repeats: Vec::new(),
            judgment_uid: 31_001,
            container_window: (0, u64::MAX),
        };
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        for times in [[0, 2, 2, 3, u64::MAX], [3, 0, 2, u64::MAX, 2]] {
            let events = times.map(host_event);
            let evidence = EgressEvidence::new(
                &samples,
                &[],
                events.as_slice().into(),
                &proxy_evidence,
                &hosts,
                &services,
            );
            for window in [(0, 0), (2, 2), (2, 3), (3, 1), (4, u64::MAX), (0, u64::MAX)] {
                let actual: Vec<_> = evidence
                    .job_events(&job, window)
                    .map(|(_, event)| event)
                    .collect();
                let expected: Vec<_> = events
                    .iter()
                    .filter(|e| (window.0..=window.1).contains(&e.observed_unix_ms))
                    .collect();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn legacy_samples_keep_the_inclusive_window_and_all_job_timestamps() {
        let proxy_evidence = JudgmentProxyFacts::default();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE egress_samples (sample_id INTEGER PRIMARY KEY, job_id, attempt, proto, socket_state,
                observed_unix_ms, remote_addr, uid, local_addr);
             INSERT INTO egress_samples VALUES
             (1, 'older', 2, 'tcp', 'ESTABLISHED', 7999, '203.0.113.9:443', 24100, NULL),
             (2, NULL, NULL, 'tcp', 'TIME_WAIT', 8000, '203.0.113.9:443', 0, NULL),
             (3, 'job', 1, 'tcp6', 'ESTABLISHED', 12000, '203.0.113.9:443', 24101, NULL),
             (4, 'job', 2, 'tcp', 'ESTABLISHED', 12001, '203.0.113.9:443', 24102, NULL),
             (5, NULL, NULL, 'udp', 'other', 10000, 'unrelated', NULL, NULL);",
        ).unwrap();
        let events = [host_event(10_000)];
        let all = thala_store::facts::load_egress_samples(&db).unwrap();
        let windows = all
            .iter()
            .filter_map(|s| s.job.as_ref().map(|job| (job, (0, 20_000))));
        let selected =
            EgressSamples::load(&db, &events, 31_001, (0, 20_000), &proxy_evidence, windows)
                .unwrap();
        assert_eq!(selected.records, all[1..=2]);
        assert!(selected.records[0].job.is_none());
        assert_eq!(selected.records[1].proto, "tcp6");
        assert_eq!(
            selected.by_job[&JobRef {
                job: "older".into(),
                attempt: 2
            }],
            [7999]
        );
        assert_eq!(
            selected.by_job[&JobRef {
                job: "job".into(),
                attempt: 2
            }],
            [12001]
        );
        assert_eq!(all[4].uid, None);
        assert!(
            EgressSamples::load(&db, &[], 31_001, (0, 20_000), &proxy_evidence, [])
                .unwrap()
                .records
                .is_empty()
        );
    }

    #[test]
    fn sample_windows_preserve_ties_clock_limits_and_original_order() {
        let mut times = [
            0,
            1,
            2_000,
            2_000,
            2_001,
            4_000,
            4_001,
            u64::MAX - 1,
            u64::MAX,
        ];
        for order in 0..3 {
            match order {
                1 => times.reverse(),
                2 => times.swap(1, 6),
                _ => {}
            }
            let event = host_event(0);
            let samples = times
                .iter()
                .enumerate()
                .map(|(i, &at)| EgressSampleRecord {
                    job: None,
                    proto: "tcp".into(),
                    socket_state: "ESTABLISHED".into(),
                    observed_unix_ms: at,
                    remote_addr: event.remote_addr.clone(),
                    uid: Some(24_000 + i as u32),
                    local_addr: Some(event.container_addr.clone()),
                })
                .collect::<Vec<_>>();
            let index = SampleIndex::new(&samples);
            for at in times {
                let event = host_event(at);
                for window in [
                    (0, u64::MAX),
                    (at, at),
                    (1, 2_000),
                    (4_000, 2_000),
                    (u64::MAX, u64::MAX),
                ] {
                    let actual = index.matching(&event, window).collect::<Vec<_>>();
                    let expected = samples
                        .iter()
                        .filter(|s| sample_matches(s, &event, window))
                        .collect::<Vec<_>>();
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    #[test]
    fn shared_egress_evidence_rechecks_window_edges_and_clock_reversals() {
        let proxy_evidence = JudgmentProxyFacts::default();
        let job = JobRef {
            job: "job".into(),
            attempt: 1,
        };
        let other = JobRef {
            job: "other".into(),
            attempt: 1,
        };
        let event = host_event(10_000);
        let sample = |at, owner: &JobRef| EgressSampleRecord {
            job: Some(owner.clone()),
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: at,
            remote_addr: event.remote_addr.clone(),
            uid: Some(24100),
            local_addr: Some(event.container_addr.clone()),
        };
        let mut samples = vec![
            sample(7_999, &other),
            sample(8_000, &other),
            sample(10_000, &job),
            sample(12_000, &other),
            sample(12_001, &other),
        ];
        let hosts = BTreeSet::new();
        let services = BTreeSet::new();
        for reverse in [false, true] {
            if reverse {
                samples.reverse();
            }
            let selected = EgressSamples {
                by_job: BTreeMap::new(),
                records: samples.clone(),
                repeats: Vec::new(),
                judgment_uid: 23_013,
                container_window: (0, 20_000),
            };
            let evidence = EgressEvidence::new(
                &selected,
                &[],
                std::slice::from_ref(&event).into(),
                &proxy_evidence,
                &hosts,
                &services,
            );
            for window in [
                (0, u64::MAX),
                (8_001, 11_999),
                (8_000, 11_999),
                (8_001, 12_000),
                (10_000, 10_000),
            ] {
                let owner = evidence.job_events(&job, window).next().unwrap().0.owner;
                if window.0 <= 8_000 || window.1 >= 12_000 {
                    assert!(matches!(owner, EventOwner::Unowned));
                } else {
                    assert!(matches!(owner, EventOwner::Job(id) if id == &job));
                }
                let actual: Vec<_> = evidence.index.matching(&event, window).collect();
                let expected: Vec<_> = samples
                    .iter()
                    .filter(|s| sample_matches(s, &event, window))
                    .collect();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn connection_names_keep_window_endpoints_and_gaps_on_reused_udp_ports() {
        let row = |at, name: Option<&str>| EgressHostEventRecord {
            proto: "udp".into(),
            dns_qname: name.map(str::to_owned),
            ..host_event(at)
        };
        let events = [
            row(120_000, Some("a")),
            row(60_000, None),
            row(0, Some("a")),
            row(180_000, None),
            row(180_001, None),
            row(240_002, Some("a")),
            row(180_002, None),
            row(u64::MAX, None),
            row(u64::MAX - 60_000, Some("b")),
            host_event(60_000),
        ];
        let mut expected = events.clone();
        for i in [1, 3, 6] {
            expected[i].dns_qname = Some("a".into());
        }
        expected[7].dns_qname = Some("b".into());
        assert_eq!(join_connection_names(events.to_vec().into()), expected);
    }

    #[test]
    fn connection_names_preserve_order_and_last_tcp_ties_after_retransmission() {
        let named = |at, name: &str| EgressHostEventRecord {
            sni: Some(name.into()),
            ..host_event(at)
        };
        let events = [
            named(0, "a"),
            named(5, "a"),
            named(5, "b"),
            host_event(60_006),
            named(200_000, "c"),
            host_event(140_000),
            host_event(0),
        ];
        let expected = [
            named(0, "a"),
            named(5, "a"),
            named(5, "b"),
            named(60_006, "a"),
            named(60_006, "b"),
            named(200_000, "c"),
            named(140_000, "c"),
            named(0, "a"),
            named(0, "b"),
        ];
        assert_eq!(join_connection_names(events.as_slice().into()), expected);
        assert_eq!(join_connection_names(events.to_vec().into()), expected);
    }

    #[test]
    fn connection_names_keep_all_ties_at_the_latest_prior_tcp_timestamp() {
        let named = |at, name: &str| EgressHostEventRecord {
            sni: Some(name.into()),
            ..host_event(at)
        };
        let events = [
            host_event(100_000),
            named(100, "z"),
            named(90, "old"),
            named(100, "a"),
            named(100, "z"),
            named(160_001, "later"),
        ];
        let joined = join_connection_names(events.as_slice().into());
        assert_eq!(joined[0], named(100_000, "a"));
        assert_eq!(joined[1], named(100_000, "z"));
        assert_eq!(&joined[2..], &events[1..]);
    }

    #[cfg(unix)]
    fn decode_live_conntrack(input: &str) -> Vec<EgressHostEventRecord> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/container/thala-ctl.d/egress-capture.sh");
        let mut child = Command::new("bash")
            .args([
                "-c",
                "source \"$1\"; thala_ctl_egress_capture_decode unit conntrack 172.17.0.2",
                "test",
            ])
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("bash decoder");
        child
            .stdin
            .take()
            .expect("decoder stdin")
            .write_all(input.as_bytes())
            .expect("write conntrack fixture");
        let output = child.wait_with_output().expect("decoder output");
        assert!(
            output.status.success(),
            "decoder failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("decoder UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("host event JSON"))
            .collect()
    }

    fn sample_row(uid: Option<u32>, remote: &str) -> ProcNetRow {
        ProcNetRow {
            proto: "tcp".into(),
            state: "ESTABLISHED".into(),
            uid,
            local: "172.17.0.2:40000".into(),
            remote: remote.into(),
        }
    }

    fn sample_proxy_event(
        id: &str,
        upstream: Option<&str>,
        refusal: Option<JudgmentProxyRefusalReason>,
    ) -> JudgmentProxyEventRecord {
        JudgmentProxyEventRecord {
            event_id: id.into(),
            peer_addr: "127.0.0.1:41000".into(),
            peer_uid: Some(23_013),
            target: Some("api.typesafe.ai:443".into()),
            refusal,
            upstream_local_addr: Some("172.17.0.2:45000".into()),
            upstream_remote_addr: upstream.map(str::to_owned),
            opened_unix_ms: 1_000,
            closed_unix_ms: 2_000,
            bytes_up: 10,
            bytes_down: 20,
            recorded_seq: Seq(1),
        }
    }

    #[cfg(unix)]
    #[test]
    fn live_conntrack_destroy_after_job_terminal_does_not_become_container_egress() {
        let events = decode_live_conntrack(concat!(
            "[1.000000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.2 dst=203.0.113.10 sport=45001 dport=443\n",
            "[121.000000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=45001 dport=443\n",
        ));
        let mut host_events = events;
        host_events.push(EgressHostEventRecord {
            observed_unix_ms: 1_005,
            container_addr: "172.17.0.2:45001".into(),
            remote_addr: "203.0.113.10:443".into(),
            proto: "tcp".into(),
            sni: Some("api.anthropic.com".into()),
            dns_qname: None,
            session: "unit".into(),
        });
        let connection = thala_store::connection::open_in_memory().expect("in-memory store");
        let job = JobRef {
            job: thala_domain::ids::JobId::from("late-destroy"),
            attempt: 1,
        };
        let verdicts = container_egress_verdict(
            &connection,
            (0, 121_000),
            &host_events,
            &[],
            &BTreeSet::new(),
            &BTreeSet::new(),
            23_013,
            &[(job, 1_000, 2_000)],
        )
        .expect("container egress verdict");
        assert!(
            verdicts.is_empty(),
            "the NEW event belongs to the job window; its late DESTROY must not become container egress: {verdicts:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn live_conntrack_destroy_after_proxy_close_does_not_become_proxy_bypass() {
        let mut events = decode_live_conntrack(concat!(
            "[1.500000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.2 dst=203.0.113.9 sport=45000 dport=443\n",
            "[121.500000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.9 sport=45000 dport=443\n",
        ));
        events.push(EgressHostEventRecord {
            observed_unix_ms: 1_505,
            container_addr: "172.17.0.2:45000".into(),
            remote_addr: "203.0.113.9:443".into(),
            proto: "tcp".into(),
            sni: Some("api.typesafe.ai".into()),
            dns_qname: None,
            session: "unit".into(),
        });
        let connection = thala_store::connection::open_in_memory().expect("in-memory store");
        let proxies = [sample_proxy_event("proxy", Some("203.0.113.9:443"), None)];
        let verdicts = container_egress_verdict(
            &connection,
            (0, 121_500),
            &events,
            &proxies,
            &BTreeSet::from(["api.typesafe.ai".into()]),
            &BTreeSet::new(),
            23_013,
            &[],
        )
        .expect("container egress verdict");
        assert!(
            verdicts.is_empty(),
            "the flow began during the proxy call; its late DESTROY must not become bypass: {verdicts:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn live_conntrack_destroy_without_observed_new_is_retained() {
        let events = decode_live_conntrack(
            "[121.000000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=45001 dport=443\n",
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].observed_unix_ms, 121_000);
        assert_eq!(events[0].container_addr, "172.17.0.2:45001");
    }

    #[test]
    fn test_classify_judgment_rows_loopback_and_proxy_attribution() {
        let judgment_uid = 23_013;
        let proxy_uid = 23_014;

        let allowed_proxy = sample_proxy_event("jpx-1", Some("203.0.113.9:443"), None);
        let proxy_events = [allowed_proxy];

        // 1. 正例：judgment UID 只連 loopback 與 0.0.0.0:0，proxy UID 連合法 upstream
        let fine_rows = [
            sample_row(Some(judgment_uid), "127.0.0.1:39443"),
            sample_row(Some(judgment_uid), "[::1]:39443"),
            sample_row(Some(judgment_uid), "[::ffff:127.0.0.1]:39443"),
            sample_row(Some(judgment_uid), "0.0.0.0:0"),
            sample_row(Some(proxy_uid), "203.0.113.9:443"),
            sample_row(Some(proxy_uid), "127.0.0.1:50000"),
            sample_row(Some(9999), "198.51.100.1:443"),
        ];
        let verdicts = classify_judgment_rows(&fine_rows, &proxy_events, judgment_uid, proxy_uid);
        assert!(
            verdicts.is_empty(),
            "正常流量無任何違規，但得到: {verdicts:?}"
        );

        // 2. 反例：judgment UID 繞過代理直連外部
        let bypass_rows = [
            sample_row(Some(judgment_uid), "203.0.113.9:443"),
            sample_row(Some(judgment_uid), "[2001:db8::1]:443"),
        ];
        let verdicts = classify_judgment_rows(&bypass_rows, &proxy_events, judgment_uid, proxy_uid);
        assert_eq!(
            verdicts,
            vec![EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec!["203.0.113.9:443".into(), "[2001:db8::1]:443".into()],
                hosts: Vec::new(),
            }]
        );

        // 3. 反例：proxy UID 連向未放行的位址
        let stray_rows = [sample_row(Some(proxy_uid), "192.0.2.1:443")];
        let verdicts = classify_judgment_rows(&stray_rows, &proxy_events, judgment_uid, proxy_uid);
        assert_eq!(
            verdicts,
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: Vec::new(),
            }]
        );

        // 4. 反例：拒絕的代理事件不算放行 upstream
        let refused_proxy = sample_proxy_event(
            "jpx-2",
            Some("192.0.2.1:443"),
            Some(JudgmentProxyRefusalReason::HostNotAllowed),
        );
        let proxy_events_refused = [refused_proxy];
        let verdicts =
            classify_judgment_rows(&stray_rows, &proxy_events_refused, judgment_uid, proxy_uid);
        assert_eq!(
            verdicts,
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: Vec::new(),
            }]
        );
    }

    /// A3-1 ②：服務帳號歸因依設定的 UID 集合；固定範圍內但不在設定中的 UID 不再算服務帳號。
    #[test]
    fn m6_a3_service_owner_follows_configured_uid_set() {
        let sample = |uid: u32| EgressSampleRecord {
            local_addr: Some("172.17.0.2:40000".into()),
            job: None,
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: 1_000,
            remote_addr: "203.0.113.9:443".into(),
            uid: Some(uid),
        };
        let event = EgressHostEventRecord {
            observed_unix_ms: 1_000,
            container_addr: "172.17.0.2:40000".into(),
            remote_addr: "203.0.113.9:443".into(),
            proto: "tcp".into(),
            sni: None,
            dns_qname: None,
            session: "unit".into(),
        };
        let owner = |uid: u32, configured: &[u32]| {
            let samples = [sample(uid)];
            let index = SampleIndex::new(&samples);
            let set: BTreeSet<u32> = configured.iter().copied().collect();
            matches!(
                event_owner(&event, &index, (0, 2_000), &set),
                EventOwner::Service
            )
        };
        assert!(
            owner(31_001, &[31_001, 31_002]),
            "設定中的非預設 UID 是服務帳號"
        );
        assert!(
            !owner(23_013, &[31_001, 31_002]),
            "舊固定範圍內但不在設定中"
        );
        assert!(owner(23_013, &[23_013]));
    }
}
