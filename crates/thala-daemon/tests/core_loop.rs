#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, Seq};
use thala_domain::job::{JobIsolation, RuntimeInstanceSource};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

#[test]
fn c8_real_core_holds_empty_os_lock_and_publishes_runtime_identity() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-core-lock-test")
        .expect("spawn real Core binary");
    let identity = core
        .wait_for_runtime_identity()
        .expect("Core publishes identity after acquiring core.lock");
    assert_eq!(identity["pid"].as_u64(), Some(u64::from(core.id())));
    assert!(identity["process_start_time"].as_u64().is_some());
    assert!(!identity["nonce"].as_str().unwrap_or_default().is_empty());
    assert_eq!(identity["runtime_instance_id"], "ri-core-lock-test");

    let lock_path = Path::new(&config.paths.state_dir).join("core.lock");
    assert_eq!(fs::metadata(&lock_path).unwrap().len(), 0);
    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open existing lock file");
    assert!(
        probe.try_lock().is_err(),
        "the live Core must hold the OS lock"
    );

    core.request_stop()
        .expect("ask Core to stop after its current tick");
    assert!(core.wait().expect("Core shutdown").success());
    assert!(File::open(&lock_path).unwrap().try_lock().is_ok());
}

#[test]
fn c8_second_real_core_exits_without_overwriting_runtime_identity() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let mut owner = common::core_loop::spawn_core(&runtime, &config, "ri-core-owner")
        .expect("spawn lock owner");
    let identity = owner
        .wait_for_runtime_identity()
        .expect("lock owner publishes runtime identity");
    let identity_bytes = fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json"))
        .expect("read owner's runtime identity");

    let mut duplicate = common::core_loop::spawn_core(&runtime, &config, "ri-core-duplicate")
        .expect("spawn duplicate Core");
    let status = duplicate
        .wait()
        .expect("duplicate exits after lock conflict");

    assert!(
        !status.success(),
        "a second Core must fail closed on the OS lock"
    );
    assert_eq!(
        fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json")).unwrap(),
        identity_bytes,
        "the rejected process must not replace the live owner's identity"
    );
    assert_eq!(identity["runtime_instance_id"], "ri-core-owner");
    owner.request_stop().expect("stop lock owner");
    assert!(owner.wait().expect("Core shutdown").success());
}

#[test]
fn m3_wp11_real_core_tick_publishes_slow_tick_streak_for_doctor() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-core-tick-stats")
        .expect("spawn real Core binary");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity after acquiring core.lock");

    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    let tick = loop {
        if let Ok(bytes) = fs::read(&tick_path) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                break value;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Core did not publish core-tick.json"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(tick["slow_tick_streak"].as_u64(), Some(0));

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn c8_a_core_kill_reattaches_same_attempt_same_generation() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    let release_path = runtime.root.path().join("release-core-restart-harness");
    scenario["wait_for_release_file"] = serde_json::json!(release_path);
    scenario["wait_timeout_ms"] = serde_json::json!(30_000);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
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
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &process_tree,
    )
    .expect("launch the fake harness job");
    assert_eq!(wrappers.len(), 1);
    let exec_count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fixture provides fake harness execution count"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if fs::read_to_string(exec_count_path)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .is_some_and(|count| count >= 1)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fake harness did not reach its release-file synchronization point"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let mut first =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn first real Core");
    first
        .wait_for_runtime_identity()
        .expect("first Core publishes identity");
    first.kill().expect("kill only the first Core process");
    let _ = first.wait().expect("first Core exits");
    assert!(
        wrappers[0]
            .try_wait()
            .expect("probe fake harness process")
            .is_none(),
        "the launched job must remain alive after its Core exits"
    );
    let jobs_while_core_is_down = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert!(matches!(
        jobs_while_core_is_down[0].state,
        thala_domain::job::JobState::Launched(_)
    ));

    fs::write(&release_path, b"continue").expect("release fake harness after Core death");

    let wrapper_status = wrappers.remove(0).wait().expect("fake wrapper exits");
    assert!(wrapper_status.success());
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let stdout = fs::read_to_string(runtime_dir.join("stdout.log"))
        .expect("completed wrapper retains complete stdout log");
    assert!(
        stdout.contains("fake_harness"),
        "stdout written by the live job must survive Core restart"
    );

    let mut replacement =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn replacement real Core");
    replacement
        .wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
        if jobs.iter().any(|current| {
            current.r#ref == job.r#ref
                && matches!(
                    current.state,
                    thala_domain::job::JobState::Terminal {
                        collected: true,
                        ..
                    }
                )
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement Core did not harvest the job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().expect("stop replacement Core");
    assert!(replacement
        .wait()
        .expect("replacement Core shuts down")
        .success());

    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert_eq!(
        jobs.len(),
        1,
        "Core restart must not create another attempt"
    );
    assert_eq!(jobs[0].r#ref, job.r#ref);
    assert_eq!(jobs[0].generation, job.generation);
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("count harvested results");
    assert_eq!(result_count, 1);
}

#[test]
fn c8_a_core_kill_mid_harvest_is_atomic() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-c8-harvest-atomic",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch the isolated fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_harvest_before_commit".into(),
    );
    let mut crashing =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn Core with the harvest transaction crash point");
    crashing
        .wait_for_runtime_identity()
        .expect("Core publishes identity before harvesting");
    let status = crashing.wait().expect("crashed Core exits");
    assert!(!status.success(), "the armed crash point must abort Core");

    let collected: bool = connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read job collection state after recovery");
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("count result rows after recovery");
    assert!(
        !collected,
        "uncommitted harvest must not mark terminal collected"
    );
    assert_eq!(
        result_count, 0,
        "uncommitted result row must be rolled back"
    );

    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    let mut replacement =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn replacement Core");
    replacement
        .wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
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
        assert!(
            Instant::now() < deadline,
            "replacement Core did not collect job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().expect("stop replacement Core");
    assert!(replacement
        .wait()
        .expect("replacement Core shuts down")
        .success());
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("count committed results after retry");
    assert_eq!(
        result_count, 1,
        "recovery must collect the result exactly once"
    );
}

#[test]
fn s7_2_duplicate_dispatch_is_idempotent() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-wp10-f-l5").build();
    facts.authorization.same_uid_opt_in = true;
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let target_snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("fixture has a target tip snapshot");
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
        panic!("target tip snapshot has its declared body");
    };
    target.commit = head;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("real target tip snapshot"),
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after Unix epoch")
        .as_secs();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0 + 1),
            SnapshotBody::AgentCapability {
                available: vec![thala_domain::authorization::AgentModel {
                    harness: "codex".into(),
                    model,
                }],
                discovered: vec![discovery],
            },
        )
        .expect("fixture capability snapshot"),
    );
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-wp10-f-l5"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("fixture claim budget"),
    );
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
        .expect("persist initial open claim without dispatched jobs");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-l5",
        observed_unix,
    )
    .expect("record Core runtime instance");

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_dispatch_after_commit".into(),
    );
    let mut crashing = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l5")
        .expect("spawn Core with dispatch commit crash point");
    crashing
        .wait_for_runtime_identity()
        .expect("Core publishes identity after locking");
    let status = crashing
        .wait()
        .expect("Core exits after committed dispatch");
    assert!(
        !status.success(),
        "dispatch crash point must terminate Core"
    );

    let (jobs_after_crash, reserves_after_crash): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE claim_id = ?1),
                    (SELECT count(*) FROM budget_ledger WHERE kind = 'reserve')",
            [facts.claim.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read committed dispatch rows");
    assert_eq!(jobs_after_crash, 1, "first dispatch commits one Ready job");
    assert_eq!(
        reserves_after_crash, 1,
        "first dispatch commits one Reserve"
    );
    let (dispatched_job_id, dispatched_attempt, dispatched_reservation): (String, u32, String) =
        connection
            .query_row(
                "SELECT job_id, attempt, reservation_id FROM jobs WHERE claim_id = ?1",
                [facts.claim.id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read the committed Ready attempt identity");

    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l5")
        .expect("spawn replacement Core");
    replacement
        .wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "replacement Core did not finish a tick"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().expect("stop replacement Core");
    assert!(replacement
        .wait()
        .expect("replacement Core shuts down")
        .success());

    let (same_attempt_rows, same_attempt_reserves): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE job_id = ?1),
                    (SELECT count(*) FROM budget_ledger WHERE reservation_id = ?2 AND kind = 'reserve')",
            rusqlite::params![dispatched_job_id, dispatched_reservation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read rows after recovered Core tick");
    assert_eq!(
        same_attempt_rows, 1,
        "recovery must keep the same Ready attempt"
    );
    assert_eq!(
        same_attempt_reserves, 1,
        "recovery must not duplicate Reserve"
    );
    let recovered_attempt: u32 = connection
        .query_row(
            "SELECT attempt FROM jobs WHERE job_id = ?1",
            [&dispatched_job_id],
            |row| row.get(0),
        )
        .expect("read recovered Ready attempt number");
    assert_eq!(recovered_attempt, dispatched_attempt);
}
