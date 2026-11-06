//! WP14-28：daemon 端代理監管（規格 §10.6 第 1、2(a)、4 點；F-JPX5、F-JPX7 的 daemon 半邊）。
//!
//! 以降權後的 `thala-judgment-proxy` 子程序運行；讀其 stdout 每行 JSON，驗證後經 store API 寫入
//! `judgment_proxy_events`；任何拒絕與格式不合都記 doctor；子程序退出即記 doctor 並依 1、2、4…上限 60
//! 秒退避重啟。代理不可用時 [`ProxyHandle::proxy_ok`] 為 false，worker 因此延後，絕不直連。

use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use thala_domain::judgment_provider::JudgmentProxyEventRecord;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_store::connection::{StoreConnectionReceipt, StoreError};

use super::proxy::listener_owned_by;

const POLL: Duration = Duration::from_millis(20);
/// 退避上限（§10.6 第 1 點）。
const MAX_BACKOFF_SECS: u64 = 60;
/// 連續存活達此時間才視為健康並把退避歸零。
const HEALTHY_RUN: Duration = Duration::from_secs(60);

/// 每個事件寫入時開啟一次；失敗只影響該列（記 doctor），不影響監管。
type ConnFactory = Arc<dyn Fn() -> Result<StoreConnectionReceipt, StoreError> + Send + Sync>;
type DoctorSink = Arc<dyn Fn(DoctorEntry) + Send + Sync>;
type Slot = Arc<Mutex<Option<Child>>>;

struct Spec {
    binary: PathBuf,
    port: u16,
    judgment_uid: u32,
    proxy_uid: u32,
    max_conn_secs: u64,
    conn_factory: ConnFactory,
    doctor: DoctorSink,
}

/// 監管程序的控制柄。`proxy_ok` 只讀，不改變監管狀態。
pub(crate) struct ProxyHandle {
    slot: Slot,
    port: u16,
    proxy_uid: u32,
    thread: Option<JoinHandle<()>>,
}

impl ProxyHandle {
    /// 監管程序存活，且當下 `/proc/net/tcp` 顯示 `127.0.0.1:port` 的唯一 LISTEN 列 uid＝`proxy_uid`
    /// （WP14-12 的 `ProxyUnavailable` 來源；每次 curl 前都要呼叫）。
    pub(crate) fn proxy_ok(&self) -> bool {
        let alive = match lock(&self.slot).as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        alive
            && std::fs::read_to_string("/proc/net/tcp")
                .map(|text| listener_owned_by(&text, self.port, self.proxy_uid))
                .unwrap_or(false)
    }

    /// 測試用：殺掉目前的代理子程序，監管應記 doctor 並退避重啟。
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    pub(crate) fn kill_proxy_for_test(&self) {
        if let Some(child) = lock(&self.slot).as_mut() {
            let _ = child.kill();
        }
    }

    /// 等待監管執行緒結束。呼叫前必須已設定 stop 旗標，否則會一直等待。
    pub(crate) fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// 啟動監管執行緒。binary 缺失、啟動失敗或退出都只會記 doctor 並退避，回傳仍為 `Ok`（代理維持不可用）。
/// 設定 `stop` 後監管會殺掉子程序並結束。
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_proxy_supervisor(
    binary_path: &Path,
    port: u16,
    judgment_uid: u32,
    proxy_uid: u32,
    max_conn_secs: u64,
    conn_factory: ConnFactory,
    doctor_sink: DoctorSink,
    stop: Arc<AtomicBool>,
) -> io::Result<ProxyHandle> {
    let spec = Spec {
        binary: binary_path.to_path_buf(),
        port,
        judgment_uid,
        proxy_uid,
        max_conn_secs,
        conn_factory,
        doctor: doctor_sink,
    };
    let slot: Slot = Arc::new(Mutex::new(None));
    let thread = {
        let slot = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("judgment-proxy-supervisor".to_owned())
            .spawn(move || run(&spec, &slot, &stop))?
    };
    Ok(ProxyHandle {
        slot,
        port,
        proxy_uid,
        thread: Some(thread),
    })
}

fn run(spec: &Spec, slot: &Slot, stop: &AtomicBool) {
    let mut failures: u32 = 0;
    while !stop.load(Ordering::SeqCst) {
        let started = Instant::now();
        match spawn_child(spec) {
            Err(error) => {
                emit_doctor(
                    spec,
                    DoctorKind::JudgmentProxyRefused,
                    format!("判斷提供者代理無法啟動（{:?}）", error.kind()),
                );
            }
            Ok(mut child) => {
                let reader = child.stdout.take().map(|out| spawn_reader(out, spec));
                *lock(slot) = Some(child);
                let exit = wait_for_exit(slot, stop);
                if let Some(reader) = reader {
                    let _ = reader.join();
                }
                if let Some(status) = exit {
                    emit_doctor(
                        spec,
                        DoctorKind::JudgmentProxyRefused,
                        format!("判斷提供者代理退出（{}）", exit_label(status)),
                    );
                }
                if started.elapsed() >= HEALTHY_RUN {
                    failures = 0;
                }
            }
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        sleep_unless_stopped(backoff_delay(failures), stop);
        failures = failures.saturating_add(1);
    }
    if let Some(mut child) = lock(slot).take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// 退避序列 1、2、4…上限 60 秒。
fn backoff_delay(failures: u32) -> Duration {
    let secs = 1_u64
        .checked_shl(failures.min(6))
        .unwrap_or(MAX_BACKOFF_SECS)
        .min(MAX_BACKOFF_SECS);
    Duration::from_secs(secs)
}

fn spawn_child(spec: &Spec) -> io::Result<Child> {
    let mut command = Command::new(&spec.binary);
    command
        .arg("--port")
        .arg(spec.port.to_string())
        .arg("--allowed-uid")
        .arg(spec.judgment_uid.to_string())
        .arg("--self-uid")
        .arg(spec.proxy_uid.to_string())
        .arg("--max-conn-secs")
        .arg(spec.max_conn_secs.to_string())
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // 以既有降權 helper 切到服務 UID；非 root（測試）時沿用本程序 UID，由代理自檢決定是否可用。
    #[cfg(unix)]
    if crate::platform::unix::is_root() {
        crate::platform::unix::apply_container_job_credentials(
            &mut command,
            spec.proxy_uid,
            spec.proxy_uid,
        );
    }
    command.spawn()
}

/// 等待子程序退出。回傳 `Some(status)` 表示非預期退出；`stop` 導致的終止回傳 `None`。
fn wait_for_exit(slot: &Slot, stop: &AtomicBool) -> Option<ExitStatus> {
    loop {
        let stopping = stop.load(Ordering::SeqCst);
        let mut guard = lock(slot);
        let child = guard.as_mut()?;
        if stopping {
            let _ = child.kill();
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                guard.take();
                return (!stopping).then_some(status);
            }
            Ok(None) => {}
            Err(_) => {
                guard.take();
                return None;
            }
        }
        drop(guard);
        std::thread::sleep(POLL);
    }
}

fn spawn_reader(out: ChildStdout, spec: &Spec) -> JoinHandle<()> {
    let conn_factory = Arc::clone(&spec.conn_factory);
    let doctor = Arc::clone(&spec.doctor);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(out);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                // 讀取失敗或 EOF：子程序已結束。
                Ok(0) | Err(_) => break,
                Ok(_) => handle_line(&line, &conn_factory, &doctor),
            }
        }
    })
}

/// 單行事件：格式不合 → `ProbeResultRejected`；拒絕 → `JudgmentProxyRefused`；寫入失敗 → `ShadowWriteFailed`。
/// doctor 訊息不含事件內容（target 等），避免把外部輸入原樣擴散。
fn handle_line(bytes: &[u8], conn_factory: &ConnFactory, doctor: &DoctorSink) {
    let parsed = std::str::from_utf8(bytes)
        .map_err(|_| "非 UTF-8".to_owned())
        .and_then(|text| parse_event_line(text.trim_end()));
    let event = match parsed {
        Ok(event) => event,
        Err(reason) => {
            doctor(doctor_entry(
                DoctorKind::ProbeResultRejected,
                format!("判斷提供者代理事件不合格式（{reason}）"),
            ));
            return;
        }
    };
    if let Some(refusal) = &event.refusal {
        doctor(doctor_entry(
            DoctorKind::JudgmentProxyRefused,
            format!("判斷提供者代理拒絕連線（{refusal:?}）"),
        ));
    }
    let written = conn_factory().map_err(|_| ()).and_then(|conn| {
        thala_store::write::record_judgment_proxy_event(&conn, &event).map_err(|_| ())
    });
    if written.is_err() {
        doctor(doctor_entry(
            DoctorKind::ShadowWriteFailed,
            "判斷提供者代理事件寫入失敗".to_owned(),
        ));
    }
}

/// 代理 stdout 的一行不含 `event_id`／`recorded_seq`（由 store 分配）；帶了就是格式不合。
pub(crate) fn parse_event_line(line: &str) -> Result<JudgmentProxyEventRecord, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(line).map_err(|_| "JSON 無法解析".to_owned())?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| "不是 JSON 物件".to_owned())?;
    if object.contains_key("event_id") || object.contains_key("recorded_seq") {
        return Err("代理不得自行帶 event_id 或 recorded_seq".to_owned());
    }
    object.insert("event_id".to_owned(), serde_json::Value::from(""));
    object.insert("recorded_seq".to_owned(), serde_json::Value::from(0_u64));
    serde_json::from_value(value).map_err(|_| "欄位不符 schema".to_owned())
}

fn emit_doctor(spec: &Spec, kind: DoctorKind, detail: String) {
    (spec.doctor)(doctor_entry(kind, detail));
}

fn doctor_entry(kind: DoctorKind, detail: String) -> DoctorEntry {
    DoctorEntry {
        kind,
        claim: None,
        job: None,
        detail,
    }
}

fn exit_label(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("退出碼 {code}"),
        None => "被訊號終止".to_owned(),
    }
}

fn sleep_unless_stopped(total: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + total;
    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep(POLL.min(deadline - now));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 測試用包裝：以暫存資料庫與 doctor 收集器啟動真實監管，停止時設定旗標並等待執行緒結束。
#[cfg(feature = "test-support")]
pub struct ProxySupervisorReceipt {
    handle: ProxyHandle,
    stop: Arc<AtomicBool>,
}

#[cfg(feature = "test-support")]
pub fn spawn_proxy_supervisor_for_test(
    binary_path: &Path,
    port: u16,
    judgment_uid: u32,
    proxy_uid: u32,
    database: &Path,
    doctors: Arc<Mutex<Vec<DoctorEntry>>>,
) -> io::Result<ProxySupervisorReceipt> {
    let database = database.to_path_buf();
    let conn_factory: ConnFactory = Arc::new(move || {
        thala_store::connection::open_checked(&database, &crate::cli::current_schema_range(), true)
    });
    let doctor: DoctorSink = Arc::new(move |entry| lock(&doctors).push(entry));
    let stop = Arc::new(AtomicBool::new(false));
    let handle = spawn_proxy_supervisor(
        binary_path,
        port,
        judgment_uid,
        proxy_uid,
        10,
        conn_factory,
        doctor,
        Arc::clone(&stop),
    )?;
    Ok(ProxySupervisorReceipt { handle, stop })
}

#[cfg(feature = "test-support")]
impl ProxySupervisorReceipt {
    pub fn proxy_ok(&self) -> bool {
        self.handle.proxy_ok()
    }

    pub fn kill_proxy_for_test(&self) {
        self.handle.kill_proxy_for_test();
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{backoff_delay, parse_event_line};

    #[test]
    fn m5_wp14_supervisor_backoff_sequence_is_capped() {
        let secs: Vec<u64> = (0..9).map(|n| backoff_delay(n).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(backoff_delay(u32::MAX), Duration::from_secs(60));
    }

    #[test]
    fn m5_wp14_supervisor_event_line_schema_gate() {
        let valid = r#"{"peer_addr":"127.0.0.1:43210","peer_uid":23013,"target":"evil.example:443","refusal":"host_not_allowed","upstream_local_addr":null,"upstream_remote_addr":null,"opened_unix_ms":1,"closed_unix_ms":2,"bytes_up":0,"bytes_down":0}"#;
        let event = parse_event_line(valid).expect("valid line");
        assert!(event.event_id.is_empty());
        assert_eq!(event.recorded_seq.0, 0);
        assert!(parse_event_line("not json").is_err());
        assert!(parse_event_line(&valid.replace('{', r#"{"event_id":"x","#)).is_err());
        assert!(parse_event_line(&valid.replace('{', r#"{"unknown":1,"#)).is_err());
    }
}
