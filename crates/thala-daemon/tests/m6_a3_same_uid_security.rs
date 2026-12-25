//! 受管 Local 同 UID 的憑證與 job 安全條件。
#![cfg(all(target_os = "linux", feature = "test-support"))]
mod common;

use sha2::{Digest as _, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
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
fn managed_same_uid_daemon_rejects_jev_and_reports_disabled_provider() {
    if thala_daemon::platform::unix::is_root() {
        return;
    }
    for has_jev in [true, false] {
        let runtime = common::TestRuntime::new().unwrap();
        let s = runtime.root.path().join("S");
        let r = runtime.root.path().join("R");
        let generated = runtime.root.path().join("generated.json");
        let output = Command::new("python3")
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../docker/generate-default-config.py"),
            )
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("harness"))
            .arg(&generated)
            .args([
                "--same-uid-root",
                s.to_str().unwrap(),
                "--same-uid-run",
                r.to_str().unwrap(),
                "--managed-release",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let source = s.join("credential-source");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(s.join("state")).unwrap();
        fs::set_permissions(s.join("state"), fs::Permissions::from_mode(0o700)).unwrap();
        if has_jev {
            fs::create_dir(source.join("jev")).unwrap();
            fs::write(source.join("jev/key"), b"synthetic").unwrap();
        }
        let mut config = thala_daemon::config::load_config(&generated).unwrap();
        assert!(config.judgment_providers.is_empty());
        let fixture = common::daemon_config(&runtime).unwrap();
        config.repo_dir = fixture.repo_dir;
        config.toolchain_executables = fixture.toolchain_executables;
        config.inherited_env = fixture.inherited_env;
        config.harness_executables = fixture.harness_executables;
        config.tick_interval_ms = 100;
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
        fs::write(&generated, serde_json::to_vec(&config).unwrap()).unwrap();
        let targets =
            serde_json::json!({"unix": [runtime.root.path().join("absent.sock")], "tcp": []});
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
        command
            .arg("--config")
            .arg(&generated)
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
        let request = thala_domain::projection::MonitorRequest {
            protocol: thala_domain::projection::MonitorProtocolVersion(3),
            query: thala_domain::projection::MonitorQuery::Doctor,
        };
        loop {
            if let Some(status) = daemon.try_wait().unwrap() {
                let stderr = common::daemon::stderr_text(&daemon);
                assert!(
                    has_jev && !status.success() && stderr.contains("jev"),
                    "{status}: {stderr}"
                );
                assert!(!Path::new(&config.paths.state_dir)
                    .join("daemon-ready.json")
                    .exists());
                break;
            }
            if !has_jev
                && Path::new(&config.paths.state_dir)
                    .join("daemon-ready.json")
                    .exists()
            {
                if let Ok(thala_domain::projection::MonitorReply::Doctor(view)) =
                    thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request)
                {
                    if view.entries.iter().any(|entry| {
                        entry.detail.contains("判斷服務停用")
                            && entry.detail.contains("judgment provider")
                    }) {
                        break;
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "daemon 啟動逾時: {}",
                common::daemon::stderr_text(&daemon)
            );
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!Path::new(&config.paths.credential_cache_dir)
            .join("jev")
            .exists());
    }
}

#[test]
fn job_inherits_no_new_privileges_from_supervisor() {
    if thala_daemon::platform::unix::is_root() {
        eprintln!("root 執行時不適用同 UID job 驗證");
        return;
    }
    assert!(Command::new("setpriv")
        .arg("--version")
        .output()
        .expect("需要 util-linux setpriv")
        .status
        .success());
    let parent_status = fs::read_to_string("/proc/self/status").unwrap();
    let parent_nnp = parent_status
        .lines()
        .find_map(|line| line.strip_prefix("NoNewPrivs:"))
        .unwrap()
        .trim();
    assert!(parent_nnp == "0" || parent_nnp == "1");
    if parent_nnp == "1" {
        eprintln!("父程序 NoNewPrivs=1，對照組無法鑑別 0 到 1 的變化");
    }
    for enabled in [true, false] {
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let launch = common::gate_launch(&runtime, "cat /proc/self/status > \"$HOME/status.txt\"");
        let runtime_dir = Path::new(&runtime.paths.runtime_root).join("same-uid-job");
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let config_path = runtime_dir.join("daemon-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let mut wrapper =
            common::wrapper_child_command(&launch_path, &launch, &config, &config_path).unwrap();
        let status = if enabled {
            let mut command = Command::new("setpriv");
            command
                .arg("--no-new-privs")
                .arg(wrapper.get_program())
                .args(wrapper.get_args())
                .env_clear();
            for (key, value) in wrapper.get_envs() {
                if let Some(value) = value {
                    command.env(key, value);
                }
            }
            thala_daemon::platform::unix::install_session_leader(&mut command);
            command.status().unwrap()
        } else {
            wrapper.status().unwrap()
        };
        assert!(status.success());
        let text = fs::read_to_string(Path::new(&launch.job_home).join("status.txt")).unwrap();
        let value = |prefix: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
        };
        assert_eq!(value("NoNewPrivs:"), if enabled { "1" } else { parent_nnp });
        assert_ne!(value("Uid:"), "0");
        let euid = text
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap();
        assert_ne!(euid, "0");
    }
}

#[test]
fn same_uid_job_can_run_generated_rust_tools() {
    let runtime = common::TestRuntime::new().unwrap();
    let prefix = runtime.root.path().join("program");
    fs::create_dir_all(prefix.join("rust/cargo")).unwrap();
    let fixture = common::daemon_config(&runtime).unwrap();
    let cargo_dir = Path::new(&fixture.toolchain_executables["cargo"])
        .parent()
        .unwrap();
    std::os::unix::fs::symlink(cargo_dir, prefix.join("rust/cargo/bin")).unwrap();
    let output = runtime.root.path().join("generated-tools.json");
    let result = Command::new("python3")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/generate-default-config.py"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("harness"))
        .arg(&output)
        .args([
            "--same-uid-root",
            runtime.root.path().join("data").to_str().unwrap(),
            "--same-uid-run",
            runtime.root.path().join("run").to_str().unwrap(),
            "--program-prefix",
            prefix.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).unwrap();
    let launch = common::gate_launch(&runtime, "true");
    let mut command = Command::new("cargo");
    thala_daemon::wrapper::test_configure_job_environment(&mut command, &launch, &config).unwrap();
    let env: Vec<_> = command
        .get_envs()
        .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned())))
        .collect();
    for args in [
        &["cargo", "fmt", "--version"][..],
        &["cargo", "clippy", "--version"],
        &["rustfmt", "--version"],
        &["clippy-driver", "--version"],
        &["rustdoc", "--version"],
    ] {
        let result = Command::new(args[0])
            .args(&args[1..])
            .env_clear()
            .envs(env.iter().cloned())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
