#![cfg(feature = "test-support")]

use std::collections::BTreeMap;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn assignments(path: PathBuf) -> BTreeMap<String, String> {
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

#[test]
fn m5_wp14_uids_env_has_judgment_accounts() {
    let values = assignments(repo_root().join("docker/uids.env"));
    assert_eq!(
        values.get("THALA_JUDGMENT_UID").map(String::as_str),
        Some("23013")
    );
    assert_eq!(
        values.get("THALA_JUDGMENT_PROXY_UID").map(String::as_str),
        Some("23014")
    );

    for (key, value) in &values {
        if key.ends_with("_UIDS") {
            let pool = value
                .split_whitespace()
                .map(|uid| uid.parse::<u32>().expect("numeric UID pool entry"))
                .collect::<Vec<_>>();
            assert!(!pool.contains(&23013), "judgment UID overlaps {key}");
            assert!(!pool.contains(&23014), "judgment-proxy UID overlaps {key}");
        }
    }
}

#[test]
fn m5_wp14_create_accounts_lists_judgment_accounts() {
    let path = repo_root().join("docker/create-accounts.py");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));

    // The script has no dry-run mode; assert its fixed-account declarations directly.
    assert!(
        source.contains("(\"THALA_JUDGMENT_UID\", \"thala-judgment\")"),
        "fixed judgment account is not declared"
    );
    assert!(
        source.contains("(\"THALA_JUDGMENT_PROXY_UID\", \"thala-judgment-proxy\")"),
        "fixed judgment-proxy account is not declared"
    );
}

/// 以 `docker/generate-default-config.py` 產生容器預設設定到 tempdir（不碰真實 $HOME）。
#[cfg(unix)]
fn generate_default_config(root: &std::path::Path) -> PathBuf {
    let repo = repo_root();
    let destination = root.join("daemon.json");
    let output = std::process::Command::new("python3")
        .arg(repo.join("docker/generate-default-config.py"))
        .arg(repo.join("crates/thala-daemon/harness"))
        .arg(&destination)
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("run generate-default-config.py");
    assert!(
        output.status.success(),
        "generate-default-config.py failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    destination
}

#[cfg(unix)]
fn shadow_points() -> std::collections::BTreeSet<thala_domain::judgment::JudgmentPoint> {
    use thala_domain::judgment::JudgmentPoint;
    [
        JudgmentPoint::SizingAndUsageForecast,
        JudgmentPoint::AgentModelSelection,
        JudgmentPoint::CostControlOptionEvaluation,
        JudgmentPoint::ModelCapabilityEvidence,
    ]
    .into_iter()
    .collect()
}

#[test]
#[cfg(unix)]
fn m5_wp14_default_config_judgment_rows() {
    use serde_json::{json, Value};
    use thala_daemon::config::load_config;
    use thala_daemon::judgment_provider::{
        build_provider_table_doctors_for_test, build_provider_table_route_for_test,
    };
    use thala_domain::judgment::JudgmentPoint;
    use thala_domain::judgment_provider::JudgmentCallDeferralReason;
    use thala_domain::projection::DoctorKind;

    let root = tempfile::tempdir().expect("tempdir");
    let destination = generate_default_config(root.path());
    let raw: Value = serde_json::from_slice(&std::fs::read(&destination).unwrap()).unwrap();

    assert_eq!(raw["shadow_recording"], json!(true));
    assert_eq!(raw["judgment_proxy_port"], json!(39443));
    assert_eq!(raw["shadow_queue_capacity"], json!(1024));

    let rows = raw["judgment_providers"]
        .as_array()
        .expect("judgment_providers must be an array");
    assert_eq!(rows.len(), 1, "container default has exactly one jev row");
    let row = &rows[0];
    assert_eq!(row["provider_id"], json!("jev"));
    assert_eq!(row["kind"], json!("jev"));
    assert_eq!(row["model"], json!("jev-latest"));
    assert_eq!(row["question_revision"], json!("m5-q-1"));
    assert_eq!(row["credential_file"], json!("jev/key"));
    assert_eq!(row["timeout_ms"], json!(20_000));
    assert_eq!(row["connect_timeout_ms"], json!(5_000));
    assert_eq!(row["max_attempts"], json!(2));
    assert_eq!(row["max_calls_per_hour"], json!(120));
    assert_eq!(row["per_call_upper_bound_micros"], json!(300));
    // owner 未填上限前預設 0＝不註冊（WP14-0 裁決 3 (a)）。
    assert_eq!(row["monthly_cost_cap_micros"], json!(0));
    assert!(
        row.get("endpoint_url").is_none(),
        "use the program default endpoint"
    );
    let points: std::collections::BTreeSet<JudgmentPoint> =
        serde_json::from_value(row["points"].clone()).expect("points are judgment points");
    assert_eq!(points, shadow_points());
    assert_eq!(
        row["qualification"],
        json!({
            "model_rev": "jev-latest",
            "criteria_rev": "m5-q-1",
            "schema_rev": "m5-outbound-1",
            "domain": "thala",
            "dataset_rev": "m5-dataset-1",
        })
    );

    let routes = raw["shadow_routes"]
        .as_object()
        .expect("shadow_routes must be an object");
    assert_eq!(routes.len(), 4);
    for point in shadow_points() {
        let key = serde_json::to_value(point).unwrap();
        assert_eq!(routes.get(key.as_str().unwrap()), Some(&json!("jev")));
    }

    // 解析後的 provider table：預設列 cap＝0 → 未註冊，四點路由皆回 ProviderNotRegistered。
    let config = load_config(&destination).expect("generated default config must load");
    let doctors = build_provider_table_doctors_for_test(&config);
    assert!(
        doctors
            .iter()
            .any(|entry| entry.kind == DoctorKind::JudgmentProviderDegraded),
        "unregistered jev row must surface a doctor entry"
    );
    for point in shadow_points() {
        assert!(matches!(
            build_provider_table_route_for_test(&config, point),
            Err(JudgmentCallDeferralReason::ProviderNotRegistered)
        ));
    }
}

#[test]
#[cfg(unix)]
fn m5_wp14_default_config_unlimited_cap_registers_jev() {
    use serde_json::{json, Value};
    use thala_daemon::config::load_config;
    use thala_daemon::judgment_provider::{
        build_provider_table_doctors_for_test, build_provider_table_route_for_test,
    };
    use thala_domain::projection::DoctorKind;

    let root = tempfile::tempdir().expect("tempdir");
    let destination = generate_default_config(root.path());
    let mut raw: Value = serde_json::from_slice(&std::fs::read(&destination).unwrap()).unwrap();
    // owner 啟用（m5-owner-58）：明示 "unlimited" 才註冊；換成 0 以外的數字亦可。
    raw["judgment_providers"][0]["monthly_cost_cap_micros"] = json!("unlimited");
    std::fs::write(&destination, serde_json::to_vec(&raw).unwrap()).unwrap();

    let config = load_config(&destination).expect("config with unlimited cap must load");
    let doctors = build_provider_table_doctors_for_test(&config);
    assert!(
        !doctors
            .iter()
            .any(|entry| entry.kind == DoctorKind::JudgmentProviderDegraded),
        "unlimited cap must register jev without a degraded doctor entry"
    );
    for point in shadow_points() {
        let (_, record) = match build_provider_table_route_for_test(&config, point) {
            Ok(routed) => routed,
            Err(reason) => panic!("point {point:?} must route to jev, got {reason:?}"),
        };
        assert_eq!(record.provider_id, "jev");
        assert_eq!(record.max_calls_per_hour, 120);
    }
}
