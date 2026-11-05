#![cfg(feature = "test-support")]
//! M5 WP14 daemon 端 judgment provider 測試。F-JPV13：逐列解析，壞列只停用並記 doctor。

use std::path::Path;

use serde_json::{json, Value};
use thala_daemon::config::{runtime_paths_from, DaemonConfig};
use thala_daemon::judgment_provider::{
    build_provider_table_doctors_for_test, build_provider_table_route_for_test,
};
use thala_domain::judgment::JudgmentPoint;
use thala_domain::judgment_provider::{provider_call_allowed, JudgmentCallDeferralReason};
use thala_domain::projection::DoctorKind;

fn daemon_config(root: &Path, providers: Vec<Value>, routes: Value) -> DaemonConfig {
    let paths = runtime_paths_from(&root.join("home"), &root.join("data"));
    serde_json::from_value(json!({
        "paths": paths,
        "repo_dir": root.join("repo"),
        "harness_tables": [],
        "persona_uids": {},
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {},
        "gate_timeout_secs": 60,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": 3600,
        "tick_interval_ms": 100,
        "worktree_capacity": 2,
        "job_git_identity": ["Test Agent", "agent@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {},
        "judgment_providers": providers,
        "shadow_routes": routes
    }))
    .expect("daemon config")
}

fn provider_row(provider_id: &str) -> Value {
    json!({
        "provider_id": provider_id,
        "kind": "jev",
        "model": "jev-latest",
        "qualification": {
            "model_rev": "jev-latest",
            "criteria_rev": "c1",
            "schema_rev": "s1",
            "domain": "thala",
            "dataset_rev": "d1"
        },
        "question_revision": "q1",
        "credential_file": "jev/key",
        "points": ["agent_model_selection"],
        "timeout_ms": 20_000,
        "connect_timeout_ms": 5_000,
        "max_attempts": 2,
        "max_calls_per_hour": 120,
        "monthly_cost_cap_micros": 5_000_000,
        "per_call_upper_bound_micros": 20_000
    })
}

fn doctor_details(root: &Path, providers: Vec<Value>) -> Vec<String> {
    build_provider_table_doctors_for_test(&daemon_config(root, providers, json!({})))
        .into_iter()
        .map(|entry| {
            assert_eq!(entry.kind, DoctorKind::JudgmentProviderDegraded);
            assert!(entry.claim.is_none());
            assert!(entry.job.is_none());
            entry.detail
        })
        .collect()
}

fn assert_detail(details: &[&str], provider_id: &str, category: &str) {
    assert!(
        details
            .iter()
            .any(|detail| detail.contains(provider_id) && detail.contains(category)),
        "缺少 {provider_id}/{category}：{details:?}"
    );
}

fn five_row_case(root: &Path) {
    let mut missing_cap = provider_row("jev-missing-cap");
    missing_cap
        .as_object_mut()
        .expect("object")
        .remove("monthly_cost_cap_micros");
    let mut zero_cap = provider_row("jev-zero-cap");
    zero_cap["monthly_cost_cap_micros"] = json!(0);
    let mut extra_field = provider_row("jev-extra");
    extra_field["bogus"] = json!(true);
    let mut bad_url = provider_row("jev-bad-url");
    bad_url["endpoint_url"] = json!("https://api.typesafe.ai.evil/v1/systemone");

    let config = daemon_config(
        root,
        vec![
            provider_row("jev-ok"),
            missing_cap,
            zero_cap,
            extra_field,
            bad_url,
        ],
        json!({
            "agent_model_selection": "jev-ok",
            "sizing_and_usage_forecast": "jev-missing-cap",
            "cost_control_option_evaluation": "jev-zero-cap",
            "model_capability_evidence": "jev-extra",
            "claim_or_skip": "jev-bad-url",
            "task_type_and_default_workflow": "not-in-config"
        }),
    );
    let doctors = build_provider_table_doctors_for_test(&config);
    assert_eq!(
        doctors.len(),
        4,
        "壞列各一筆 doctor，不讓整表失敗：{doctors:?}"
    );
    assert!(doctors.iter().all(|entry| {
        entry.kind == DoctorKind::JudgmentProviderDegraded
            && entry.claim.is_none()
            && entry.job.is_none()
    }));
    let details: Vec<&str> = doctors.iter().map(|entry| entry.detail.as_str()).collect();
    assert_detail(&details, "jev-missing-cap", "monthly_cost_cap");
    assert_detail(&details, "jev-zero-cap", "monthly_cost_cap");
    assert_detail(&details, "jev-extra", "deserialize");
    assert_detail(&details, "jev-bad-url", "endpoint");
    assert!(details.iter().all(|detail| {
        !detail.contains("jev-ok")
            && !detail.contains("api.typesafe.ai.evil")
            && !detail.contains("bogus")
    }));

    let (port, record) =
        build_provider_table_route_for_test(&config, JudgmentPoint::AgentModelSelection)
            .expect("合法列已註冊");
    assert_eq!(port.provider_id(), "jev-ok");
    assert_eq!(record.provider_id, "jev-ok");
    assert_eq!(record.monthly_cost_cap_micros, Some(5_000_000));
    assert_eq!(
        provider_call_allowed(&record, 0, u64::MAX - 1),
        Err(JudgmentCallDeferralReason::MonthlyCapReached)
    );
    for point in [
        JudgmentPoint::SizingAndUsageForecast,
        JudgmentPoint::CostControlOptionEvaluation,
        JudgmentPoint::ModelCapabilityEvidence,
        JudgmentPoint::ClaimOrSkip,
        JudgmentPoint::TaskTypeAndDefaultWorkflow,
    ] {
        assert_eq!(
            build_provider_table_route_for_test(&config, point).err(),
            Some(JudgmentCallDeferralReason::ProviderNotRegistered),
            "{point:?} 維持路由但未註冊"
        );
    }
    assert_eq!(
        build_provider_table_route_for_test(&config, JudgmentPoint::FailureClassification).err(),
        Some(JudgmentCallDeferralReason::Disabled)
    );
}

fn unlimited_case(root: &Path) {
    let mut unlimited = provider_row("jev-unlimited");
    unlimited["monthly_cost_cap_micros"] = json!("unlimited");
    unlimited["endpoint_url"] = json!("https://api.typesafe.ai/v1/systemone");
    let config = daemon_config(
        root,
        vec![unlimited],
        json!({"conflict_resolution_scope": "jev-unlimited"}),
    );
    assert_eq!(
        config.judgment_providers[0]["monthly_cost_cap_micros"], "unlimited",
        "前處理不得改寫設定原值"
    );
    assert!(build_provider_table_doctors_for_test(&config).is_empty());
    let (_port, record) =
        build_provider_table_route_for_test(&config, JudgmentPoint::ConflictResolutionScope)
            .expect("unlimited 列已註冊");
    assert_eq!(record.monthly_cost_cap_micros, Some(u64::MAX));
    assert_eq!(provider_call_allowed(&record, 0, u64::MAX - 1), Ok(()));
    assert_eq!(
        provider_call_allowed(&record, 120, 0),
        Err(JudgmentCallDeferralReason::HourlyCapReached)
    );
}

fn shape_rejections(root: &Path) {
    let mut slow = provider_row("jev-slow");
    slow["timeout_ms"] = json!(60_001);
    let mut attempts = provider_row("jev-attempts");
    attempts["max_attempts"] = json!(5);
    let mut zero_attempts = provider_row("jev-zero-attempts");
    zero_attempts["max_attempts"] = json!(0);
    let mut absolute = provider_row("jev-absolute");
    absolute["credential_file"] = json!("/jev/key");
    let mut parent = provider_row("jev-parent");
    parent["credential_file"] = json!("jev/../key");
    let mut second_dup = provider_row("jev-dup");
    second_dup["monthly_cost_cap_micros"] = json!(9_000_000);
    let config = daemon_config(
        root,
        vec![
            slow,
            attempts,
            zero_attempts,
            absolute,
            parent,
            provider_row("jev-dup"),
            second_dup,
            Value::Null,
        ],
        json!({"agent_model_selection": "jev-dup"}),
    );
    let doctors = build_provider_table_doctors_for_test(&config);
    let details: Vec<String> = doctors.into_iter().map(|entry| entry.detail).collect();
    assert_eq!(details.len(), 7, "{details:?}");
    let detail_refs: Vec<&str> = details.iter().map(String::as_str).collect();
    assert_detail(&detail_refs, "jev-slow", "timeout_ms");
    assert_detail(&detail_refs, "jev-attempts", "max_attempts");
    assert_detail(&detail_refs, "jev-zero-attempts", "max_attempts");
    assert_detail(&detail_refs, "jev-absolute", "credential_file");
    assert_detail(&detail_refs, "jev-parent", "credential_file");
    assert_detail(&detail_refs, "jev-dup", "duplicate_provider_id");
    assert_detail(&detail_refs, "unknown", "deserialize");
    assert!(detail_refs
        .iter()
        .all(|detail| !detail.contains("/jev/key") && !detail.contains("jev/../key")));

    let (dup_port, dup_record) =
        build_provider_table_route_for_test(&config, JudgmentPoint::AgentModelSelection)
            .expect("重複 provider_id 時第一列維持已註冊，只停用後者");
    assert_eq!(dup_port.provider_id(), "jev-dup");
    assert_eq!(dup_record.monthly_cost_cap_micros, Some(5_000_000));

    let mut at_limit = provider_row("jev-timeout-ok");
    at_limit["timeout_ms"] = json!(60_000);
    at_limit["max_attempts"] = json!(4);
    let mut one_attempt = provider_row("jev-one-attempt");
    one_attempt["max_attempts"] = json!(1);
    assert!(doctor_details(root, vec![at_limit, one_attempt]).is_empty());
}

#[test]
fn m5_jpv13_strict_endpoint_and_config_tolerance() {
    let root = tempfile::tempdir().expect("tempdir");
    let root = root.path();
    five_row_case(root);
    unlimited_case(root);
    shape_rejections(root);
}
