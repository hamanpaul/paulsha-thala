//! 驗證 managed Local 的 daemon 首次初始化與 Core 啟動來源。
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
fn managed_local_daemon_initializes_and_runs_selected_core_then_refuses_missing_current() {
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
    let closed_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let targets = serde_json::json!({"unix": [runtime.root.path().join("closed.sock")], "tcp": [closed_port.to_string()]}).to_string();
    let spawn = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
        cmd.arg("--config")
            .arg(&config_path)
            .env_clear()
            .env("THALA_TEST_DOCKER_PROBE_TARGETS", &targets)
            .envs(&config.inherited_env)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        for table in &config.harness_tables {
            cmd.env(
                &table.executable_env,
                &config.harness_executables[&table.harness],
            );
        }
        common::daemon::spawn_with_stderr_log(&mut cmd, &runtime).unwrap()
    };
    let mut daemon =
        common::daemon::DaemonProcess::new(spawn(), Path::new(&config.paths.state_dir));
    let identity = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    let pid = loop {
        if let Ok(bytes) = fs::read(&identity) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(pid) = value["pid"].as_u64() {
                    break pid;
                }
            }
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "{}",
            common::daemon::stderr_text(&daemon)
        );
        assert!(
            Instant::now() < deadline,
            "{}",
            common::daemon::stderr_text(&daemon)
        );
        thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(
        fs::read_link(format!("/proc/{pid}/exe")).unwrap(),
        fs::canonicalize(releases.join("current/thala-core")).unwrap()
    );
    let args = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
    let args: Vec<_> = args.split(|byte| *byte == 0).collect();
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == b"--daemon-protocol" && pair[1] == b"1"));
    assert!(thala_daemon::release::current_compatible(&config));
    drop(daemon);
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    connection
        .pragma_update(
            None,
            "user_version",
            thala_store::migrate::fixture_schema_version(),
        )
        .unwrap();
    assert!(!thala_daemon::release::current_compatible(&config));
    let error = thala_daemon::release::startup(&config, &connection).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("current release missing or incompatible"),
        "{error}"
    );
    connection
        .pragma_update(
            None,
            "user_version",
            thala_store::migrate::MIGRATIONS.last().unwrap().0,
        )
        .unwrap();
    assert!(thala_daemon::release::current_compatible(&config));
    thala_daemon::release::startup(&config, &connection).unwrap();
    drop(connection);
    fs::remove_file(releases.join("current")).unwrap();
    let mut daemon = spawn();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            assert!(!status.success());
            let stderr = common::daemon::stderr_text(&daemon);
            assert!(stderr.contains("current"), "{stderr}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = daemon.kill();
            panic!("daemon 未拒絕缺少 current");
        }
        thread::sleep(Duration::from_millis(25));
    }
}
