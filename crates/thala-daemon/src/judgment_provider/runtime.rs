//! WP14-29：daemon 內 shadow worker、judgment 代理與金鑰物化的啟停（編排者 WP14-0 裁決 1、2、9）。
//!
//! 全放 root daemon：`core_loop` 的 lifecycle 掛點維持空函式。daemon 主迴圈只持有 [`JudgmentRuntimeReceipt`]：
//! 啟動順序＝`build_provider_table` → 有已註冊 provider 才先啟動代理監管 → spawn worker；
//! 專用執行緒每 `credential_poll_secs` 物化金鑰，並在凍結價格表改變時重啟 worker。
//! 主迴圈只讀 doctor 快照，不會被 worker 的呼叫阻塞。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use thala_domain::digest::Digest;
use thala_domain::measurement::{PriceRecord, PriceTableRecord};
use thala_domain::projection::{DoctorEntry, DoctorKind};

use super::jev::{body_dir_for, body_dir_ok, ensure_body_dir};
use super::key::{credential_ok, materialize_judgment_key};
use super::supervisor::{spawn_proxy_supervisor, ProxyHandle};
use super::worker::{spawn_shadow_worker, WorkerEnv};
use super::{build_provider_table, SecretScanContext};
use crate::config::DaemonConfig;

/// 代理單一連線上限秒數：略大於 provider `timeout_ms` 上限（60 秒）。
const PROXY_MAX_CONN_SECS: u64 = 70;
/// 代理二進位檔名；daemon 以自身所在目錄解析（bin 負責讀 `current_exe`）。
pub const PROXY_BINARY: &str = "thala-judgment-proxy";
/// 代理事件 doctor 只保留最近這麼多筆（內容相同者合併），避免無限成長。
const MAX_PROXY_DOCTORS: usize = 16;
const SLICE: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Shared {
    scan: Option<Arc<Mutex<SecretScanContext>>>,
    scan_config: Option<DaemonConfig>,
    startup: Vec<DoctorEntry>,
    worker: Vec<DoctorEntry>,
    proxy: Vec<DoctorEntry>,
    runtime: Vec<DoctorEntry>,
}

/// daemon 持有的控制柄；`shutdown` 設 stop、join worker、終止代理。
pub struct JudgmentRuntimeReceipt {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    worker_alive: Arc<AtomicBool>,
    proxy_started: bool,
    proxy_stop: Arc<AtomicBool>,
    proxy: Option<Arc<ProxyHandle>>,
    thread: Option<JoinHandle<()>>,
}

impl JudgmentRuntimeReceipt {
    /// 啟動代理監管（僅限已註冊 provider）與維運執行緒。非 unix：hardening 與 provider 全不啟用。
    pub fn start(
        config: &DaemonConfig,
        environment: &BTreeMap<String, String>,
        proxy_binary: &Path,
    ) -> io::Result<Self> {
        let mut config = config.clone();
        if !cfg!(unix) {
            config.judgment_providers.clear();
        }
        let table = build_provider_table(&config);
        let registered = !table.ports.is_empty();
        let mut startup = table.doctor_entries();
        if !registered && startup.is_empty() {
            // 沒有任何可用 provider：不啟動代理、不物化金鑰，並讓 doctor 說明判斷服務停用及原因。
            startup.push(runtime_doctor(
                "判斷服務停用：未設定任何 judgment provider，不啟動代理、不物化金鑰".to_owned(),
            ));
        }
        let shared = Arc::new(Mutex::new(Shared {
            startup,
            ..Shared::default()
        }));
        drop(table);

        let proxy_stop = Arc::new(AtomicBool::new(false));
        let proxy = if registered {
            Some(Arc::new(start_proxy(
                &config,
                proxy_binary,
                &shared,
                &proxy_stop,
            )?))
        } else {
            None
        };

        let stop = Arc::new(AtomicBool::new(false));
        let worker_alive = Arc::new(AtomicBool::new(false));
        let thread = {
            let context = Maintenance {
                config,
                environment: environment.clone(),
                stop: Arc::clone(&stop),
                shared: Arc::clone(&shared),
                worker_alive: Arc::clone(&worker_alive),
                proxy: proxy.clone(),
                registered,
            };
            std::thread::Builder::new()
                .name("judgment-runtime".to_owned())
                .spawn(move || context.run())?
        };
        Ok(Self {
            stop,
            shared,
            worker_alive,
            proxy_started: proxy.is_some(),
            proxy_stop,
            proxy,
            thread: Some(thread),
        })
    }

    /// 清單異動也可能新增 forge 的憑證檔名。更新外送掃描，不中斷進行中的判斷。
    pub fn reload_repos(&self, config: &DaemonConfig, environment: &BTreeMap<String, String>) {
        let context = SecretScanContext::for_config(config, environment);
        let mut shared = lock(&self.shared);
        if let Some(scan) = &shared.scan {
            *lock(scan) = context;
        }
        shared.scan_config = Some(config.clone());
    }

    /// 是否啟動了代理監管（無已註冊 provider → false）。
    pub fn proxy_started(&self) -> bool {
        self.proxy_started
    }

    /// shadow worker 執行緒目前是否在運作。
    pub fn worker_running(&self) -> bool {
        self.worker_alive.load(Ordering::Acquire)
    }

    /// 目前 doctor 快照（未註冊列、worker、代理、金鑰物化）；每輪由 daemon 併入既有 doctor 檔。
    pub fn doctor_entries(&self) -> Vec<DoctorEntry> {
        let shared = lock(&self.shared);
        shared
            .startup
            .iter()
            .chain(&shared.runtime)
            .chain(&shared.worker)
            .chain(&shared.proxy)
            .cloned()
            .collect()
    }

    /// 設 stop、等 worker 結束、終止代理。
    pub fn shutdown(mut self) {
        self.stop_all();
    }

    /// 可重入：daemon 因錯誤提前返回時由 `Drop` 補做，避免代理子程序成為孤兒。
    fn stop_all(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.proxy_stop.store(true, Ordering::SeqCst);
        if let Some(proxy) = self.proxy.take() {
            if let Ok(mut handle) = Arc::try_unwrap(proxy) {
                handle.join();
            }
        }
    }
}

impl Drop for JudgmentRuntimeReceipt {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn start_proxy(
    config: &DaemonConfig,
    binary: &Path,
    shared: &Arc<Mutex<Shared>>,
    stop: &Arc<AtomicBool>,
) -> io::Result<ProxyHandle> {
    let uids = config
        .judgment_uids()
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    let state_db = PathBuf::from(&config.paths.state_db);
    let factory = Arc::new(move || {
        thala_store::connection::open_checked(&state_db, &crate::cli::current_schema_range(), true)
    });
    let sink_shared = Arc::clone(shared);
    let doctor = Arc::new(move |entry: DoctorEntry| {
        let mut shared = lock(&sink_shared);
        if !shared.proxy.contains(&entry) {
            shared.proxy.push(entry);
        }
        let excess = shared.proxy.len().saturating_sub(MAX_PROXY_DOCTORS);
        shared.proxy.drain(..excess);
    });
    spawn_proxy_supervisor(
        binary,
        config.judgment_proxy_port,
        uids.judgment.0,
        uids.proxy.0,
        PROXY_MAX_CONN_SECS,
        factory,
        doctor,
        Arc::clone(stop),
    )
}

struct Maintenance {
    config: DaemonConfig,
    environment: BTreeMap<String, String>,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    worker_alive: Arc<AtomicBool>,
    proxy: Option<Arc<ProxyHandle>>,
    registered: bool,
}

struct RunningWorker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

/// 凍結價格表的有效狀態：digest 對得上 active 凍結才有價格。
struct PriceState {
    digest: Option<Digest>,
    prices: Vec<PriceRecord>,
}

impl Maintenance {
    fn run(self) {
        let poll = Duration::from_secs(self.config.credential_poll_secs.max(1));
        let mut worker: Option<RunningWorker> = None;
        let mut prices = PriceState {
            digest: None,
            prices: Vec::new(),
        };
        let mut first = true;
        while !self.stop.load(Ordering::Acquire) {
            let started = Instant::now();
            let mut doctors = Vec::new();
            if self.registered {
                let source = Path::new(&self.config.paths.credential_source_dir);
                let destination = Path::new(&self.config.paths.credential_cache_dir);
                if let Err(error) = materialize_judgment_key(source, destination) {
                    doctors.push(runtime_doctor(format!(
                        "JEV 金鑰物化失敗（{:?}）",
                        error.kind()
                    )));
                }
                if let Err(error) = ensure_body_dir(&body_dir_for(&self.config)) {
                    doctors.push(runtime_doctor(format!(
                        "JEV body 目錄建立或驗證失敗（{:?}）",
                        error.kind()
                    )));
                }
            }
            let latest = load_price_state(&self.config);
            let changed = latest
                .as_ref()
                .is_some_and(|latest| latest.digest != prices.digest);
            if let Some(latest) = latest.filter(|_| changed) {
                prices = latest;
            }
            let dead = worker.as_ref().is_some_and(|w| w.handle.is_finished());
            if first || changed || dead {
                if let Some(running) = worker.take() {
                    stop_worker(running, &self.worker_alive);
                }
                match self.spawn_worker(&prices) {
                    Ok(running) => {
                        self.worker_alive.store(true, Ordering::Release);
                        worker = Some(running);
                    }
                    Err(_) => doctors.push(runtime_doctor("shadow worker 無法啟動".to_owned())),
                }
                first = false;
            }
            lock(&self.shared).runtime = doctors;
            while !self.stop.load(Ordering::Acquire) && started.elapsed() < poll {
                std::thread::sleep(SLICE);
            }
        }
        if let Some(running) = worker.take() {
            stop_worker(running, &self.worker_alive);
        }
    }

    fn spawn_worker(&self, prices: &PriceState) -> io::Result<RunningWorker> {
        let table = build_provider_table(&self.config);
        let priced_models: BTreeSet<String> = prices
            .prices
            .iter()
            .map(|price| price.agent_model.model.clone())
            .collect();
        let cache_dir = PathBuf::from(&self.config.paths.credential_cache_dir);
        let body_dir = body_dir_for(&self.config);
        let proxy = self.proxy.clone();
        let env = WorkerEnv {
            now_unix_ms: 0,
            call_clock: Arc::new(super::worker::current_unix_ms),
            result_deadline_secs: self.config.shadow_result_deadline_secs,
            prices: prices.prices.clone(),
            priced_models,
            scan_ctx: {
                let mut shared = lock(&self.shared);
                let config = shared.scan_config.as_ref().unwrap_or(&self.config);
                let scan = Arc::new(Mutex::new(SecretScanContext::for_config(
                    config,
                    &self.environment,
                )));
                shared.scan = Some(Arc::clone(&scan));
                scan
            },
            credential_ok: Arc::new(move || credential_ok(&cache_dir) && body_dir_ok(&body_dir)),
            proxy_ok: Arc::new(move || proxy.as_ref().is_some_and(|handle| handle.proxy_ok())),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&self.shared);
        let handle = spawn_shadow_worker(
            &self.config,
            table,
            env,
            Arc::clone(&stop),
            move |doctors| lock(&shared).worker = doctors,
        )?;
        Ok(RunningWorker { stop, handle })
    }
}

fn stop_worker(running: RunningWorker, alive: &AtomicBool) {
    running.stop.store(true, Ordering::Release);
    let _ = running.handle.join();
    alive.store(false, Ordering::Release);
}

/// 讀 `price_table_path` 並與 active 凍結 digest 核對；不符或無表 → 空價格（ModelNotPriced、不連網）。
/// 讀取 store 失敗回 `None`，維持現狀避免來回重啟。
fn load_price_state(config: &DaemonConfig) -> Option<PriceState> {
    let empty = PriceState {
        digest: None,
        prices: Vec::new(),
    };
    let Some(path) = config.price_table_path.as_ref() else {
        return Some(empty);
    };
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        false,
    )
    .ok()?;
    let freeze = thala_store::facts::load_active_measurement_freeze(&connection).ok()?;
    let Some((freeze, _)) = freeze else {
        return Some(empty);
    };
    let table: Option<PriceTableRecord> = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    match table {
        Some(table) if Digest::of(&table) == freeze.price_table_digest => Some(PriceState {
            digest: Some(freeze.price_table_digest),
            prices: table.entries,
        }),
        _ => Some(empty),
    }
}

fn runtime_doctor(detail: String) -> DoctorEntry {
    DoctorEntry {
        kind: DoctorKind::JudgmentProviderDegraded,
        claim: None,
        job: None,
        detail,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    /// 產生器輸出的判斷服務 UID 必須等於 `docker/uids.env`，且容器預設值與之一致。
    #[cfg(unix)]
    #[test]
    fn m5_wp14_service_uids_match_uids_env() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("daemon.json");
        let result = std::process::Command::new("python3")
            .arg(root.join("docker/generate-default-config.py"))
            .arg(root.join("crates/thala-daemon/harness"))
            .arg(&output)
            .output()
            .unwrap();
        assert!(result.status.success());
        let generated: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
        let env = include_str!("../../../../docker/uids.env");
        let from_env = |name: &str| -> u32 {
            env.lines()
                .find_map(|line| line.strip_prefix(&format!("{name}=")))
                .unwrap()
                .parse()
                .unwrap()
        };
        let judgment = from_env("THALA_JUDGMENT_UID");
        let proxy = from_env("THALA_JUDGMENT_PROXY_UID");
        assert_eq!(
            generated["judgment_uid"],
            serde_json::json!([judgment, judgment])
        );
        assert_eq!(
            generated["judgment_proxy_uid"],
            serde_json::json!([proxy, proxy])
        );
        let container = crate::config::resolve_judgment_uids(
            crate::config::DeploymentKind::Container,
            true,
            None,
            None,
            (0, 0),
        )
        .unwrap();
        assert_eq!(container.judgment, (judgment, judgment));
        assert_eq!(container.proxy, (proxy, proxy));
    }
}
