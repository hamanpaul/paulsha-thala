#![cfg(feature = "test-support")]

mod common;

use std::path::Path;
use std::time::Duration;
use thala_domain::budget::Units;
use thala_domain::projection::{
    DoctorKind, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

fn api_config(runtime: &common::TestRuntime, limit: u64) -> thala_daemon::config::DaemonConfig {
    let mut config = common::daemon_config(runtime).unwrap();
    config.api_profiles = vec![serde_json::from_value(serde_json::json!({
        "profile":"p", "endpoint":"azure_open_ai", "base_url":"https://example.invalid",
        "models":["model"], "key_file":runtime.root.path().join("missing-key"),
        "unit_kind":"kilo_tokens", "reserve_units_per_job":100, "budget_version":1
    }))
    .unwrap()];
    config.api_budget_limits.insert("p".into(), Units(limit));
    config
}

#[test]
fn s17_2_wrapper_forwards_only_sanitized_rollout_quota() {
    use thala_domain::job::LaunchKind;
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({"stdout":"{\"type\":\"thread.started\",\"thread_id\":\"quota-thread\"}\n"})).unwrap();
    let launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        runtime
            .fake_harness_env("codex", &scenario)
            .unwrap()
            .into_iter()
            .collect(),
        None,
    );
    let sessions = Path::new(&launch.job_home).join(".codex/sessions/2026/10/17");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("rollout-fixture-quota-thread.jsonl"), br#"{"timestamp":1792022400,"type":"event_msg","private_text":"transcript-canary","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":95,"window_minutes":10080,"resets_at":1999999999},"secondary":null}}}"#).unwrap();
    let dir = Path::new(&runtime.paths.runtime_root).join("wrapper-quota");
    let launch_path = common::write_launch(&dir, &launch).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.quota_windows.len(), 1);
    assert_eq!(terminal.quota_windows[0].used_pct, Some(95));
    assert_eq!(terminal.quota_windows[0].observed_unix, 1792022400);
    let raw = std::fs::read_to_string(dir.join("terminal.json")).unwrap();
    assert!(!raw.contains("transcript-canary"));
    assert!(!raw.contains("quota-thread"));
}

#[test]
fn s12_api_budget_created_at_core_start_without_claim_then_cli_advances_version() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = api_config(&runtime, 1000);
    let mut core = common::core_loop::spawn_core(&runtime, &config, "wp7-startup").unwrap();
    core.wait_for_first_tick().unwrap();
    let connection =
        thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
    let count: i64 = connection
        .query_row(
            "SELECT count(*) FROM budgets WHERE budget_id='api:pi:p:v1' AND limit_units=1000",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "configured budget must exist even with no claims");
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    let mut restarted =
        common::core_loop::spawn_core(&runtime, &config, "wp7-startup-again").unwrap();
    restarted.wait_for_first_tick().unwrap();
    restarted.request_stop().unwrap();
    assert!(restarted.wait().unwrap().success());
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "budget",
            "api",
            "create",
            "--profile",
            "p",
            "--limit",
            "2000",
        ],
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(output.contains("api:pi:p:v2"), "{output}");
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budgets WHERE provider='pi:p'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
}

#[test]
fn s17_2_pi_refused_when_api_budget_insufficient_live_doctor_matches_fallback() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = api_config(&runtime, 40);
    common::initialize_test_store(&config).unwrap();
    // No derived trace and no configure() in this process or the daemon test setup.
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let budget = thala_domain::budget::Budget::new(
        thala_domain::budget::api_budget_id("p", 1),
        thala_domain::budget::BudgetScope::Api,
        thala_domain::budget::BudgetOwner::Api {
            provider: "pi:p".into(),
        },
        Units(40),
    )
    .unwrap();
    thala_store::write::insert_budget(&connection, &budget).unwrap();
    drop(connection);
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let mut last = None;
    assert!(
        common::poll_until(Duration::from_secs(15), || {
            last = thala_daemon::monitor::client::request(
                &config.paths.monitor_endpoint,
                &MonitorRequest {
                    protocol: MonitorProtocolVersion(2),
                    query: MonitorQuery::Doctor,
                },
            )
            .ok();
            matches!(&last, Some(MonitorReply::Doctor(view)) if view.entries.iter().any(|entry| entry.kind == DoctorKind::ApiBudgetExhausted))
        }),
        "live doctor: {last:?}; {}",
        common::daemon::stderr_text(&daemon)
    );
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let fallback = common::cli::run(&runtime, &config, &["doctor", "--json"]).unwrap();
    let fallback = String::from_utf8(fallback.stdout).unwrap();
    assert!(fallback.contains("api_budget_exhausted"), "{fallback}");
}
