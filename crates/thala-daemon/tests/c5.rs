#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::agent::{FailureMarker, HarnessKind};
use thala_domain::job::{BindingMismatch, JobIsolation, RuntimeInstanceSource, TerminalRecord};

fn run_builder_through_real_core(
    model: Option<&str>,
    payload_reports_selected_model: bool,
) -> (String, Option<String>, Option<String>) {
    run_builder_through_real_core_with_failure(model, payload_reports_selected_model, None, None)
}

fn run_builder_through_real_core_with_failure(
    model: Option<&str>,
    payload_reports_selected_model: bool,
    stderr: Option<&str>,
    exit_code: Option<i64>,
) -> (String, Option<String>, Option<String>) {
    run_builder_through_real_core_with_failure_and_marker(
        model,
        payload_reports_selected_model,
        stderr,
        exit_code,
        None,
        None,
    )
}

fn run_builder_through_real_core_with_failure_and_marker(
    model: Option<&str>,
    payload_reports_selected_model: bool,
    stderr: Option<&str>,
    exit_code: Option<i64>,
    extra_marker: Option<thala_domain::agent::FailureMarker>,
    terminal_marker: Option<FailureMarker>,
) -> (String, Option<String>, Option<String>) {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let mut config = config;
    if let Some(marker) = extra_marker {
        let table = config
            .harness_tables
            .iter_mut()
            .find(|table| table.harness == HarnessKind::Codex)
            .expect("fixture has a Codex command table");
        table.markers.push(("option ignored".into(), marker));
    }
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-c5-real-core",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    if let Some(model) = model {
        scenario["model"] = serde_json::json!(model);
    }
    if payload_reports_selected_model {
        scenario["payload"] = serde_json::json!({
            "observed_agent_model": job.agent_model,
        });
    }
    if let Some(stderr) = stderr {
        scenario["stderr"] = serde_json::json!(stderr);
    }
    if let Some(exit_code) = exit_code {
        scenario["exit_code"] = serde_json::json!(exit_code);
    }
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let mut discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("fixture has Codex discovery");
    // Launch treats an observation later than its own clock as stale and skips the job silently.
    // The clock can step back (WSL2 follows the host clock), so the fixture's observation time sits
    // a margin in the past instead of at the wall-clock instant it was taken.
    discovery.observed_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after Unix epoch")
        .as_secs()
        .saturating_sub(60);
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    )
    .expect("launch fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    if let Some(marker) = terminal_marker {
        let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let terminal_path = runtime_dir.join("terminal.json");
        let mut terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(&terminal_path).unwrap();
        terminal.failure_markers.insert(marker);
        thala_daemon::envelope_io::write_json_atomic(&terminal_path, &terminal).unwrap();
    }

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(Instant::now() < deadline, "Core did not harvest C5 result");
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    connection
        .query_row(
            "SELECT acceptance, mismatch_json, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read harvested C5 result")
}

#[test]
fn c5_observed_model_mismatch_is_contract_violation() {
    let (acceptance, mismatch, failure) = run_builder_through_real_core(Some("gpt-6-astra"), false);
    assert_eq!(acceptance, "history_only");
    assert_eq!(failure, None);
    let mismatch: Vec<BindingMismatch> =
        serde_json::from_str(mismatch.as_deref().expect("mismatch persisted")).unwrap();
    assert_eq!(mismatch, vec![BindingMismatch::AgentModel]);
}

#[test]
fn c5_unobservable_identity_is_not_silent_success() {
    let (acceptance, mismatch, failure) = run_builder_through_real_core(None, false);
    assert_eq!(acceptance, "applied");
    assert_eq!(mismatch, None);
    assert_eq!(failure.as_deref(), Some("contract_violation"));
}

#[test]
fn c5_payload_self_reported_model_does_not_override_native_identity() {
    let (acceptance, mismatch, failure) = run_builder_through_real_core(Some("gpt-6-astra"), true);
    assert_eq!(acceptance, "history_only");
    assert_eq!(failure, None);
    let mismatch: Vec<BindingMismatch> =
        serde_json::from_str(mismatch.as_deref().expect("mismatch persisted")).unwrap();
    assert_eq!(mismatch, vec![BindingMismatch::AgentModel]);
}

#[test]
fn c5_model_unavailable_without_observed_model_keeps_failure_class() {
    let (acceptance, mismatch, failure) =
        run_builder_through_real_core_with_failure(None, false, Some("model unavailable"), Some(1));
    assert_eq!(acceptance, "applied");
    assert_eq!(mismatch, None);
    assert_eq!(failure.as_deref(), Some("model_unavailable"));
}

#[test]
fn c5_rate_limit_without_observed_model_keeps_failure_class() {
    let (acceptance, mismatch, failure) =
        run_builder_through_real_core_with_failure(None, false, Some("rate limited"), Some(1));
    assert_eq!(acceptance, "applied");
    assert_eq!(mismatch, None);
    assert_eq!(failure.as_deref(), Some("rate_limited"));
}

#[test]
fn c5_ignored_option_is_contract_violation() {
    let (acceptance, mismatch, failure) = run_builder_through_real_core_with_failure_and_marker(
        None,
        false,
        Some("option ignored"),
        Some(0),
        Some(thala_domain::agent::FailureMarker::OptionIgnored),
        None,
    );
    assert_eq!(acceptance, "applied");
    assert_eq!(mismatch, None);
    assert_eq!(failure.as_deref(), Some("contract_violation"));
}

#[test]
fn c5_launch_time_model_rejection_is_model_unavailable() {
    let (acceptance, mismatch, failure) =
        run_builder_through_real_core_with_failure(None, false, Some("model unavailable"), Some(1));
    assert_eq!(acceptance, "applied");
    assert_eq!(mismatch, None);
    assert_eq!(failure.as_deref(), Some("model_unavailable"));
}

#[test]
fn c5_failure_without_identity_keeps_failure_class() {
    for (marker, expected) in [
        (FailureMarker::RateLimited, "rate_limited"),
        (FailureMarker::AuthRequired, "auth"),
        (
            FailureMarker::WeeklyQuotaExhausted,
            "weekly_quota_exhausted",
        ),
        (FailureMarker::ModelUnavailable, "model_unavailable"),
    ] {
        let (acceptance, mismatch, failure) = run_builder_through_real_core_with_failure_and_marker(
            None,
            false,
            None,
            Some(1),
            None,
            Some(marker),
        );
        assert_eq!(acceptance, "applied", "marker {marker:?}");
        assert_eq!(mismatch, None, "marker {marker:?}");
        assert_eq!(failure.as_deref(), Some(expected), "marker {marker:?}");
    }
}
