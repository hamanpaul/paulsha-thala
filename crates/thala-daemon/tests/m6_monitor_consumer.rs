#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use thala_daemon::config::MonitorConsumerRecord;
use thala_domain::projection::{MonitorProtocolVersion, MonitorQuery, MonitorRequest};

fn fixture() -> (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    String,
) {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let endpoint = runtime
        .root
        .path()
        .join("consumer/monitor.sock")
        .to_string_lossy()
        .into_owned();
    config.monitor_consumer = Some(MonitorConsumerRecord {
        endpoint: endpoint.clone(),
        gid: thala_daemon::platform::unix::current_uid_gid().1,
    });
    (runtime, config, endpoint)
}

#[test]
fn consumer_serves_same_claims_with_restricted_permissions() {
    let (runtime, config, endpoint) = fixture();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !Path::new(&config.paths.state_dir)
        .join("daemon-ready.json")
        .exists()
    {
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "{}",
            common::daemon::stderr_text(&daemon)
        );
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        fs::metadata(&endpoint).unwrap().permissions().mode() & 0o777,
        0o660
    );
    assert_eq!(
        fs::metadata(Path::new(&endpoint).parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Status { claim: None },
    };
    let main =
        thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request).unwrap();
    let consumer = thala_daemon::monitor::client::request(&endpoint, &request).unwrap();
    match (main, consumer) {
        (
            thala_domain::projection::MonitorReply::Status(main),
            thala_domain::projection::MonitorReply::Status(consumer),
        ) => assert_eq!(main.claims, consumer.claims),
        _ => panic!("status reply expected"),
    }
}

#[test]
fn insecure_consumer_directory_fails_with_endpoint_in_error() {
    let (runtime, config, endpoint) = fixture();
    let parent = Path::new(&endpoint).parent().unwrap();
    fs::create_dir(parent).unwrap();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            assert!(!status.success());
            assert!(common::daemon::stderr_text(&daemon).contains(&endpoint));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon accepted insecure consumer directory"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

// X8：以 Core 身分建立資料庫，避免 root 建立狀態資料庫。
fn root_fixture() -> (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    String,
) {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let database = std::path::PathBuf::from(&config.paths.state_db);
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
        move || {
            thala_store::connection::open_path(&database)
                .map(|_| ())
                .map_err(|e| std::io::Error::other(e.to_string()))
        },
    )
    .unwrap();
    fs::set_permissions(&config.paths.state_db, fs::Permissions::from_mode(0o600)).unwrap();
    let endpoint = runtime
        .root
        .path()
        .join("consumer/monitor.sock")
        .to_string_lossy()
        .into_owned();
    config.monitor_consumer = Some(MonitorConsumerRecord {
        endpoint: endpoint.clone(),
        gid: common::TEST_JOB_GID,
    });
    (runtime, config, endpoint)
}

fn wait_ready(
    daemon: &mut common::daemon::DaemonProcess,
    config: &thala_daemon::config::DaemonConfig,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !Path::new(&config.paths.state_dir)
        .join("daemon-ready.json")
        .exists()
    {
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "{}",
            common::daemon::stderr_text(daemon)
        );
        assert!(Instant::now() < deadline, "daemon 未就緒");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "需要 root 與測試 UID"]
fn x8_consumer_group_can_read_but_cannot_mutate_or_access_private_endpoints() {
    use thala_domain::projection::{MonitorCursor, MonitorReply};
    let (runtime, config, endpoint) = root_fixture();
    let config_path = runtime.root.path().join("consumer-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o644)).unwrap();
    let input = common::cli::write_submit(&runtime, "x8-test", true).unwrap();
    let submitted = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().unwrap()],
    )
    .unwrap();
    assert!(
        submitted.status.success(),
        "{}",
        String::from_utf8_lossy(&submitted.stderr)
    );
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    let db = config.paths.state_db.clone();
    let main = config.paths.monitor_endpoint.clone();
    let closure = || {
        let connection =
            thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
        connection
            .query_row(
                "SELECT closure_kind, closure_json FROM claims WHERE claim_id = 'x8-test'",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .unwrap()
    };
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
        move || {
            for query in [
                MonitorQuery::Status { claim: None },
                MonitorQuery::Events {
                    after: MonitorCursor(0),
                    limit: 10,
                },
            ] {
                let reply = thala_daemon::monitor::client::request(
                    &endpoint,
                    &MonitorRequest {
                        protocol: MonitorProtocolVersion(3),
                        query,
                    },
                )
                .map_err(|e| std::io::Error::other(e.to_string()))?;
                assert!(matches!(
                    reply,
                    MonitorReply::Status(_) | MonitorReply::Events { .. }
                ));
            }
            assert_eq!(
                fs::File::open(db).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert_eq!(
                std::os::unix::net::UnixStream::connect(main)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_thala"))
                .env_clear()
                .env("THALA_CONFIG", config_path)
                .args(["cancel", "x8-test", "--reason", "test"])
                .output()?;
            assert_eq!(output.status.code(), Some(4));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(closure(), (None, None));
    let control = common::cli::run(
        &runtime,
        &config,
        &["cancel", "x8-test", "--reason", "test"],
    )
    .unwrap();
    assert!(
        control.status.success(),
        "{}",
        String::from_utf8_lossy(&control.stderr)
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (kind, json) = closure();
        if let Some(kind) = kind {
            assert_eq!(kind, "reject");
            let json: serde_json::Value = serde_json::from_str(&json.unwrap()).unwrap();
            assert!(json["decided_by"].as_str().unwrap().starts_with("cancel-"));
            break;
        }
        assert!(Instant::now() < deadline, "cancel 未在期限內結案");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "需要 root 與測試 UID"]
fn x8_outside_consumer_group_is_denied() {
    let (runtime, config, endpoint) = root_fixture();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_JOB_UID,
        common::TEST_CORE_GID + 100,
        move || {
            assert_eq!(
                std::os::unix::net::UnixStream::connect(endpoint)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            Ok(())
        },
    )
    .unwrap();
}

#[test]
#[ignore = "需要 root 與測試 UID"]
fn x8_graceful_shutdown_removes_consumer_socket() {
    let (runtime, config, endpoint) = root_fixture();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    wait_ready(&mut daemon, &config);
    assert!(Path::new(&endpoint).exists());
    thala_daemon::platform::unix::send_sigterm(daemon.id()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            assert!(status.success(), "{}", common::daemon::stderr_text(&daemon));
            break;
        }
        assert!(Instant::now() < deadline, "daemon 未停止");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!Path::new(&endpoint).exists());
}
