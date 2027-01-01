//! 派工前的 worktree 上限使用設定的 `worktree_capacity`（#225）。授權的並行數只限制執行中的 job。
use super::m5_wp7_tests::{queue_claim, tick};
use super::m7_retry_pending_tests::failed_gate_claim;
use super::tests::m4_fixture_config;
use super::TargetTipWatch;
use thala_domain::ids::WorktreeId;
use thala_domain::job::{JobState, RuntimeEnvelope};
use thala_domain::worktree::{WorktreeEvent, WorktreeIntent};
use thala_git::fixture::RepoFixture;
use thala_store::facts::load_derived_view;

/// 另一張 claim 保留兩個 worktree、執行一個 job。回傳待派工 claim 的（Ready 的 build job 數, 等待原因）。
fn dispatch_with(worktree_capacity: u32) -> (i64, String) {
    let mut fixture = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let claim = failed_gate_claim(&mut fixture, &db, &base, 1);
    let other = queue_claim(&mut fixture, &db, "other", &base, b"b\n", true, false);
    for (index, job) in other.jobs.iter().take(2).enumerate() {
        let id = WorktreeId(format!("kept-{index}"));
        let intent = WorktreeIntent {
            id: id.clone(),
            job: job.r#ref.clone(),
            claim: other.claim.id.clone(),
            path: format!("kept/{index}"),
            branch: None,
            temp_ref: None,
        };
        thala_store::write::insert_worktree_intent(&db, &intent).unwrap();
        thala_store::write::append_worktree_event(&db, &id, &WorktreeEvent::Created).unwrap();
    }
    let mut running = other.jobs[0].clone();
    running.r#ref.attempt += 1;
    running.current = false;
    running.state = JobState::Launched(RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 1,
        process_start_time: 2,
        process_group_id: 1,
        nonce: "running".into(),
    });
    thala_store::write::insert_job(&db, &running).unwrap();
    for facts in [&claim, &other] {
        let mut authorization = facts.authorization.clone();
        authorization.version += 1;
        authorization.max_concurrent_jobs_global = 2;
        thala_store::write::insert_authorization_version(
            &db,
            &facts.claim.id,
            authorization.version,
            &authorization,
        )
        .unwrap();
    }
    let mut config = m4_fixture_config(&fixture, &claim);
    config.worktree_capacity = worktree_capacity;
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    tick(&db, &config, &mut fixture, &mut TargetTipWatch::default());
    let usage = thala_store::facts::load_slot_usage(&db).unwrap();
    assert_eq!((usage.live_worktrees, usage.launched_global), (2, 1));
    let ready = db
        .query_row(
            "SELECT count(*) FROM jobs WHERE claim_id = ?1 AND stage_id = 'build' AND state = 'ready'",
            [claim.claim.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    let view = load_derived_view(&db, &claim.claim.id).unwrap().unwrap();
    (ready, view.rendered.actions.join(" "))
}

#[test]
fn kept_worktrees_do_not_use_up_the_authorized_job_slots() {
    let (ready, actions) = dispatch_with(3);
    assert_eq!(ready, 1, "{actions}");
    assert!(!actions.contains("等待 workspace 容量"), "{actions}");
}

#[test]
fn dispatch_waits_when_the_configured_worktree_limit_is_reached() {
    let (ready, actions) = dispatch_with(2);
    assert_eq!(ready, 0, "{actions}");
    assert!(actions.contains("等待 workspace 容量"), "{actions}");
}
