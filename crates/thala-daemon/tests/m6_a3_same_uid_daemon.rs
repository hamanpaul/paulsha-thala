//! A3-3（m6 設計 §3.1、§3.4、§12 驗收 ②③④）：以產生器同 UID 模式產生設定，非 root 啟動 daemon。
//! 憑證來源為空目錄時 daemon 仍能就緒並回答 doctor；判斷服務停用；沒有同 UID 授權的 claim 不派工。
//! 只用暫存目錄、暫存資料庫與合成資料，不讀真實 HOME 狀態。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use thala_domain::projection::{DoctorEntry, DoctorKind, MonitorQuery, MonitorReply};

/// 子行程結束時一併停止；失敗時把 daemon 的 stderr 帶進報告。
struct Running(common::daemon::DaemonProcess);

impl Drop for Running {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!(
                "daemon stderr:\n{}",
                common::daemon::stop_daemon_and_read_stderr(&mut self.0)
            );
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn doctor(endpoint: &str) -> Option<Vec<DoctorEntry>> {
    let request = thala_domain::projection::MonitorRequest {
        protocol: thala_domain::projection::MonitorProtocolVersion(3),
        query: MonitorQuery::Doctor,
    };
    match thala_daemon::monitor::client::request(endpoint, &request) {
        Ok(MonitorReply::Doctor(view)) => Some(view.entries),
        _ => None,
    }
}

#[test]
fn m6_a3_3_same_uid_generated_config_starts_non_root_daemon_without_credentials() {
    use thala_domain::agent::LoginState;

    assert!(
        !thala_daemon::platform::unix::is_root(),
        "同 UID 退路只在非 root 下驗證"
    );
    let mut runtime = common::TestRuntime::new().unwrap();
    let s = runtime.root.path().join("S");
    let r = runtime.root.path().join("R");
    let generated = runtime.root.path().join("generated.json");
    let output = Command::new("python3")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/generate-default-config.py"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("harness"))
        .arg(&generated)
        .args(["--same-uid-root", s.to_str().unwrap()])
        .args(["--same-uid-run", r.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // S/credential-source 為空目錄。
    let source = s.join("credential-source");
    fs::create_dir_all(&source).unwrap();
    assert_eq!(fs::read_dir(&source).unwrap().count(), 0);
    fs::create_dir_all(s.join("state")).unwrap();
    fs::set_permissions(
        s.join("state"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();

    let mut config = thala_daemon::config::load_config(&generated).expect("generated config loads");
    assert!(config.same_uid_execution_enabled);
    assert_eq!(
        config.deployment,
        thala_daemon::config::DeploymentKind::Local
    );
    assert!(config.judgment_providers.is_empty());
    // 只覆寫測試環境需要的欄位：
    // - repo_dir：產生器的 S/git/repo 在暫存目錄不存在，改用測試 fixture 的真實 git 倉庫；
    // - harness_executables：測試 harness 以假執行檔解析（無登入，且不讀真實 CLI）；
    // - toolchain_executables／inherited_env：產生器寫的是容器內 /opt 路徑，改成本機工具；
    // - tick_interval_ms：縮短輪詢；
    // - inherited_env 另加假 harness 的 scenario（登入探測一律失敗，模擬沒有憑證）。
    let fixture = common::daemon_config(&runtime).unwrap();
    config.repo_dir = fixture.repo_dir.clone();
    config.toolchain_executables = fixture.toolchain_executables.clone();
    config.inherited_env = fixture.inherited_env.clone();
    config.harness_executables = fixture.harness_executables.clone();
    config.tick_interval_ms = 100;
    // 沒有憑證時假 harness 的登入探測一律失敗（尚無登入）。
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "codex_login_status": "Not logged in",
            "claude_login_status": serde_json::json!({"loggedIn": false}).to_string(),
            "login_exit_code": 1
        }))
        .unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );

    // 一張授權不含 same_uid_opt_in 的 claim，處於 Ready。
    runtime.paths = config.paths.clone();
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-a3-3-no-opt-in").build();
    facts.authorization.same_uid_opt_in = false;
    let discovery = thala_domain::agent::DiscoveryRecord {
        harness: thala_domain::agent::HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: false,
        version: None,
        available_models: vec![],
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: thala_domain::agent::SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: 0,
        login_failure_valid_until_unix: None,
    };
    let job = {
        let connection = common::launch::open_test_store(&runtime).unwrap();
        common::launch::install_ready_builder_fixture(
            &connection,
            &mut facts,
            head,
            discovery,
            None,
        )
        .unwrap()
    };

    let passive = common::daemon::PassiveCore::new(&runtime);
    let env = common::daemon::passive_core_env(&passive, &[]);
    let mut daemon =
        Running(common::daemon::spawn_daemon_with_env(&runtime, &config, &env).unwrap());

    // (1) daemon 就緒，且 monitor 的 Doctor 查詢有回覆。
    let ready = Path::new(&config.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.is_file() {
        if let Some(status) = daemon.0.child().try_wait().unwrap() {
            panic!(
                "daemon exited before ready ({status}): {}",
                common::daemon::stderr_text(daemon.0.child())
            );
        }
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(20));
    }
    // (2)(3) doctor 含各 harness 的 CredentialSourceMissing，以及判斷服務停用的說明。
    let wanted: Vec<&str> = vec!["codex", "claude", "agy", "pi", "copilot"];
    let deadline = Instant::now() + Duration::from_secs(20);
    let entries = loop {
        if let Some(entries) = doctor(&config.paths.monitor_endpoint) {
            let missing = |name: &str| {
                entries.iter().any(|entry| {
                    entry.kind == DoctorKind::CredentialSourceMissing && entry.detail.contains(name)
                })
            };
            let disabled = entries.iter().any(|entry| {
                entry.kind == DoctorKind::JudgmentProviderDegraded
                    && entry.detail.contains("判斷服務停用")
            });
            if wanted.iter().all(|name| missing(name)) && disabled {
                break entries;
            }
        }
        assert!(
            Instant::now() < deadline,
            "doctor 缺少 CredentialSourceMissing 或判斷服務停用說明"
        );
        thread::sleep(Duration::from_millis(50));
    };
    let disabled = entries
        .iter()
        .find(|entry| entry.detail.contains("判斷服務停用"))
        .unwrap();
    assert!(
        disabled.detail.contains("judgment provider"),
        "{disabled:?}"
    );

    // 判斷服務沒有物化金鑰：來源放一把合成金鑰讓檢查有鑑別力，
    // 但 provider 表為空，快取目錄不得出現 jev/key。
    assert_eq!(
        Path::new(&config.paths.credential_source_dir),
        source.as_path()
    );
    let key_source = source.join("jev");
    fs::create_dir_all(&key_source).unwrap();
    fs::write(key_source.join("key"), "synthetic-key-0123456789abcdef\n").unwrap();
    thread::sleep(Duration::from_millis(1500));
    assert!(
        !Path::new(&config.paths.credential_cache_dir)
            .join("jev/key")
            .exists(),
        "判斷金鑰不應被物化"
    );
    // 沒有 proxy：daemon 的子行程中沒有 thala-judgment-proxy。
    let daemon_pid = daemon.0.child().id().to_string();
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let dir = entry.path();
        let Ok(stat) = fs::read_to_string(dir.join("stat")) else {
            continue;
        };
        let ppid = stat
            .rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().nth(1));
        if ppid != Some(daemon_pid.as_str()) {
            continue;
        }
        let cmdline = fs::read(dir.join("cmdline")).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&cmdline).contains("thala-judgment-proxy"),
            "不應啟動判斷服務 proxy"
        );
    }

    // 各 harness 不被判定為可派工：daemon 持久化的 discovery 中沒有「CLI 存在且已登入」者。
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let (records, _) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    for record in &records {
        assert!(
            !(record.cli_present && record.login == LoginState::LoggedIn),
            "{:?} 不應可派工",
            record.harness
        );
    }

    // (4) 授權不含 same_uid_opt_in：不產生任何 launch。
    thread::sleep(Duration::from_millis(600));
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(!runtime_dir.exists(), "不得建立 launch 的 runtime 目錄");
    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    let state_now = &jobs
        .iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap()
        .state;
    assert_eq!(*state_now, thala_domain::job::JobState::Ready);
    drop(daemon);
}
