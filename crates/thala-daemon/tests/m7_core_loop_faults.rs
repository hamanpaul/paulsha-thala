#![cfg(feature = "test-support")]
//! Core 主迴圈在 tick 之外的步驟失敗時不結束行程（#16）。
mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::core_loop::CoreProcess;
use thala_daemon::config::DaemonConfig;

struct Site {
    runtime: common::TestRuntime,
    config: DaemonConfig,
}

impl Site {
    fn new() -> Self {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.tick_interval_ms = 50;
        let run_dir = runtime.root.path().join("run");
        std::fs::create_dir_all(&run_dir).unwrap();
        config
            .inherited_env
            .insert("THALA_RUN_DIR".into(), run_dir.to_string_lossy().into());
        config.inherited_env.insert(
            "THALA_TEST_CORE_TICK_WRITE_ERROR".into(),
            runtime
                .root
                .path()
                .join("tick-write-error")
                .to_string_lossy()
                .into(),
        );
        config.run_dir = Some(run_dir.into());
        Self { runtime, config }
    }

    fn spawn(&self) -> CoreProcess {
        let mut core =
            common::core_loop::spawn_core(&self.runtime, &self.config, "ri-m7-loop").unwrap();
        core.wait_for_first_tick().unwrap();
        core
    }

    fn tick_path(&self) -> PathBuf {
        Path::new(&self.config.paths.state_dir).join("core-tick.json")
    }

    fn wait(&self, core: &mut CoreProcess, what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(
                core.is_running() && Instant::now() < deadline,
                "{what}：{}",
                core.stderr_diagnostics()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(unix)]
#[test]
fn storage_error_outside_the_tick_latches_and_recovers() {
    let site = Site::new();
    let mut core = site.spawn();
    let fault = thala_daemon::storage_fault::fault_path(&site.config).unwrap();
    let error = &site.config.inherited_env["THALA_TEST_CORE_TICK_WRITE_ERROR"];
    std::fs::write(error, libc::ENOSPC.to_string()).unwrap();
    let recorded = || thala_daemon::storage_fault::read_record(&fault).unwrap();
    site.wait(&mut core, "應退避並再次嘗試", || {
        recorded().is_some_and(|record| record.consecutive_failures >= 2)
    });
    let record = recorded().unwrap();
    assert_eq!(
        (record.writer.as_str(), record.errno_class.as_str()),
        ("core", "enospc")
    );
    assert!(!thala_daemon::storage_fault::launch_allowed(&site.config));

    std::fs::remove_file(error).unwrap();
    std::fs::remove_file(site.tick_path()).unwrap();
    site.wait(&mut core, "恢復後應解除並更新", || {
        recorded().is_none() && site.tick_path().is_file()
    });
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}

#[test]
fn other_errors_outside_the_tick_are_retried_without_a_latch() {
    let site = Site::new();
    let mut core = site.spawn();
    // 以同名目錄擋住更新。Core 可能剛好在兩個動作之間寫回檔案，所以重試到擋住為止。
    let path = site.tick_path();
    site.wait(&mut core, "擋住 core-tick.json", || {
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir(&path).is_ok()
    });
    let failures = |core: &CoreProcess| {
        core.stderr_diagnostics()
            .matches("Core tick report failed")
            .count()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while failures(&core) < 3 {
        assert!(core.is_running(), "{}", core.stderr_diagnostics());
        assert!(Instant::now() < deadline, "{}", core.stderr_diagnostics());
        std::thread::sleep(Duration::from_millis(20));
    }
    let fault = thala_daemon::storage_fault::fault_path(&site.config).unwrap();
    assert!(!fault.exists());

    std::fs::remove_dir(&path).unwrap();
    site.wait(&mut core, "移除後應恢復更新", || path.is_file());
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}
