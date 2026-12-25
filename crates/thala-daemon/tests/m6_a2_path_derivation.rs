//! A2-1（m6 設計 §3.5／§12）：設定產生器的路徑由部署前綴推導；容器預設逐欄不變。
//! 只用暫存目錄與合成前綴，不讀真實 HOME 狀態。
#![cfg(unix)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn generate(extra: &[&str]) -> Value {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let result = Command::new("python3")
        .arg(repo_root().join("docker/generate-default-config.py"))
        .arg(repo_root().join("crates/thala-daemon/harness"))
        .arg(&output)
        .args(extra)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap()
}

#[test]
fn default_container_config_matches_golden_field_by_field() {
    let golden: Value = serde_json::from_slice(
        &std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/default-config.golden.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(generate(&[]), golden);
}

#[test]
fn non_default_prefixes_move_every_derived_path() {
    let data = "/synthetic-data/x1";
    let program = "/synthetic-prog/x2";
    let config = generate(&["--root-prefix", data, "--program-prefix", program]);
    // 設計 A2-1 的路徑：paths 全部、repo_dir、程式／工具鏈（PATH、RUSTUP_HOME、cargo、rustc、node）。
    let mut data_paths: Vec<String> = config["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.as_str() != "program_root")
        .map(|(_, v)| v.as_str().unwrap().to_string())
        .collect();
    data_paths.push(config["repo_dir"].as_str().unwrap().to_string());
    assert!(data_paths.len() >= 20);
    for path in &data_paths {
        assert!(path.starts_with(&format!("{data}/")), "{path}");
    }
    assert_eq!(config["paths"]["program_root"], format!("{program}/thala"));
    let mut program_paths = vec![
        config["paths"]["program_root"]
            .as_str()
            .unwrap()
            .to_string(),
        config["inherited_env"]["RUSTUP_HOME"]
            .as_str()
            .unwrap()
            .to_string(),
    ];
    for name in ["cargo", "rustc", "node"] {
        program_paths.push(
            config["toolchain_executables"][name]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    for path in &program_paths {
        assert!(path.starts_with(&format!("{program}/")), "{path}");
    }
    let path_env = config["inherited_env"]["PATH"].as_str().unwrap();
    for entry in path_env
        .split(':')
        .filter(|e| !e.starts_with("/usr") && *e != "/bin")
    {
        assert!(entry.starts_with(&format!("{program}/")), "{entry}");
    }
    assert!(!path_env.contains("/opt/"));
    assert!(
        !config.to_string().contains("/opt/"),
        "整份輸出殘留預設程式根目錄"
    );
}

#[test]
fn monitor_consumer_generated_configs_load_and_validate() {
    for mode in [
        vec![],
        vec!["--root-prefix", "/synthetic/data"],
        vec![
            "--same-uid-root",
            "/synthetic/data",
            "--same-uid-run",
            "/synthetic/run",
        ],
    ] {
        let mut flags = mode;
        flags.extend([
            "--monitor-consumer-endpoint",
            "/synthetic/consumer/monitor.sock",
            "--monitor-consumer-gid",
            "12345",
        ]);
        let config = generate(&flags);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.json");
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let loaded = thala_daemon::config::load_config(&path).unwrap();
        loaded.validate().unwrap();
        let consumer = loaded.monitor_consumer.unwrap();
        assert_eq!(consumer.endpoint, "/synthetic/consumer/monitor.sock");
        assert_eq!(consumer.gid, 12345);
    }
}
