//! M5 外連取樣執行緒（規格 S-07、§13.4「取樣器」）。
//!
//! Core 的 tick 在正式環境要 12～22 秒，只靠 tick 內的 `sampler_tick` 取樣會讓取樣間隔等於 tick 時間，
//! 短 job 因此沒有樣本。這裡在 Core 行程內另起一條執行緒，用**自己的 store 連線**每 2 秒取樣一次。
//!
//! 執行緒只做外連取樣（讀 `/proc/net`、讀 uid 租約、寫 `egress_samples`），走的是
//! [`crate::trial_sampler::egress_sampler_worker_tick`]；試跑包絡觀測（可能寫入暫停事件）仍只由
//! Core tick 內的 `sampler_tick` 執行。與 tick 共用 `SAMPLER_STATE` 的 2 秒節流：同一個窗內只會寫一批，
//! tick 側用 try-lock，不會因為取樣執行緒持鎖而被卡住。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::DaemonConfig;
use crate::trial_sampler::{
    egress_sampler_worker_tick, report_sampler_error, worker_heartbeat, worker_heartbeat_clear,
};

/// 執行緒每次醒來的間隔；也是停止要求被看到的上限（遠小於 200 ms）。
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 執行緒 panic 後，Core 重新啟動它的最短間隔。
const MIN_RESTART_INTERVAL: Duration = Duration::from_secs(30);
const THREAD_NAME: &str = "m5-egress-sampler";

pub(crate) struct EgressSamplerWorker {
    enabled: bool,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    last_spawn: Instant,
    min_restart: Duration,
    proc_net_dir: PathBuf,
    #[cfg(test)]
    panic_once: Arc<AtomicBool>,
}

impl EgressSamplerWorker {
    /// 正式入口：`config.egress_sampling` 為 true 才啟動，固定讀 `/proc/net`。
    pub(crate) fn start(config: &DaemonConfig) -> Self {
        Self::start_with(config, PathBuf::from("/proc/net"), MIN_RESTART_INTERVAL)
    }

    fn start_with(config: &DaemonConfig, proc_net_dir: PathBuf, min_restart: Duration) -> Self {
        let mut worker = Self {
            enabled: config.egress_sampling,
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
            last_spawn: Instant::now(),
            min_restart,
            proc_net_dir,
            #[cfg(test)]
            panic_once: Arc::new(AtomicBool::new(false)),
        };
        if worker.enabled {
            worker.spawn(config);
        }
        worker
    }

    fn spawn(&mut self, config: &DaemonConfig) {
        self.last_spawn = Instant::now();
        let config = config.clone();
        let stop = Arc::clone(&self.stop);
        let proc_net_dir = self.proc_net_dir.clone();
        #[cfg(test)]
        let panic_once = Arc::clone(&self.panic_once);
        let spawned = thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || {
                worker_main(
                    &config,
                    &stop,
                    &proc_net_dir,
                    #[cfg(test)]
                    &panic_once,
                );
            });
        match spawned {
            Ok(handle) => self.handle = Some(handle),
            Err(error) => eprintln!("M5 egress sampler thread spawn failed: {error}"),
        }
    }

    /// 每輪 tick 開頭呼叫：執行緒已結束（panic 或啟動失敗）就在最短間隔後重啟。
    pub(crate) fn supervise(&mut self, config: &DaemonConfig) {
        if !self.enabled || self.stop.load(Ordering::Acquire) {
            return;
        }
        if let Some(handle) = &self.handle {
            if !handle.is_finished() {
                return;
            }
            if let Some(handle) = self.handle.take() {
                if handle.join().is_err() {
                    eprintln!("M5 egress sampler thread panicked; restarting after backoff");
                }
            }
        }
        if self.last_spawn.elapsed() >= self.min_restart {
            self.spawn(config);
        }
    }

    /// 要求停止並等執行緒結束（冪等）。
    pub(crate) fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EgressSamplerWorker {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn should_stop(stop: &AtomicBool, config: &DaemonConfig) -> bool {
    stop.load(Ordering::Acquire) || crate::core_loop::stop_requested(&config.paths.state_dir)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default()
}

fn worker_main(
    config: &DaemonConfig,
    stop: &AtomicBool,
    proc_net_dir: &Path,
    #[cfg(test)] panic_once: &AtomicBool,
) {
    /// 執行緒結束（含 panic 展開）時清除心跳，讓 tick 側立即接手。
    struct HeartbeatGuard;
    impl Drop for HeartbeatGuard {
        fn drop(&mut self) {
            worker_heartbeat_clear();
        }
    }
    let _heartbeat = HeartbeatGuard;
    let state_db = Path::new(&config.paths.state_db);
    let schema_range = crate::cli::current_schema_range();
    let mut connection = None;
    while !should_stop(stop, config) {
        worker_heartbeat();
        #[cfg(test)]
        if panic_once.swap(false, Ordering::AcqRel) {
            panic!("injected sampler worker panic");
        }
        if connection.is_none() && !crate::release::maintenance_requested(state_db) {
            // 自己的連線（可寫、檢查 schema 範圍），與 Core 的連線不共用；打不開（維護中、檔案暫時不可用）
            // 就下次再試。
            match thala_store::connection::open_checked(state_db, &schema_range, true) {
                Ok(opened) => connection = Some(opened),
                Err(error) => report_sampler_error(&error),
            }
        }
        if let Some(connection) = &connection {
            // 節流、忙碌略過都在 tick 內處理；錯誤只記 stderr（同一種每 60 秒一次），下次再試。
            if let Err(error) =
                egress_sampler_worker_tick(connection, config, proc_net_dir, unix_now())
            {
                report_sampler_error(&error);
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
    // 先關連線再結束，維護共享鎖隨之釋放。
    drop(connection);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    /// 取樣節流狀態與 stderr 限流都是行程全域；這些測試必須逐一執行。
    static SERIAL: Mutex<()> = Mutex::new(());

    const LEASE_UID: u32 = 24_100;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    struct Site {
        _root: tempfile::TempDir,
        config: DaemonConfig,
        proc_dir: PathBuf,
        state_db: PathBuf,
    }

    fn site(egress_sampling: bool) -> Site {
        let root = tempfile::tempdir().unwrap();
        let state_db = root.path().join("state.db");
        let proc_dir = root.path().join("proc-net");
        fs::create_dir(&proc_dir).unwrap();
        let mut paths = crate::config::runtime_paths_from(root.path(), root.path());
        paths.state_dir = root.path().join("state").display().to_string();
        paths.state_db = state_db.display().to_string();
        let mut config = serde_json::from_value::<DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.path().join("repo"),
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
        config.egress_sampling = egress_sampling;
        let store = thala_store::connection::open_path(&state_db).unwrap();
        store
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
                           'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-1', 0, 'launched', 1, 0, 3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('lease-1', 'builder', {LEASE_UID}, {LEASE_UID}, 'job-1', 1, 4);"
            ))
            .unwrap();
        drop(store);
        fs::write(
            proc_dir.join("tcp"),
            format!(
                "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
                 \x20  0: 0200590A:9C40 0900CB03:01BB 01 00000000:00000000 00:00000000 00000000 {LEASE_UID:>5}        0 1 0000000000000000 20 4 30 10 -1\n"
            ),
        )
        .unwrap();
        crate::trial_sampler::reset_sampler_state_for_test();
        Site {
            _root: root,
            config,
            proc_dir,
            state_db,
        }
    }

    fn batches(site: &Site) -> Vec<u64> {
        // 唯讀連線：不 migrate、不寫入，寫鎖被佔住時也能讀。
        let reader = thala_store::connection::open_checked(
            &site.state_db,
            &crate::cli::current_schema_range(),
            false,
        )
        .unwrap();
        let mut stamps: Vec<u64> = thala_store::facts::load_egress_samples(&reader)
            .unwrap()
            .iter()
            .map(|sample| sample.observed_unix_ms)
            .collect();
        stamps.sort_unstable();
        stamps
    }

    /// fixture 只有一個 socket：每批恰一列，所以時間戳不得重複（不 dedup，才看得到同秒寫兩批）。
    fn assert_one_row_per_batch(stamps: &[u64]) {
        for pair in stamps.windows(2) {
            assert!(pair[0] != pair[1], "同一個時間戳寫了兩批：{stamps:?}");
        }
    }

    fn sampler_threads() -> usize {
        fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                fs::read_to_string(entry.path().join("comm"))
                    .is_ok_and(|name| THREAD_NAME.starts_with(name.trim_end()))
            })
            .count()
    }

    fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            if done() {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        done()
    }

    /// (a) 不跑任何 tick，執行緒也在約 5 秒內寫出至少 2 批不同時間的樣本，並依租約歸因到 job。
    #[test]
    fn m5_v8_sampler_worker_samples_without_any_tick() {
        let _serial = serial();
        let site = site(true);
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            MIN_RESTART_INTERVAL,
        );
        let reached = wait_for(Duration::from_millis(5_500), || batches(&site).len() >= 2);
        worker.stop_and_join();
        assert!(reached, "5 秒內應至少 2 批樣本：{:?}", batches(&site));
        assert_one_row_per_batch(&batches(&site));
        let reader = thala_store::connection::open_path(&site.state_db).unwrap();
        let samples = thala_store::facts::load_egress_samples(&reader).unwrap();
        assert!(samples.iter().all(|sample| sample
            .job
            .as_ref()
            .is_some_and(|job| job.job.as_ref() == "job-1")));
    }

    /// (b) tick 很慢（10 秒內只呼叫一次 `sampler_tick`）：執行緒仍照 2 秒節奏寫入，同一個 2 秒窗不出現兩批。
    #[test]
    fn m5_v8_sampler_slow_tick_does_not_slow_sampling_or_double_write() {
        let _serial = serial();
        let site = site(true);
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            MIN_RESTART_INTERVAL,
        );
        thread::sleep(Duration::from_millis(3_000));
        {
            let tick_connection = thala_store::connection::open_path(&site.state_db).unwrap();
            crate::trial_sampler::sampler_tick_with_dir(
                &tick_connection,
                &site.config,
                &site.proc_dir,
                unix_now(),
            );
        }
        thread::sleep(Duration::from_millis(7_000));
        worker.stop_and_join();
        let stamps = batches(&site);
        assert!(
            (4..=6).contains(&stamps.len()),
            "10 秒應有約 5 批：{stamps:?}"
        );
        for pair in stamps.windows(2) {
            assert!(
                pair[1] - pair[0] >= 2_000,
                "同一個 2 秒窗出現兩批：{stamps:?}"
            );
        }
    }

    /// (c) 停止要求後 1 秒內結束並可 join；run_loop 以錯誤離開時一樣不殘留。
    #[test]
    fn m5_v8_sampler_stop_joins_within_one_second_and_on_run_loop_error() {
        let _serial = serial();
        let site = site(true);
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            MIN_RESTART_INTERVAL,
        );
        assert!(wait_for(Duration::from_secs(2), || sampler_threads() == 1));
        let started = Instant::now();
        worker.stop_and_join();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        let mut count = sampler_threads();
        assert!(
            wait_for(Duration::from_secs(2), || {
                count = sampler_threads();
                count == 0
            }),
            "2 秒後仍有 {count} 個取樣執行緒"
        );
        drop(worker);

        // 真的 run_loop：dispatch_gates 不存在時啟動後的第一個 `?` 就回錯，取樣執行緒必須被 join。
        let repo = thala_git::fixture::RepoFixture::init(false);
        let git = thala_git::cli::GitCli::open(repo.dir.path()).unwrap();
        let connection = thala_store::connection::open_checked(
            &site.state_db,
            &crate::cli::current_schema_range(),
            true,
        )
        .unwrap();
        connection
            .execute_batch("DROP TABLE dispatch_gates")
            .unwrap();
        let started = Instant::now();
        let result = crate::core_loop::run_loop(
            site.config.clone(),
            "runtime-test".into(),
            thala_domain::job::JobIsolation::UidSeparated,
            connection,
            git,
        );
        assert!(result.is_err(), "run_loop 應以錯誤離開");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let mut count = sampler_threads();
        assert!(
            wait_for(Duration::from_secs(2), || {
                count = sampler_threads();
                count == 0
            }),
            "run_loop 離開後仍有 {count} 個取樣執行緒"
        );
    }

    /// (d) 資料庫被另一條連線以 `BEGIN IMMEDIATE` 鎖住 3 秒：不 panic、略過期間的取樣、解鎖後恢復。
    #[test]
    fn m5_v8_sampler_survives_write_lock_and_resumes() {
        let _serial = serial();
        let site = site(true);
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            MIN_RESTART_INTERVAL,
        );
        assert!(wait_for(Duration::from_secs(5), || !batches(&site).is_empty()));
        let locker = thala_store::connection::open_path(&site.state_db).unwrap();
        locker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let before = batches(&site);
        thread::sleep(Duration::from_millis(3_000));
        let during = batches(&site);
        assert_eq!(before, during, "鎖住期間不得有新樣本");
        assert!(
            worker
                .handle
                .as_ref()
                .is_some_and(|handle| !handle.is_finished()),
            "鎖住期間執行緒不得結束或 panic"
        );
        locker.execute_batch("ROLLBACK").unwrap();
        let resumed = wait_for(Duration::from_secs(5), || {
            batches(&site).len() > during.len()
        });
        worker.supervise(&site.config);
        assert!(worker.handle.is_some());
        worker.stop_and_join();
        assert!(resumed, "解鎖後應恢復取樣");
    }

    /// (e) `egress_sampling=false`：不啟動執行緒、不寫任何列。
    #[test]
    fn m5_v8_sampler_disabled_starts_no_thread_and_writes_nothing() {
        let _serial = serial();
        let site = site(false);
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            MIN_RESTART_INTERVAL,
        );
        assert!(worker.handle.is_none());
        thread::sleep(Duration::from_millis(2_500));
        worker.supervise(&site.config);
        assert!(worker.handle.is_none(), "supervise 也不得啟動");
        let mut count = sampler_threads();
        assert!(
            wait_for(Duration::from_secs(2), || {
                count = sampler_threads();
                count == 0
            }),
            "2 秒後仍有 {count} 個取樣執行緒"
        );
        assert!(batches(&site).is_empty());
    }

    /// 執行緒 panic：Core 留一行 stderr，過了最短間隔後在下一輪 tick 重啟，之後恢復取樣。
    #[test]
    fn m5_v8_sampler_restarts_after_panic_with_backoff() {
        let _serial = serial();
        let site = site(true);
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            Duration::from_millis(1_500),
        );
        assert!(wait_for(Duration::from_secs(5), || !batches(&site).is_empty()));
        worker.panic_once.store(true, Ordering::Release);
        assert!(wait_for(Duration::from_secs(2), || worker
            .handle
            .as_ref()
            .is_some_and(JoinHandle::is_finished)));
        worker.last_spawn = Instant::now();
        worker.supervise(&site.config);
        assert!(worker.handle.is_none(), "退避期間不得重啟");
        thread::sleep(Duration::from_millis(1_600));
        let before = batches(&site).len();
        worker.supervise(&site.config);
        assert!(worker.handle.is_some(), "退避後應重啟");
        let resumed = wait_for(Duration::from_secs(5), || batches(&site).len() > before);
        worker.stop_and_join();
        assert!(resumed, "重啟後應恢復取樣");
    }

    fn tick(site: &Site, connection: &rusqlite::Connection, now: u64) {
        crate::trial_sampler::sampler_tick_with_dir(connection, &site.config, &site.proc_dir, now);
    }

    fn open_writer(site: &Site) -> thala_store::connection::StoreConnectionReceipt {
        thala_store::connection::open_checked(
            &site.state_db,
            &crate::cli::current_schema_range(),
            true,
        )
        .unwrap()
    }

    /// 審查 1(a)：取樣執行緒存活（心跳新鮮）時，tick 側完全不寫樣本；(c) 心跳過期後 tick 側接手。
    #[test]
    fn m5_v8_sampler_tick_yields_to_live_worker_and_takes_over_when_stale() {
        let _serial = serial();
        let site = site(true);
        let connection = open_writer(&site);
        crate::trial_sampler::set_worker_heartbeat_age_for_test(Some(Duration::from_millis(100)));
        tick(&site, &connection, 10_000);
        tick(&site, &connection, 10_010);
        assert!(batches(&site).is_empty(), "worker 存活時 tick 側不得取樣");
        crate::trial_sampler::set_worker_heartbeat_age_for_test(Some(Duration::from_secs(6)));
        tick(&site, &connection, 10_020);
        assert_eq!(batches(&site), vec![10_020_000], "心跳過期後 tick 側接手");
        crate::trial_sampler::set_worker_heartbeat_age_for_test(None);
    }

    /// 審查 1(b)：沒有 worker、資料庫被 `BEGIN IMMEDIATE` 鎖住時，tick 側 1 秒內返回、不 panic，
    /// 解鎖後下一次呼叫能寫入。
    #[test]
    fn m5_v8_sampler_tick_returns_quickly_under_write_lock() {
        let _serial = serial();
        let site = site(true);
        let connection = open_writer(&site);
        let locker = open_writer(&site);
        locker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = Instant::now();
        tick(&site, &connection, 20_000);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        locker.execute_batch("ROLLBACK").unwrap();
        assert!(batches(&site).is_empty());
        tick(&site, &connection, 20_002);
        assert_eq!(batches(&site), vec![20_002_000]);
    }

    /// 審查 3：時鐘回跳（now < last）視為到期；大幅前跳後再校回也立即取樣；正常前進仍是 2 秒一批。
    #[test]
    fn m5_v8_sampler_clock_jumps_do_not_stall_sampling() {
        let _serial = serial();
        let site = site(true);
        let connection = open_writer(&site);
        for now in [
            1_000, 1_001, 1_002, 1_900, 1_901, 100_000, 1_010, 1_011, 1_012,
        ] {
            tick(&site, &connection, now);
        }
        assert_eq!(
            batches(&site),
            vec![
                1_000_000,
                1_002_000,
                1_010_000,
                1_012_000,
                1_900_000,
                100_000_000
            ],
            "回跳（1002→1900 前跳後 1900→100000 前跳再回 1010）後立即取樣，1001／1011 仍被節流"
        );
        // 1002 之後回跳到 900 的情況
        let site = site_reset(&site);
        let connection = open_writer(&site);
        tick(&site, &connection, 2_000);
        tick(&site, &connection, 1_900);
        assert_eq!(batches(&site), vec![1_900_000, 2_000_000]);
    }

    fn site_reset(site: &Site) -> Site {
        let fresh = self::site(site.config.egress_sampling);
        crate::trial_sampler::reset_sampler_state_for_test();
        fresh
    }

    /// 審查 2：L1 讀到 uid→A，讀 /proc 之後、寫入之前租約換成 uid→B：沒有列被歸給 A 或 B、節流窗沒被消耗、
    /// 下一次取樣把列歸給 B。
    #[test]
    fn m5_v8_sampler_lease_changed_mid_sample_writes_nothing_and_retries() {
        let _serial = serial();
        let site = site(true);
        let connection = open_writer(&site);
        let state_db = site.state_db.clone();
        crate::trial_sampler::set_after_proc_read_hook_for_test(Some(Box::new(move || {
            let other = thala_store::connection::open_checked(
                &state_db,
                &crate::cli::current_schema_range(),
                true,
            )
            .unwrap();
            other
                .execute_batch(&format!(
                    "UPDATE uid_leases SET processes_cleared_seq = 5, released_seq = 6 WHERE lease_id = 'lease-1';
                     INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                      agent_model, shell, stage_contract_digest, input_manifest_digest,
                                      input_manifest_json, skill_list_digest, reservation_id,
                                      generation, state, is_current, terminal_collected, created_seq)
                       VALUES ('job-2', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                               'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-2', 0, 'launched', 1, 0, 7);
                     INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                       VALUES ('lease-2', 'builder', {LEASE_UID}, {LEASE_UID}, 'job-2', 1, 8);"
                ))
                .unwrap();
        })));
        let first = crate::trial_sampler::egress_sampler_tick_with_dir(
            &connection,
            &site.config,
            &site.proc_dir,
            30_000,
        )
        .unwrap();
        crate::trial_sampler::set_after_proc_read_hook_for_test(None);
        assert!(!first, "租約改變的這一批不算完成");
        assert!(batches(&site).is_empty(), "不得有任何列被歸給 A 或 B");
        // 同一秒（節流窗沒被消耗）立刻重取，列歸給 B。
        let second = crate::trial_sampler::egress_sampler_tick_with_dir(
            &connection,
            &site.config,
            &site.proc_dir,
            30_000,
        )
        .unwrap();
        assert!(second);
        let samples = thala_store::facts::load_egress_samples(&connection).unwrap();
        assert_eq!(samples.len(), 1);
        assert_eq!(
            samples[0].job.as_ref().map(|job| job.job.as_ref()),
            Some("job-2")
        );
    }

    /// 審查 4：兩個入口以 barrier 與固定時鐘競爭同一個 2 秒窗，每個窗恰一批（一列）。
    #[test]
    fn m5_v8_sampler_two_entries_racing_one_window_write_one_batch() {
        let _serial = serial();
        let site = site(true);
        for round in 0..15_u64 {
            let now = 40_000 + round * 10;
            let barrier = std::sync::Barrier::new(2);
            thread::scope(|scope| {
                scope.spawn(|| {
                    let first = open_writer(&site);
                    barrier.wait();
                    let _ = crate::trial_sampler::egress_sampler_worker_tick(
                        &first,
                        &site.config,
                        &site.proc_dir,
                        now,
                    );
                });
                scope.spawn(|| {
                    let second = open_writer(&site);
                    barrier.wait();
                    // 兩個入口都走共用狀態鎖（阻塞）競爭同一個窗。tick 側在「沒有心跳且鎖被持有」時會依
                    // 設計走接手路徑（可能重複），那條路徑由專屬測試覆蓋，這裡只驗共用鎖的互斥。
                    let _ = crate::trial_sampler::egress_sampler_worker_tick(
                        &second,
                        &site.config,
                        &site.proc_dir,
                        now,
                    );
                });
            });
        }
        let stamps = batches(&site);
        assert_eq!(stamps.len(), 15, "每個窗恰一批：{stamps:?}");
        assert_one_row_per_batch(&stamps);
    }

    /// 審查第三輪：worker 持有共用狀態鎖並停在「讀完 /proc 之後」（模擬卡住）。心跳仍新鮮時 tick 側不取樣；
    /// 心跳過期後 tick 側不經共用鎖接手，1 秒內返回並寫入一批；放開 worker 後不 panic、worker 心跳恢復，
    /// tick 側又回到不取樣。
    #[test]
    fn m5_v8_sampler_tick_takes_over_from_stuck_worker_holding_the_lock() {
        let _serial = serial();
        let site = site(true);
        // gate：(進入旗標, 放行旗標)。只有取樣執行緒會停在 hook。
        let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
        let hook_gate = Arc::clone(&gate);
        crate::trial_sampler::set_after_proc_read_hook_for_test(Some(Box::new(move || {
            if thread::current().name() != Some(THREAD_NAME) {
                return;
            }
            let (state, signal) = &*hook_gate;
            let mut state = state.lock().unwrap();
            state.0 = true;
            signal.notify_all();
            while !state.1 {
                state = signal.wait(state).unwrap();
            }
        })));
        let mut worker = EgressSamplerWorker::start_with(
            &site.config,
            site.proc_dir.clone(),
            MIN_RESTART_INTERVAL,
        );
        // 任何離開路徑（含斷言失敗）都先放行 worker，再讓 `worker` 的 Drop join。
        struct Release(Arc<(Mutex<(bool, bool)>, std::sync::Condvar)>);
        impl Drop for Release {
            fn drop(&mut self) {
                let (state, signal) = &*self.0;
                state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .1 = true;
                signal.notify_all();
            }
        }
        let _release = Release(Arc::clone(&gate));
        {
            let (state, signal) = &*gate;
            let mut state = state.lock().unwrap();
            while !state.0 {
                let (next, timeout) = signal.wait_timeout(state, Duration::from_secs(10)).unwrap();
                state = next;
                assert!(!timeout.timed_out(), "worker 未進入 hook");
            }
        }
        let connection = open_writer(&site);
        let now = unix_now();
        // 對照：心跳仍新鮮（worker 剛輪詢過），即使它持鎖，tick 側也不取樣。
        crate::trial_sampler::set_worker_heartbeat_age_for_test(Some(Duration::from_millis(100)));
        assert!(!crate::trial_sampler::egress_sampler_tick_with_dir(
            &connection,
            &site.config,
            &site.proc_dir,
            now
        )
        .unwrap());
        assert!(batches(&site).is_empty());
        // 心跳過期：worker 仍持鎖卡住，tick 側接手。
        crate::trial_sampler::set_worker_heartbeat_age_for_test(Some(Duration::from_secs(6)));
        let started = Instant::now();
        let taken = crate::trial_sampler::egress_sampler_tick_with_dir(
            &connection,
            &site.config,
            &site.proc_dir,
            now,
        )
        .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert!(taken, "tick 側應接手取樣");
        assert_eq!(batches(&site), vec![now * 1000]);
        // 同一個 2 秒窗內 tick 側自己的節流仍生效。
        assert!(!crate::trial_sampler::egress_sampler_tick_with_dir(
            &connection,
            &site.config,
            &site.proc_dir,
            now + 1
        )
        .unwrap());
        // 放開 worker：不 panic；它提交那一批（同窗可能重複列，這是已接受的取捨）。
        {
            let (state, signal) = &*gate;
            state.lock().unwrap().1 = true;
            signal.notify_all();
        }
        assert!(wait_for(Duration::from_secs(5), || batches(&site).len() >= 2));
        assert!(wait_for(
            Duration::from_secs(5),
            crate::trial_sampler::worker_alive
        ));
        let rows = batches(&site).len();
        assert!(!crate::trial_sampler::egress_sampler_tick_with_dir(
            &connection,
            &site.config,
            &site.proc_dir,
            now + 100
        )
        .unwrap());
        assert_eq!(batches(&site).len(), rows, "worker 恢復後 tick 側不再取樣");
        assert!(worker
            .handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished()));
        crate::trial_sampler::set_after_proc_read_hook_for_test(None);
        worker.stop_and_join();
        let mut count = sampler_threads();
        assert!(
            wait_for(Duration::from_secs(2), || {
                count = sampler_threads();
                count == 0
            }),
            "2 秒後仍有 {count} 個取樣執行緒"
        );
    }
}
