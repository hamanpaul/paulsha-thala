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
    retry_at_unix: u64,
}

impl Latch {
    const fn new() -> Self {
        Self {
            fault: None,
            probe_successes: 0,
            retry_at_unix: 0,
        }
    }

    fn tripped(&self) -> bool {
        self.fault.is_some()
    }

    /// 記一次儲存類失敗：觸發或延長閂、重算退避、歸零連續探測成功數。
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
        self.retry_at_unix = now_unix.saturating_add(backoff_secs(record.consecutive_failures));
        self.probe_successes = 0;
        self.fault = Some(record.clone());
        record
    }

    /// 閂未觸發時恆可執行；觸發後只在退避到期時可重試一次。
    fn retry_due(&self, now_unix: u64) -> bool {
        !self.tripped() || now_unix >= self.retry_at_unix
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

fn with_latch<T>(action: impl FnOnce(&mut Latch) -> T) -> T {
    let mut latch = LATCH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    action(&mut latch)
}

/// 本行程的閂是否允許 launch（閂觸發期間一律停止新 launch）。
pub fn launch_allowed() -> bool {
    with_latch(|latch| !latch.tripped())
}

/// 收取、派工與狀態寫入此刻是否可以執行（閂觸發期間依退避排程）。
pub fn retry_due(now_unix: u64) -> bool {
    with_latch(|latch| latch.retry_due(now_unix))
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

/// 回報一次寫入失敗。錯誤屬儲存類時觸發或延長閂並寫故障檔，回傳 `true`；否則不動作、回傳 `false`。
pub fn report_failure(
    writer: &str,
    error: &io::Error,
    fault_path: Option<&Path>,
    now_unix: u64,
) -> bool {
    let Some(class) = classify_io(error) else {
        return false;
    };
    let record =
        with_latch(|latch| latch.record_failure(writer, class, &error.to_string(), now_unix));
    persist_record(fault_path, &record);
    true
}

/// 回報一次成功的重試或探測；連續成功達門檻時解除閂並刪除故障檔，回傳是否解除。
pub fn report_success(fault_path: Option<&Path>) -> bool {
    let cleared = with_latch(Latch::record_probe_success);
    if cleared {
        remove_record(fault_path);
    }
    cleared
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

/// 本部署的故障檔路徑：容器模式為 `/run/thala/storage-fault.json`；Local 部署沒有 `/run/thala`
/// tmpfs，只用行程內閂。
pub fn fault_path(config: &DaemonConfig) -> Option<PathBuf> {
    (config.deployment == DeploymentKind::Container).then(|| PathBuf::from(STORAGE_FAULT_PATH))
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
    state_db: &Path,
) -> Result<(), (Option<&'static str>, String)> {
    for directory in directories {
        probe_directory(directory).map_err(|error| {
            (
                classify_io(&error),
                format!("寫入探測失敗：{}：{error}", directory.display()),
            )
        })?;
    }
    probe_sqlite(state_db).map_err(|error| {
        (
            classify_store(&error),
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

fn probe_sqlite(state_db: &Path) -> Result<(), StoreError> {
    let connection =
        thala_store::connection::open_checked(state_db, &crate::cli::current_schema_range(), true)?;
    connection.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")?;
    Ok(())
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

/// 主迴圈經 `schedule::tick` 呼叫（WP0b 凍結的無參數掛點）。使用 `disk::install` 安裝的設定；
/// 未安裝時不動作。
pub fn probe_tick() -> io::Result<()> {
    match crate::disk::installed_config() {
        Some(config) => probe_tick_with(config),
        None => Ok(()),
    }
}

/// 以明確設定執行一次到期的寫入探測（每 `storage_probe_secs` 一次）。探測錯誤只記錄，不向上傳。
pub fn probe_tick_with(config: &DaemonConfig) -> io::Result<()> {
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
    let outcome = probe_storage(
        &probe_directories(config),
        Path::new(&config.paths.state_db),
    );
    let path = fault_path(config);
    with_latch(|latch| apply_probe_outcome(latch, outcome, "daemon", path.as_deref(), unix_now()));
    Ok(())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut latch = Latch::default();
        let start = 1_000;
        latch.record_failure("daemon", "eio", "harvest", start);
        let mut attempts = 1;
        for now in start..start + 60 {
            if latch.retry_due(now) {
                attempts += 1;
                latch.record_failure("daemon", "eio", "harvest retry", now);
            }
        }
        assert!(
            attempts <= 7,
            "{attempts} attempts within 60 seconds is a retry storm"
        );
        assert!(!latch.retry_due(start + 1), "no per-tick retries");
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
        assert!(latch.retry_due(220));
        assert!(read_record(&path).unwrap().is_none(), "fault file removed");
    }

    #[test]
    fn s17f_5_storage_probe_writes_fsyncs_and_removes_probe_files() {
        let temporary = tempfile::tempdir().unwrap();
        let state = temporary.path().join("state");
        let claim = temporary.path().join("claim");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&claim).unwrap();
        let database = state.join("state.db");
        drop(thala_store::connection::open_path(&database).unwrap());

        probe_storage(&[state.clone(), claim.clone()], &database).expect("healthy storage");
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
