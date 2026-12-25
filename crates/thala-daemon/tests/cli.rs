#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_daemon::monitor::client;
use thala_domain::naming::EXACT_WHITELIST;
use thala_domain::projection::{
    MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

#[test]
fn r04_submit_requires_spec_with_acceptance_criteria() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let _connection = common::launch::open_test_store(&runtime).expect("initialize isolated store");
    let input = common::cli::write_submit(&runtime, "missing-ac", false)
        .expect("write temporary submit record");

    let output = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().expect("UTF-8 temp path")],
    )
    .expect("run thala submit");

    assert_eq!(output.status.code(), Some(2));
    let connection = thala_store::connection::open_read_only(common::cli::state_db(&config))
        .expect("open isolated state read-only");
    let claim_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM claims WHERE claim_id = 'missing-ac'",
            [],
            |row| row.get(0),
        )
        .expect("query claim count");
    assert_eq!(claim_count, 0, "invalid spec must not create a claim");
}

#[test]
fn s7_2_submit_creates_claim_and_first_next_step_nonempty() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let input = common::cli::write_submit(&runtime, "cli-first-step", true)
        .expect("write temporary submit record");
    let output = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().expect("UTF-8 temp path")],
    )
    .expect("run thala submit");
    assert!(output.status.success());

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-cli-first-step")
        .expect("spawn isolated Core");
    core.wait_for_runtime_identity()
        .expect("Core published its runtime identity");
    let connection = thala_store::connection::open_read_only(common::cli::state_db(&config))
        .expect("open state read-only");
    let deadline = Instant::now() + Duration::from_secs(10);
    let view = loop {
        if let Some(view) = thala_store::facts::load_derived_view(
            &connection,
            &thala_domain::ids::ClaimId::from("cli-first-step"),
        )
        .expect("read derived view")
        {
            break view;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not derive the submitted claim"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert!(!view.rendered.actions.is_empty());
    let status = common::cli::run(
        &runtime,
        &config,
        &["status", "--claim", "cli-first-step", "--json"],
    )
    .expect("read submitted claim status");
    assert!(status.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(!status["claims"][0]["rendered"]["actions"]
        .as_array()
        .unwrap()
        .is_empty());
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn c3_1170_status_shows_exactly_admittable_actions() {
    common::wp13::run_status_admission_property();
}

#[test]
fn s7_submit_rejects_unsafe_claim_id_at_cli_boundary() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let input = common::cli::write_submit(&runtime, "../escape", true)
        .expect("write temporary submit record");

    let output = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().expect("UTF-8 temp path")],
    )
    .expect("run thala submit");

    assert_eq!(output.status.code(), Some(2));
    assert!(!runtime
        .root
        .path()
        .parent()
        .unwrap()
        .join("escape")
        .exists());
}

#[test]
fn s7_submit_enforces_claim_id_ascii_length_and_leading_dot_rules() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let _connection = common::launch::open_test_store(&runtime).expect("initialize isolated store");

    let valid = format!("{}._-", "a".repeat(125));
    let input = common::cli::write_submit(&runtime, &valid, true).unwrap();
    let accepted = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().unwrap()],
    )
    .unwrap();
    assert!(
        accepted.status.success(),
        "128-byte safe claim ID: {accepted:?}"
    );

    for (index, claim) in [
        ".leading",
        "has/slash",
        "has space",
        "非ASCII",
        &"a".repeat(129),
    ]
    .into_iter()
    .enumerate()
    {
        let input = common::cli::write_submit(&runtime, claim, true).unwrap();
        let rejected = common::cli::run(
            &runtime,
            &config,
            &["submit", "--file", input.to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(rejected.status.code(), Some(2), "case {index}: {claim:?}");
    }
}

#[test]
fn s7_submit_embeds_all_eight_workflow_fixture_identities() {
    let identities = thala_daemon::cli::built_in_workflow_identities();
    assert_eq!(
        identities,
        [
            "efc60c4f54b6b6f9da066eaf5719f35c0796de58b543039b90958ff928b8a760",
            "9b03b60e1a42e37921acbbf8ee0f811164a77211c93d60f8e0aea54b4361cc0c",
            "d12354a2c95d8f2110b01c6a9b52804cc1bfaa64136231d75848cf607da88847",
            "dfca37d7f0abcfa0ad9faea4815fe1b2d09f90b70dd03cc3e05d88fdcb5834fb",
            "aa423d7cd1cb97758e710476b8b34f81519148195a48e2393ae9de7734bb4419",
            "7e1db61018c74c95892c213e62816edf6f2329c973b5a987e9c6d797bd1130e6",
            "5da3bce93cdd5b0e7470d5a36e0b2ad8641e351f3ee9391cd8b3d5c44324db5f",
            "2bc8ee02c50de224ca5552c3e5239cefcf8894294e11e65027e876fdd5f25c5b",
        ]
    );
}

#[test]
fn m3_status_and_doctor_render_without_rust_identifiers() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");

    common::skills::create_skill_with_manifest(
        Path::new(&config.paths.skills_root),
        "wp13-invalid-skill",
        "---\ndescription: missing name\n---\n",
    )
    .expect("create isolated invalid skill");
    let refresh = common::cli::run(
        &fixture.runtime,
        &config,
        &["refresh", "--skills", "--json"],
    )
    .expect("refresh isolated skills");
    assert!(refresh.status.success());
    let connection = fixture.open_database();
    thala_store::write::record_launch_refusals(
        &connection,
        &fixture.job,
        &[thala_domain::job::LaunchRefusal::AuthorizationDoesNotApply],
    )
    .expect("persist launch refusal for text rendering");
    fs::write(
        Path::new(&config.paths.state_dir).join("daemon-ready.json"),
        serde_json::json!({
            "runtime_instance_id": "ri-cli-text-render",
            "isolation": "uid_separated"
        })
        .to_string(),
    )
    .expect("write isolated daemon readiness fixture");
    fs::write(
        Path::new(&config.paths.state_dir).join("daemon-doctor.json"),
        serde_json::to_vec(&[thala_domain::projection::DoctorEntry {
            kind: thala_domain::projection::DoctorKind::WorktreeKept,
            claim: Some(fixture.claim.clone()),
            job: Some(fixture.job.clone()),
            detail: "程序樹尚未確認退出，保留此 worktree".to_owned(),
        }])
        .expect("serialize fixed doctor detail"),
    )
    .expect("write isolated doctor detail fixture");
    let _server = fixture.start_server();

    let status =
        common::cli::run(&fixture.runtime, &config, &["status", "--text"]).expect("run status");
    let doctor =
        common::cli::run(&fixture.runtime, &config, &["doctor", "--text"]).expect("run doctor");
    assert!(status.status.success());
    assert!(doctor.status.success());
    let status_text = String::from_utf8(status.stdout).expect("status text is UTF-8");
    let doctor_text = String::from_utf8(doctor.stdout).expect("doctor text is UTF-8");
    for forbidden in [
        "RequiredSkillInvalid",
        "required_skill_invalid",
        "AgentUnavailable",
        "agent_unavailable",
        "WorktreeKept",
        "worktree_kept",
        "UidSeparationUnavailable",
        "uid_separation_unavailable",
        "SnapshotIsolated",
        "snapshot_isolated",
        "JobUndetermined",
        "job_undetermined",
    ] {
        assert!(
            !status_text.contains(forbidden),
            "status contains {forbidden}"
        );
        assert!(
            !doctor_text.contains(forbidden),
            "doctor contains {forbidden}"
        );
    }
    for name in EXACT_WHITELIST {
        assert!(
            !status_text.contains(name),
            "status contains Rust name {name}"
        );
        assert!(
            !doctor_text.contains(name),
            "doctor contains Rust name {name}"
        );
        // A single-word identifier's snake form is its unified display term (`Claim` is "claim" in
        // thala_domain::naming::UNIFIED_NAMES), which the CLI prints by design. Only a multi-word
        // snake form is an identifier leak.
        let snake = to_snake_case(name);
        if snake.contains('_') {
            assert!(
                !status_text.contains(&snake),
                "status contains Rust name {snake}"
            );
            assert!(
                !doctor_text.contains(&snake),
                "doctor contains Rust name {snake}"
            );
        }
    }
    for forbidden in [
        "skill_invalid",
        "agent_unavailable",
        "worktree_kept",
        "worktree_isolated",
        "worktree_cleanup_failed",
        "worktree_add_failed",
        "local_branch_residual",
        "temporary_ref_residual",
        "candidate_ref_count",
        "uid_separation_unavailable",
        "credential_not_copied",
        "shared_artifact_dir",
        "job_undetermined",
        "core_restarts_exhausted",
        "tick_slow",
        "snapshot_isolated",
    ] {
        assert!(
            !status_text.contains(forbidden),
            "status contains {forbidden}"
        );
        assert!(
            !doctor_text.contains(forbidden),
            "doctor contains {forbidden}"
        );
    }
    assert!(status_text.contains("狀態"));
    assert!(doctor_text.contains("診斷"));
    assert!(status_text.contains("wp13-invalid-skill"));
    assert!(status_text.contains("缺名稱"));
    assert!(status_text.contains("清單摘要："));
    assert!(status_text.contains("授權不適用"));
    assert!(status_text.contains("UID 分離"));
    assert!(doctor_text.contains("程序樹尚未確認退出，保留此 worktree"));
    assert!(status_text.contains("無效 skill：wp13-invalid-skill，原因：缺名稱"));
    assert!(status_text.contains("清單摘要："));
    assert!(status_text.contains("拒絕啟動：授權不適用"));
    assert!(status_text.contains("信任等級：UID 分離"));
    assert!(doctor_text.contains("說明：程序樹尚未確認退出，保留此 worktree"));
}

fn to_snake_case(value: &str) -> String {
    let mut result = String::new();
    for (index, character) in value.chars().enumerate() {
        if character.is_ascii_uppercase() && index > 0 {
            result.push('_');
        }
        result.push(character.to_ascii_lowercase());
    }
    result
}

#[test]
fn s7_status_uses_monitor_snapshot_without_discovery() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let _server = fixture.start_server();
    let before = client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::Status { claim: None },
        },
    )
    .expect("read initial monitor state");
    assert!(matches!(before, MonitorReply::Status(_)));

    let output =
        common::cli::run(&fixture.runtime, &config, &["status", "--json"]).expect("run status");

    assert!(output.status.success());
    let rendered: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rendered["claims"][0]["claim"], fixture.claim.as_ref());
    let argv = common::discovery::argv_log(&fixture.runtime).expect("read isolated argv log");
    assert!(argv.is_empty(), "status must not run harness discovery");
    assert_eq!(
        common::discovery::paid_call_count(&fixture.runtime).unwrap(),
        0
    );
}

#[test]
fn s7_refresh_skills_uses_injected_temporary_roots() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    common::skills::create_skill(Path::new(&config.paths.skills_root), "cli-skill")
        .expect("create isolated skill");

    let output = common::cli::run(&runtime, &config, &["refresh", "--skills", "--json"])
        .expect("run refresh");

    assert!(output.status.success());
    let connection = thala_store::connection::open_read_only(common::cli::state_db(&config))
        .expect("open refreshed state read-only");
    let status = thala_store::facts::load_runtime_status(&connection, u64::MAX)
        .expect("read persisted runtime status");
    let skills = status.skills.expect("refresh persists a skill snapshot");
    assert!(skills.valid.iter().any(|(name, _)| name == "cli-skill"));
    assert!(skills.scanned_unix.is_some());
}

/// Facts about a refresh whose fake harness left no argv record, for a CI log that cannot be re-run
/// locally: the refresh output, whether each toolchain and harness path canonicalizes, and the
/// fallback argv log if the harness wrote there.
fn fake_harness_refresh_diagnostics(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    refresh: &std::process::Output,
) -> String {
    let toolchain = config
        .toolchain_executables
        .iter()
        .map(|(name, path)| format!("{name}={:?}", Path::new(path).canonicalize().map(|_| ())))
        .collect::<Vec<_>>()
        .join("; ");
    let harnesses = config
        .harness_executables
        .iter()
        .map(|(harness, path)| {
            format!(
                "{harness:?}: canonicalize={:?}",
                Path::new(path).canonicalize().map(|_| ())
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let fallback_log = fs::read_to_string(runtime.root.path().join("job-homes/job-test/argv.log"))
        .unwrap_or_else(|error| format!("unreadable: {error}"));
    format!(
        "refresh {refresh:?}\ntoolchain: {toolchain}\nharnesses: {harnesses}\nfallback argv.log: {fallback_log}"
    )
}

#[test]
fn s11_12_refresh_runs_only_free_commands_without_paid_calls() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let mut config = common::cli::config(&runtime).expect("build injected CLI config");
    let argv_dir = runtime.root.path().join("refresh-argv");
    let scenario = serde_json::json!({
        "paid_call": true,
        "discovery_log_per_invocation": true,
        "discovery_log_dir": argv_dir,
    });
    common::cli::configure_fake_discovery(&runtime, &mut config, &scenario)
        .expect("configure isolated fake harnesses");

    let refresh = common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"])
        .expect("refresh agent observations");
    assert!(refresh.status.success(), "refresh failed: {refresh:?}");

    let tables = common::discovery::harness_tables().expect("load declared free commands");
    assert!(
        runtime.root.path().join("refresh-argv").is_dir(),
        "refresh ran no fake harness\n{}",
        fake_harness_refresh_diagnostics(&runtime, &config, &refresh)
    );
    let argv_records = common::discovery::argv_log(&runtime).expect("read fake harness argv log");
    assert!(
        !argv_records.is_empty(),
        "refresh must exercise fake harness commands"
    );
    for record in argv_records {
        let table = tables
            .iter()
            .find(|table| {
                serde_json::to_value(table.harness).expect("serialize harness name")
                    == record["harness"]
            })
            .expect("every logged invocation names a declared harness");
        let argv = record["argv"]
            .as_array()
            .expect("argv journal stores an argument array")
            .iter()
            .map(|argument| {
                argument
                    .as_str()
                    .expect("argv elements are strings")
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert!(
            table.commands.values().any(|declared| declared == &argv),
            "refresh invoked a command outside the free command table: {} {argv:?}",
            record["harness"]
        );
    }
    assert_eq!(
        common::discovery::paid_call_count(&runtime).unwrap(),
        0,
        "refresh must not invoke a paid harness command"
    );
}

#[test]
fn s11_12_refresh_refuses_unbuildable_discovery_environment() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let mut config = common::cli::config(&runtime).expect("build injected CLI config");
    let argv_dir = runtime.root.path().join("refresh-argv");
    let scenario = serde_json::json!({
        "paid_call": true,
        "discovery_log_per_invocation": true,
        "discovery_log_dir": argv_dir,
    });
    common::cli::configure_fake_discovery(&runtime, &mut config, &scenario)
        .expect("configure isolated fake harnesses");
    // A toolchain executable that does not exist makes the discovery environment unbuildable.
    config.toolchain_executables.insert(
        "cargo".into(),
        runtime
            .root
            .path()
            .join("missing-toolchain")
            .join("cargo")
            .to_string_lossy()
            .into_owned(),
    );

    let refresh = common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"])
        .expect("run refresh");

    assert_eq!(
        refresh.status.code(),
        Some(4),
        "an unbuildable discovery environment must fail refresh, not report success: {refresh:?}"
    );
    let stderr = String::from_utf8_lossy(&refresh.stderr);
    assert!(stderr.contains("盤點環境不可用"), "stderr: {stderr}");
    assert!(
        refresh.stdout.is_empty(),
        "a refused refresh prints no success output"
    );
    assert!(
        !argv_dir.exists(),
        "a refused refresh must not run any harness"
    );
    let doctor = fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
        .expect("the refusal is recorded in daemon-doctor.json");
    assert!(doctor.contains("agent_unavailable"), "doctor: {doctor}");
    assert!(doctor.contains("盤點環境不可用"), "doctor: {doctor}");
    let connection = rusqlite::Connection::open_with_flags(
        common::cli::state_db(&config),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open state read-only");
    let snapshots: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE kind = 'agent_capability'",
            [],
            |row| row.get(0),
        )
        .expect("count agent capability snapshots");
    assert_eq!(
        snapshots, 0,
        "a refused refresh must not persist an empty agent snapshot"
    );
}

#[test]
fn s9_6_1_status_skill_list_equals_directory() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let root = Path::new(&config.paths.skills_root);
    common::skills::create_skill(root, "alpha").unwrap();
    common::skills::create_skill(root, "beta").unwrap();
    common::skills::create_skill(root, "gamma").unwrap();
    fs::create_dir_all(root.join("missing-skill-md")).unwrap();
    common::skills::create_skill_with_manifest(root, "missing-name", "---\ndescription: x\n---\n")
        .unwrap();
    common::skills::create_skill_with_manifest(
        root,
        "name-mismatch",
        "---\nname: other\ndescription: x\n---\n",
    )
    .unwrap();
    common::skills::create_directory_link(&root.join("no-target"), &root.join("dangling"))
        .expect("create isolated dangling skill link");

    let output = common::cli::run(&runtime, &config, &["refresh", "--skills", "--json"])
        .expect("refresh isolated skills");
    assert!(output.status.success());
    let status =
        common::cli::run(&runtime, &config, &["status", "--json"]).expect("read refreshed skills");
    assert!(status.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    let skills = &status["runtime"]["skills"];
    let valid = skills["valid"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry[0].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    let invalid = skills["invalid"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry[0].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(valid, ["alpha", "beta", "gamma"].into_iter().collect());
    assert_eq!(
        invalid,
        [
            "dangling",
            "missing-name",
            "missing-skill-md",
            "name-mismatch"
        ]
        .into_iter()
        .collect()
    );
    assert!(skills["list_digest"].as_str().is_some());
    assert!(skills["scanned_unix"].as_u64().is_some());
}

#[test]
fn s7_status_missing_monitor_falls_back_to_read_only_database() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let output = common::cli::run(&fixture.runtime, &config, &["status", "--json"])
        .expect("run status without monitor");

    assert!(output.status.success());
    let rendered: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rendered["degraded"], true);
    assert_eq!(rendered["claims"][0]["claim"], fixture.claim.as_ref());
    assert!(fs::metadata(common::cli::state_db(&config)).is_ok());
}

fn seed_wp13_monitor_runtime_files(
    fixture: &common::monitor::Fixture,
    config: &thala_daemon::config::DaemonConfig,
) -> (
    String,
    thala_domain::projection::TickStatsView,
    thala_domain::projection::DoctorEntry,
) {
    use thala_domain::job::RuntimeInstanceSource;
    use thala_domain::projection::{DoctorEntry, DoctorKind, TickStatsView};

    let connection = fixture.open_database();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "wp13-cli-monitor-runtime-files",
        1_800_000_000,
    )
    .expect("persist a database runtime instance for fallback checks");
    let tick = TickStatsView {
        last_tick_ms: 23,
        slowest_claim_ms: 17,
        open_claims: 1,
        live_jobs: 2,
        live_worktrees: 3,
        tick_unix: 1_800_000_001,
        slow_tick_streak: 3,
    };
    let daemon_entry = DoctorEntry {
        kind: DoctorKind::CoreRestartsExhausted,
        claim: None,
        job: None,
        detail: "WP13 測試 daemon 診斷".to_owned(),
    };
    let state_dir = Path::new(&config.paths.state_dir);
    fs::write(
        state_dir.join("core-tick.json"),
        serde_json::to_vec(&tick).expect("serialize core tick fixture"),
    )
    .expect("write core tick fixture");
    fs::write(
        state_dir.join("daemon-doctor.json"),
        serde_json::to_vec(std::slice::from_ref(&daemon_entry))
            .expect("serialize daemon doctor fixture"),
    )
    .expect("write daemon doctor fixture");
    fs::write(
        state_dir.join("daemon-ready.json"),
        serde_json::to_vec(&serde_json::json!({
            "runtime_instance_id": runtime_instance.runtime_instance_id.clone(),
            "daemon_pid": 7,
            "daemon_start_unix": 1_800_000_000,
            "monitor_endpoint": config.paths.monitor_endpoint.clone(),
            "isolation": serde_json::to_value(thala_domain::job::JobIsolation::UidSeparated)
                .expect("serialize isolation mode")
        }))
        .expect("serialize daemon readiness fixture"),
    )
    .expect("write valid daemon readiness fixture");

    (runtime_instance.runtime_instance_id, tick, daemon_entry)
}

#[test]
fn s15_monitor_and_fallback_status_and_doctor_share_the_same_assembly() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let (runtime_instance_id, tick, daemon_entry) =
        seed_wp13_monitor_runtime_files(&fixture, &config);
    let _server = fixture.start_server();
    let mut offline_config = config.clone();
    offline_config.paths.monitor_endpoint = fixture
        .runtime
        .root
        .path()
        .join("monitor-that-is-not-running")
        .to_string_lossy()
        .into_owned();

    for command in ["status", "doctor"] {
        let online = common::cli::run(&fixture.runtime, &config, &[command, "--json"])
            .expect("query reachable monitor");
        let offline = common::cli::run(&fixture.runtime, &offline_config, &[command, "--json"])
            .expect("query read-only fallback");
        assert!(online.status.success(), "reachable {command}: {online:?}");
        assert!(offline.status.success(), "fallback {command}: {offline:?}");
        let mut online: serde_json::Value = serde_json::from_slice(&online.stdout).unwrap();
        let mut offline: serde_json::Value = serde_json::from_slice(&offline.stdout).unwrap();
        if command == "status" {
            assert_eq!(online["degraded"], false);
            assert_eq!(offline["degraded"], true);
            assert_eq!(
                online["runtime"]["runtime_instance_id"],
                runtime_instance_id
            );
            assert_eq!(
                offline["runtime"]["runtime_instance_id"],
                runtime_instance_id
            );
            assert_eq!(
                online["runtime"]["tick"],
                serde_json::to_value(&tick).unwrap()
            );
            assert_eq!(
                offline["runtime"]["tick"],
                serde_json::to_value(&tick).unwrap()
            );
            online["degraded"] = serde_json::json!(false);
            offline["degraded"] = serde_json::json!(false);
        } else {
            for value in [&online, &offline] {
                let entries = value["entries"].as_array().unwrap();
                assert!(entries.contains(&serde_json::to_value(&daemon_entry).unwrap()));
                assert!(entries.iter().any(|entry| entry["kind"] == "tick_slow"));
            }
        }
        assert_eq!(
            online, offline,
            "reachable and fallback {command} must match"
        );
    }
}

#[test]
fn s15_fallback_status_treats_empty_daemon_ready_instance_as_unavailable() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let (database_runtime_instance_id, tick, daemon_entry) =
        seed_wp13_monitor_runtime_files(&fixture, &config);
    let ready = Path::new(&config.paths.state_dir).join("daemon-ready.json");
    let database = thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let persisted_runtime_instance_id: String = database
        .query_row(
            "SELECT runtime_instance_id FROM runtime_instances ORDER BY created_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("fixture database retains a runtime instance");
    assert_eq!(persisted_runtime_instance_id, database_runtime_instance_id);
    drop(database);
    let valid_ready: serde_json::Value =
        serde_json::from_slice(&fs::read(&ready).unwrap()).unwrap();
    assert_eq!(
        valid_ready["runtime_instance_id"],
        database_runtime_instance_id
    );

    for bytes in [
        None,
        Some(&b"{not json"[..]),
        Some(&br#"{"runtime_instance_id":"  "}"#[..]),
    ] {
        match bytes {
            Some(bytes) => fs::write(&ready, bytes).expect("write daemon readiness fixture"),
            None => {
                let _ = fs::remove_file(&ready);
            }
        }
        let output = common::cli::run(&fixture.runtime, &config, &["status", "--json"])
            .expect("run fallback status");
        assert!(output.status.success());
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(status["degraded"].as_bool().unwrap());
        assert!(status["runtime"]["runtime_instance_id"].is_null());
        assert!(status["runtime"]["isolation"].is_null());
        assert_eq!(
            status["runtime"]["tick"],
            serde_json::to_value(&tick).unwrap()
        );

        let doctor_output = common::cli::run(&fixture.runtime, &config, &["doctor", "--json"])
            .expect("run fallback doctor with invalid daemon readiness");
        assert!(doctor_output.status.success());
        let doctor: serde_json::Value = serde_json::from_slice(&doctor_output.stdout).unwrap();
        let entries = doctor["entries"].as_array().unwrap();
        assert!(entries.contains(&serde_json::to_value(&daemon_entry).unwrap()));
        assert!(entries.iter().any(|entry| entry["kind"] == "tick_slow"));
    }
}

#[test]
fn s10_7_doctor_does_not_count_main_checkout_nested_in_worktree_root() {
    let fixture = common::monitor::Fixture::new();
    let mut config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    config.paths.worktree_root = fixture.runtime.root.path().to_string_lossy().into_owned();

    let output = common::cli::run(&fixture.runtime, &config, &["doctor", "--json"])
        .expect("run doctor with the main checkout inside worktree_root");
    assert!(output.status.success());
    let doctor: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doctor["orphan_worktrees"], 0);
}

#[test]
fn s10_7_doctor_counts_orphan_under_worktree_root_nested_in_main_checkout() {
    let fixture = common::monitor::Fixture::new();
    let mut config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let worktree_root = Path::new(&fixture.runtime.repo_dir).join(".thala/worktrees");
    let orphan = worktree_root.join("unregistered");
    fs::create_dir_all(&orphan).expect("create an orphan under the managed root");
    fs::write(orphan.join(".git"), "gitdir: missing-admin-dir\n")
        .expect("mark the orphan as a worktree");
    config.paths.worktree_root = worktree_root.to_string_lossy().into_owned();

    let output = common::cli::run(&fixture.runtime, &config, &["doctor", "--json"])
        .expect("run doctor with a managed root inside the main checkout");
    assert!(output.status.success(), "doctor failed: {output:?}");
    let doctor: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doctor["orphan_worktrees"], 1, "{doctor}");
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s10_7_doctor_canonicalizes_main_checkout_symlink_alias() {
    use std::os::unix::fs::symlink;

    let fixture = common::monitor::Fixture::new();
    let mut config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let repo_alias = fixture.runtime.root.path().join("repo-alias");
    symlink(&fixture.runtime.repo_dir, &repo_alias).expect("create a symlink alias to the repo");
    config.repo_dir = repo_alias.to_string_lossy().into_owned();
    config.paths.worktree_root = fixture.runtime.root.path().to_string_lossy().into_owned();
    let orphan = fixture.runtime.root.path().join("orphan-worktree");
    fs::create_dir_all(&orphan).expect("create an orphan under the managed root");
    fs::write(orphan.join(".git"), "gitdir: missing-admin-dir\n")
        .expect("mark the orphan as a worktree");

    let output = common::cli::run(&fixture.runtime, &config, &["doctor", "--json"])
        .expect("run doctor through the repo symlink alias");
    assert!(output.status.success(), "doctor failed: {output:?}");
    let doctor: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doctor["orphan_worktrees"], 1, "{doctor}");
}

#[test]
fn s7_status_reports_stale_view_instead_of_deriving() {
    use thala_domain::authorization::AgentModel;
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let connection = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let observed_unix = 1_900_000_000;
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        SnapshotBody::Quota(SubscriptionAvailability {
            subscription: "unrelated-status-probe".into(),
            agent_model: AgentModel {
                harness: "unrelated-status-probe".into(),
                model: "probe".into(),
            },
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(observed_unix),
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }),
        observed_unix,
    )
    .unwrap();
    let before: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(connection);

    let output = common::cli::run(
        &fixture.runtime,
        &config,
        &["status", "--claim", fixture.claim.as_ref(), "--json"],
    )
    .unwrap();
    assert!(output.status.success());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["claims"][0]["view_stale"], true);
    assert_eq!(
        status["claims"][0]["rendered"]["actions"],
        serde_json::json!(fixture.view.rendered.actions)
    );
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let after: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after, before, "status must not derive or write a new view");
}

#[test]
fn s7_doctor_counts_live_worktrees_and_residual_branches() {
    let runtime = common::TestRuntime::new().expect("isolated doctor runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let _connection = common::launch::open_test_store(&runtime).expect("create doctor database");
    let orphan = Path::new(&config.paths.worktree_root).join("orphan-worktree");
    fs::create_dir_all(&orphan).expect("create orphan directory under injected worktree root");
    fs::write(orphan.join(".git"), "gitdir: missing-admin-dir\n")
        .expect("mark the unregistered directory as a worktree");
    let branch = "thala/wp13-doctor-residual";
    let status = std::process::Command::new("git")
        .args(["branch", branch])
        .current_dir(&runtime.repo_dir)
        .status()
        .expect("create a residual local branch in the temporary repository");
    assert!(status.success());

    let output = common::cli::run(&runtime, &config, &["doctor", "--json"])
        .expect("run doctor against live Git and filesystem");
    let _ = std::process::Command::new("git")
        .args(["branch", "-D", branch])
        .current_dir(&runtime.repo_dir)
        .status();
    assert!(output.status.success(), "doctor failed: {output:?}");
    let view: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(view["orphan_worktrees"].as_u64().unwrap() >= 1, "{view}");
    assert!(
        view["residual_local_branches"].as_u64().unwrap() >= 1,
        "{view}"
    );
}

#[test]
fn s17f_2_cancelled_worktree_add_failure_preserves_intent_and_cleanup_zero() {
    use std::collections::BTreeSet;
    use thala_domain::worktree::WorktreeFacts;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let stage = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .plan
        .unwrap()
        .stages
        .into_iter()
        .find(|stage| stage.id == job.stage)
        .unwrap();
    let intent_root = Path::new(&config.paths.worktree_root).join("wp13-cli-wp12b");
    let intent = thala_domain::worktree::worktree_intent_for(
        &job.r#ref,
        &stage,
        &job.claim,
        None,
        &intent_root.to_string_lossy(),
    );
    let target = Path::new(&intent.path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, "occupied by an ordinary file").unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor_entries = Vec::new();
    assert!(thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &thala_git::cli::GitCli::open(&runtime.repo_dir)
            .unwrap()
            .head_commit(&runtime.repo_dir)
            .unwrap()
            .unwrap(),
        thala_domain::job::JobIsolation::SameUidOptIn,
        &mut diagnostics,
        &mut doctor_entries,
    )
    .unwrap()
    .is_none());
    assert!(doctor_entries
        .iter()
        .any(|entry| { entry.kind == thala_domain::projection::DoctorKind::WorktreeAddFailed }));

    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "cancel",
            job.claim.as_ref(),
            "--reason",
            "取消失敗的 worktree 建立",
        ],
    )
    .unwrap();
    assert!(output.status.success(), "cancel failed: {output:?}");
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts.claim.closure.is_some(), "claim is closed by the CLI");
    assert!(facts
        .worktrees
        .iter()
        .any(|record| record.intent.id == intent.id));
    assert_eq!(
        fs::read_to_string(target).unwrap(),
        "occupied by an ordinary file",
        "cleanup must not remove the unrelated path that caused add to fail"
    );
    // WP13 half of F-W5: WP12b supplies the daemon cleanup path after cancellation.
    // This add-failure case has no Created worktree, local branch, or temporary ref.
    let cleanup = WorktreeFacts {
        worktrees: facts.worktrees,
        local_branches: BTreeSet::new(),
        temporary_refs: BTreeSet::new(),
    };
    assert!(thala_domain::worktree::cleanup_zero(&cleanup).is_ok());
}

#[test]
fn s15_cli_status_degrades_to_read_only_sqlite_when_monitor_down() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let before: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT next FROM sequence WHERE name = 'facts'), count(*) FROM snapshots",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    drop(connection);

    let output = common::cli::run(&fixture.runtime, &config, &["status", "--json"])
        .expect("read status with monitor stopped");
    assert!(output.status.success());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["degraded"], true);
    assert!(status["claims"].as_array().unwrap().iter().any(|claim| {
        claim["claim"] == fixture.claim.as_ref()
            && claim["rendered"]["actions"].as_array().is_some()
    }));
    assert!(status["runtime"]["agents"].as_array().is_some());
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let after: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT next FROM sequence WHERE name = 'facts'), count(*) FROM snapshots",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, before, "degraded status must remain read-only");
}

#[test]
fn s11_12_declared_model_without_observation_is_labelled_unverified() {
    let (runtime, config, _connection, _job) = common::launch_recovery::ready_launch_fixture();
    let output = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    assert!(output.status.success());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let agents = status["runtime"]["agents"].as_array().unwrap();
    assert!(!agents.is_empty());
    assert!(agents.iter().all(|agent| agent["verified"] == false));
    let text = common::cli::run(&runtime, &config, &["status", "--text"]).unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("未驗證"));
}

#[test]
fn s11_12_credential_removed_reflected_on_rediscover() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let mut config = common::cli::config(&runtime).expect("build injected CLI config");
    let initial_scenario = serde_json::json!({
        "paid_call": false,
        "codex_login_status": "Logged in using ChatGPT",
        "claude_login_status": "{\"loggedIn\":true}",
    });
    let scenario_path =
        common::cli::configure_fake_discovery(&runtime, &mut config, &initial_scenario).unwrap();
    let refresh = common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"]).unwrap();
    assert!(refresh.status.success());
    let before = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    let before: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert!(before["runtime"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|agent| agent["subscription"] == "codex")
        .all(|agent| agent["label"] != "不可用"));

    fs::write(
        &scenario_path,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "codex_login_status": "Not logged in",
            "codex_login_status_exit_code": 1,
            "claude_login_status": "{\"loggedIn\":true}",
        }))
        .unwrap(),
    )
    .unwrap();
    let refresh = common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"]).unwrap();
    assert!(refresh.status.success());
    let after = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    let after: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    let codex_agents = after["runtime"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|agent| agent["subscription"] == "codex")
        .collect::<Vec<_>>();
    assert!(
        !codex_agents.is_empty(),
        "no codex agent after refresh\n{}",
        fake_harness_refresh_diagnostics(&runtime, &config, &refresh)
    );
    assert!(codex_agents.iter().all(|agent| agent["label"] == "不可用"));
    let discovery = codex_agents[0]["discovery"].clone();
    assert_eq!(discovery["login"], "logged_out");
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
}

#[test]
fn s11_12_status_agents_equal_availability_table() {
    use thala_domain::agent::HarnessKind;
    use thala_domain::authorization::AgentModel;
    use thala_domain::resource::{decide_availability, SubscriptionAvailability};
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::cli::config(&runtime).unwrap();
    let mut scenario = serde_json::json!({
        "paid_call": false,
        "codex_login_status": "Logged in using ChatGPT",
        "claude_login_status": "{\"loggedIn\":true}",
    });
    let scenario_path =
        common::cli::configure_fake_discovery(&runtime, &mut config, &scenario).unwrap();
    let original_executables = config.harness_executables.clone();
    let states = [
        ("weekly_normal", Some(42), false, None, "可用", "available"),
        (
            "logged_out",
            Some(42),
            false,
            None,
            "不可用",
            "unavailable_doctor",
        ),
        (
            "missing_cli",
            Some(42),
            false,
            None,
            "不可用",
            "unavailable_doctor",
        ),
        (
            "five_hour",
            Some(42),
            true,
            None,
            "暫時不可用",
            "temporarily_unavailable",
        ),
        (
            "weekly_low",
            Some(9),
            false,
            None,
            "跳下一個訂閱",
            "skip_to_next",
        ),
        (
            "quota_unknown",
            None,
            false,
            None,
            "額度未知",
            "available_quota_unknown",
        ),
        (
            "rate_limited",
            Some(42),
            false,
            Some(30),
            "只等待",
            "waiting_only",
        ),
    ];
    for (state, weekly, five_hour, retry_after, expected_label, expected_decision) in states {
        scenario["codex_login_status"] = serde_json::json!(if state == "logged_out" {
            "Not logged in"
        } else {
            "Logged in using ChatGPT"
        });
        scenario["codex_login_status_exit_code"] =
            serde_json::json!(if state == "logged_out" { 1 } else { 0 });
        scenario["claude_login_status"] = serde_json::json!(if state == "logged_out" {
            "{\"loggedIn\":false}"
        } else {
            "{\"loggedIn\":true}"
        });
        fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        if state == "missing_cli" {
            for harness in [HarnessKind::Codex, HarnessKind::Claude] {
                config.harness_executables.insert(
                    harness,
                    runtime
                        .root
                        .path()
                        .join(format!("missing-{}", harness_name_for_test(harness)))
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        } else {
            config.harness_executables = original_executables.clone();
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let connection =
            thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
        for table in &config.harness_tables {
            for model in &table.models {
                let subscription = harness_name_for_test(table.harness);
                let quota = SubscriptionAvailability {
                    subscription: subscription.to_owned(),
                    agent_model: AgentModel {
                        harness: subscription.to_owned(),
                        model: model.clone(),
                    },
                    weekly_remaining_pct: weekly,
                    five_hour_exhausted: five_hour,
                    rate_limited_retry_after_secs: retry_after,
                    credential_ok: true,
                    cli_present: true,
                    weekly_reset_unix: None,
                    five_hour_reset_unix: None,
                    observed_unix: Some(now),
                    valid_until_unix: (five_hour
                        || weekly.is_some_and(|value| value < 10)
                        || retry_after.is_some())
                    .then_some(now.saturating_add(600)),
                    weekly_observed_unix: None,
                    five_hour_observed_unix: None,
                };
                thala_store::write::insert_snapshot_if_changed(
                    &connection,
                    SnapshotKind::Quota,
                    SnapshotBody::Quota(quota),
                    now,
                )
                .unwrap();
            }
        }
        let refresh =
            common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"]).unwrap();
        assert!(refresh.status.success(), "refresh for {state}: {refresh:?}");
        let output = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
        assert!(output.status.success());
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let agents = status["runtime"]["agents"].as_array().unwrap();
        let target = agents
            .iter()
            .filter(|agent| agent["subscription"] == "codex" || agent["subscription"] == "claude")
            .collect::<Vec<_>>();
        // claude 3 個 + codex 4 個（出貨表宣告的模型數）
        assert_eq!(
            target.len(),
            7,
            "all declared dispatch models appear for {state}"
        );
        assert!(
            target.iter().all(|agent| agent["label"] == expected_label),
            "state {state}: expected label {expected_label}, got {target:?}\n{}",
            fake_harness_refresh_diagnostics(&runtime, &config, &refresh)
        );
        let expected_decision_value = if expected_decision == "waiting_only" {
            serde_json::json!({"waiting_only": {"retry_after_secs": 30}})
        } else {
            serde_json::json!(expected_decision)
        };
        assert!(target
            .iter()
            .all(|agent| agent["decision"] == expected_decision_value));
        for agent in &target {
            let decision = decide_availability(&SubscriptionAvailability {
                subscription: agent["subscription"].as_str().unwrap().to_owned(),
                agent_model: serde_json::from_value(agent["agent_model"].clone()).unwrap(),
                weekly_remaining_pct: weekly,
                five_hour_exhausted: five_hour,
                rate_limited_retry_after_secs: retry_after,
                credential_ok: state != "logged_out" && state != "missing_cli",
                cli_present: state != "missing_cli",
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: Some(now),
                valid_until_unix: (five_hour
                    || weekly.is_some_and(|value| value < 10)
                    || retry_after.is_some())
                .then_some(now.saturating_add(600)),
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            });
            assert_eq!(serde_json::to_value(decision).unwrap(), agent["decision"]);
        }
        if state == "missing_cli" {
            config.harness_executables = original_executables.clone();
        }
    }
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let snapshot = thala_store::facts::load_runtime_status(&connection, u64::MAX).unwrap();
    assert!(snapshot.agents.iter().all(|agent| !agent.verified));
}

fn harness_name_for_test(harness: thala_domain::agent::HarnessKind) -> &'static str {
    match harness {
        thala_domain::agent::HarnessKind::Pi => "pi",
        thala_domain::agent::HarnessKind::Codex => "codex",
        thala_domain::agent::HarnessKind::Claude => "claude",
        thala_domain::agent::HarnessKind::Agy => "agy",
        thala_domain::agent::HarnessKind::Copilot => "copilot",
    }
}

#[test]
fn c8_confirm_absent_ready_launch_only_abandons() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("pending Ready fixture has a fake scenario");
    let mut launch = common::daemon::prompt_launch(&runtime, Path::new(scenario_path)).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.persona = job.persona;
    launch.agent_model = job.agent_model.clone();
    launch.nonce = "cli-confirm-absent-no-process".into();
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("launch.json"), &launch).unwrap();
    let sequence_before: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let job_ref = format!("{}@{}", job.r#ref.job, job.r#ref.attempt);
    let unreadable = common::wp13::run_cli_with_env(
        &runtime,
        &config,
        &[
            "doctor",
            "--confirm-absent",
            &job_ref,
            "--reason",
            "確認沒有 wrapper",
        ],
        &[("THALA_TEST_CONFIRM_ABSENT_SCAN", "unreadable")],
    )
    .unwrap();
    assert_eq!(
        unreadable.status.code(),
        Some(3),
        "unreadable nonce scan is rejected without human override"
    );
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "doctor",
            "--confirm-absent",
            &job_ref,
            "--reason",
            "確認沒有 wrapper",
        ],
    )
    .unwrap();
    assert!(
        output.status.success(),
        "mechanical absence check failed: {output:?}"
    );
    let forbidden_flag = common::cli::run(
        &runtime,
        &config,
        &[
            "doctor",
            "--confirm-absent",
            &job_ref,
            "--reason",
            "確認沒有 wrapper",
            "--accept-overlap-risk",
        ],
    )
    .unwrap();
    assert_eq!(forbidden_flag.status.code(), Some(2));
    let sequence_after: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        sequence_after, sequence_before,
        "CLI probe writes no durable facts"
    );
    let exits: i64 = connection
        .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(exits, 0, "daemon owns the exit observation");

    let old_nonce = launch.nonce.clone();
    let old_launch_pending: i64 = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("the pending Ready launch has a launch_pending_seq before recovery");
    drop(connection);
    // 扣住 core.lock，Core 不會啟動；否則 Core 先 tick 時舊 job 會被取代，較晚時 daemon 會
    // 依規格以新 nonce 重新啟動同一 attempt 並登記新的 launch_pending_seq，兩種先後結果不同。
    let core_lock_path = Path::new(&config.paths.state_dir).join("core.lock");
    let core_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&core_lock_path)
        .unwrap();
    core_lock.try_lock().expect("test holds core.lock");
    // Only launches wait for the release file, so the relaunched job stays live while the daemon's
    // own Codex discovery runs at full speed. A `sleep_secs` scenario would delay that discovery and
    // no relaunch could happen within the wait below.
    let release_path = runtime.root.path().join("confirm-absent-release");
    fs::write(
        scenario_path,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release_path,
            "wait_timeout_ms": 60_000
        }))
        .unwrap(),
    )
    .unwrap();
    let mut daemon = common::daemon::spawn_daemon_with_env(
        &runtime,
        &config,
        &[("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "20")],
    )
    .expect("daemon mechanically reconciles the recovered Ready launch");
    let deadline = Instant::now() + Duration::from_secs(20);
    let recovered_launch = loop {
        let mut found = None;
        for entry in fs::read_dir(&config.paths.runtime_root).unwrap().flatten() {
            let Ok(launch) = thala_daemon::envelope_io::read_json::<thala_domain::job::LaunchRecord>(
                entry.path().join("launch.json"),
            ) else {
                continue;
            };
            if launch.claim == job.claim && launch.nonce != old_nonce {
                found = Some(launch);
                break;
            }
        }
        if let Some(launch) = found {
            break launch;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not relaunch with a fresh nonce"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_ne!(recovered_launch.nonce, old_nonce);
    assert_eq!(
        recovered_launch.job, job.r#ref,
        "same job and attempt relaunched"
    );
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let launch_pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        launch_pending.is_some_and(|seq| seq > old_launch_pending),
        "the relaunch registers a newer launch_pending_seq: {launch_pending:?} vs {old_launch_pending}"
    );
    let exits: i64 = connection
        .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        exits, 0,
        "Ready launch recovery never writes a process exit row"
    );
    drop(connection);
    let _ = daemon.kill();
    let _ = daemon.wait();
    drop(core_lock);
    // Release the relaunched harness so it exits now rather than after its wait timeout.
    let _ = fs::write(&release_path, b"release");
}

#[test]
fn c8_unreadable_launched_job_confirm_absent_only_rechecks() {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, RuntimeRecord};
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario_path = runtime.root.path().join("confirm-unreadable-scenario.json");
    let release_path = runtime.root.path().join("confirm-unreadable-release");
    fs::write(
        &scenario_path,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release_path,
            "wait_timeout_ms": 60_000
        }))
        .unwrap(),
    )
    .unwrap();
    config
        .inherited_env
        .extend(runtime.fake_harness_env("codex", &scenario_path).unwrap());
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::cli::ProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-cli-confirm-unreadable",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
    let runtime_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("runtime.json");
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_path).unwrap();
    let sequence_before: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let reference = format!("{}@{}", job.r#ref.job, job.r#ref.attempt);
    let rejected = common::wp13::run_cli_with_env(
        &runtime,
        &config,
        &[
            "doctor",
            "--confirm-absent",
            &reference,
            "--reason",
            "重查程序樹",
        ],
        &[("THALA_TEST_CONFIRM_ABSENT_SCAN", "unreadable")],
    )
    .unwrap();
    assert_eq!(rejected.status.code(), Some(3));
    let unchanged = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(unchanged.jobs.iter().any(|stored| {
        stored.r#ref == job.r#ref
            && matches!(stored.state, thala_domain::job::JobState::Launched(_))
            && stored.current
    }));
    let sequence_after: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        sequence_after, sequence_before,
        "confirm-absent does not write facts"
    );
    let exits: i64 = connection
        .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(exits, 0);
    let unsupported = common::cli::run(
        &runtime,
        &config,
        &[
            "doctor",
            "--confirm-absent",
            &reference,
            "--reason",
            "重查程序樹",
            "--accept-overlap-risk",
        ],
    )
    .unwrap();
    assert_eq!(
        unsupported.status.code(),
        Some(2),
        "no manual assumption flag exists"
    );
    assert_eq!(
        thala_domain::job::inspect_outcome(&thala_daemon::platform::ProcessTreePort::probe(
            &process_tree,
            &runtime_record
        )),
        thala_domain::job::InspectOutcome::Alive,
        "an unreadable CLI scan leaves the launched process running"
    );

    fs::write(&release_path, b"release")
        .expect("release the fake harness after the CLI-only assertions");
    for child in wrappers {
        common::wait_for_child(child, Duration::from_secs(10)).unwrap();
    }
}

#[test]
fn s11_cancel_keeps_worktree_until_process_exit_is_confirmed() {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};
    use thala_domain::agent::HarnessKind;
    use thala_domain::decision::DecisionOrigin;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason, JobIsolation, RuntimeRecord};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture has a fake harness scenario")
        .clone();
    fs::write(
        &scenario_path,
        serde_json::to_vec(&serde_json::json!({"paid_call": false, "sleep_secs": 30})).unwrap(),
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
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
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::cli::ProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-wp13-cli-doctor-retain-worktree",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_path = runtime_dir.join("runtime.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !runtime_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "wrapper did not publish runtime.json"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_path).unwrap();
    let exits_before_cancel: i64 = connection
        .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
            row.get(0)
        })
        .expect("count process exits before CLI cancellation");

    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "cancel",
            job.claim.as_ref(),
            "--reason",
            "保留執行中的工作樹",
        ],
    )
    .unwrap();
    assert!(output.status.success(), "thala cancel failed: {output:?}");
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let worktree = facts
        .worktrees
        .iter()
        .find(|worktree| worktree.intent.job == job.r#ref)
        .expect("cancel must preserve the registered worktree record");
    assert!(worktree.is_created());
    assert!(!worktree.is_deleted());
    assert!(Path::new(&worktree.intent.path).is_dir());
    let exit_records: i64 = connection
        .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        exit_records, exits_before_cancel,
        "CLI cancel cannot add process exit rows"
    );

    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::ClaimRejected,
        detail: NonEmptyString::new("cleanup test after explicit mechanical probe").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    let _ = thala_daemon::cancel::cancel_process_tree(
        &runtime_dir,
        &runtime_record,
        &intent,
        None,
        false,
        &process_tree,
        1,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if thala_domain::job::inspect_outcome(&thala_daemon::platform::ProcessTreePort::probe(
            &process_tree,
            &runtime_record,
        )) == thala_domain::job::InspectOutcome::Exited
        {
            break;
        }
        assert!(Instant::now() < deadline, "process tree did not exit");
        thread::sleep(Duration::from_millis(10));
    }
    let _ = wrappers[0].wait();
}

fn install_current_question(
    fixture: &common::monitor::Fixture,
) -> thala_domain::next_step::Question {
    use thala_domain::next_step::{Derivation, NextAction};
    use thala_domain::ports::DeterministicFallback;
    use thala_domain::projection::derived_view_for;

    let connection = fixture.open_database();
    let facts = thala_store::facts::load_claim_facts(&connection, &fixture.claim)
        .expect("load isolated claim facts");
    let git =
        thala_git::cli::GitCli::open(&fixture.runtime.repo_dir).expect("open isolated repository");
    let Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
    else {
        panic!("current approval question must keep the claim open");
    };
    let question = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::AskMainAgent(question) => Some(question.clone()),
            _ => None,
        })
        .expect("fixture derives a current question");
    let view = derived_view_for(&step, &facts, &facts.workflow, 0);
    assert_eq!(view.questions.as_slice(), std::slice::from_ref(&question));
    thala_store::write::persist_derived_view(&connection, &view)
        .expect("persist current question for CLI input");
    question
}

#[test]
fn s7_decide_rejects_answer_shape_before_persisting_request() {
    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let question = fixture
        .view
        .questions
        .first()
        .expect("monitor fixture stores a question")
        .clone();
    assert!(
        matches!(
            &question,
            thala_domain::next_step::Question::FinalApproval(_)
        ),
        "expected FinalApproval, got {question:?}"
    );
    let answer_path = fixture.runtime.root.path().join("wrong-answer-shape.json");
    fs::write(
        &answer_path,
        serde_json::to_vec(&serde_json::json!({
            "select": {"candidate": "candidate-not-considered"}
        }))
        .unwrap(),
    )
    .expect("write a Select answer for a FinalApproval question");

    let before = thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let before_requests: i64 = before
        .query_row(
            "SELECT count(*) FROM answer_requests WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    let before_decisions: i64 = before
        .query_row(
            "SELECT count(*) FROM decisions WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    drop(before);

    let rejected = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            answer_path.to_str().unwrap(),
        ],
    )
    .expect("run shape-incompatible decide command");
    assert_eq!(rejected.status.code(), Some(3));

    let after = thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let after_requests: i64 = after
        .query_row(
            "SELECT count(*) FROM answer_requests WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    let after_decisions: i64 = after
        .query_row(
            "SELECT count(*) FROM decisions WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        after_requests, before_requests,
        "shape rejection writes no request"
    );
    assert_eq!(
        after_decisions, before_decisions,
        "shape rejection writes no decision"
    );
}

fn wait_for_answer_outcome(
    config: &thala_daemon::config::DaemonConfig,
    claim: &str,
    expected: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
            .expect("open answer request state read-only");
        let outcome = connection
            .query_row(
                "SELECT outcome FROM answer_requests WHERE claim_id = ?1 ORDER BY requested_seq DESC LIMIT 1",
                [claim],
                |row| row.get::<_, Option<String>>(0),
            )
            .expect("read latest answer outcome");
        if outcome.as_deref() == Some(expected) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not set answer outcome {expected:?}; got {outcome:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn s7_decide_only_answers_current_question_and_records_origin() {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    use thala_domain::next_step::{Derivation, NextAction};
    use thala_domain::ports::DeterministicFallback;

    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    install_current_question(&fixture);
    let answer_path = fixture.runtime.root.path().join("answer.json");
    fs::write(
        &answer_path,
        serde_json::to_vec(&serde_json::json!({"reject": {"reason": "scope is not approved"}}))
            .unwrap(),
    )
    .unwrap();

    let before = thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let pending_before: i64 = before
        .query_row("SELECT count(*) FROM answer_requests", [], |row| row.get(0))
        .unwrap();
    let invalid = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "1",
            "--answer",
            answer_path.to_str().unwrap(),
        ],
    )
    .unwrap();
    assert_eq!(invalid.status.code(), Some(3));
    let pending_after_invalid: i64 = before
        .query_row("SELECT count(*) FROM answer_requests", [], |row| row.get(0))
        .unwrap();
    assert_eq!(pending_after_invalid, pending_before);
    drop(before);

    let valid = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            answer_path.to_str().unwrap(),
        ],
    )
    .unwrap();
    assert!(valid.status.success());
    let request: serde_json::Value = serde_json::from_slice(&valid.stdout).unwrap();
    assert_eq!(request["訊息"], "待處理");
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let (origin, outcome): (String, Option<String>) = connection
        .query_row(
            "SELECT origin, outcome FROM answer_requests WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(origin, "main_agent_cli");
    assert_eq!(
        outcome, None,
        "CLI returns before Core processes the request"
    );
    let decisions: i64 = connection
        .query_row(
            "SELECT count(*) FROM decisions WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(decisions, 0, "CLI does not write decisions directly");

    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &config, "ri-cli-decide-applied")
            .expect("start the real Core to consume the answer request");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    wait_for_answer_outcome(&config, fixture.claim.as_ref(), "applied");
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let decision_origin: String = connection
        .query_row(
            "SELECT origin FROM decisions WHERE claim_id = ?1 AND kind = 'reject'",
            [fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .expect("Core records applied decision origin");
    assert_eq!(decision_origin, "main_agent_cli");
    let status = common::cli::run(
        &fixture.runtime,
        &config,
        &["status", "--claim", fixture.claim.as_ref(), "--json"],
    )
    .expect("check applied outcome through status");
    assert!(status.status.success(), "status failed: {status:?}");
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["claims"][0]["recent_answer_outcomes"][0], "applied");
    core.request_stop().expect("stop Core after applied case");
    assert!(core
        .wait()
        .expect("Core exits after applied case")
        .success());

    let stale_fixture = common::monitor::Fixture::new();
    let stale_config =
        common::cli::config(&stale_fixture.runtime).expect("build stale-case CLI config");
    let stale_question = install_current_question(&stale_fixture);
    let stale_answer_path = stale_fixture.runtime.root.path().join("stale-answer.json");
    fs::write(
        &stale_answer_path,
        serde_json::to_vec(&serde_json::json!({"reject": {"reason": "the question expired"}}))
            .unwrap(),
    )
    .unwrap();
    let stale_request = common::cli::run(
        &stale_fixture.runtime,
        &stale_config,
        &[
            "decide",
            "--claim",
            stale_fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            stale_answer_path.to_str().unwrap(),
        ],
    )
    .expect("submit answer for current question");
    assert!(stale_request.status.success());
    let stale_connection =
        thala_store::connection::open_read_only(common::cli::state_db(&stale_config)).unwrap();
    let (stale_origin, stale_outcome): (String, Option<String>) = stale_connection
        .query_row(
            "SELECT origin, outcome FROM answer_requests WHERE claim_id = ?1",
            [stale_fixture.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stale_origin, "main_agent_cli");
    assert_eq!(
        stale_outcome, None,
        "CLI returns before Core processes request"
    );
    let decisions: i64 = stale_connection
        .query_row(
            "SELECT count(*) FROM decisions WHERE claim_id = ?1",
            [stale_fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(decisions, 0);
    drop(stale_connection);

    let stale_connection = stale_fixture.open_database();
    let resolved_budget = Budget::new(
        BudgetId::from("wp13-decide-question-resolved"),
        BudgetScope::Claim,
        BudgetOwner::Claim(stale_fixture.claim.clone()),
        Units(1_000_000),
    )
    .expect("create a budget that resolves the current blocker");
    thala_store::write::insert_budget(&stale_connection, &resolved_budget)
        .expect("record budget change that expires the old question");
    let fresh_facts = thala_store::facts::load_claim_facts(&stale_connection, &stale_fixture.claim)
        .expect("reload facts after resolving the budget blocker");
    let git = thala_git::cli::GitCli::open(&stale_fixture.runtime.repo_dir)
        .expect("open stale-case repository");
    let Derivation::Continue(fresh_step) =
        thala_domain::next_step::derive_next_step(&fresh_facts, &git, &DeterministicFallback)
    else {
        panic!("resolving the budget blocker leaves the claim open");
    };
    assert!(!fresh_step
        .actions()
        .contains(&NextAction::AskMainAgent(stale_question)));
    drop(stale_connection);

    let mut stale_core =
        common::core_loop::spawn_core(&stale_fixture.runtime, &stale_config, "ri-cli-decide-stale")
            .expect("start the real Core to reject the expired question");
    stale_core
        .wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    wait_for_answer_outcome(
        &stale_config,
        stale_fixture.claim.as_ref(),
        "question_not_open",
    );
    let stale_status = common::cli::run(
        &stale_fixture.runtime,
        &stale_config,
        &["status", "--claim", stale_fixture.claim.as_ref(), "--json"],
    )
    .expect("check stale outcome through status");
    assert!(
        stale_status.status.success(),
        "status failed: {stale_status:?}"
    );
    let stale_status: serde_json::Value = serde_json::from_slice(&stale_status.stdout).unwrap();
    assert_eq!(
        stale_status["claims"][0]["recent_answer_outcomes"][0],
        "question_not_open"
    );
    let stale_connection =
        thala_store::connection::open_read_only(common::cli::state_db(&stale_config)).unwrap();
    let stale_decisions: i64 = stale_connection
        .query_row(
            "SELECT count(*) FROM decisions WHERE claim_id = ?1",
            [stale_fixture.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        stale_decisions, 0,
        "expired question cannot record a decision"
    );
    stale_core
        .request_stop()
        .expect("stop Core after stale case");
    assert!(stale_core
        .wait()
        .expect("Core exits after stale case")
        .success());
}

/// WP13：ConflictScopeNeedsApproval 的 CLI 回答必須原樣帶入問題所綁的 resolution candidate（R）。
/// 在 facts 中建立一個 conflict ship 與已採信的 R，並把對應問題寫入 derived view，模擬 Core 已提問的狀態。
fn wp13_conflict_scope_fixture() -> (
    common::monitor::Fixture,
    thala_daemon::config::DaemonConfig,
    thala_domain::ids::ShipCandidateId,
    thala_domain::ids::CandidateId,
) {
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    };
    use thala_domain::ids::{CommitId, JobId, Seq, TreeId, WorkDiffId};
    use thala_domain::job::JobRef;
    use thala_domain::next_step::Question;
    use thala_domain::ship_candidate::{
        ConflictHunk, ConflictInfo, MergeStrategy, ShipCandidate, TargetTip,
    };

    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    let connection = fixture.open_database();
    let facts = thala_store::facts::load_claim_facts(&connection, &fixture.claim)
        .expect("load fixture claim facts");
    let source = facts.candidates[0].clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("wp13-ship-tree"),
        Some(ConflictInfo {
            hunks: vec![ConflictHunk {
                file: "src/lib.rs".into(),
                start: 1,
                end: 4,
            }],
        }),
        Seq(facts.observed_seq.0 + 1),
    );
    thala_store::write::insert_ship_candidate(&connection, &ship)
        .expect("persist conflicted ship candidate");

    let accept_resolution = |tree: &str, job: &str, seq: u64| {
        let candidate = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from(tree),
                base: CommitId::from("wp13-conflict-base"),
                work_diff: WorkDiffId::from(format!("wd-{tree}")),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source.id.clone(),
                    ship_candidate: ship.id.clone(),
                },
            },
            None,
        );
        thala_store::write::insert_candidate(&connection, &candidate)
            .expect("persist resolution candidate");
        let acceptance = AcceptanceRecord::new(
            Some(JobRef {
                job: JobId::from(job),
                attempt: 1,
            }),
            None,
            Seq(seq),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .expect("all candidate checks are true");
        thala_store::write::accept_candidate(&connection, &candidate.id, &acceptance)
            .expect("accept resolution candidate");
        candidate.id
    };
    let r1 = accept_resolution("wp13-r1-tree", "wp13-r1-job", facts.observed_seq.0 + 2);

    let mut view = fixture.view.clone();
    view.questions = vec![Question::ConflictScopeNeedsApproval {
        ship_candidate_id: ship.id.clone(),
        resolution_candidate: r1.clone(),
    }];
    thala_store::write::persist_derived_view(&connection, &view)
        .expect("persist conflict-scope question for CLI input");
    drop(connection);
    (fixture, config, ship.id, r1)
}

fn wp13_answer_request_rows(
    config: &thala_daemon::config::DaemonConfig,
    claim: &str,
) -> Vec<(String, String)> {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("open state read-only");
    let mut statement = connection
        .prepare(
            "SELECT question_json, answer_json FROM answer_requests WHERE claim_id = ?1 ORDER BY requested_seq",
        )
        .expect("prepare answer request query");
    statement
        .query_map([claim], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query answer requests")
        .collect::<Result<Vec<_>, _>>()
        .expect("read answer request rows")
}

#[test]
fn wp13_decide_approve_carries_question_resolution_candidate_unchanged() {
    use thala_domain::next_step::Question;

    let (fixture, config, ship_id, r1) = wp13_conflict_scope_fixture();
    let answer_path = fixture.runtime.root.path().join("wp13-approve.json");
    fs::write(
        &answer_path,
        serde_json::to_vec(&serde_json::json!("approve")).unwrap(),
    )
    .unwrap();

    let output = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            answer_path.to_str().unwrap(),
        ],
    )
    .expect("run decide Approve for conflict-scope question");
    assert!(output.status.success(), "decide failed: {output:?}");

    let rows = wp13_answer_request_rows(&config, fixture.claim.as_ref());
    assert_eq!(rows.len(), 1, "exactly one answer request is written");
    let stored: Question = serde_json::from_str(&rows[0].0).expect("stored question parses");
    assert_eq!(
        stored,
        Question::ConflictScopeNeedsApproval {
            ship_candidate_id: ship_id,
            resolution_candidate: r1,
        },
        "CLI forwards the question's resolution candidate without rewriting it"
    );
}

#[test]
fn wp13_decide_exposes_no_input_that_can_rewrite_resolution_candidate() {
    let (fixture, config, _ship_id, _r1) = wp13_conflict_scope_fixture();
    let before = wp13_answer_request_rows(&config, fixture.claim.as_ref());

    // 沒有 CLI 旗標可指定 resolution candidate。
    let flagged = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            "unused.json",
            "--resolution-candidate",
            "wp13-forged-candidate",
        ],
    )
    .expect("run decide with a forged resolution flag");
    assert_eq!(flagged.status.code(), Some(2), "unknown flag is refused");

    // AnswerRecord 不接受附帶的 resolution candidate 欄位。
    let answer_path = fixture.runtime.root.path().join("wp13-forged-answer.json");
    fs::write(
        &answer_path,
        serde_json::to_vec(&serde_json::json!({
            "approve": {"resolution_candidate": "wp13-forged-candidate"}
        }))
        .unwrap(),
    )
    .unwrap();
    let forged = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            answer_path.to_str().unwrap(),
        ],
    )
    .expect("run decide with a forged resolution field in the answer");
    assert_eq!(
        forged.status.code(),
        Some(2),
        "forged answer shape is refused"
    );

    let after = wp13_answer_request_rows(&config, fixture.claim.as_ref());
    assert_eq!(after, before, "refused inputs write no answer request");
    assert!(
        after
            .iter()
            .all(|(question, _)| !question.contains("wp13-forged-candidate")),
        "no stored request carries the forged candidate"
    );
}

#[test]
fn wp13_decide_stale_conflict_scope_question_writes_no_request() {
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    };
    use thala_domain::ids::{CommitId, JobId, Seq, TreeId, WorkDiffId};
    use thala_domain::job::JobRef;

    let (fixture, config, ship_id, _r1) = wp13_conflict_scope_fixture();
    // 持久化的問題仍綁 R1；之後 R2 被採信為新的解決候選，舊問題變為過期。
    let connection = fixture.open_database();
    let facts = thala_store::facts::load_claim_facts(&connection, &fixture.claim)
        .expect("reload facts after R1");
    let source = facts.candidates[0].clone();
    let r2 = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("wp13-r2-tree"),
            base: CommitId::from("wp13-conflict-base"),
            work_diff: WorkDiffId::from("wd-wp13-r2-tree"),
        },
        facts.spec.version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::ConflictResolution {
                from: source.id.clone(),
                ship_candidate: ship_id,
            },
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &r2).expect("persist R2");
    let acceptance = AcceptanceRecord::new(
        Some(JobRef {
            job: JobId::from("wp13-r2-job"),
            attempt: 1,
        }),
        None,
        Seq(facts.observed_seq.0 + 3),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .expect("all candidate checks are true");
    thala_store::write::accept_candidate(&connection, &r2.id, &acceptance).expect("accept R2");
    drop(connection);

    let before = wp13_answer_request_rows(&config, fixture.claim.as_ref());
    let answer_path = fixture.runtime.root.path().join("wp13-stale-approve.json");
    fs::write(
        &answer_path,
        serde_json::to_vec(&serde_json::json!("approve")).unwrap(),
    )
    .unwrap();
    let stale = common::cli::run(
        &fixture.runtime,
        &config,
        &[
            "decide",
            "--claim",
            fixture.claim.as_ref(),
            "--question",
            "0",
            "--answer",
            answer_path.to_str().unwrap(),
        ],
    )
    .expect("run decide against the stale conflict-scope question");
    assert_eq!(stale.status.code(), Some(3), "stale question is rejected");
    let after = wp13_answer_request_rows(&config, fixture.claim.as_ref());
    assert_eq!(after, before, "stale rejection writes no answer request");
}

#[test]
fn s11_12_container_refresh_agents_requires_daemon_and_never_executes_in_cli() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::cli::config(&runtime).unwrap();
    common::cli::configure_fake_discovery(
        &runtime,
        &mut config,
        &serde_json::json!({"paid_call": true}),
    )
    .unwrap();
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    let output = common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"]).unwrap();
    assert_eq!(
        output.status.code(),
        Some(4),
        "CLI ran discovery without a daemon: {output:?}"
    );
    assert!(common::discovery::argv_log(&runtime).unwrap().is_empty());
}

#[test]
fn managed_local_refresh_agents_requires_daemon() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::cli::config(&runtime).unwrap();
    common::cli::configure_fake_discovery(&runtime, &mut config, &serde_json::json!({})).unwrap();
    config.managed_release = true;
    let output = common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"]).unwrap();
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("daemon 未就緒"));
    assert!(common::discovery::argv_log(&runtime).unwrap().is_empty());
}

#[test]
fn managed_local_refresh_agents_waits_for_daemon_success() {
    use thala_domain::release::RefreshKind;

    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::cli::config(&runtime).unwrap();
    common::cli::configure_fake_discovery(&runtime, &mut config, &serde_json::json!({})).unwrap();
    config.managed_release = true;
    common::initialize_test_store(&config).unwrap();
    fs::write(
        Path::new(&config.paths.state_dir).join("daemon-ready.json"),
        b"{}",
    )
    .unwrap();
    let writer = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    thread::scope(|scope| {
        let child = scope.spawn(|| {
            common::cli::run(&runtime, &config, &["refresh", "--agents", "--json"]).unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let requested = loop {
            if thala_store::facts::load_refresh_freshness(&writer)
                .unwrap()
                .iter()
                .any(|row| {
                    row.kind == RefreshKind::AgentDiscovery
                        && row.last_error.as_deref() == Some("manual agent refresh requested")
                })
            {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(5));
        };
        if requested {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            thala_store::write::record_refresh_freshness(
                &writer,
                RefreshKind::AgentDiscovery,
                now,
                None,
            )
            .unwrap();
        }
        let output = child.join().unwrap();
        assert!(requested, "CLI 未送出刷新請求：{output:?}");
        assert!(output.status.success(), "{output:?}");
        assert!(common::discovery::argv_log(&runtime).unwrap().is_empty());
    });
}

#[test]
fn m5_r101_c2_decide_rejects_stale_view_exhausted_blocked_question() {
    use thala_domain::ids::StageId;
    use thala_domain::next_step::{BlockedReason, Question};

    let fixture = common::monitor::Fixture::new();
    let config = common::cli::config(&fixture.runtime).expect("build injected CLI config");
    for reason in [
        BlockedReason::RetryExhausted(StageId::from("build")),
        BlockedReason::AdversarialReviewExhausted { rounds: 8 },
    ] {
        // 模擬升級前或投影更新前仍保留這個問題的舊 view。
        let mut view = fixture.view.clone();
        view.questions = vec![Question::ResolveBlocked(reason)];
        let connection = fixture.open_database();
        thala_store::write::persist_derived_view(&connection, &view)
            .expect("persist stale view with exhausted question");
        let count = |connection: &rusqlite::Connection| -> i64 {
            connection
                .query_row("SELECT count(*) FROM answer_requests", [], |row| row.get(0))
                .unwrap()
        };
        let before = count(&connection);
        let answer_path = fixture.runtime.root.path().join("approve.json");
        fs::write(
            &answer_path,
            serde_json::to_vec(&thala_domain::decision::AnswerRecord::Approve).unwrap(),
        )
        .unwrap();
        let rejected = common::cli::run(
            &fixture.runtime,
            &config,
            &[
                "decide",
                "--claim",
                fixture.claim.as_ref(),
                "--question",
                "0",
                "--answer",
                answer_path.to_str().unwrap(),
            ],
        )
        .expect("run decide on exhausted question");
        assert_eq!(rejected.status.code(), Some(3), "{rejected:?}");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains("目前狀態不接受此回答"), "{stderr}");
        assert!(!String::from_utf8_lossy(&rejected.stdout).contains("已送出"));
        assert_eq!(count(&connection), before, "no request may be persisted");
    }
}
