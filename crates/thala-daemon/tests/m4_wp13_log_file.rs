//! M4 WP13：daemon 與 Core 的 `--log-file`（規格 §3.9、§11.3；m4-g4-r1-rulings (d)）。

use std::fs;
use std::path::Path;
use std::process::Command;

fn write_config(root: &Path) -> std::path::PathBuf {
    let path = |name: &str| root.join(name).to_string_lossy().into_owned();
    let config = serde_json::json!({
        "paths": {
            "state_dir": path("state"),
            "state_db": path("state/state.db"),
            "runtime_root": path("runtime"),
            "worktree_root": path("worktrees"),
            "isolation_root": path("isolation"),
            "job_home_root": path("homes"),
            "skill_mount_root": path("mounts"),
            "skills_root": path("skills"),
            "skill_cache_root": path("cache"),
            "credential_source_home": path("credentials"),
            "monitor_endpoint": path("state/monitor.sock"),
            "release_root": path("releases"),
            "job_tmp_root": path("tmp")
        },
        "repo_dir": path("repo"),
        "harness_tables": [],
        "persona_uids": {},
        "core_uid": null,
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {},
        "gate_timeout_secs": 1,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": 1,
        "tick_interval_ms": 10,
        "worktree_capacity": 1,
        "job_git_identity": ["Test", "test@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {},
        "log_file_max_bytes": 1048576
    });
    let config_path = root.join("config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    config_path
}

#[test]
fn s17f_retention_core_log_file_receives_stderr_and_keeps_stderr() {
    let temporary = tempfile::tempdir().unwrap();
    let config_path = write_config(temporary.path());
    let log = temporary.path().join("logs").join("core.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    // An earlier generation is rotated aside once the file passes `log_file_max_bytes`.
    fs::write(&log, vec![b'o'; 1_048_577]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_thala-core"))
        .arg("--config")
        .arg(&config_path)
        .args([
            "--isolation",
            "observe",
            "--runtime-instance",
            "ri-wp13-log",
        ])
        .arg("--log-file")
        .arg(&log)
        .env_clear()
        .output()
        .expect("run thala-core");

    assert!(
        !output.status.success(),
        "observe mode never starts the Core"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("thala-core failed:"),
        "stderr still carries the message: {stderr}"
    );
    let rotated = fs::read(temporary.path().join("logs").join("core.log.1"))
        .expect("the oversized log was rotated to .1");
    let rotated = String::from_utf8_lossy(&rotated);
    assert!(
        rotated.contains("thala-core failed:"),
        "the message reached the log file before rotation"
    );
    assert_eq!(
        fs::read_dir(temporary.path().join("logs")).unwrap().count(),
        2,
        "only one rotated generation is kept"
    );
}

#[test]
fn s17f_retention_core_log_file_appends_without_rotation_under_the_limit() {
    let temporary = tempfile::tempdir().unwrap();
    let config_path = write_config(temporary.path());
    let log = temporary.path().join("core.log");
    fs::write(&log, b"previous run\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_thala-core"))
        .arg("--config")
        .arg(&config_path)
        .args([
            "--isolation",
            "observe",
            "--runtime-instance",
            "ri-wp13-log",
        ])
        .arg("--log-file")
        .arg(&log)
        .env_clear()
        .output()
        .expect("run thala-core");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        logged.starts_with("previous run\n"),
        "the log is appended: {logged}"
    );
    assert_eq!(
        logged.trim_start_matches("previous run\n"),
        stderr,
        "the log file receives exactly what stderr received"
    );
    assert!(!temporary.path().join("core.log.1").exists());
}

#[test]
fn s17f_retention_daemon_rejects_log_file_without_path() {
    let output = Command::new(env!("CARGO_BIN_EXE_thala-daemon"))
        .arg("--log-file")
        .env_clear()
        .output()
        .expect("run thala-daemon");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--log-file requires a path"),
        "{output:?}"
    );
}
