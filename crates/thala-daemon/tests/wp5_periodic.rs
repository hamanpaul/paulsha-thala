#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

use thala_daemon::config::DaemonConfig;
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState};
use thala_domain::release::RefreshKind;

#[cfg(unix)]
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn wait_ready(daemon: &mut common::daemon::DaemonProcess, config: &DaemonConfig) {
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            assert!(
                daemon.try_wait().unwrap().is_none(),
                "daemon exited: {}",
                common::daemon::stderr_text(daemon)
            );
            Path::new(&config.paths.state_dir)
                .join("daemon-ready.json")
                .is_file()
        }),
        "daemon never ready: {}",
        common::daemon::stderr_text(daemon)
    );
}

fn records(connection: &rusqlite::Connection) -> Vec<DiscoveryRecord> {
    thala_store::facts::load_runtime_agent_observations(connection)
        .unwrap()
        .0
}

fn wait_login(
    connection: &rusqlite::Connection,
    login: LoginState,
    daemon: &mut common::daemon::DaemonProcess,
    runtime: &common::TestRuntime,
) {
    // 第一次登入結果包含 Windows 啟動子行程的時間。登出仍須在原本的期限內反映。
    let limit = if login == LoginState::LoggedIn { 30 } else { 5 };
    let matched = common::poll_until(Duration::from_secs(limit), || {
        daemon.try_wait().unwrap().is_some()
            || records(connection)
                .iter()
                .any(|record| record.harness == HarnessKind::Codex && record.login == login)
    });
    assert!(
        matched && daemon.try_wait().unwrap().is_none(),
        "waiting for Codex {login:?}; discovery records: {:#?}; refresh freshness: {:#?}; fake argv: {:#?}; daemon stderr:\n{}",
        records(connection),
        thala_store::facts::load_refresh_freshness(connection),
        common::discovery::argv_log(runtime),
        common::daemon::stderr_text(daemon),
    );
}

// Discovery processes reopen the scenario for each free command. Publish a complete document:
// truncating the live file lets a concurrent child read empty/partial JSON, especially while
// Windows is starting the next process. persist replaces the destination on both platforms.
fn replace_scenario(path: &Path, scenario: &serde_json::Value) {
    let mut replacement = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
    replacement
        .write_all(&serde_json::to_vec(scenario).unwrap())
        .unwrap();
    replacement.persist(path).unwrap();
}

fn log_out_codex(path: &Path, scenario: &mut serde_json::Value) {
    scenario["codex_login_status"] = serde_json::json!("Not logged in");
    scenario["codex_login_status_exit_code"] = serde_json::json!(1);
    replace_scenario(path, scenario);
}

fn last_ok(connection: &rusqlite::Connection) -> Option<u64> {
    thala_store::facts::load_refresh_freshness(connection)
        .unwrap()
        .into_iter()
        .find(|record| record.kind == RefreshKind::AgentDiscovery)
        .and_then(|record| record.last_ok_unix)
}

#[test]
fn s11_12_periodic_discovery_reflects_logout() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.discovery_interval_secs = 1;
    // Give each harness a worker so the measured Codex interval has no sibling queue backlog.
    config.discovery_concurrency = 3;
    config.tick_interval_ms = 10;
    let mut scenario = serde_json::json!({
        "codex_login_status": "Logged in using ChatGPT",
        "claude_login_status": "{\"loggedIn\":true}",
        "discovery_log_per_invocation": true,
        "discovery_log_dir": runtime.root.path().join("discovery-argv"),
    });
    let scenario_path =
        common::cli::configure_fake_discovery(&runtime, &mut config, &scenario).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    wait_login(&connection, LoginState::LoggedIn, &mut daemon, &runtime);
    let started = Instant::now();
    log_out_codex(&scenario_path, &mut scenario);
    wait_login(&connection, LoginState::LoggedOut, &mut daemon, &runtime);
    assert!(started.elapsed() < Duration::from_secs(config.discovery_interval_secs + 4));
    let jobs: u64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(jobs, 0);
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
}

#[test]
fn s11_12_periodic_discovery_reflects_logout_without_changing_other_harness_login() {
    // Exercise the actual subprocess/exit-code path without a monitor socket. Replacing the
    // whole scenario would drop Claude's JSON login status and change this fixture's stimulus.
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let initial = serde_json::json!({
        "codex_login_status": "Logged in using ChatGPT",
        "claude_login_status": "{\"loggedIn\":true}",
    });
    let scenario_path =
        common::cli::configure_fake_discovery(&runtime, &mut config, &initial).unwrap();
    let discover = || {
        let receiver = thala_daemon::discovery::try_queue_discovery_with_cache(
            config.harness_tables.clone(),
            config.harness_executables.clone(),
            config.inherited_env.clone(),
            config.paths.credential_cache_dir.clone(),
            config.paths.job_tmp_root.clone(),
            None,
            config.api_profiles.clone(),
            config.paths.state_dir.clone(),
            config.toolchain_executables.clone(),
            3,
        )
        .unwrap();
        let mut discovered = Vec::new();
        for _ in &config.harness_tables {
            discovered.push(receiver.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(
            fs::read_dir(&config.paths.job_tmp_root).unwrap().count(),
            0,
            "discovery retained a temporary HOME"
        );
        discovered
    };
    for expected in [LoginState::LoggedIn, LoginState::LoggedOut] {
        if expected == LoginState::LoggedOut {
            let mut changed = initial.clone();
            log_out_codex(&scenario_path, &mut changed);
        }
        let discovered = discover();
        for (harness, login) in [
            (HarnessKind::Codex, expected),
            (HarnessKind::Claude, LoginState::LoggedIn),
        ] {
            let record = discovered
                .iter()
                .find(|record| record.harness == harness)
                .unwrap();
            assert_eq!(record.login, login, "{record:#?}");
        }
    }
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
}

#[test]
fn s11_12_periodic_discovery_completes_when_pass_outlasts_interval() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.discovery_interval_secs = 1;
    config.discovery_concurrency = 3;
    config.tick_interval_ms = 10;
    common::cli::configure_fake_discovery(
        &runtime,
        &mut config,
        &serde_json::json!({
            "codex_version_sleep_ms": 1200,
            "claude_version_sleep_ms": 1200,
            "pi_version_sleep_ms": 1200,
            "agy_version_sleep_ms": 1200,
            "copilot_version_sleep_ms": 1200,
            "codex_login_status": "Logged in using ChatGPT",
            "claude_login_status": "{\"loggedIn\":true}"
        }),
    )
    .unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    assert!(
        common::poll_until(Duration::from_secs(30), || last_ok(&connection).is_some()),
        "discovery did not complete; discovery records: {:#?}; refresh freshness: {:#?}; daemon stderr:\n{}",
        records(&connection),
        thala_store::facts::load_refresh_freshness(&connection),
        common::daemon::stderr_text(&daemon)
    );
}

#[test]
fn s11_12_discovery_hang_does_not_block_periodic_other_harness() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.discovery_interval_secs = 1;
    config.discovery_concurrency = 3;
    config.tick_interval_ms = 10;
    let mut scenario = serde_json::json!({
        "codex_login_status": "Logged in using ChatGPT",
        "claude_login_status": "{\"loggedIn\":true}",
    });
    let scenario_path =
        common::cli::configure_fake_discovery(&runtime, &mut config, &scenario).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    // 下一輪可能立即覆寫 last_error。保留這個測試資料庫中實際提交的版本錯誤。
    connection
        .execute_batch(
            "CREATE TABLE version_errors (error TEXT NOT NULL);
             CREATE TRIGGER record_version_error AFTER UPDATE OF last_error ON refresh_freshness
             WHEN NEW.kind = 'agent_discovery' AND instr(NEW.last_error, 'version') > 0
             BEGIN INSERT INTO version_errors VALUES (NEW.last_error); END;",
        )
        .unwrap();
    let version_error = || {
        connection
            .query_row("SELECT EXISTS(SELECT 1 FROM version_errors)", [], |row| {
                row.get::<_, bool>(0)
            })
            .unwrap()
    };
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    assert!(common::poll_until(Duration::from_secs(5), || last_ok(
        &connection
    )
    .is_some()));
    let baseline = records(&connection)
        .into_iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .unwrap();
    let markers = runtime.root.path().join("hang-markers");
    scenario["codex_version_sleep_ms"] = serde_json::json!(11000);
    scenario["discovery_marker_dir"] = serde_json::json!(markers);
    replace_scenario(&scenario_path, &scenario);
    assert!(common::poll_until(Duration::from_secs(30), || {
        fs::read_dir(&markers).is_ok_and(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("codex-__version-")
            })
        })
    }));

    // 中途重新排入的 Codex 可能屬於下一輪。其他 harness 第一次回報仍可能
    // 完成舊輪，等它們各自再次排入並回報，才確定舊輪已寫完 last_ok。
    for version in ["after codex started", "after previous pass"] {
        scenario["version"] = serde_json::json!(version);
        replace_scenario(&scenario_path, &scenario);
        assert!(
            common::poll_until(Duration::from_secs(5), || {
                let observed = records(&connection);
                observed.len() == config.harness_tables.len()
                    && observed.iter().all(|record| {
                        record.harness == HarnessKind::Codex
                            || record.version.as_deref() == Some(version)
                    })
            }),
            "其他 harness 未全部回報 {version}，目前觀測為 {:#?}",
            records(&connection)
        );
    }
    let ok = last_ok(&connection);
    scenario["claude_version"] = serde_json::json!("claude changed while codex hung");
    replace_scenario(&scenario_path, &scenario);
    assert!(common::poll_until(Duration::from_secs(5), || records(
        &connection
    )
    .iter()
    .any(|record| record.harness == HarnessKind::Claude
        && record.version.as_deref()
            == Some("claude changed while codex hung"))));
    let status = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    assert!(status.status.success());
    assert!(
        !version_error(),
        "Claude 更新與 status 必須在 Codex 逾時前完成"
    );
    assert_eq!(
        last_ok(&connection),
        ok,
        "one completed harness made a pending batch fresh"
    );
    assert!(common::poll_until(Duration::from_secs(15), version_error));
    let codex = records(&connection)
        .into_iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .unwrap();
    assert_eq!(codex.version, baseline.version);
    assert_eq!(codex.login, LoginState::LoggedIn);
    assert_eq!(last_ok(&connection), ok);
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
}

#[cfg(unix)]
#[test]
fn c8_core_lock_stub_process_child() {
    common::daemon::run_passive_core_stub();
}

/// F-SNAP5 persistence counterexample. The real daemon and monitor run throughout the fault;
/// a Ready job with already-valid facts must still launch while snapshot writes are failing.
#[cfg(unix)]
#[test]
fn s11_12_periodic_persistence_failure_keeps_daemon_monitor_and_launch_running() {
    use thala_domain::projection::{
        MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };
    use thala_domain::release::DispatchGateReason;

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 10;
    config.discovery_interval_secs = 600;
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Codex);
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::Drain,
        "test",
        "wait for periodic write failure",
        true,
    )
    .unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_discovery BEFORE INSERT ON snapshots
         WHEN NEW.kind = 'agent_capability'
         BEGIN SELECT RAISE(FAIL, 'injected discovery persistence failure'); END;",
        )
        .unwrap();
    let passive = common::daemon::PassiveCore::new(&runtime);
    let mut daemon =
        common::daemon::spawn_daemon_with_env(&runtime, &config, &passive.env()).unwrap();
    wait_ready(&mut daemon, &config);
    assert!(
        common::poll_until(Duration::from_secs(5), || {
            assert!(
                daemon.try_wait().unwrap().is_none(),
                "daemon exited on recoverable discovery failure"
            );
            common::daemon::stderr_text(&daemon).contains("injected discovery persistence failure")
        }),
        "discovery persistence fault was not reached"
    );
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::RuntimeStatus,
    };
    assert!(matches!(
        thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request).unwrap(),
        MonitorReply::RuntimeStatus(_)
    ));
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::Drain,
        "test",
        "release unrelated Ready job",
        false,
    )
    .unwrap();
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            assert!(
                daemon.try_wait().unwrap().is_none(),
                "daemon exited before unrelated launch"
            );
            runtime_dir.join("runtime.json").is_file()
        }),
        "unrelated launch stalled: {}",
        common::daemon::stderr_text(&daemon)
    );
    assert!(matches!(
        thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request).unwrap(),
        MonitorReply::RuntimeStatus(_)
    ));
    connection
        .execute_batch("DROP TRIGGER fail_discovery")
        .unwrap();
    assert!(
        common::poll_until(Duration::from_secs(5), || last_ok(&connection).is_some()),
        "completed discovery did not persist after recovery"
    );
    assert!(daemon.try_wait().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn s11_12_periodic_discovery_reflects_credential_removal_without_launch() {
    use std::os::unix::fs::PermissionsExt;
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.discovery_interval_secs = 600;
    config.credential_poll_secs = 1;
    config.tick_interval_ms = 10;
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Codex);
    let source = Path::new(&config.paths.credential_source_dir).join(".codex");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("auth.json"), b"fake credential").unwrap();
    let executable = runtime.root.path().join("credential-aware-codex");
    fs::write(&executable, b"#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex fake 1.0';;\nlogin) if test -f \"$HOME/.codex/auth.json\"; then echo 'Logged in using ChatGPT'; else echo 'Not logged in'; exit 1; fi;;\n*) exit 99;;\nesac\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    config.harness_executables.insert(
        HarnessKind::Codex,
        executable.to_string_lossy().into_owned(),
    );
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    wait_login(&connection, LoginState::LoggedIn, &mut daemon, &runtime);
    let started = Instant::now();
    fs::remove_file(source.join("auth.json")).unwrap();
    wait_login(&connection, LoginState::LoggedOut, &mut daemon, &runtime);
    assert!(started.elapsed() < Duration::from_secs(config.credential_poll_secs + 4));
    assert!(!Path::new(&config.paths.credential_cache_dir)
        .join(".codex/auth.json")
        .exists());
    assert!(common::poll_until(Duration::from_secs(5), || {
        fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
            .unwrap_or_default()
            .contains("credential_source_missing")
    }));
    let status = thala_store::facts::load_runtime_status(&connection, now()).unwrap();
    let agents = status
        .agents
        .iter()
        .filter(|agent| agent.agent_model.harness == "codex")
        .collect::<Vec<_>>();
    assert!(
        !agents.is_empty(),
        "Codex disappeared instead of becoming unavailable"
    );
    assert!(agents
        .iter()
        .all(|agent| agent.decision
            == thala_domain::resource::AvailabilityDecision::UnavailableDoctor));
    let jobs: u64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(jobs, 0, "credential refresh launched a job");
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn s11_12_periodic_discovery_reflects_credential_removal_during_slow_discovery() {
    use std::os::unix::fs::PermissionsExt;
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.discovery_interval_secs = 600;
    config.credential_poll_secs = 1;
    config.tick_interval_ms = 10;
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Codex);
    let source = Path::new(&config.paths.credential_source_dir).join(".codex");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("auth.json"), b"fake credential").unwrap();
    let entered = runtime.root.path().join("version-entered");
    let release = runtime.root.path().join("version-release");
    let executable = runtime.root.path().join("slow-codex");
    fs::write(&executable, format!(r#"#!/bin/sh
case "$1" in
--version)
  if test -f "$HOME/.codex/auth.json"; then
    touch '{}'
    while ! test -f '{}'; do sleep 0.01; done
  fi
  echo 'codex fake 1.0';;
login) if test -f "$HOME/.codex/auth.json"; then echo 'Logged in using ChatGPT'; else echo 'Not logged in'; exit 1; fi;;
*) exit 99;;
esac
"#, entered.display(), release.display())).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    config.harness_executables.insert(
        HarnessKind::Codex,
        executable.to_string_lossy().into_owned(),
    );
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    assert!(common::poll_until(Duration::from_secs(5), || entered.exists()));
    fs::remove_file(source.join("auth.json")).unwrap();
    assert!(common::poll_until(Duration::from_secs(5), || !Path::new(
        &config.paths.credential_cache_dir
    )
    .join(".codex/auth.json")
    .exists()));
    fs::write(&release, b"release old generation").unwrap();
    // The old HOME still contains its copy, but that result cannot confirm this generation.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let observed = records(&connection);
        assert!(
            !observed
                .iter()
                .any(|record| record.login == LoginState::LoggedIn),
            "old credential generation was published as current"
        );
        if observed
            .iter()
            .any(|record| record.login == LoginState::LoggedOut)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "credential revocation was lost behind pending discovery"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let jobs: u64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(jobs, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn s11_12_discovery_subprocess_uses_dedicated_uid() {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;
    if std::env::var("THALA_WP5_UID_TEST").as_deref() != Ok("1") {
        eprintln!("DEFERRED: enable THALA_WP5_UID_TEST=1 in root CI for discovery UID acceptance");
        return;
    }
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let directory = tempfile::tempdir().unwrap();
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let source = directory.path().join("source");
    let cache = directory.path().join("cache");
    fs::create_dir(&source).unwrap();
    thala_daemon::cred::initial_sync(&source, &cache).unwrap();
    let temporary_root = directory.path().join("tmp");
    fs::create_dir(&temporary_root).unwrap();
    fs::set_permissions(&temporary_root, fs::Permissions::from_mode(0o755)).unwrap();
    let executable = directory.path().join("uid-probe");
    fs::write(&executable, b"#!/bin/sh\nif test \"$1\" = --version; then /usr/bin/id -u; else test \"$HOME\" = \"$USERPROFILE\" || exit 2; test -w \"$HOME\" || exit 3; echo 'Logged in using ChatGPT'; fi\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let table = thala_daemon::agents::load_harness_command_table(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/codex.json"
    ))
    .unwrap();
    let receiver = thala_daemon::discovery::try_queue_discovery_with_cache(
        vec![table],
        BTreeMap::from([(
            HarnessKind::Codex,
            executable.to_string_lossy().into_owned(),
        )]),
        BTreeMap::new(),
        cache.to_string_lossy().into_owned(),
        temporary_root.to_string_lossy().into_owned(),
        Some((23010, 23010)),
        Vec::new(),
        directory.path().to_string_lossy().into_owned(),
        BTreeMap::new(),
        1,
    )
    .unwrap();
    let record = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(record.version.as_deref(), Some("23010"));
    assert_eq!(record.login, LoginState::LoggedIn);
    assert_eq!(fs::read_dir(temporary_root).unwrap().count(), 0);
}
