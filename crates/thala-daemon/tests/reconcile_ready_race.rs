#![cfg(feature = "test-support")]

mod common;

#[test]
fn core_reloads_stale_ready_facts_without_duplicate_dispatch() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use thala_domain::job::{JobIsolation, RuntimeEnvelope};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let mut git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let injected = Arc::new(AtomicBool::new(false));
    let observed = injected.clone();
    let expected = job.r#ref.clone();
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &job.claim,
        1_800_000_002,
        move |connection, old| {
            assert_eq!(old, &expected);
            observed.store(true, Ordering::SeqCst);
            assert!(
                thala_store::write::begin_launch(connection, old, JobIsolation::SameUidOptIn)
                    .unwrap()
            );
            thala_store::write::launch_job(
                connection,
                old,
                &RuntimeEnvelope {
                    runtime_instance_id: "race-runtime".into(),
                    pid: 1,
                    process_start_time: 1,
                    process_group_id: 1,
                    nonce: "race-nonce".into(),
                },
                1_800_000_001,
            )
            .unwrap();
        },
    )
    .unwrap();
    assert!(injected.load(Ordering::SeqCst), "必須抵達 supersede 注入點");
    assert!(
        thala_store::facts::load_derived_view(&connection, &job.claim)
            .unwrap()
            .is_none()
    );
    let after = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(after.jobs.len(), 1);
    assert!(after
        .jobs
        .iter()
        .any(|found| found.r#ref == job.r#ref && found.current));
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &job.claim,
        1_800_000_003,
        |_, _| panic!("已啟動的 job 不得再次 supersede"),
    )
    .unwrap();
    assert!(
        thala_store::facts::load_derived_view(&connection, &job.claim)
            .unwrap()
            .is_some()
    );
    let next = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(next.jobs.len(), 1);
    assert!(next
        .jobs
        .iter()
        .any(|found| found.r#ref == job.r#ref && found.current));
}

#[cfg(unix)]
fn scheduling_policy(
    revision: &str,
    only_copilot: bool,
) -> thala_domain::scheduling::SchedulingPolicyRecord {
    let mut policy = thala_domain::scheduling::SchedulingPolicyRecord::parse(include_str!(
        "../../../config/scheduling.json"
    ))
    .expect("parse scheduling policy");
    policy.revision = revision.into();
    if only_copilot {
        // 夾具的授權不含 copilot，所以這一版沒有任何候選。
        policy
            .models
            .retain(|model| model.agent_model.harness == "copilot");
    }
    policy
}

#[cfg(unix)]
fn activate_policy(
    connection: &thala_store::connection::Connection,
    policy: &thala_domain::scheduling::SchedulingPolicyRecord,
    previous: Option<thala_domain::ids::Seq>,
    at: u64,
) -> thala_domain::ids::Seq {
    thala_store::write::record_scheduling_policy_version(connection, policy, at).unwrap();
    match thala_store::write::activate_scheduling_policy(
        connection,
        &policy.revision,
        thala_domain::scheduling::ProfileNameKind::Balanced,
        previous,
        &thala_domain::ids::NonEmptyString::new("測試").unwrap(),
        at + 1,
    )
    .unwrap()
    {
        thala_domain::scheduling::SchedulingEventOutcome::Inserted(seq) => seq,
        other => panic!("未寫入啟用事件：{other:?}"),
    }
}

#[cfg(unix)]
fn current_jobs(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
) -> Vec<thala_domain::job::Job> {
    thala_store::facts::load_jobs(connection, claim)
        .unwrap()
        .into_iter()
        .filter(|job| job.current)
        .collect()
}

#[cfg(unix)]
fn open_reservations(connection: &thala_store::connection::Connection) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM subscription_reservations WHERE released_seq IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

/// 沒有後繼的重選在 Core 載入 facts 之後遇到策略再變更：放棄這一輪、不釋放預留；
/// 下一輪以新策略重新推導，留下唯一一筆 reselected。
#[cfg(unix)]
#[test]
fn core_abandons_no_successor_reselect_when_policy_changes_after_facts_load() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use thala_domain::scheduling::SchedulingEventKind;

    let (runtime, config, connection, ready) = common::worktree_cleanup::ready_builder_fixture();
    let mut git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let claim = ready.claim.clone();
    let no_hook = |_: &thala_store::connection::Connection, _: &thala_domain::job::JobRef| {
        panic!("本輪不應有重選")
    };

    // 夾具內建的 Ready 列沒有訂閱預留，先取代，再啟用策略讓 Core 自己派工。
    thala_store::write::supersede_ready_job(&connection, &ready.r#ref, 1_800_000_000).unwrap();
    let first = scheduling_policy("race-v1", false);
    let first_seq = activate_policy(&connection, &first, None, 1_800_000_001);
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &claim,
        1_800_000_010,
        no_hook,
    )
    .unwrap();
    let dispatched = current_jobs(&connection, &claim);
    assert_eq!(dispatched.len(), 1, "{dispatched:#?}");
    let old = dispatched[0].r#ref.clone();
    assert_ne!(old, ready.r#ref);
    assert_eq!(open_reservations(&connection), 1);

    // 第二版沒有候選；hook 在 facts 載入之後啟用列出該模型的第三版。
    let second = scheduling_policy("race-v2", true);
    let second_seq = activate_policy(&connection, &second, Some(first_seq), 1_800_000_020);
    let third = scheduling_policy("race-v3", false);
    thala_store::write::record_scheduling_policy_version(&connection, &third, 1_800_000_030)
        .unwrap();
    let injected = Arc::new(AtomicBool::new(false));
    let observed = injected.clone();
    let expected = old.clone();
    let third_name = third.revision.clone();
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &claim,
        1_800_000_040,
        move |connection, job| {
            assert_eq!(job, &expected);
            observed.store(true, Ordering::SeqCst);
            thala_store::write::activate_scheduling_policy(
                connection,
                &third_name,
                thala_domain::scheduling::ProfileNameKind::Balanced,
                Some(second_seq),
                &thala_domain::ids::NonEmptyString::new("測試").unwrap(),
                1_800_000_041,
            )
            .unwrap();
        },
    )
    .unwrap();
    assert!(injected.load(Ordering::SeqCst), "必須抵達重選前的注入點");
    let after = current_jobs(&connection, &claim);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].r#ref, old);
    assert_eq!(open_reservations(&connection), 1);
    let pointing: i64 = connection
        .query_row(
            "SELECT count(*) FROM scheduling_events WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![old.job.as_ref(), old.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pointing, 0);

    // 下一輪以第三版重新推導。
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &claim,
        1_800_000_050,
        no_hook_unused,
    )
    .unwrap();
    let finished = current_jobs(&connection, &claim);
    assert_eq!(finished.len(), 1, "{finished:#?}");
    assert_ne!(finished[0].r#ref, old);
    assert_eq!(open_reservations(&connection), 1);
    let events: Vec<_> =
        thala_store::facts::load_scheduling_events(&connection, None, Some(&claim))
            .unwrap()
            .into_iter()
            .filter(|event| {
                matches!(
                    event.intent.kind,
                    SchedulingEventKind::Reselected | SchedulingEventKind::SelectionWaiting
                )
            })
            .collect();
    assert_eq!(events.len(), 1, "{events:#?}");
    assert_eq!(events[0].intent.kind, SchedulingEventKind::Reselected);
    assert_eq!(events[0].intent.job.as_ref(), Some(&old));
    assert_eq!(
        events[0].intent.successor.as_ref(),
        Some(&finished[0].r#ref)
    );
    assert_eq!(events[0].intent.policy_digest, Some(third.digest()));
}

#[cfg(unix)]
fn no_hook_unused(_: &thala_store::connection::Connection, _: &thala_domain::job::JobRef) {
    // 第三輪的重選會執行 hook；沒有要注入的變更。
}
