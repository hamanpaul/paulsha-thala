//! 儲存故障閂（規格 §11.2、T-35；WP13）。
//!
//! 任何寫入失敗而錯誤屬儲存類（SQLite `SQLITE_IOERR*`、`SQLITE_READONLY`、`SQLITE_FULL`，或檔案寫入回
//! EIO、EROFS、ENOSPC）時：(1) 寫 `/run/thala/storage-fault.json`（tmpfs；此時 DB 可能寫不了，所以不依賴
//! SQLite 的 gate）；(2) 以行程內閂停止 launch；(3) 收取、派工與狀態寫入改為指數退避（1、2、4…上限 60 秒），
//! 不在每個 tick 重試；(4) 每 `storage_probe_secs` 對 state 區與 claim 區各做一次「建立暫存檔＋fsync＋刪除」，
//! 並對 SQLite 做 `BEGIN IMMEDIATE; ROLLBACK`，連續成功 2 次即解除閂並刪除故障檔。
//!
//! daemon 與 Core 是不同行程，各自持有一個行程內閂（本模組的 `LATCH`）。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_store::connection::StoreError;

use crate::config::{DaemonConfig, DeploymentKind};

/// 容器模式的故障檔位置（§3.3：`/run/thala` 為 tmpfs）。
pub const STORAGE_FAULT_PATH: &str = "/run/thala/storage-fault.json";
/// 退避上限（秒）。
pub const BACKOFF_MAX_SECS: u64 = 60;
/// 解除閂所需的連續探測成功次數。
pub const PROBE_SUCCESSES_TO_CLEAR: u32 = 2;
/// 寫入探測在各區建立的暫存檔名（探測後立即刪除）。
const PROBE_FILE_NAME: &str = ".thala-storage-probe";

/// daemon 與 Core 遇儲存故障時寫的 `/run/thala/storage-fault.json`（§4.11）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageFaultRecord {
    pub first_unix: u64,
    pub last_unix: u64,
    pub writer: String,      // "daemon" 或 "core"
    pub errno_class: String, // "eio"、"erofs"、"enospc"、"sqlite_ioerr"、"sqlite_readonly"、"sqlite_full" 之一
    pub detail: String,      // 不含 secret 的固定格式訊息
    pub consecutive_failures: u32,
}

/// 第 `consecutive_failures` 次失敗後的等待秒數：1、2、4…，上限 60。
pub fn backoff_secs(consecutive_failures: u32) -> u64 {
    let exponent = consecutive_failures.saturating_sub(1).min(6);
    (1_u64 << exponent).min(BACKOFF_MAX_SECS)
}

/// SQLite 錯誤的儲存類別；非儲存類回 `None`。
pub fn classify_sqlite(error: &rusqlite::Error) -> Option<&'static str> {
    match error {
        rusqlite::Error::SqliteFailure(failure, _) => match failure.code {
            rusqlite::ErrorCode::SystemIoFailure => Some("sqlite_ioerr"),
            rusqlite::ErrorCode::ReadOnly => Some("sqlite_readonly"),
            rusqlite::ErrorCode::DiskFull => Some("sqlite_full"),
            _ => None,
        },
        _ => None,
    }
}

/// store 錯誤的儲存類別；非儲存類回 `None`。
pub fn classify_store(error: &StoreError) -> Option<&'static str> {
    match error {
        StoreError::Sqlite(error) => classify_sqlite(error),
        StoreError::Migration { source, .. } => classify_sqlite(source),
        _ => None,
    }
}

/// I/O 錯誤的儲存類別；非儲存類回 `None`。
///
/// 先看 OS 錯誤碼與保留型別的內層錯誤；daemon 與 Core 既有的錯誤轉換以 `Display` 包成
/// `io::Error::other(error.to_string())`（例如 `core_loop.rs`、`harvest.rs` 的 `store_error`），型別已遺失，
/// 因此再以固定的訊息片段判定：Rust 的 `(os error N)` 後綴與 SQLite 的固定英文錯誤字串。
pub fn classify_io(error: &io::Error) -> Option<&'static str> {
    if let Some(class) = error.raw_os_error().and_then(classify_os_code) {
        return Some(class);
    }
    if let Some(inner) = error.get_ref() {
        if let Some(store) = inner.downcast_ref::<StoreError>() {
            if let Some(class) = classify_store(store) {
                return Some(class);
            }
        }
        if let Some(sqlite) = inner.downcast_ref::<rusqlite::Error>() {
            if let Some(class) = classify_sqlite(sqlite) {
                return Some(class);
            }
        }
        if let Some(nested) = inner.downcast_ref::<io::Error>() {
            if let Some(class) = classify_io(nested) {
                return Some(class);
            }
        }
    }
    classify_message(&error.to_string())
}

#[cfg(unix)]
fn classify_os_code(code: i32) -> Option<&'static str> {
    match code {
        libc::EIO => Some("eio"),
        libc::EROFS => Some("erofs"),
        libc::ENOSPC => Some("enospc"),
        _ => None,
    }
}

#[cfg(windows)]
fn classify_os_code(code: i32) -> Option<&'static str> {
    use windows_sys::Win32::Foundation::{
        ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL, ERROR_IO_DEVICE, ERROR_WRITE_PROTECT,
    };
    let code = u32::try_from(code).ok()?;
    if code == ERROR_DISK_FULL || code == ERROR_HANDLE_DISK_FULL {
        Some("enospc")
    } else if code == ERROR_WRITE_PROTECT {
        Some("erofs")
    } else if code == ERROR_IO_DEVICE {
        Some("eio")
    } else {
        None
    }
}

fn classify_message(message: &str) -> Option<&'static str> {
    // SQLite 的錯誤字串是固定英文（sqlite3_errmsg），與 locale 無關；沒有訊息時 rusqlite 以
    // 「Error code <extended>: …」呈現，取 extended code 的低 8 位即 primary code。
    if let Some(class) = sqlite_code_in_message(message) {
        return Some(class);
    }
    if message.contains("disk I/O error") {
        return Some("sqlite_ioerr");
    }
    if message.contains("database or disk is full") {
        return Some("sqlite_full");
    }
    if message.contains("attempt to write a readonly database") {
        return Some("sqlite_readonly");
    }
    #[cfg(unix)]
    for (code, class) in [
        (libc::EIO, "eio"),
        (libc::EROFS, "erofs"),
        (libc::ENOSPC, "enospc"),
    ] {
        if message.contains(&format!("(os error {code})")) {
            return Some(class);
        }
    }
    None
}

fn sqlite_code_in_message(message: &str) -> Option<&'static str> {
    let (_, rest) = message.split_once("Error code ")?;
    let digits = rest
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>();
    let extended = digits.parse::<i32>().ok()?;
    match extended & 0xff {
        rusqlite::ffi::SQLITE_IOERR => Some("sqlite_ioerr"),
        rusqlite::ffi::SQLITE_READONLY => Some("sqlite_readonly"),
        rusqlite::ffi::SQLITE_FULL => Some("sqlite_full"),
        _ => None,
    }
}

/// 行程內閂的純狀態（不做 I/O）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Latch {
    fault: Option<StorageFaultRecord>,
    probe_successes: u32,
    retry_at: Option<Instant>,
}

impl Latch {
    const fn new() -> Self {
        Self {
            fault: None,
            probe_successes: 0,
            retry_at: None,
        }
    }

    fn tripped(&self) -> bool {
        self.fault.is_some()
    }

    fn writes_allowed_at(&self, now: Instant) -> bool {
        self.retry_at.map_or(true, |deadline| now >= deadline)
    }

    /// 記一次儲存類失敗：觸發或延長閂（連續失敗數決定下一次退避）、歸零連續探測成功數。
    fn record_failure(
        &mut self,
        writer: &str,
        errno_class: &str,
        detail: &str,
        now_unix: u64,
    ) -> StorageFaultRecord {
        let record = match self.fault.take() {
            Some(mut record) => {
                record.last_unix = now_unix;
                record.errno_class = errno_class.to_owned();
                record.detail = detail.to_owned();
                record.consecutive_failures = record.consecutive_failures.saturating_add(1);
                record
            }
            None => StorageFaultRecord {
                first_unix: now_unix,
                last_unix: now_unix,
                writer: writer.to_owned(),
                errno_class: errno_class.to_owned(),
                detail: detail.to_owned(),
                consecutive_failures: 1,
            },
        };
        self.probe_successes = 0;
        self.retry_at =
            Some(Instant::now() + Duration::from_secs(backoff_secs(record.consecutive_failures)));
        self.fault = Some(record.clone());
        record
    }

    /// 記一次探測成功；回傳本次是否解除閂。
    fn record_probe_success(&mut self) -> bool {
        if !self.tripped() {
            self.probe_successes = 0;
            return false;
        }
        self.probe_successes = self.probe_successes.saturating_add(1);
        if self.probe_successes >= PROBE_SUCCESSES_TO_CLEAR {
            *self = Self::new();
            return true;
        }
        false
    }
}

static LATCH: Mutex<Latch> = Mutex::new(Latch::new());
static LAST_PROBE: Mutex<Option<Instant>> = Mutex::new(None);

fn lock(latch: &Mutex<Latch>) -> std::sync::MutexGuard<'_, Latch> {
    latch
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_latch<T>(action: impl FnOnce(&mut Latch) -> T) -> T {
    action(&mut lock(&LATCH))
}

/// 本行程的閂是否允許 launch（閂觸發期間一律停止新 launch）。
pub fn launch_allowed(config: &DaemonConfig) -> bool {
    let path = fault_path(config);
    with_latch(|latch| {
        import_fault(latch, path.as_deref());
        !latch.tripped()
    })
}

// A Core fault must close the daemon latch before its next launch, without waiting for a probe.
fn import_fault(latch: &mut Latch, path: Option<&Path>) {
    let Some(Ok(Some(record))) = path.map(read_record) else {
        return;
    };
    if latch.fault.as_ref() == Some(&record) {
        return;
    }
    if latch
        .fault
        .as_ref()
        .is_some_and(|current| current.last_unix > record.last_unix)
    {
        return;
    }
    latch.retry_at =
        Some(Instant::now() + Duration::from_secs(backoff_secs(record.consecutive_failures)));
    latch.fault = Some(record);
    latch.probe_successes = 0;
}

/// Nonblocking daemon backoff: keep polling health/probes while deferring state writes.
pub fn writes_allowed(config: &DaemonConfig) -> bool {
    let path = fault_path(config);
    with_latch(|latch| {
        import_fault(latch, path.as_deref());
        latch.writes_allowed_at(Instant::now())
    })
}

/// Observe daemon writes without sleeping. Storage failures are retried after the backoff;
/// other failures preserve the caller's existing error handling.
pub fn daemon_result<T>(result: io::Result<T>, config: &DaemonConfig) -> io::Result<Option<T>> {
    let path = fault_path(config);
    if observe_daemon_in(&LATCH, &result, path.as_deref()) {
        return Ok(None);
    }
    result.map(Some)
}

fn observe_daemon_in<T>(latch: &Mutex<Latch>, result: &io::Result<T>, path: Option<&Path>) -> bool {
    let Err(error) = result else {
        return false;
    };
    let Some(class) = classify_io(error) else {
        return false;
    };
    let record = {
        let mut latch = lock(latch);
        import_fault(&mut latch, path);
        latch.record_failure("daemon", class, &error.to_string(), unix_now())
    };
    persist_record(path, &record);
    true
}

/// 目前的故障紀錄（閂未觸發時為 `None`）。
pub fn current_record() -> Option<StorageFaultRecord> {
    with_latch(|latch| latch.fault.clone())
}

/// 閂觸發期間的 doctor `StorageFault`（DB 寫不了時這一項只出現在 health 與 daemon 的行程內清單）。
pub fn doctor_entry() -> Option<DoctorEntry> {
    current_record().map(|record| fault_doctor_entry(&record))
}

fn fault_doctor_entry(record: &StorageFaultRecord) -> DoctorEntry {
    DoctorEntry {
        kind: DoctorKind::StorageFault,
        claim: None,
        job: None,
        detail: format!(
            "{}：{}（連續 {} 次，自 {} 起）",
            record.errno_class, record.detail, record.consecutive_failures, record.first_unix
        ),
    }
}

/// 讀故障檔；不存在回 `Ok(None)`。
pub fn read_record(path: &Path) -> io::Result<Option<StorageFaultRecord>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// 依部署種類與執行目錄決定故障檔位置。
pub fn fault_path_for(
    deployment: DeploymentKind,
    run_dir: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if deployment == DeploymentKind::Container {
        return (deployment == DeploymentKind::Container)
            .then(|| PathBuf::from(STORAGE_FAULT_PATH));
    }
    let path = Path::new(run_dir?);
    path.is_absolute().then(|| path.join("storage-fault.json"))
}

/// 讀取本行程環境，決定本部署的故障檔位置。
pub fn fault_path(config: &DaemonConfig) -> Option<PathBuf> {
    fault_path_for(
        config.deployment,
        std::env::var_os("THALA_RUN_DIR").as_deref(),
    )
}

/// 將有效的 Local 執行目錄傳給 Core。
pub fn configure_core_run_dir(command: &mut std::process::Command, config: &DaemonConfig) {
    if config.deployment == DeploymentKind::Local {
        command.env_remove("THALA_RUN_DIR");
        if let Some(value) = std::env::var_os("THALA_RUN_DIR") {
            if fault_path_for(config.deployment, Some(&value)).is_some() {
                command.env("THALA_RUN_DIR", value);
            }
        }
    }
}

/// 寫入探測的目錄：state 區與 claim 區（runtime 目錄所在的 volume）。
pub fn probe_directories(config: &DaemonConfig) -> Vec<PathBuf> {
    vec![
        PathBuf::from(&config.paths.state_dir),
        PathBuf::from(&config.paths.runtime_root),
    ]
}

/// 一次寫入探測。失敗時回傳 `(儲存類別, 說明)`；類別為 `None` 表示失敗但不屬儲存類（例如目錄不存在、
/// SQLite busy），不計入連續成功也不觸發閂。
pub fn probe_storage(
    directories: &[PathBuf],
    connection: &Connection,
) -> Result<(), (Option<&'static str>, String)> {
    for directory in directories {
        probe_directory(directory).map_err(|error| {
            (
                classify_io(&error),
                format!("寫入探測失敗：{}：{error}", directory.display()),
            )
        })?;
    }
    probe_sqlite(connection).map_err(|error| {
        (
            classify_sqlite(&error),
            format!("SQLite 寫入探測失敗：{error}"),
        )
    })
}

fn probe_directory(directory: &Path) -> io::Result<()> {
    let path = directory.join(PROBE_FILE_NAME);
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        file.write_all(b"probe")?;
        file.sync_all()
    })();
    let removed = match fs::remove_file(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    };
    result.and(removed)
}

/// `BEGIN IMMEDIATE; ROLLBACK`：取得寫入鎖（會碰到 journal／WAL 的寫入）而不留下任何列。
fn probe_sqlite(connection: &Connection) -> rusqlite::Result<()> {
    let result = connection.execute_batch("BEGIN IMMEDIATE; ROLLBACK;");
    if result.is_err() && !connection.is_autocommit() {
        let _ = connection.execute_batch("ROLLBACK;");
    }
    result
}

/// 依探測結果更新閂（純邏輯＋故障檔）；回傳本次是否解除閂。
fn apply_probe_outcome(
    latch: &mut Latch,
    outcome: Result<(), (Option<&'static str>, String)>,
    writer: &str,
    fault_path: Option<&Path>,
    now_unix: u64,
) -> bool {
    match outcome {
        Ok(()) => {
            let cleared = latch.record_probe_success();
            if cleared {
                remove_record(fault_path);
            }
            cleared
        }
        Err((Some(class), detail)) => {
            let record = latch.record_failure(writer, class, &detail, now_unix);
            persist_record(fault_path, &record);
            false
        }
        Err((None, detail)) => {
            latch.probe_successes = 0;
            eprintln!("{now_unix} warn storage probe failed without a storage error: {detail}");
            false
        }
    }
}

fn persist_record(fault_path: Option<&Path>, record: &StorageFaultRecord) {
    let Some(path) = fault_path else {
        return;
    };
    if let Err(error) = crate::envelope_io::write_json_atomic(path, record) {
        eprintln!(
            "{} warn storage-fault file write failed: {error}",
            record.last_unix
        );
    }
}

fn remove_record(fault_path: Option<&Path>) {
    let Some(path) = fault_path else {
        return;
    };
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("warn storage-fault file removal failed: {error}"),
    }
}

/// daemon 主迴圈經 `schedule::tick` 以 daemon 的連線與設定呼叫：每 `storage_probe_secs` 做一次寫入探測
/// （state 區、claim 區各「建立暫存檔＋fsync＋刪除」，SQLite `BEGIN IMMEDIATE; ROLLBACK`）。探測錯誤只
/// 記錄，不向上傳。
pub fn probe_tick(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let path = fault_path(config);
    with_latch(|latch| import_fault(latch, path.as_deref()));
    let interval = Duration::from_secs(config.storage_probe_secs.max(1));
    let now = Instant::now();
    {
        let mut last = LAST_PROBE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|previous| now.duration_since(previous) < interval) {
            return Ok(());
        }
        *last = Some(now);
    }
    let outcome = probe_storage(&probe_directories(config), connection);
    let path = fault_path(config);
    with_latch(|latch| apply_probe_outcome(latch, outcome, "daemon", path.as_deref(), unix_now()));
    Ok(())
}

/// Core 端（`core_loop.rs` 檔尾子模組）：回報一次 tick 的結果。儲存類錯誤觸發或延長本行程的閂並寫
/// 故障檔，然後在這裡等到退避到期（1、2、4…上限 60 秒；`stop` 回真時提早返回），所以下一個 tick 不會
/// 立刻重試；成功的 tick 計入連續成功數，連續 2 次即解除閂。非儲存類錯誤不動作。
pub fn observe_tick(
    writer: &str,
    result: &io::Result<()>,
    fault_path: Option<&Path>,
    stop: &dyn Fn() -> bool,
) {
    observe_tick_in(
        &LATCH,
        writer,
        result,
        fault_path,
        stop,
        BACKOFF_POLL_INTERVAL,
    );
}

fn observe_tick_in(
    latch: &Mutex<Latch>,
    writer: &str,
    result: &io::Result<()>,
    fault_path: Option<&Path>,
    stop: &dyn Fn() -> bool,
    poll: Duration,
) {
    match result {
        Ok(()) => {
            if lock(latch).record_probe_success() {
                remove_record(fault_path);
            }
        }
        Err(error) => {
            let Some(class) = classify_io(error) else {
                return;
            };
            let record = lock(latch).record_failure(writer, class, &error.to_string(), unix_now());
            persist_record(fault_path, &record);
            // 以單調時鐘等滿這次的退避秒數，下一個 tick 才重試。
            let deadline =
                Instant::now() + Duration::from_secs(backoff_secs(record.consecutive_failures));
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() || stop() {
                    return;
                }
                std::thread::sleep(remaining.min(poll));
            }
        }
    }
}

/// 退避期間的停止檢查間隔。
const BACKOFF_POLL_INTERVAL: Duration = Duration::from_millis(50);

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s17f_5_storage_eio_erofs_pauses_launch_without_retry_storm_daemon() {
        // 規格的退避序列（獨立寫死，不引用 backoff_secs）：1、2、4、8、16、32，之後封頂 60 秒。
        const EXPECTED_BACKOFF_SECS: [u64; 12] = [1, 2, 4, 8, 16, 32, 60, 60, 60, 60, 60, 60];
        // 原測試的「daemon 不得睡眠」上限，逐次套用（不是累計）：任何一次處理阻塞 >= 200 毫秒
        // （例如每次 250 毫秒的等待，或睡過任一段退避）都會讓該次量測超過上限。
        const PER_CALL_LIMIT: Duration = Duration::from_millis(200);
        // 故障檔在容器內位於 tmpfs（`/run/thala`）；測試同樣放在 tmpfs，讓逐次量測只含處理本身，
        // 不含主機磁碟在負載下的 fsync 延遲。沒有 /dev/shm 的平台退回一般暫存目錄。
        let temporary = tempfile::Builder::new()
            .prefix("thala-s17f5-")
            .tempdir_in("/dev/shm")
            .or_else(|_| tempfile::tempdir())
            .unwrap();
        let path = temporary.path().join("storage-fault.json");
        let worker_path = path.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let details = ["disk I/O error", "attempt to write a readonly database"];
            // 階段一（純邏輯）：每次處理前後各取單調時刻，退避排程必須落在
            // [前 + 規格秒數, 後 + 規格秒數]，所以排程值與負載無關、且獨立於實作自己算的值。
            let latch = Mutex::new(Latch::new());
            let mut steps = Vec::new();
            for index in 0..EXPECTED_BACKOFF_SECS.len() {
                let failed = Err::<(), _>(io::Error::other(details[index / 6]));
                let before = Instant::now();
                assert!(observe_daemon_in(&latch, &failed, None));
                let after = Instant::now();
                let retry_at = lock(&latch)
                    .retry_at
                    .expect("storage fault schedules backoff");
                steps.push((before, after, retry_at));
            }
            // 階段二：同一序列帶故障檔（持久化路徑），同樣逐次量測處理耗時。
            let persisted = Mutex::new(Latch::new());
            let mut persisted_elapsed = Vec::new();
            for index in 0..EXPECTED_BACKOFF_SECS.len() {
                let failed = Err::<(), _>(io::Error::other(details[index / 6]));
                let before = Instant::now();
                assert!(observe_daemon_in(&persisted, &failed, Some(&worker_path)));
                persisted_elapsed.push(before.elapsed());
            }
            done_tx.send((steps, persisted_elapsed, persisted)).unwrap();
        });
        // 看門狗只防失控：若 daemon 真的睡過退避（序列總計 423 秒）就會在這裡逾時；
        // 不阻塞的判定在下方逐次比較，看門狗不參與。
        let (steps, persisted_elapsed, persisted) = done_rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|error| {
                panic!(
                    "daemon slept through storage backoff: {error}; fault={:?}",
                    read_record(&path)
                );
            });
        worker.join().unwrap();
        for (index, (before, after, retry_at)) in steps.iter().enumerate() {
            let backoff = Duration::from_secs(EXPECTED_BACKOFF_SECS[index]);
            let elapsed = after.saturating_duration_since(*before);
            assert!(
                elapsed < PER_CALL_LIMIT,
                "daemon must not sleep: failure {} blocked {elapsed:?}",
                index + 1
            );
            assert!(
                *retry_at >= *before + backoff,
                "failure {} backs off less than {backoff:?}",
                index + 1
            );
            assert!(
                *retry_at <= *after + backoff,
                "failure {} backs off more than {backoff:?}",
                index + 1
            );
        }
        // 持久化路徑要寫故障檔並 fsync：Windows 沒有 /dev/shm，只能落在 runner 實體磁碟，
        // 單次可達數百毫秒。最短退避是 1 秒，所以上限取 900 毫秒仍能分辨「睡過退避」。
        const PERSISTED_CALL_LIMIT: Duration = Duration::from_millis(900);
        for (index, elapsed) in persisted_elapsed.iter().enumerate() {
            assert!(
                *elapsed < PERSISTED_CALL_LIMIT,
                "daemon must not sleep: persisted failure {} blocked {elapsed:?}",
                index + 1
            );
        }
        // 原測試語意：首次故障後 writes 在第 1 秒前不放行，且兩秒內必定放行（首次退避 <= 2 秒）。
        let (first_before, first_after, first_retry) = steps[0];
        let mut first = Latch::new();
        first.retry_at = Some(first_retry);
        assert!(!first.writes_allowed_at(first_before));
        assert!(first.writes_allowed_at(first_after + Duration::from_secs(2)));
        let state = lock(&persisted);
        assert!(state.tripped());
        drop(state);
        let record = read_record(&path).unwrap().unwrap();
        assert_eq!(record.writer, "daemon");
        assert_eq!(record.consecutive_failures, 12);
    }

    #[test]
    fn s17f_5_storage_fault_core_file_blocks_daemon_until_two_probes() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("storage-fault.json");
        let mut core = Latch::new();
        let record = core.record_failure("core", "sqlite_full", "harvest", 100);
        persist_record(Some(&path), &record);
        let mut daemon = Latch::new();
        import_fault(&mut daemon, Some(&path));
        assert!(
            daemon.tripped(),
            "daemon must notice Core's fault before launch"
        );
        assert!(!apply_probe_outcome(
            &mut daemon,
            Ok(()),
            "daemon",
            Some(&path),
            130
        ));
        import_fault(&mut daemon, Some(&path));
        assert!(apply_probe_outcome(
            &mut daemon,
            Ok(()),
            "daemon",
            Some(&path),
            160
        ));
        assert!(!daemon.tripped());
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn s17f_5_storage_fault_classifies_eio_erofs_enospc_and_sqlite_codes() {
        for (code, class) in [
            (libc::EIO, "eio"),
            (libc::EROFS, "erofs"),
            (libc::ENOSPC, "enospc"),
        ] {
            assert_eq!(
                classify_io(&io::Error::from_raw_os_error(code)),
                Some(class)
            );
            // daemon 與 Core 的 store_error 只保留 Display；仍須認得。
            let erased = io::Error::other(io::Error::from_raw_os_error(code).to_string());
            assert_eq!(classify_io(&erased), Some(class));
        }
        assert_eq!(
            classify_io(&io::Error::from_raw_os_error(libc::EACCES)),
            None,
            "permission errors are not storage faults"
        );
        assert_eq!(classify_io(&io::Error::other("busy")), None);
    }

    #[test]
    fn s17f_5_storage_fault_classifies_sqlite_failures_through_store_and_display() {
        for (code, message, class) in [
            (
                rusqlite::ffi::SQLITE_IOERR_WRITE,
                "disk I/O error",
                "sqlite_ioerr",
            ),
            (
                rusqlite::ffi::SQLITE_READONLY,
                "attempt to write a readonly database",
                "sqlite_readonly",
            ),
            (
                rusqlite::ffi::SQLITE_FULL,
                "database or disk is full",
                "sqlite_full",
            ),
        ] {
            // SQLite 呼叫回傳的錯誤帶 sqlite3_errmsg；自行建構者沒有訊息。兩種都要認得。
            for text in [Some(message.to_owned()), None] {
                let sqlite =
                    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), text.clone());
                assert_eq!(classify_sqlite(&sqlite), Some(class));
                let erased = io::Error::other(StoreError::Sqlite(sqlite).to_string());
                assert_eq!(
                    classify_io(&erased),
                    Some(class),
                    "Display-erased {class} with message {text:?}"
                );
            }
        }
        let busy = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        );
        assert_eq!(classify_sqlite(&busy), None);
        assert_eq!(classify_store(&StoreError::IntakeClosed), None);
    }

    #[test]
    fn s17f_5_storage_fault_backoff_bounds_retries_to_seven_within_sixty_seconds() {
        assert_eq!(
            (1..=8).map(backoff_secs).collect::<Vec<_>>(),
            vec![1, 2, 4, 8, 16, 32, 60, 60]
        );
        // The Core retries only after each backoff: the first attempt plus every retry that starts
        // within the 60-second fault window.
        let mut latch = Latch::default();
        let mut now = 0_u64;
        let mut attempts = 0;
        while now < 60 {
            attempts += 1;
            let record = latch.record_failure("core", "eio", "harvest", now);
            now += backoff_secs(record.consecutive_failures);
        }
        assert!(
            attempts <= 7,
            "{attempts} attempts within 60 seconds is a retry storm"
        );
        assert_eq!(latch.fault.unwrap().consecutive_failures, attempts);
    }

    #[test]
    fn s17f_5_storage_fault_latch_stops_launch_until_two_consecutive_probe_successes() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("storage-fault.json");
        let mut latch = Latch::default();

        assert!(!apply_probe_outcome(
            &mut latch,
            Err((Some("erofs"), "寫入探測失敗".into())),
            "daemon",
            Some(&path),
            100,
        ));
        assert!(latch.tripped(), "the latch stops launch");
        let written = read_record(&path).unwrap().expect("fault file exists");
        assert_eq!(written.errno_class, "erofs");
        assert_eq!(written.writer, "daemon");
        assert_eq!(written.first_unix, 100);

        // One success, then a failure: the success streak restarts.
        assert!(!apply_probe_outcome(
            &mut latch,
            Ok(()),
            "daemon",
            Some(&path),
            130
        ));
        assert!(!apply_probe_outcome(
            &mut latch,
            Err((Some("eio"), "寫入探測失敗".into())),
            "daemon",
            Some(&path),
            160,
        ));
        let updated = read_record(&path).unwrap().unwrap();
        assert_eq!(updated.first_unix, 100);
        assert_eq!(updated.last_unix, 160);
        assert_eq!(updated.consecutive_failures, 2);

        // A non-storage probe failure neither trips further nor counts as success.
        assert!(!apply_probe_outcome(
            &mut latch,
            Err((None, "busy".into())),
            "daemon",
            Some(&path),
            170,
        ));
        assert!(!apply_probe_outcome(
            &mut latch,
            Ok(()),
            "daemon",
            Some(&path),
            190
        ));
        assert!(latch.tripped(), "one success is not enough");
        assert!(apply_probe_outcome(
            &mut latch,
            Ok(()),
            "daemon",
            Some(&path),
            220
        ));
        assert!(!latch.tripped());
        assert!(read_record(&path).unwrap().is_none(), "fault file removed");
    }

    #[cfg(unix)]
    #[test]
    fn s17f_5_core_tick_storage_error_backs_off_before_the_next_tick() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("storage-fault.json");
        let latch = Mutex::new(Latch::new());
        let never = || false;

        // A non-storage tick error leaves the latch alone and returns at once.
        observe_tick_in(
            &latch,
            "core",
            &Err(io::Error::other("claim facts unavailable")),
            Some(&path),
            &never,
            Duration::from_millis(5),
        );
        assert!(!lock(&latch).tripped());
        assert!(!path.exists());

        // A storage error (here only its Display survives, as in core_loop's store_error) trips the
        // latch, writes the fault file, and holds the Core loop until the 1-second backoff expires.
        let started = Instant::now();
        let erased = io::Error::other(io::Error::from_raw_os_error(libc::EROFS).to_string());
        observe_tick_in(
            &latch,
            "core",
            &Err(erased),
            Some(&path),
            &never,
            Duration::from_millis(5),
        );
        assert!(
            started.elapsed() >= Duration::from_millis(900),
            "the next tick waits for the backoff instead of retrying at once"
        );
        let record = read_record(&path)
            .unwrap()
            .expect("fault file written by the Core");
        assert_eq!(
            (record.writer.as_str(), record.errno_class.as_str()),
            ("core", "erofs")
        );
        assert!(lock(&latch).tripped());

        // A stop request ends the wait early. D-46: the oracle is the stop check itself, counted
        // rather than timed: a wait that honours the request consults it exactly once and returns.
        // A wait that ignores it never consults it (0), and one that consults but keeps sleeping
        // consults it every 5 ms poll until the backoff expires (hundreds). The wall-clock bound
        // left below is derived from this failure's backoff, the spec's second step of 2 s: only
        // a wait that consulted the request once and then slept the backoff anyway needs it. The
        // fault-file write before the wait (with fsync) is not part of either oracle.
        let started = Instant::now();
        let stop_checks = std::cell::Cell::new(0_u32);
        let stop = || {
            stop_checks.set(stop_checks.get() + 1);
            true
        };
        observe_tick_in(
            &latch,
            "core",
            &Err(io::Error::from_raw_os_error(libc::EIO)),
            Some(&path),
            &stop,
            Duration::from_millis(5),
        );
        let elapsed = started.elapsed();
        assert_eq!(
            stop_checks.get(),
            1,
            "the stop request must be consulted once and end the backoff wait"
        );
        let second_backoff = Duration::from_secs(2);
        assert!(
            elapsed < second_backoff,
            "a stopped wait must not sleep the {second_backoff:?} backoff: {elapsed:?}"
        );
        assert_eq!(read_record(&path).unwrap().unwrap().consecutive_failures, 2);

        // Two successful ticks in a row clear the latch and remove the fault file.
        observe_tick_in(
            &latch,
            "core",
            &Ok(()),
            Some(&path),
            &never,
            Duration::from_millis(5),
        );
        assert!(lock(&latch).tripped());
        observe_tick_in(
            &latch,
            "core",
            &Ok(()),
            Some(&path),
            &never,
            Duration::from_millis(5),
        );
        assert!(!lock(&latch).tripped());
        assert!(!path.exists());
    }

    #[test]
    fn s17f_5_storage_probe_writes_fsyncs_and_removes_probe_files() {
        let temporary = tempfile::tempdir().unwrap();
        let state = temporary.path().join("state");
        let claim = temporary.path().join("claim");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&claim).unwrap();
        let database = thala_store::connection::open_path(&state.join("state.db")).unwrap();

        probe_storage(&[state.clone(), claim.clone()], &database).expect("healthy storage");
        assert!(
            database.is_autocommit(),
            "the SQLite probe leaves no open transaction"
        );
        assert!(!state.join(PROBE_FILE_NAME).exists());
        assert!(!claim.join(PROBE_FILE_NAME).exists());

        let missing = temporary.path().join("missing");
        let (class, detail) = probe_storage(&[missing], &database).unwrap_err();
        assert_eq!(class, None, "a missing directory is not a storage fault");
        assert!(detail.contains("寫入探測失敗"));
    }

    #[test]
    fn s17f_5_storage_fault_doctor_entry_names_class() {
        let record = StorageFaultRecord {
            first_unix: 1,
            last_unix: 2,
            writer: "core".into(),
            errno_class: "sqlite_full".into(),
            detail: "harvest".into(),
            consecutive_failures: 3,
        };
        let entry = fault_doctor_entry(&record);
        assert_eq!(entry.kind, DoctorKind::StorageFault);
        assert!(entry.detail.starts_with("sqlite_full"));
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["writer"], "core");
        assert!(
            serde_json::from_value::<StorageFaultRecord>(serde_json::json!({
                "first_unix": 1, "last_unix": 1, "writer": "daemon", "errno_class": "eio",
                "detail": "x", "consecutive_failures": 1, "extra": true
            }))
            .is_err()
        );
    }
}
