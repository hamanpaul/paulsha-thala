//! A3-3（m6 設計 §3.1、§3.4、§12）：產生器的同 UID 模式輸出、載入驗證與旗標拒絕。
//! 只用暫存目錄與合成路徑，不讀真實 HOME 狀態。
#![cfg(unix)]

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(output: &Path, extra: &[&str]) -> Output {
    Command::new("python3")
        .arg(repo_root().join("docker/generate-default-config.py"))
        .arg(repo_root().join("crates/thala-daemon/harness"))
        .arg(output)
        .args(extra)
        .output()
        .unwrap()
}

/// 產生同 UID 設定，回傳（暫存目錄、輸出檔、解析後內容）。
fn generate(s: &str, r: &str) -> (tempfile::TempDir, PathBuf, Value) {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let result = run(&output, &["--same-uid-root", s, "--same-uid-run", r]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
    (temp, output, value)
}

#[test]
fn same_uid_config_has_every_section_3_4_field() {
    for (s, r) in [
        ("/synthetic-s1/data", "/synthetic-r1/run"),
        ("/synthetic-s2/x", "/synthetic-r2/y/z"),
    ] {
        let (_t, _o, config) = generate(s, r);
        let baseline = {
            let temp = tempfile::tempdir().unwrap();
            let output = temp.path().join("b.json");
            assert!(run(&output, &["--root-prefix", s]).status.success());
            serde_json::from_slice::<Value>(&std::fs::read(&output).unwrap()).unwrap()
        };
        let p = &config["paths"];
        assert_eq!(config["deployment"], "local");
        assert_eq!(config["repo_dir"], format!("{s}/git/repo"));
        let expected = [
            ("state_dir", format!("{s}/state")),
            ("state_db", format!("{s}/state/state.db")),
            ("monitor_endpoint", format!("{s}/state/monitor.sock")),
            ("skills_root", format!("{s}/skills/current")),
            ("release_root", format!("{s}/releases")),
            ("import_quarantine_root", format!("{s}/git/.thala-import")),
            ("credential_source_home", format!("{s}/credential-source")),
            ("credential_source_dir", format!("{s}/credential-source")),
            ("credential_cache_dir", format!("{r}/cred")),
            ("program_root", "/opt/thala".to_string()),
        ];
        for (key, value) in expected {
            assert_eq!(p[key], value, "{key}");
        }
        // 其餘 claim 類路徑與 --root-prefix=S 的輸出同名，落在 S/claim 下。
        for key in [
            "runtime_root",
            "worktree_root",
            "isolation_root",
            "job_home_root",
            "skill_mount_root",
            "skill_cache_root",
            "candidate_test_root",
            "job_tmp_root",
            "attempt_objects_root",
            "release_probe_root",
        ] {
            assert_eq!(p[key], baseline["paths"][key], "{key}");
            assert!(p[key].as_str().unwrap().starts_with(&format!("{s}/claim/")));
        }
        assert!(config["core_uid"].is_null());
        assert_eq!(config["persona_uids"], json!({}));
        assert_eq!(config["uid_pools"], json!({}));
        assert_eq!(config["same_uid_execution_enabled"], true);
        assert_eq!(config["judgment_providers"], json!([]));
    }
}

#[test]
fn same_uid_config_loads_without_local_fallback_rewrite() {
    let (_t, output, config) = generate("/synthetic-s3/data", "/synthetic-r3/run");
    let loaded = thala_daemon::config::load_config(&output).expect("same-uid config loads");
    for key in [
        "credential_source_dir",
        "credential_cache_dir",
        "job_tmp_root",
    ] {
        let generated = config["paths"][key].as_str().unwrap();
        let actual = match key {
            "credential_source_dir" => &loaded.paths.credential_source_dir,
            "credential_cache_dir" => &loaded.paths.credential_cache_dir,
            _ => &loaded.paths.job_tmp_root,
        };
        assert_eq!(actual, generated, "{key}");
    }
}

#[test]
fn same_uid_flags_are_rejected_when_incomplete_relative_or_combined() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let acceptance = temp.path().join("acceptance.json");
    std::fs::write(&acceptance, "{}").unwrap();
    let acceptance = acceptance.to_str().unwrap().to_string();
    let cases: Vec<Vec<&str>> = vec![
        vec!["--same-uid-root", "/synthetic-s/d"],
        vec!["--same-uid-run", "/synthetic-r/d"],
        vec![
            "--same-uid-root",
            "rel/d",
            "--same-uid-run",
            "/synthetic-r/d",
        ],
        vec![
            "--same-uid-root",
            "/synthetic-s/d",
            "--same-uid-run",
            "rel/d",
        ],
        vec![
            "--same-uid-root",
            "/synthetic-s/d",
            "--same-uid-run",
            "/synthetic-r/d",
            "--codex-acceptance",
            &acceptance,
        ],
    ];
    for extra in cases {
        let result = run(&output, &extra);
        assert!(!result.status.success(), "{extra:?}");
        assert!(!output.exists(), "{extra:?}");
    }
}

#[test]
fn managed_release_requires_same_uid_and_preserves_other_fields() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("managed.json");
    let root = "/synthetic-managed/data";
    let run_root = "/synthetic-managed/run";
    let (_baseline_temp, _baseline_output, baseline) = generate(root, run_root);
    assert!(baseline.get("managed_release").is_none());
    let result = run(
        &output,
        &[
            "--same-uid-root",
            root,
            "--same-uid-run",
            run_root,
            "--managed-release",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut managed: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
    assert_eq!(
        managed.as_object_mut().unwrap().remove("managed_release"),
        Some(json!(true))
    );
    assert_eq!(managed, baseline);
    let loaded = thala_daemon::config::load_config(&output).unwrap();
    assert!(loaded.seeds_builtin_release());

    let rejected = temp.path().join("rejected.json");
    let result = run(&rejected, &["--managed-release"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("--same-uid"));
    assert!(!rejected.exists());

    let container = temp.path().join("container.json");
    assert!(run(&container, &[]).status.success());
    let value: Value = serde_json::from_slice(&std::fs::read(container).unwrap()).unwrap();
    assert!(value.get("managed_release").is_none());
}

#[test]
fn same_uid_sampling_and_docker_ack_require_explicit_consent() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("ack.json");
    let root = "/synthetic-ack/data";
    let run_root = "/synthetic-ack/run";
    let (_baseline_temp, _baseline_output, baseline) = generate(root, run_root);
    assert_eq!(baseline["egress_sampling"], false);
    assert_eq!(baseline["docker_api_reachable_ack"], false);
    let result = run(
        &output,
        &[
            "--same-uid-root",
            root,
            "--same-uid-run",
            run_root,
            "--docker-api-reachable-ack",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut acknowledged: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
    assert_eq!(acknowledged["docker_api_reachable_ack"], true);
    acknowledged["docker_api_reachable_ack"] = json!(false);
    assert_eq!(acknowledged, baseline);
    let loaded = thala_daemon::config::load_config(&output).unwrap();
    assert!(loaded.docker_api_reachable_ack);
    assert!(!loaded.egress_sampling);
}

#[test]
fn docker_ack_rejects_non_same_uid_and_container_defaults_are_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        vec!["--docker-api-reachable-ack"],
        vec![
            "--docker-api-reachable-ack",
            "--root-prefix",
            "/synthetic-root",
        ],
    ] {
        let output = temp.path().join("rejected.json");
        let result = run(&output, &args);
        assert!(!result.status.success());
        assert!(!output.exists());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--same-uid"));
    }
    let output = temp.path().join("container.json");
    assert!(run(&output, &[]).status.success());
    let config: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(config["egress_sampling"], true);
    assert_ne!(config["docker_api_reachable_ack"], true);
}

#[test]
fn same_uid_toolchain_uses_program_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("config.json");
    let prefix = "/synthetic-program";
    for same_uid in [true, false] {
        let mut args = vec!["--program-prefix", prefix];
        if same_uid {
            args.extend([
                "--same-uid-root",
                "/synthetic-data",
                "--same-uid-run",
                "/synthetic-run",
            ]);
        }
        assert!(run(&output, &args).status.success());
        let config = thala_daemon::config::load_config(&output).unwrap();
        let tools = &config.toolchain_executables;
        assert_eq!(tools.len(), if same_uid { 10 } else { 5 });
        let names: &[&str] = if same_uid {
            &[
                "cargo",
                "rustc",
                "cargo-clippy",
                "cargo-fmt",
                "clippy-driver",
                "rustdoc",
                "rustfmt",
            ]
        } else {
            &["cargo", "rustc"]
        };
        for name in names {
            assert_eq!(tools[*name], format!("{prefix}/rust/cargo/bin/{name}"));
        }
        assert_eq!(tools["node"], format!("{prefix}/node/bin/node"));
        assert_eq!(tools["git"], "/usr/bin/git");
        assert_eq!(tools["python3"], "/usr/bin/python3");
    }
}
