//! 驗證受管 Local 啟動時的 Docker API 探測。
#![cfg(all(target_os = "linux", feature = "test-support"))]
mod common;

use sha2::{Digest as _, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use thala_domain::{
    digest::Digest,
    ids::BuildId,
    release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord},
};

#[test]
fn managed_local_probes_daemon_identity() {
    if thala_daemon::platform::unix::is_root() {
        return;
    }
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    config.core_uid = None;
    config.persona_uids.clear();
    let program = runtime.root.path().join("program");
    let releases = runtime.root.path().join("releases");
    config.paths.program_root = program.to_string_lossy().into_owned();
    config.paths.release_root = releases.to_string_lossy().into_owned();
    fs::create_dir_all(&releases).unwrap();
    fs::create_dir_all(program.join("bin")).unwrap();
    fs::create_dir_all(program.join("builtin-release")).unwrap();
    let binary = fs::read(env!("CARGO_BIN_EXE_thala-core")).unwrap();
    let sha = Digest(Sha256::digest(&binary).into());
    fs::write(program.join("bin/thala-core"), binary).unwrap();
    fs::set_permissions(
        program.join("bin/thala-core"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(sha.to_string()[..16].into()),
        source_tree: Some(BuildId(Digest([7; 32]))),
        binary_sha256: sha,
        schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        daemon_protocol: 1,
        monitor_wire: 3,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    };
    fs::write(
        program.join("builtin-release/manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        program.join("builtin-release/image-build-id"),
        Digest([7; 32]).to_string(),
    )
    .unwrap();
    let config_path = runtime.root.path().join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let socket = runtime.root.path().join("docker-fixture.sock");
    let unix = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let ipv4 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let ipv6 = std::net::TcpListener::bind("[::1]:0").unwrap();
    let cases = [
        serde_json::json!({"unix": [socket], "tcp": []}),
        serde_json::json!({"unix": [], "tcp": [ipv4.local_addr().unwrap().to_string()]}),
        serde_json::json!({"unix": [], "tcp": [ipv6.local_addr().unwrap().to_string()]}),
        serde_json::json!({"unix": [runtime.root.path().join("absent.sock")], "tcp": []}),
    ];
    for (index, targets) in cases.iter().enumerate() {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
        command
            .arg("--config")
            .arg(&config_path)
            .env_clear()
            .envs(&config.inherited_env)
            .env("THALA_TEST_DOCKER_PROBE_TARGETS", targets.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        for table in &config.harness_tables {
            command.env(
                &table.executable_env,
                &config.harness_executables[&table.harness],
            );
        }
        let child = common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap();
        let mut daemon =
            common::daemon::DaemonProcess::new(child, Path::new(&config.paths.state_dir));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = daemon.try_wait().unwrap() {
                let stderr = common::daemon::stderr_text(&daemon);
                assert!(
                    index < 3 && !status.success() && stderr.contains("Docker API reachable"),
                    "{status}: {stderr}"
                );
                break;
            }
            if index == 3
                && Path::new(&config.paths.state_dir)
                    .join("core-runtime.json")
                    .exists()
            {
                break;
            }
            assert!(Instant::now() < deadline, "daemon 啟動逾時");
            thread::sleep(Duration::from_millis(25));
        }
    }
    drop(unix);
}

#[test]
fn managed_local_periodic_probe_opens_gate() {
    if thala_daemon::platform::unix::is_root() {
        return;
    }
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    config.docker_probe_secs = 1;
    config.core_uid = None;
    config.persona_uids.clear();
    let program = runtime.root.path().join("program");
    let releases = runtime.root.path().join("releases");
    config.paths.program_root = program.to_string_lossy().into_owned();
    config.paths.release_root = releases.to_string_lossy().into_owned();
    fs::create_dir_all(&releases).unwrap();
    fs::create_dir_all(program.join("bin")).unwrap();
    fs::create_dir_all(program.join("builtin-release")).unwrap();
    let binary = fs::read(env!("CARGO_BIN_EXE_thala-core")).unwrap();
    let sha = Digest(Sha256::digest(&binary).into());
    fs::write(program.join("bin/thala-core"), binary).unwrap();
    fs::set_permissions(
        program.join("bin/thala-core"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(sha.to_string()[..16].into()),
        source_tree: Some(BuildId(Digest([7; 32]))),
        binary_sha256: sha,
        schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        daemon_protocol: 1,
        monitor_wire: 3,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    };
    fs::write(
        program.join("builtin-release/manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        program.join("builtin-release/image-build-id"),
        Digest([7; 32]).to_string(),
    )
    .unwrap();
    let config_path = runtime.root.path().join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let socket = runtime.root.path().join("periodic.sock");
    let targets = serde_json::json!({"unix": [socket], "tcp": []});
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .arg("--config")
        .arg(&config_path)
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_TEST_DOCKER_PROBE_TARGETS", targets.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    for table in &config.harness_tables {
        command.env(
            &table.executable_env,
            &config.harness_executables[&table.harness],
        );
    }
    let child = common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap();
    let mut daemon = common::daemon::DaemonProcess::new(child, Path::new(&config.paths.state_dir));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !Path::new(&config.paths.state_dir)
        .join("core-runtime.json")
        .exists()
    {
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon 提前結束: {}",
            common::daemon::stderr_text(&daemon)
        );
        assert!(Instant::now() < deadline, "daemon 啟動逾時");
        thread::sleep(Duration::from_millis(25));
    }
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    loop {
        let opened = rusqlite::Connection::open_with_flags(&config.paths.state_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|db| db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason = 'docker_api_reachable' AND closed_seq IS NULL)", [], |row| row.get::<_, bool>(0)))
            .unwrap_or(false);
        if opened {
            break;
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon 提前結束: {}",
            common::daemon::stderr_text(&daemon)
        );
        assert!(
            Instant::now() < deadline,
            "週期探測未開啟 gate: {}",
            common::daemon::stderr_text(&daemon)
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn managed_local_ack_keeps_gate_closed_and_reports_accepted() {
    if thala_daemon::platform::unix::is_root() {
        return;
    }
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    config.docker_api_reachable_ack = true;
    config.core_uid = None;
    config.persona_uids.clear();
    let program = runtime.root.path().join("program");
    let releases = runtime.root.path().join("releases");
    config.paths.program_root = program.to_string_lossy().into_owned();
    config.paths.release_root = releases.to_string_lossy().into_owned();
    fs::create_dir_all(&releases).unwrap();
    fs::create_dir_all(program.join("bin")).unwrap();
    fs::create_dir_all(program.join("builtin-release")).unwrap();
    let binary = fs::read(env!("CARGO_BIN_EXE_thala-core")).unwrap();
    let sha = Digest(Sha256::digest(&binary).into());
    fs::write(program.join("bin/thala-core"), binary).unwrap();
    fs::set_permissions(
        program.join("bin/thala-core"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(sha.to_string()[..16].into()),
        source_tree: Some(BuildId(Digest([7; 32]))),
        binary_sha256: sha,
        schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        daemon_protocol: 1,
        monitor_wire: 3,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    };
    fs::write(
        program.join("builtin-release/manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        program.join("builtin-release/image-build-id"),
        Digest([7; 32]).to_string(),
    )
    .unwrap();
    let config_path = runtime.root.path().join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let socket = runtime.root.path().join("accepted.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let targets = serde_json::json!({"unix": [socket], "tcp": []});
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .arg("--config")
        .arg(&config_path)
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_TEST_DOCKER_PROBE_TARGETS", targets.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    for table in &config.harness_tables {
        command.env(
            &table.executable_env,
            &config.harness_executables[&table.harness],
        );
    }
    let child = common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap();
    let mut daemon = common::daemon::DaemonProcess::new(child, Path::new(&config.paths.state_dir));
    let deadline = Instant::now() + Duration::from_secs(30);
    let request = thala_domain::projection::MonitorRequest {
        protocol: thala_domain::projection::MonitorProtocolVersion(3),
        query: thala_domain::projection::MonitorQuery::Doctor,
    };
    loop {
        if Path::new(&config.paths.state_dir)
            .join("core-runtime.json")
            .exists()
        {
            if let Ok(thala_domain::projection::MonitorReply::Doctor(view)) =
                thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request)
            {
                if view.entries.iter().any(|entry| {
                    entry.kind == thala_domain::projection::DoctorKind::DockerApiReachable
                        && entry.detail.starts_with("accepted:")
                }) {
                    break;
                }
            }
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon 提前結束: {}",
            common::daemon::stderr_text(&daemon)
        );
        assert!(
            Instant::now() < deadline,
            "doctor 等待逾時: {}",
            common::daemon::stderr_text(&daemon)
        );
        thread::sleep(Duration::from_millis(100));
    }
    let db = rusqlite::Connection::open_with_flags(
        &config.paths.state_db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let open: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason = 'docker_api_reachable' AND closed_seq IS NULL)", [], |row| row.get(0)).unwrap();
    assert!(!open);
}

#[test]
fn managed_local_same_uid_doctor_is_accepted_each_round() {
    if thala_daemon::platform::unix::is_root() {
        return;
    }
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    config.core_uid = None;
    config.persona_uids.clear();
    let program = runtime.root.path().join("program");
    let releases = runtime.root.path().join("releases");
    config.paths.program_root = program.to_string_lossy().into_owned();
    config.paths.release_root = releases.to_string_lossy().into_owned();
    fs::create_dir_all(&releases).unwrap();
    fs::create_dir_all(program.join("bin")).unwrap();
    fs::create_dir_all(program.join("builtin-release")).unwrap();
    let binary = fs::read(env!("CARGO_BIN_EXE_thala-core")).unwrap();
    let sha = Digest(Sha256::digest(&binary).into());
    fs::write(program.join("bin/thala-core"), binary).unwrap();
    fs::set_permissions(
        program.join("bin/thala-core"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(sha.to_string()[..16].into()),
        source_tree: Some(BuildId(Digest([7; 32]))),
        binary_sha256: sha,
        schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        daemon_protocol: 1,
        monitor_wire: 3,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    };
    fs::write(
        program.join("builtin-release/manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        program.join("builtin-release/image-build-id"),
        Digest([7; 32]).to_string(),
    )
    .unwrap();
    let config_path = runtime.root.path().join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let targets = serde_json::json!({"unix": [runtime.root.path().join("absent.sock")], "tcp": []});
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .arg("--config")
        .arg(&config_path)
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_TEST_DOCKER_PROBE_TARGETS", targets.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    for table in &config.harness_tables {
        command.env(
            &table.executable_env,
            &config.harness_executables[&table.harness],
        );
    }
    let child = common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap();
    let mut daemon = common::daemon::DaemonProcess::new(child, Path::new(&config.paths.state_dir));
    let deadline = Instant::now() + Duration::from_secs(30);
    let request = thala_domain::projection::MonitorRequest {
        protocol: thala_domain::projection::MonitorProtocolVersion(3),
        query: thala_domain::projection::MonitorQuery::Doctor,
    };
    let mut successes = 0;
    while successes < 4 {
        if Path::new(&config.paths.state_dir)
            .join("daemon-ready.json")
            .exists()
        {
            if let Ok(thala_domain::projection::MonitorReply::Doctor(view)) =
                thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request)
            {
                let entries: Vec<_> = view
                    .entries
                    .iter()
                    .filter(|entry| {
                        entry.kind == thala_domain::projection::DoctorKind::UidSeparationUnavailable
                    })
                    .collect();
                assert_eq!(entries.len(), 1, "{entries:?}");
                assert!(entries[0].detail.starts_with("accepted:"));
                successes += 1;
            }
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon 提前結束: {}",
            common::daemon::stderr_text(&daemon)
        );
        assert!(
            Instant::now() < deadline,
            "doctor 等待逾時: {}",
            common::daemon::stderr_text(&daemon)
        );
        thread::sleep(Duration::from_secs(1));
    }
    let output = common::cli::run(&runtime, &config, &["doctor", "--strict"]).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("owner 已接受"));
}
