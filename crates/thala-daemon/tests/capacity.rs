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
    for index in 0..7 {
        let mut facts = ClaimFactsBuilder::new(&format!("claim-c6-capacity-{index}"))
            .queue_position(0, &[])
            .build();
        common::wp7::install_capacity_claim(
            &connection,
            &mut facts,
            head.clone(),
            discovery.clone(),
            8,
            &format!("budget-c6-capacity-{index}"),
        )
        .expect("seed one independent claim with distinct snapshots");
    }
    drop(connection);

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-c6-capacity")
        .expect("start real Core over eight claims");
    let _identity = core
        .wait_for_runtime_identity()
        .expect("Core publishes its durable identity");
    let tick_path = std::path::Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    let stats = loop {
        if let Ok(bytes) = fs::read(&tick_path) {
            if let Ok(stats) =
                serde_json::from_slice::<thala_domain::projection::TickStatsView>(&bytes)
            {
                if stats.open_claims == 8 {
                    break stats;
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
    assert!(stats.live_worktrees <= config.worktree_capacity);

    core.request_stop().expect("request Core stop");
    core.wait().expect("Core stops cleanly");
}
