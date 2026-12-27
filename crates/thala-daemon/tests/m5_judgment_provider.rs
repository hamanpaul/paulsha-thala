#![cfg(feature = "test-support")]
//! M5 WP14 daemon 端 judgment provider 測試。F-JPV13：逐列解析，壞列只停用並記 doctor。

use std::path::Path;

use serde_json::{json, Value};
use thala_daemon::config::{runtime_paths_from, DaemonConfig};
#[cfg(unix)]
use thala_daemon::judgment_provider::JudgmentProviderPort;
use thala_daemon::judgment_provider::{
    build_provider_table_doctors_for_test, build_provider_table_route_for_test,
};
#[cfg(unix)]
use thala_domain::agent::HarnessKind;
use thala_domain::judgment::JudgmentPoint;
#[cfg(unix)]
use thala_domain::judgment::JudgmentReply;
use thala_domain::judgment_provider::{provider_call_allowed, JudgmentCallDeferralReason};
#[cfg(unix)]
use thala_domain::judgment_provider::{
    JudgmentModelRef, JudgmentOutboundRecord, JudgmentProviderRecord,
};
#[cfg(unix)]
use thala_domain::persona::Persona;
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

#[cfg(unix)]
fn jev_record(timeout_ms: u32) -> JudgmentProviderRecord {
    serde_json::from_value({
        let mut row = provider_row("jev-test");
        row["timeout_ms"] = json!(timeout_ms);
        row["question_revision"] = json!("m5-q-1");
        row
    })
    .expect("valid JEV record")
}

#[cfg(unix)]
fn selection_body() -> JudgmentOutboundRecord {
    JudgmentOutboundRecord::AgentModelSelection {
        persona: Persona::Builder,
        eligible: vec![JudgmentModelRef {
            harness: HarnessKind::Codex,
            model: "gpt-6.1-sol".to_owned(),
        }],
    }
}

/// `JevJudgmentPort` 清空環境、argv 以 `-q` 起頭，只能 exec 新寫的 fake curl。檔案由子程序 `/bin/sh`
/// 寫入：本程序從不持有它的寫入 fd，其他測試執行緒 fork 的子程序便無從繼承，exec 不會遇到 ETXTBSY
/// （同 `core_loop` 的 `m5_wp14_tests::write_fake_curl`）。`set -C` 保留「不覆寫」語意。
#[cfg(unix)]
fn write_fake_curl(directory: &Path, script_body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = directory.join("fake-curl");
    let status = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
            "write-fake-curl",
        ])
        .arg(&path)
        .arg(format!("#!/bin/sh\nset -eu\n{script_body}\n"))
        .env_clear()
        .status()
        .expect("spawn fake curl writer");
    assert!(status.success(), "write fake curl: {status}");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
        .expect("chmod fake curl");
    path
}

/// astra#6：curl 自行逾時（exit 28，非外部 watchdog）必須記成 Timeout；代理拒絕（CONNECT 403）優先。
#[cfg(unix)]
#[test]
fn m5_wp14_jev_fake_curl_self_timeout_exit_28() {
    use thala_daemon::judgment_provider::JevJudgmentPort;
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind;

    let root = tempfile::tempdir().expect("tempdir");
    for (name, script_body, expected) in [
        (
            "self-timeout",
            "cat >/dev/null\nprintf '\\n127.0.0.1:43210 200 000'\nexit 28",
            JudgmentCallOutcomeKind::Timeout,
        ),
        (
            "refused-then-28",
            "cat >/dev/null\nprintf '\\n127.0.0.1:43210 403 000'\nexit 28",
            JudgmentCallOutcomeKind::ProxyRefused,
        ),
    ] {
        let case_dir = root.path().join(name);
        std::fs::create_dir(&case_dir).expect("case dir");
        let body_dir = case_dir.join("body");
        std::fs::create_dir(&body_dir).expect("body dir");
        let key_path = case_dir.join("key");
        std::fs::write(&key_path, "SENTINELabcdefgh1234\n").expect("fake key");
        let curl_path = write_fake_curl(&case_dir, script_body);
        let provider = JevJudgmentPort::for_test(
            jev_record(10_000),
            curl_path,
            body_dir,
            key_path,
            Vec::new(),
            None,
        );
        let (reply, call) = provider.ask("shadow-28", &selection_body(), 1, 2_000);
        assert_eq!(reply, JudgmentReply::Unavailable, "{name}");
        assert_eq!(call.outcome, expected, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn m5_wp14_jev_fake_curl_answer_and_cleanup() {
    use thala_daemon::judgment_provider::JevJudgmentPort;

    let root = tempfile::tempdir().expect("tempdir");
    let root = root.path();
    let body_dir = root.join("body");
    std::fs::create_dir(&body_dir).expect("body dir");
    let key_path = root.join("key");
    std::fs::write(&key_path, "SENTINELabcdefgh1234\n").expect("fake key");
    let env_path = root.join("environment");
    let stdin_path = root.join("stdin");
    let captured_body = root.join("request-body");
    let script = format!(
        "unset PWD\nenv | sed 's/=.*//' | sort > '{}'\ncat > '{}'\nbody=\nwhile [ \"$#\" -gt 0 ]; do\n  if [ \"$1\" = --data-binary ]; then body=${{2#@}}; fi\n  shift\ndone\ncat \"$body\" > '{}'\nprintf '%s\\n' '{{\"model\":\"jev-1.14.0\",\"usage\":{{\"input_tokens\":433,\"output_tokens\":75}},\"answers\":{{\"pick\":{{\"type\":\"choice\",\"choice\":\"codex:gpt-6.1-sol\",\"confidence\":0.88,\"probabilities\":{{}}}},\"usage_over_budget\":{{\"type\":\"noul\",\"noul\":0.49}}}}}}'\nprintf '127.0.0.1:43210 200 200'",
        env_path.display(), stdin_path.display(), captured_body.display()
    );
    let curl_path = write_fake_curl(root, &script);
    let provider = JevJudgmentPort::for_test(
        jev_record(10_000),
        curl_path,
        body_dir.clone(),
        key_path,
        Vec::new(),
        None,
    );

    let (reply, call) = provider.ask("shadow-42", &selection_body(), 1, 2_000);
    assert!(matches!(reply, JudgmentReply::Answer { .. }), "{reply:?}");
    assert_eq!(
        call.outcome,
        thala_domain::judgment_provider::JudgmentCallOutcomeKind::Answer
    );
    assert_eq!(call.shadow, "shadow-42");
    assert_eq!(call.provider_id, "jev-test");
    assert_eq!(call.attempt, 1);
    assert_eq!(call.local_addr.as_deref(), Some("127.0.0.1:43210"));
    assert_eq!(
        (call.input_tokens, call.output_tokens),
        (Some(433), Some(75))
    );
    assert_eq!(call.cost_micros, 0);
    assert!(call.proxy_event.is_none());
    assert_eq!(
        std::fs::read_to_string(&stdin_path).unwrap(),
        "header = \"Authorization: Bearer SENTINELabcdefgh1234\"\n"
    );
    assert_eq!(
        std::fs::read_to_string(&env_path).unwrap(),
        "LANG\nPATH\n",
        "curl env must contain only PATH and LANG"
    );
    let request: Value = serde_json::from_slice(&std::fs::read(&captured_body).unwrap()).unwrap();
    assert_eq!(request["model"], "jev-latest");
    assert_eq!(
        std::fs::read_dir(&body_dir).unwrap().count(),
        0,
        "request body must be removed after curl exits"
    );
}

#[cfg(unix)]
#[test]
fn m5_jpv5_provider_contract_suite_jev_and_fake() {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use thala_daemon::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
    use thala_daemon::judgment_provider::{JevJudgmentPort, JudgmentProviderPort};
    use thala_domain::judgment::QualificationKey;
    use thala_domain::judgment_provider::{JudgmentCallOutcomeKind, JudgmentProviderCallRecord};

    #[derive(Debug, Clone, Copy)]
    enum Behavior {
        Answer,
        Timeout,
        Unavailable,
        NotQualified,
        TransportError,
        HttpError,
        RateLimited,
        MalformedReply,
        ProxyRefused,
    }

    fn qualification() -> QualificationKey {
        QualificationKey {
            model_rev: "jev-latest".to_owned(),
            criteria_rev: "c1".to_owned(),
            schema_rev: "s1".to_owned(),
            domain: "thala".to_owned(),
            dataset_rev: "d1".to_owned(),
        }
    }

    fn assert_call_identity(call: &JudgmentProviderCallRecord, shadow: &str, attempt: u32) {
        assert_eq!(call.provider_id, "jev-contract");
        assert_eq!(call.shadow, shadow);
        assert_eq!(call.attempt, attempt);
        assert!(call.started_unix_ms <= call.finished_unix_ms);
        assert_eq!(call.endpoint_host, "api.typesafe.ai");
    }

    // The exact same assertions exercise each implementation through its public port.
    fn contract_suite(
        make: impl Fn(Behavior) -> Arc<dyn JudgmentProviderPort>,
        expected: &[(Behavior, JudgmentCallOutcomeKind)],
    ) {
        let qualification = qualification();
        let point = JudgmentPoint::AgentModelSelection;
        for (index, (behavior, expected_outcome)) in expected.iter().enumerate() {
            let provider = make(*behavior);
            assert!(provider.supports(point));
            assert_eq!(
                provider.declared_qualification(point),
                Some(qualification.clone())
            );
            assert!(!provider.supports(JudgmentPoint::ConflictResolutionScope));
            assert_eq!(
                provider.declared_qualification(JudgmentPoint::ConflictResolutionScope),
                None
            );
            let shadow = format!("contract-{index}");
            let started = Instant::now();
            let (reply, call) = provider.ask(&shadow, &selection_body(), 1, 25);
            assert!(started.elapsed() < Duration::from_secs(15));
            assert_eq!(call.outcome, *expected_outcome, "{behavior:?}: {call:?}");
            assert_call_identity(&call, &shadow, 1);
            assert!(!format!("{reply:?}{call:?}").contains("SENTINEL"));
            match expected_outcome {
                JudgmentCallOutcomeKind::Answer => {
                    assert!(matches!(reply, JudgmentReply::Answer { .. }));
                }
                JudgmentCallOutcomeKind::NotQualified => {
                    assert_eq!(reply, JudgmentReply::NotQualified);
                }
                _ => assert_eq!(reply, JudgmentReply::Unavailable),
            }
        }
    }

    let root = tempfile::tempdir().expect("tempdir");
    let fake_cases = [
        (Behavior::Answer, JudgmentCallOutcomeKind::Answer),
        (Behavior::Timeout, JudgmentCallOutcomeKind::Timeout),
        (
            Behavior::TransportError,
            JudgmentCallOutcomeKind::TransportError,
        ),
        (Behavior::HttpError, JudgmentCallOutcomeKind::HttpError),
        (Behavior::RateLimited, JudgmentCallOutcomeKind::RateLimited),
        (
            Behavior::MalformedReply,
            JudgmentCallOutcomeKind::MalformedReply,
        ),
        (
            Behavior::ProxyRefused,
            JudgmentCallOutcomeKind::ProxyRefused,
        ),
        (Behavior::Unavailable, JudgmentCallOutcomeKind::Unavailable),
        (
            Behavior::NotQualified,
            JudgmentCallOutcomeKind::NotQualified,
        ),
    ];
    contract_suite(
        |behavior| {
            let fake_behavior = match behavior {
                Behavior::Answer => FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Answer {
                        value: json!({"pick": "codex:gpt-6.1-sol"}),
                        qualification: qualification(),
                    },
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: Some(433),
                    output_tokens: Some(75),
                },
                Behavior::Timeout => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Timeout)
                }
                Behavior::TransportError => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::TransportError)
                }
                Behavior::HttpError => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::HttpError)
                }
                Behavior::RateLimited => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::RateLimited)
                }
                Behavior::MalformedReply => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::MalformedReply)
                }
                Behavior::ProxyRefused => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::ProxyRefused)
                }
                Behavior::Unavailable => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Unavailable)
                }
                Behavior::NotQualified => {
                    FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::NotQualified)
                }
            };
            Arc::new(FakeJudgmentPort::new(
                "jev-contract",
                BTreeSet::from([JudgmentPoint::AgentModelSelection]),
                qualification(),
                [fake_behavior],
            ))
        },
        &fake_cases,
    );

    let jev_cases = [
        (Behavior::Answer, JudgmentCallOutcomeKind::Answer),
        (Behavior::Unavailable, JudgmentCallOutcomeKind::Unavailable),
        (
            Behavior::TransportError,
            JudgmentCallOutcomeKind::TransportError,
        ),
        (Behavior::HttpError, JudgmentCallOutcomeKind::HttpError),
        (Behavior::RateLimited, JudgmentCallOutcomeKind::RateLimited),
        (
            Behavior::MalformedReply,
            JudgmentCallOutcomeKind::MalformedReply,
        ),
        (
            Behavior::ProxyRefused,
            JudgmentCallOutcomeKind::ProxyRefused,
        ),
        (Behavior::Timeout, JudgmentCallOutcomeKind::Timeout),
    ];
    contract_suite(
        |behavior| {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static CASE_ID: AtomicUsize = AtomicUsize::new(0);
            let case_dir = root
                .path()
                .join(format!("jev-{}", CASE_ID.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&case_dir).expect("case directory");
            let body_dir = case_dir.join("body");
            std::fs::create_dir(&body_dir).expect("body directory");
            let key_path = case_dir.join("key");
            if !matches!(behavior, Behavior::Unavailable) {
                std::fs::write(&key_path, "SENTINELabcdefgh1234\n").expect("fake key");
            }
            let script_body = match behavior {
                Behavior::Answer => "printf '%s\\n' '{\"model\":\"jev-1.14.0\",\"usage\":{\"input_tokens\":433,\"output_tokens\":75},\"answers\":{\"pick\":{\"type\":\"choice\",\"choice\":\"codex:gpt-6.1-sol\",\"confidence\":0.88,\"probabilities\":{}},\"usage_over_budget\":{\"type\":\"noul\",\"noul\":0.49}}}'\nprintf '127.0.0.1:43210 200 200'",
                Behavior::Timeout => "sleep 10",
                Behavior::Unavailable => "exit 0",
                Behavior::TransportError => "exit 7",
                Behavior::HttpError => "printf 'HTTP error'\nprintf '\\n127.0.0.1:43210 200 500'",
                Behavior::RateLimited => "printf 'rate limited'\nprintf '\\n127.0.0.1:43210 200 429'",
                Behavior::MalformedReply => "printf 'not-json'\nprintf '\\n127.0.0.1:43210 200 200'",
                Behavior::ProxyRefused => "printf '\\n127.0.0.1:43210 403 000'",
                Behavior::NotQualified => unreachable!(),
            };
            // 真的 curl 會先從 stdin 讀完設定（金鑰標頭）。fake 若不讀就結束，port 寫標頭時
            // 可能已經沒有讀端而得到 EPIPE，呼叫被記成 TransportError——在 CPU 少的機器上
            // 子程序常先跑完。所以每個 fake 先把 stdin 讀到 EOF，再輸出它要模擬的回應。
            let script_body = format!("cat >/dev/null\n{script_body}");
            let curl_path = write_fake_curl(&case_dir, &script_body);
            let mut record = jev_record(25);
            record.provider_id = "jev-contract".to_owned();
            Arc::new(JevJudgmentPort::for_test(
                record,
                curl_path,
                body_dir,
                key_path,
                Vec::new(),
                None,
            ))
        },
        &jev_cases,
    );
}

// ---- WP14-29：daemon 啟動接線（記憶體衛生、panic hook、worker 與代理啟停） ----

const WP14_CHILD_ENV: &str = "THALA_WP14_29_CHILD";
const WP14_SENTINEL: &str = "SENTINEL-KEY-wp14-29-abcdef0123456789";

/// 以同一個測試二進位重跑指定測試作為子行程；子行程只在 `WP14_CHILD_ENV` 設定時執行本體。
fn run_child(test_name: &str, extra_env: &[(&str, &str)]) -> std::process::Output {
    let mut command = std::process::Command::new(std::env::current_exe().expect("test exe"));
    command
        .args(["--exact", test_name, "--nocapture", "--test-threads=1"])
        .env(WP14_CHILD_ENV, "1");
    for (name, value) in extra_env {
        command.env(name, value);
    }
    command.output().expect("spawn child")
}

#[cfg(target_os = "linux")]
#[test]
fn m5_wp14_hardening_sets_core_limit_and_dumpable() {
    if std::env::var_os(WP14_CHILD_ENV).is_some() {
        thala_daemon::judgment_provider::harden_process().expect("harden");
        let limits = std::fs::read_to_string("/proc/self/limits").expect("limits");
        let core = limits
            .lines()
            .find(|line| line.starts_with("Max core file size"))
            .expect("core line");
        let fields: Vec<&str> = core.split_whitespace().collect();
        // "Max core file size <soft> <hard> bytes"
        assert_eq!(&fields[4..6], ["0", "0"], "{core}");
        assert_eq!(
            thala_daemon::judgment_provider::process_dumpable(),
            Some(false)
        );
        println!("WP14_HARDEN_OK");
        return;
    }
    let output = run_child("m5_wp14_hardening_sets_core_limit_and_dumpable", &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("WP14_HARDEN_OK"));
    // 父行程未被改動：沒有呼叫 hardening 時 dumpable 仍為預設。
    assert_ne!(
        thala_daemon::judgment_provider::process_dumpable(),
        Some(false)
    );
}

#[test]
fn m5_wp14_panic_hook_never_prints_key() {
    struct Holder {
        _key: String,
    }
    if std::env::var_os(WP14_CHILD_ENV).is_some() {
        thala_daemon::judgment_provider::install_panic_hook();
        let holder = Holder {
            _key: WP14_SENTINEL.to_owned(),
        };
        // 非字串 payload：只能印佔位字樣，不得印 Debug。
        let _ = std::panic::catch_unwind(|| {
            std::panic::panic_any(WP14_SENTINEL.len());
        });
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _inside = &holder;
            panic!("shadow worker boom");
        }));
        eprintln!("CHILD_DONE");
        return;
    }
    let output = run_child(
        "m5_wp14_panic_hook_never_prints_key",
        &[("RUST_BACKTRACE", "1")],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("CHILD_DONE"), "{stderr}");
    assert!(stderr.contains("panicked at"), "{stderr}");
    assert!(stderr.contains("shadow worker boom"), "{stderr}");
    assert!(!stderr.contains(WP14_SENTINEL), "{stderr}");
    assert!(!stderr.contains("stack backtrace"), "{stderr}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "judgment proxy 依賴 Linux UID 隔離；非 Unix 會刻意停用 provider"
)]
fn m5_wp14_proxy_not_started_without_registered_provider() {
    use thala_daemon::judgment_provider::JudgmentRuntimeReceipt;
    let root = tempfile::tempdir().expect("tempdir");
    let proxy_binary = root.path().join("absent-judgment-proxy");
    let mut config = daemon_config(root.path(), vec![], json!({}));
    config.shadow_poll_secs = 1;
    std::fs::create_dir_all(
        Path::new(&config.paths.state_db)
            .parent()
            .expect("db parent"),
    )
    .expect("state dir");
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db))
        .expect("create store");
    drop(connection);

    let runtime =
        JudgmentRuntimeReceipt::start(&config, &Default::default(), &proxy_binary).expect("start");
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(!runtime.proxy_started(), "無註冊 provider 不得啟動代理");
    assert!(runtime.worker_running(), "worker 仍須運作以排空佇列");
    assert!(
        runtime
            .doctor_entries()
            .iter()
            .all(|entry| entry.kind != DoctorKind::ShadowWriteFailed),
        "{:?}",
        runtime.doctor_entries()
    );
    runtime.shutdown();

    // 反例：有已註冊 provider 時才啟動代理（二進位不存在只記 doctor，不 panic）。
    let registered = daemon_config(
        root.path(),
        vec![provider_row("jev")],
        json!({"agent_model_selection": "jev"}),
    );
    let runtime = JudgmentRuntimeReceipt::start(&registered, &Default::default(), &proxy_binary)
        .expect("start");
    assert!(runtime.proxy_started());
    runtime.shutdown();
}

#[cfg(unix)]
fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

#[cfg(unix)]
fn wait_for_pid_file(path: &Path) -> u32 {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(contents) = std::fs::read_to_string(path) {
            if let Ok(pid) = contents.trim().parse() {
                return pid;
            }
        }
        assert!(Instant::now() < deadline, "fake curl 未建立 PID 樣本");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// F-JPV1 非容器半邊：20 次 fake curl 呼叫期間取樣 process argv、env 與 fd，
/// 並確認 request body 及呼叫結果不含哨兵金鑰。容器端 DB／log／proxy 取證由 RC 驗收完成。
#[cfg(unix)]
#[test]
fn m5_jpv1_judgment_key_never_in_argv_env_log_db_or_evidence() {
    use std::sync::Arc;

    use thala_daemon::judgment_provider::JevJudgmentPort;
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind;

    const SENTINEL: &str = "SENTINEL-JPV1-secret_0123456789";
    let root = tempfile::tempdir().expect("tempdir");
    let root = root.path();
    let body_dir = root.join("bodies");
    std::fs::create_dir(&body_dir).expect("body directory");
    let key_path = root.join("fake-key");
    std::fs::write(&key_path, format!("{SENTINEL}\n")).expect("fake key");

    for index in 0..20 {
        let case_dir = root.join(format!("call-{index}"));
        std::fs::create_dir(&case_dir).expect("case directory");
        let pid_path = case_dir.join("curl.pid");
        let release_path = case_dir.join("release");
        let pid_q = shell_quote(&pid_path);
        let release_q = shell_quote(&release_path);
        let response = match index % 6 {
            0 => {
                r#"printf '%s\n' '{"model":"jev-1.14.0","usage":{"input_tokens":1,"output_tokens":1},"answers":{"pick":{"type":"choice","choice":"codex:gpt-6.1-sol","confidence":0.8,"probabilities":{}},"usage_over_budget":{"type":"noul","noul":0.1}}}'
printf '127.0.0.1:43210 200 200'"#
            }
            1 => {
                r#"printf 'rate limited'
printf '\n127.0.0.1:43210 200 429'"#
            }
            2 => {
                r#"printf 'server error'
printf '\n127.0.0.1:43210 200 503'"#
            }
            3 => {
                r#"printf 'not-json'
printf '\n127.0.0.1:43210 200 200'"#
            }
            4 => r#"printf '\n127.0.0.1:43210 403 000'"#,
            _ => {
                r#"printf '%s\n' '{"model":"jev-1.14.0","usage":{"input_tokens":1,"output_tokens":1},"answers":{"pick":{"type":"choice","choice":"codex:gpt-6.1-sol","confidence":0.8,"probabilities":{}},"usage_over_budget":{"type":"noul","noul":0.1}}}'
printf '127.0.0.1:43210 200 200'"#
            }
        };
        let wait = if index == 0 {
            "while :; do sleep 0.01; done".to_owned()
        } else {
            format!("while [ ! -e {release_q} ]; do sleep 0.01; done")
        };
        // 和其他 fake curl 一樣先讀完標頭，避免父程序還在寫入時提前結束。
        let script = format!("cat >/dev/null\nprintf '%s\\n' \"$$\" > {pid_q}\n{wait}\n{response}");
        let curl_path = write_fake_curl(&case_dir, &script);
        let mut record = jev_record(1_000);
        record.provider_id = "jev-jpv1".to_owned();
        let provider = Arc::new(JevJudgmentPort::for_test(
            record,
            curl_path,
            body_dir.clone(),
            key_path.clone(),
            Vec::new(),
            None,
        ));
        let shadow_id = format!("jpv1-{index}");
        let shadow_for_call = shadow_id.clone();
        let call_thread =
            std::thread::spawn(move || provider.ask(&shadow_for_call, &selection_body(), 1, 1_000));

        let pid = wait_for_pid_file(&pid_path);
        let proc_dir = Path::new("/proc").join(pid.to_string());
        let cmdline = std::fs::read(proc_dir.join("cmdline")).expect("curl cmdline");
        let environ = std::fs::read(proc_dir.join("environ")).expect("curl environ");
        assert!(!String::from_utf8_lossy(&cmdline).contains(SENTINEL));
        assert!(!String::from_utf8_lossy(&environ).contains(SENTINEL));
        let fd_dir = proc_dir.join("fd");
        let mut stdin_is_pipe = false;
        for fd in std::fs::read_dir(&fd_dir).expect("curl fd directory") {
            let fd = fd.expect("fd entry").path();
            let target = std::fs::read_link(&fd).expect("fd link");
            let target = target.to_string_lossy();
            assert!(!target.contains(SENTINEL));
            assert!(!target.contains(key_path.to_string_lossy().as_ref()));
            if fd.file_name().is_some_and(|name| name == "0") {
                stdin_is_pipe = target.starts_with("pipe:[");
            }
        }
        assert!(stdin_is_pipe, "curl stdin 必須是 pipe");
        for body in std::fs::read_dir(&body_dir).expect("body directory") {
            let body = std::fs::read(body.expect("body entry").path()).expect("request body");
            assert!(!String::from_utf8_lossy(&body).contains(SENTINEL));
        }
        if index != 0 {
            std::fs::write(&release_path, b"continue").expect("release fake curl");
        }

        let (reply, call) = call_thread.join().expect("JEV call thread");
        assert!(!format!("{reply:?}{call:?}").contains(SENTINEL));
        let expected = if index == 0 {
            JudgmentCallOutcomeKind::Timeout
        } else {
            match index % 6 {
                1 => JudgmentCallOutcomeKind::RateLimited,
                2 => JudgmentCallOutcomeKind::HttpError,
                3 => JudgmentCallOutcomeKind::MalformedReply,
                4 => JudgmentCallOutcomeKind::ProxyRefused,
                _ => JudgmentCallOutcomeKind::Answer,
            }
        };
        assert_eq!(call.outcome, expected, "call {index}: {call:?}");
        assert!(std::fs::read_dir(&body_dir)
            .expect("body directory")
            .next()
            .is_none());
    }

    // Existing WP14 unit fixtures cover key Debug redaction, panic-hook output (including
    // RUST_BACKTRACE=1), RLIMIT_CORE=0 and PR_GET_DUMPABLE=0; include the process checks here.
    for fixture in [
        "m5_wp14_panic_hook_never_prints_key",
        "m5_wp14_hardening_sets_core_limit_and_dumpable",
    ] {
        let extra = if fixture == "m5_wp14_panic_hook_never_prints_key" {
            vec![("RUST_BACKTRACE", "1")]
        } else {
            Vec::new()
        };
        let output = run_child(fixture, &extra);
        assert!(
            output.status.success(),
            "{fixture} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains(SENTINEL));
    }

    // The source key is the sole intentional sentinel-bearing file; remove it before checking
    // the temporary artifacts produced by all 20 fake calls.
    std::fs::remove_file(&key_path).expect("remove fake key");
    for entry in std::fs::read_dir(root).expect("fixture root") {
        let path = entry.expect("fixture entry").path();
        if path.is_dir() {
            for nested in std::fs::read_dir(path).expect("case directory") {
                let nested = nested.expect("case entry").path();
                if nested.is_file() && nested.file_name().is_some_and(|name| name != "fake-curl") {
                    let bytes = std::fs::read(nested).expect("fixture artifact");
                    assert!(!String::from_utf8_lossy(&bytes).contains(SENTINEL));
                }
            }
        }
    }
}

#[cfg(unix)]
fn root_container_ready(fixture: &str) -> Option<Vec<(&'static str, String)>> {
    if std::env::var("THALA_JUDGMENT_ROOT_ACCEPTANCE").as_deref() != Ok("1") {
        eprintln!("NOT RUN: {fixture}（需設定 THALA_JUDGMENT_ROOT_ACCEPTANCE=1）");
        return None;
    }
    if !thala_daemon::platform::unix::is_root() {
        eprintln!("NOT RUN: {fixture}（需以 root 執行）");
        return None;
    }
    let mut found = Vec::new();
    for (name, flavor) in [
        ("THALA_IMAGE_PROD", "prod"),
        ("THALA_IMAGE_CI_RELEASE", "ci-release"),
        ("THALA_IMAGE_CI_TEST", "ci-test"),
    ] {
        let Ok(image) = std::env::var(name) else {
            eprintln!("NOT RUN: {fixture}（缺少 {name} image 輸入）");
            return None;
        };
        found.push((flavor, image));
    }
    Some(found)
}

#[cfg(unix)]
#[test]
fn m5_jpv4_rc_image_contains_no_judgment_credential() {
    let Some(images) = root_container_ready("F-JPV4 RC image 掃描") else {
        return;
    };
    let filesystem_scan = r#"
set -eu
if find / -xdev -type f \( -path '*/creds/jev/key' -o -path '*/jev/key' \) -print -quit | grep -q .; then
  echo 'JEV credential file path found' >&2; exit 41
fi
if find / -xdev -type f -print0 | xargs -0 -r grep -a -l -E 'TYPESAFE_API_KEY|JEV_API_KEY|cortex-manager\.env' 2>/dev/null; then
  echo 'JEV credential marker found in image filesystem' >&2; exit 42
fi
"#;
    for (flavor, image) in images {
        let inspect = std::process::Command::new("docker")
            .args(["image", "inspect", "--format", "{{json .Config}}", &image])
            .output()
            .unwrap_or_else(|error| panic!("docker image inspect {flavor} failed: {error}"));
        assert!(
            inspect.status.success(),
            "docker image inspect {flavor} failed: {}",
            String::from_utf8_lossy(&inspect.stderr)
        );
        let history = std::process::Command::new("docker")
            .args([
                "history",
                "--no-trunc",
                "--format",
                "{{.CreatedBy}}",
                &image,
            ])
            .output()
            .unwrap_or_else(|error| panic!("docker history {flavor} failed: {error}"));
        assert!(
            history.status.success(),
            "docker history {flavor} failed: {}",
            String::from_utf8_lossy(&history.stderr)
        );
        for (kind, bytes) in [("config", inspect.stdout), ("history", history.stdout)] {
            let text = String::from_utf8_lossy(&bytes);
            for marker in ["TYPESAFE_API_KEY", "JEV_API_KEY", "cortex-manager.env"] {
                assert!(
                    !text.contains(marker),
                    "{flavor} image {kind} contains {marker}"
                );
            }
        }
        let output = std::process::Command::new("docker")
            .args([
                "run",
                "--rm",
                "--pull=never",
                "--network",
                "none",
                "--entrypoint",
                "/bin/sh",
                &image,
                "-c",
                filesystem_scan,
            ])
            .output()
            .unwrap_or_else(|error| panic!("docker run {flavor} image scan failed: {error}"));
        assert!(
            output.status.success(),
            "{flavor} image filesystem scan failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// 從空 runtime 目錄啟動：fixture 不預建 body 目錄，由 root daemon 的 judgment runtime 建立並驗證。
#[cfg(unix)]
#[test]
fn m5_wp14_runtime_creates_body_dir_from_empty_runtime() {
    use std::os::unix::fs::PermissionsExt;
    use thala_daemon::judgment_provider::JudgmentRuntimeReceipt;

    let root = tempfile::tempdir().expect("tempdir");
    let proxy_binary = root.path().join("absent-judgment-proxy");
    let runtime_dir = root.path().join("run-thala");
    let mut config = daemon_config(
        root.path(),
        vec![provider_row("jev")],
        json!({"agent_model_selection": "jev"}),
    );
    config.paths.credential_cache_dir = runtime_dir.join("cred").to_string_lossy().into_owned();
    config.shadow_poll_secs = 1;
    std::fs::create_dir_all(
        Path::new(&config.paths.state_db)
            .parent()
            .expect("db parent"),
    )
    .expect("state dir");
    drop(thala_store::connection::open_path(Path::new(&config.paths.state_db)).expect("store"));
    assert!(!runtime_dir.exists(), "fixture 不得預建 runtime 目錄");

    let runtime =
        JudgmentRuntimeReceipt::start(&config, &Default::default(), &proxy_binary).expect("start");
    let body_dir = runtime_dir.join("judgment");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !body_dir.is_dir() {
        assert!(std::time::Instant::now() < deadline, "body 目錄未建立");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mode = std::fs::metadata(&body_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o711, "擁有者可寫、judgment UID 只可穿越不可列舉");
    runtime.shutdown();

    // 反例：目錄權限被放寬（group／other 可寫）→ 啟動時修正為 0711。
    std::fs::set_permissions(&body_dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let runtime =
        JudgmentRuntimeReceipt::start(&config, &Default::default(), &proxy_binary).expect("start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::fs::metadata(&body_dir).unwrap().permissions().mode() & 0o777 != 0o711 {
        assert!(std::time::Instant::now() < deadline, "權限未修正");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    runtime.shutdown();

    // 反例：body 路徑被換成符號連結 → 不得跟隨，記 doctor。
    std::fs::remove_dir(&body_dir).unwrap();
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &body_dir).unwrap();
    let runtime =
        JudgmentRuntimeReceipt::start(&config, &Default::default(), &proxy_binary).expect("start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if runtime.doctor_entries().iter().any(|entry| {
            entry.kind == DoctorKind::JudgmentProviderDegraded && entry.detail.contains("body")
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "未記 body 目錄 doctor"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(std::fs::symlink_metadata(&body_dir)
        .unwrap()
        .file_type()
        .is_symlink());
    runtime.shutdown();
}
