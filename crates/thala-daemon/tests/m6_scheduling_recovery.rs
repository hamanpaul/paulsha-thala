#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::ids::NonEmptyString;
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};

const INSTANCE: &str = "ri-wp12b-cleanup";

fn snapshot(connection: &rusqlite::Connection) -> Vec<Vec<Vec<String>>> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for audit in thala_store::facts::load_reservation_audit(connection, now).unwrap() {
        assert!(audit.double_settled.is_empty());
        assert!(audit.orphan_reservations.is_empty());
        assert!(audit.budgets_over_limit.is_empty());
    }
    assert!(thala_store::facts::witness_check(connection)
        .unwrap()
        .is_empty());
    assert!(thala_store::facts::mutation_audit_findings(connection)
        .unwrap()
        .is_empty());
    let violations: i64 = connection.query_row(
        "SELECT count(*) FROM jobs j WHERE j.is_current = 1 AND (
         (SELECT count(*) FROM subscription_reservations s WHERE s.job_id = j.job_id AND s.attempt = j.attempt AND s.released_seq IS NULL) != 1 OR
         (SELECT count(*) FROM budget_ledger l WHERE l.reservation_id = j.reservation_id AND l.kind = 'reserve') != 1 OR
         (SELECT count(*) FROM budget_ledger l WHERE l.reservation_id = j.reservation_id AND l.kind IN ('settle', 'release')) != 0)", [], |row| row.get(0)).unwrap();
    assert_eq!(violations, 0);
    [
        "jobs",
        "budget_ledger",
        "subscription_reservations",
        "job_selection_traces",
        "scheduling_events",
    ]
    .iter()
    .map(|table| {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let count = statement.column_count();
        statement
            .query_map([], |row| {
                (0..count)
                    .map(|i| Ok(format!("{:?}", row.get_ref(i)?)))
                    .collect()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    })
    .collect()
}

fn crash(
    runtime: &common::TestRuntime,
    config: &mut thala_daemon::config::DaemonConfig,
    point: &str,
) {
    config
        .inherited_env
        .insert("THALA_TEST_CRASH_AT".into(), point.into());
    let mut core = common::core_loop::spawn_core(runtime, config, INSTANCE).unwrap();
    let status = core.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGABRT));
    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    common::worktree_cleanup::terminate_recorded_core(runtime).unwrap();
}

fn restart(runtime: &common::TestRuntime, config: &thala_daemon::config::DaemonConfig) {
    let mut core = common::core_loop::spawn_core(runtime, config, INSTANCE).unwrap();
    core.wait_for_runtime_identity().unwrap();
    let tick = std::path::Path::new(&config.paths.state_dir).join("core-tick.json");
    for _ in 0..3 {
        match std::fs::remove_file(&tick) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => panic!("{e}"),
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while !tick.is_file() {
            assert!(
                Instant::now() < deadline,
                "等待 Core tick 逾時：{}",
                core.stderr_diagnostics()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}

#[test]
fn dispatch_commit_crash_rolls_back_and_restart_preserves_dispatch() {
    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, now).unwrap();
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = "recovery-test".into();
    thala_store::write::record_scheduling_policy_version(&connection, &policy, now).unwrap();
    thala_store::write::activate_scheduling_policy(
        &connection,
        &policy.revision,
        ProfileNameKind::Stable,
        None,
        &NonEmptyString::new("測試").unwrap(),
        now,
    )
    .unwrap();
    config.scheduling_policy = Some(policy);
    let before = snapshot(&connection);
    crash(&runtime, &mut config, "core_dispatch_before_commit");
    assert_eq!(snapshot(&connection), before);
    crash(&runtime, &mut config, "core_dispatch_after_commit");
    let committed = snapshot(&connection);
    let current: i64 = connection
        .query_row("SELECT count(*) FROM jobs WHERE is_current = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(current, 1);
    restart(&runtime, &config);
    assert_eq!(snapshot(&connection), committed);
}

#[test]
fn reselect_without_successor_rolls_back_then_records_waiting() {
    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, now).unwrap();
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = "recovery-initial".into();
    thala_store::write::record_scheduling_policy_version(&connection, &policy, now).unwrap();
    thala_store::write::activate_scheduling_policy(
        &connection,
        &policy.revision,
        ProfileNameKind::Stable,
        None,
        &NonEmptyString::new("測試").unwrap(),
        now,
    )
    .unwrap();
    config.scheduling_policy = Some(policy.clone());
    crash(&runtime, &mut config, "core_dispatch_after_commit");
    let previous = thala_store::facts::load_active_scheduling_policy(&connection)
        .unwrap()
        .unwrap()
        .activated_seq;
    policy.revision = "recovery-without-codex".into();
    policy
        .models
        .retain(|model| model.agent_model.harness != "codex");
    thala_store::write::record_scheduling_policy_version(&connection, &policy, now).unwrap();
    thala_store::write::activate_scheduling_policy(
        &connection,
        &policy.revision,
        ProfileNameKind::Stable,
        Some(previous),
        &NonEmptyString::new("測試").unwrap(),
        now,
    )
    .unwrap();
    config.scheduling_policy = Some(policy);
    let before = snapshot(&connection);
    crash(&runtime, &mut config, "core_dispatch_before_commit");
    assert_eq!(snapshot(&connection), before);
    crash(&runtime, &mut config, "core_dispatch_after_commit");
    let committed = snapshot(&connection);
    let current: i64 = connection
        .query_row("SELECT count(*) FROM jobs WHERE is_current = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let waiting: i64 = connection
        .query_row(
            "SELECT count(*) FROM scheduling_events WHERE kind = 'selection_waiting'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((current, waiting), (0, 1));
    restart(&runtime, &config);
    assert_eq!(snapshot(&connection), committed);
}
