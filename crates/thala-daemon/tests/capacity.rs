#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn c6_eight_claims_parallel_tick_budget() {
    let (runtime, mut config, connection, initial_job) =
        common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 10;
    config.worktree_capacity = 8;
    let initial_facts = thala_store::facts::load_claim_facts(&connection, &initial_job.claim)
        .expect("load initial Ready claim");
    let discovery = initial_facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == thala_domain::agent::HarnessKind::Codex),
            _ => None,
        })
        .cloned()
        .expect("initial Ready claim contains a Codex discovery");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open injected repository")
        .head_commit(&runtime.repo_dir)
        .expect("read injected repository head")
        .expect("test repository has a commit");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("Ready fixture supplies fake harness scenario");
    fs::write(
        scenario_path,
        serde_json::to_vec(&serde_json::json!({"paid_call": false, "sleep_secs": 60})).unwrap(),
    )
    .unwrap();
    let mut seeded_jobs = vec![initial_job.clone()];
    for index in 0..7 {
        let mut facts = ClaimFactsBuilder::new(&format!("claim-c6-capacity-{index}"))
            .queue_position(0, &[])
            .build();
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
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
                            "SELECT count(*) FROM jobs WHERE state = 'launched' AND current = 1",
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
            "SELECT count(*) FROM jobs WHERE state = 'ready' AND current = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        ready, 0,
        "the capacity batch must not leave duplicate or undispatched Ready jobs"
    );
    let current: i64 = connection
        .query_row("SELECT count(*) FROM jobs WHERE current = 1", [], |row| {
            row.get(0)
        })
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
