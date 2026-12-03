// The capacity smoke is specified for Linux only: m3-spec §12 fixture table lists
// `c6_eight_claims_parallel_tick_budget` with platform "Linux" (not "兩"), as a non-exit smoke
// that provides the M5 baseline (m3-spec §11.4). The five second budget is unchanged and still
// enforced by the Linux CI job. On Windows a slow tick stays visible in production through
// `core-tick.json` and doctor `TickSlow` (m3-spec B-CAP); this file only stops running the
// Linux-specified smoke on a platform the specification never assigned it to.
#![cfg(all(feature = "test-support", target_os = "linux"))]

mod common;

use std::fs;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::ids::{ClaimId, DecisionId, Seq};
use thala_testkit::builders::ClaimFactsBuilder;

/// The Core dispatches only from an adopted plan, so a Ready row whose plan is not adopted is revoked
/// before it can launch (the same rule as regression.rs `adopt_fixture_plan`).
fn adopt_fixture_plan(
    connection: &thala_store::connection::Connection,
    claim: &ClaimId,
    decision: &str,
) {
    let facts =
        thala_store::facts::load_claim_facts(connection, claim).expect("load fixture claim");
    let plan = facts.plan.as_ref().expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let decision_id = DecisionId::from(decision);
    thala_store::write::insert_decision(
        connection,
        &Decision {
            id: decision_id.clone(),
            claim: Some(claim.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: plan.id.clone(),
                revision: plan.revision,
                plan_review: None,
            },
            seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
        },
    )
    .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &decision_id, &|_| true)
        .expect("adopt the fixture plan for Core dispatch");
}

#[test]
fn c6_eight_claims_parallel_tick_budget() {
    let runtime = common::TestRuntime::new().expect("isolated capacity runtime");
    // Only launches wait here, so the jobs stay live for the tick. A `sleep_secs` scenario would also
    // delay the daemon's own Codex discovery (--version, login, quota) and no job would ever launch.
    let release = runtime.root.path().join("c6-capacity-release");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release,
            "wait_timeout_ms": 60_000
        }))
        .expect("write isolated fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    config.worktree_capacity = 8;
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex environment"),
    );
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open injected repository")
        .head_commit(&runtime.repo_dir)
        .expect("read injected repository head")
        .expect("test repository has a commit");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let model = ClaimFactsBuilder::new("claim-c6-capacity-model")
        .build()
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        // 盤點時戳必須不晚於現在，否則 launch 前新鮮度會把它當成過期而略過 job。
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    };
    let mut seeded_jobs = Vec::new();
    for index in 0..8 {
        let mut facts = ClaimFactsBuilder::new(&format!("claim-c6-capacity-{index}"))
            .queue_position(0, &[])
            .build();
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
        // The Core treats a plan whose gate sources are not on the target HEAD as invalid, so every
        // claim's gate sources and merge tip point at the fixture HEAD (regression.rs c3_1307).
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let job = common::wp7::install_ready_builder_claim(
            &connection,
            &mut facts,
            &format!("job-c6-capacity-{index}"),
            &format!("reservation-c6-capacity-{index}"),
            &format!("budget-c6-capacity-{index}"),
            head.clone(),
            discovery.clone(),
            8,
            None,
        )
        .expect("seed one independent, launchable Ready job");
        adopt_fixture_plan(
            &connection,
            &job.claim,
            &format!("decision-c6-capacity-adopt-{index}"),
        );
        seeded_jobs.push(job);
    }
    drop(connection);

    let mut daemon = common::daemon::spawn_daemon_with_env(
        &runtime,
        &config,
        &[("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "10")],
    )
    .expect("start real daemon and Core over eight Ready claims");
    let tick_path = std::path::Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    let (stats, connection) = loop {
        if let Ok(bytes) = fs::read(&tick_path) {
            if let Ok(stats) =
                serde_json::from_slice::<thala_domain::projection::TickStatsView>(&bytes)
            {
                if stats.open_claims == 8 && stats.live_jobs == 8 && stats.live_worktrees == 8 {
                    let connection = thala_store::connection::open_read_only(std::path::Path::new(
                        &config.paths.state_db,
                    ))
                    .expect("read durable eight-job snapshot");
                    let launched: i64 = connection
                        .query_row(
                            "SELECT count(*) FROM jobs WHERE state = 'launched' AND is_current = 1",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    if launched == 8 {
                        break (stats, connection);
                    }
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "Core did not publish an eight-claim tick"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(stats.open_claims, 8);
    assert_eq!(stats.live_jobs, 8, "eight workers must actually overlap");
    assert_eq!(
        stats.live_worktrees, 8,
        "each launched worker owns a live worktree"
    );
    assert!(stats.live_worktrees <= config.worktree_capacity);
    assert!(
        stats.last_tick_ms <= 5_000,
        "Core tick exceeded the specified five second capacity budget"
    );
    let ready: i64 = connection
        .query_row(
            "SELECT count(*) FROM jobs WHERE state = 'ready' AND is_current = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        ready, 0,
        "the capacity batch must not leave duplicate or undispatched Ready jobs"
    );
    let current: i64 = connection
        .query_row(
            "SELECT count(*) FROM jobs WHERE is_current = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 8, "every claim has exactly one current attempt");
    for job in &seeded_jobs {
        let state: String = connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "launched", "each seeded Ready job is dispatched");
        let runtime_path = std::path::Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
            .join("runtime.json");
        let runtime: thala_domain::job::RuntimeRecord =
            thala_daemon::envelope_io::read_json(runtime_path)
                .expect("launched job has runtime record");
        #[cfg(unix)]
        let process_tree =
            thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
        #[cfg(windows)]
        let process_tree =
            thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
        let _ = thala_daemon::platform::ProcessTreePort::kill_tree(&process_tree, &runtime, 1);
    }
    let _ = daemon.kill();
    let _ = daemon.wait();
}
