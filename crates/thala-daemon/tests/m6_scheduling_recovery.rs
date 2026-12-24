#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind};
use thala_domain::authorization::AgentModel;
use thala_domain::ids::NonEmptyString;
use thala_domain::job::JobIsolation;
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_testkit::builders::ClaimFactsBuilder;

const INSTANCE: &str = "ri-wp12b-cleanup";

type Tables = Vec<Vec<Vec<String>>>;

const CLAUDE_MODEL: &str = "claude-haiku-5-5";
const CODEX_MODEL: &str = "gpt-6-luna";

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn count(connection: &rusqlite::Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

/// 讀九張表與兩種 snapshot 的全部欄位，並先檢查驗收 (e) 的預留、帳本與稽核不變式。
fn snapshot(connection: &rusqlite::Connection) -> Tables {
    for audit in thala_store::facts::load_reservation_audit(connection, now_unix()).unwrap() {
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
    check_every_job(connection);
    [
        "jobs",
        "budget_ledger",
        "subscription_reservations",
        "job_selection_traces",
        "scheduling_events",
        "job_results",
        "job_result_clock",
        "job_usage",
        "candidates",
    ]
    .iter()
    .map(|table| format!("SELECT * FROM {table} ORDER BY rowid"))
    .chain(std::iter::once(
        "SELECT * FROM snapshots WHERE kind IN ('quota', 'agent_capability') ORDER BY rowid"
            .to_owned(),
    ))
    .map(|sql| {
        let mut statement = connection.prepare(&sql).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns)
                    .map(|i| Ok(format!("{:?}", row.get_ref(i)?)))
                    .collect()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    })
    .collect()
}

/// 逐一檢查全部 job 的帳本、訂閱預留、結果、用量與終態時間列數（驗收 (a)）。
fn check_every_job(connection: &rusqlite::Connection) {
    let jobs = connection
        .prepare("SELECT job_id, attempt, is_current, reservation_id, agent_harness FROM jobs")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)? == 1,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for (job, attempt, current, reservation, harness) in jobs {
        let ledger = |kind: &str| {
            connection
                .query_row(
                    "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = ?2",
                    rusqlite::params![reservation, kind],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        let per_job = |table: &str| {
            connection
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE job_id = ?1 AND attempt = ?2"),
                    rusqlite::params![job, attempt],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        let held = per_job("subscription_reservations");
        let unreleased: i64 = connection
            .query_row(
                "SELECT count(*) FROM subscription_reservations WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
                rusqlite::params![job, attempt],
                |row| row.get(0),
            )
            .unwrap();
        let subscription = i64::from(harness != "local");
        let label = format!("job {job}@{attempt} current={current}");
        let counts = [
            ledger("reserve"),
            ledger("settle"),
            ledger("release"),
            per_job("job_results"),
            per_job("job_usage"),
            per_job("job_result_clock"),
            held,
            unreleased,
        ];
        if counts[3] > 0 {
            // 已收取：各一筆，訂閱預留已釋放。
            assert_eq!(
                counts,
                [1, 1, 1, 1, 1, 1, subscription, 0],
                "{label} 已收取"
            );
        } else if current {
            assert_eq!(
                counts,
                [1, 0, 0, 0, 0, 0, subscription, subscription],
                "{label} 未收取"
            );
        } else {
            assert_eq!(counts[2], 1, "{label} 被取代須恰好一筆 release");
            assert_eq!(
                (counts[3], counts[4], counts[5], counts[7]),
                (0, 0, 0, 0),
                "{label} 被取代"
            );
        }
    }
}

/// 單一 job 在四張表的所有列（帳本以該 job 的 reservation_id 取）。
fn job_rows(connection: &rusqlite::Connection, job_id: &str) -> Vec<Vec<String>> {
    let queries = [
        "SELECT * FROM jobs WHERE job_id = ?1",
        "SELECT * FROM subscription_reservations WHERE job_id = ?1",
        "SELECT * FROM job_selection_traces WHERE job_id = ?1",
        "SELECT l.* FROM budget_ledger l WHERE l.reservation_id IN (SELECT reservation_id FROM jobs WHERE job_id = ?1)",
    ];
    let mut rows = Vec::new();
    for sql in queries {
        let mut statement = connection.prepare(sql).unwrap();
        let columns = statement.column_count();
        rows.extend(
            statement
                .query_map([job_id], |row| {
                    (0..columns)
                        .map(|i| Ok(format!("{:?}", row.get_ref(i)?)))
                        .collect()
                })
                .unwrap()
                .collect::<Result<Vec<Vec<String>>, _>>()
                .unwrap(),
        );
    }
    rows
}

/// current job 依建立順序列出：(claim, job_id, harness)。
fn current_jobs(connection: &rusqlite::Connection) -> Vec<(String, String, String)> {
    let mut statement = connection
        .prepare(
            "SELECT claim_id, job_id, agent_harness FROM jobs WHERE is_current = 1 ORDER BY created_seq, rowid",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    rows
}

fn event_count(connection: &rusqlite::Connection, kind: &str) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM scheduling_events WHERE kind = ?1",
            [kind],
            |row| row.get(0),
        )
        .unwrap()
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

struct Env {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    codex: DiscoveryRecord,
}

/// 共用夾具：`claims` 張 Ready builder claim（第一張取自內建夾具），授權 claude 與 codex 各一個 tier1 builder
/// 模型，兩個並行上限與 worktree 容量皆為 8，兩個 harness 都已探索；所有內建 Ready 列先被取代，由 Core 自己派工。
fn setup(claims: usize) -> Env {
    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    config.worktree_capacity = 8;
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let mut widened = facts.authorization.clone();
    widened.version += 1;
    widened.max_concurrent_jobs_global = 8;
    widened.max_concurrent_jobs_per_subscription = 8;
    widened.allowed_agent_models = vec![
        AgentModel {
            harness: "claude".into(),
            model: CLAUDE_MODEL.into(),
        },
        AgentModel {
            harness: "codex".into(),
            model: CODEX_MODEL.into(),
        },
    ];
    thala_store::write::insert_authorization_version(
        &connection,
        &job.claim,
        widened.version,
        &widened,
    )
    .unwrap();
    let mut codex = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("夾具含 Codex 探索紀錄");
    codex.available_models = vec![CODEX_MODEL.into()];
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, now_unix()).unwrap();
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    for index in 1..claims {
        let name = format!("m6-{index}");
        let mut other = ClaimFactsBuilder::new(&format!("claim-{name}")).build();
        // 新 claim 的授權版本須與其 claim 列一致，所以只複製內容、不改版本。
        other.authorization.allowed_agent_models = widened.allowed_agent_models.clone();
        other.authorization.max_concurrent_jobs_global = 8;
        other.authorization.max_concurrent_jobs_per_subscription = 8;
        let extra = common::wp7::install_ready_builder_claim(
            &connection,
            &mut other,
            &format!("job-{name}"),
            &format!("reservation-{name}"),
            &format!("budget-{name}"),
            head.clone(),
            codex.clone(),
            8,
            None,
        )
        .unwrap();
        adopt_plan(&connection, &extra.claim, &name);
        thala_store::write::supersede_ready_job(&connection, &extra.r#ref, now_unix()).unwrap();
    }
    let mut claude = codex.clone();
    claude.harness = HarnessKind::Claude;
    claude.version = Some("fake-claude".into());
    claude.available_models = vec![CLAUDE_MODEL.into()];
    // 兩個 harness 的探索紀錄最後才寫入，避免被各 claim 的夾具快照蓋掉。
    thala_store::write::persist_discovery_batch(
        &connection,
        &SnapshotBody::AgentCapability {
            available: vec![
                AgentModel {
                    harness: "claude".into(),
                    model: CLAUDE_MODEL.into(),
                },
                AgentModel {
                    harness: "codex".into(),
                    model: CODEX_MODEL.into(),
                },
            ],
            discovered: vec![claude, codex.clone()],
        },
        None,
        now_unix(),
    )
    .unwrap();
    Env {
        runtime,
        config,
        connection,
        codex,
    }
}

fn adopt_plan(connection: &rusqlite::Connection, claim: &thala_domain::ids::ClaimId, name: &str) {
    let loaded = thala_store::facts::load_claim_facts(connection, claim).unwrap();
    let plan = loaded.plan.expect("夾具有 plan");
    let next_seq: i64 = connection
        .query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let adoption = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from(format!("m6-adoption-{name}")),
        claim: Some(claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: thala_domain::ids::Seq(u64::try_from(next_seq).unwrap()),
    };
    thala_store::write::insert_decision(connection, &adoption).unwrap();
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &adoption.id, &|_| true)
        .unwrap();
}

/// 以內建的 scheduling.json 為底，只保留 `keep` 內 harness 的模型，改 revision 後以 stable 啟用。
fn set_policy(env: &mut Env, revision: &str, keep: &[&str]) {
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = revision.into();
    policy
        .models
        .retain(|model| keep.contains(&model.agent_model.harness.as_str()));
    let previous = thala_store::facts::load_active_scheduling_policy(&env.connection)
        .unwrap()
        .map(|active| active.activated_seq);
    let now = now_unix();
    thala_store::write::record_scheduling_policy_version(&env.connection, &policy, now).unwrap();
    thala_store::write::activate_scheduling_policy(
        &env.connection,
        &policy.revision,
        ProfileNameKind::Stable,
        previous,
        &NonEmptyString::new("測試").unwrap(),
        now,
    )
    .unwrap();
    env.config.scheduling_policy = Some(policy);
}

#[test]
fn dispatch_crash_keeps_rotation_and_frozen_binding() {
    let mut env = setup(3);
    set_policy(&mut env, "recovery-both", &["claude", "codex"]);
    let before = snapshot(&env.connection);
    crash(&env.runtime, &mut env.config, "core_dispatch_before_commit");
    assert_eq!(snapshot(&env.connection), before, "提交前中止必須完全回滾");
    crash(&env.runtime, &mut env.config, "core_dispatch_after_commit");
    let committed = snapshot(&env.connection);
    let current = current_jobs(&env.connection);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].2, "claude", "回滾的那次不得推進輪替");
    let first_rows = job_rows(&env.connection, &current[0].1);
    restart(&env.runtime, &env.config);
    snapshot(&env.connection);
    assert_eq!(
        job_rows(&env.connection, &current[0].1),
        first_rows,
        "輪替偏向別人後，已預留的 job 仍須凍結"
    );
    let all = current_jobs(&env.connection);
    assert_eq!(
        all.iter().map(|job| job.2.as_str()).collect::<Vec<_>>(),
        ["claude", "codex", "claude"]
    );
    assert_ne!(snapshot(&env.connection), committed);
    let settled = snapshot(&env.connection);
    restart(&env.runtime, &env.config);
    assert_eq!(snapshot(&env.connection), settled, "再次重啟資料不得改變");
}

/// 一張 claim 先預留 claude，再切到 `keep` 策略；回傳已提交（中止後）的環境。
fn reselect_case(keep: &[&str]) -> Env {
    let mut env = setup(1);
    set_policy(&mut env, "recovery-initial", &["claude", "codex"]);
    crash(&env.runtime, &mut env.config, "core_dispatch_after_commit");
    let reserved = current_jobs(&env.connection);
    assert_eq!(reserved.len(), 1);
    assert_eq!(reserved[0].2, "claude");
    set_policy(&mut env, "recovery-next", keep);
    let before = snapshot(&env.connection);
    crash(&env.runtime, &mut env.config, "core_dispatch_before_commit");
    assert_eq!(snapshot(&env.connection), before, "提交前中止必須完全回滾");
    crash(&env.runtime, &mut env.config, "core_dispatch_after_commit");
    env
}

#[test]
fn reselect_crash_recovers_with_and_without_successor() {
    // 有後繼：只留 codex。
    let env = reselect_case(&["codex"]);
    let current = current_jobs(&env.connection);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].2, "codex");
    assert_eq!(event_count(&env.connection, "reselected"), 1);
    let committed = snapshot(&env.connection);
    restart(&env.runtime, &env.config);
    assert_eq!(snapshot(&env.connection), committed);

    // 沒有後繼：兩個模型都不列，記錄等待，之後恢復兩模型策略再派出一個 job。
    let mut env = reselect_case(&["agy"]);
    assert!(current_jobs(&env.connection).is_empty());
    assert_eq!(event_count(&env.connection, "selection_waiting"), 1);
    let committed = snapshot(&env.connection);
    restart(&env.runtime, &env.config);
    assert_eq!(snapshot(&env.connection), committed);
    set_policy(&mut env, "recovery-again", &["claude", "codex"]);
    restart(&env.runtime, &env.config);
    snapshot(&env.connection);
    assert_eq!(current_jobs(&env.connection).len(), 1);
}

#[test]
fn launch_pending_binding_survives_policy_switch() {
    let mut env = setup(1);
    set_policy(&mut env, "recovery-codex", &["codex"]);
    restart(&env.runtime, &env.config);
    let dispatched = current_jobs(&env.connection);
    assert_eq!(dispatched.len(), 1);
    assert_eq!(dispatched[0].2, "codex");
    let status = common::launch_recovery::crash_launch_subprocess_under_instance(
        &env.runtime,
        &env.config,
        &env.codex,
        thala_daemon::crash_point::CrashPoint::LaunchAfterLaunchPendingRecorded,
        INSTANCE,
    )
    .unwrap();
    assert_eq!(status.signal(), Some(libc::SIGABRT));
    let pending = |connection: &rusqlite::Connection| -> Option<i64> {
        connection
            .query_row(
                "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1",
                [&dispatched[0].1],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert!(pending(&env.connection).is_some());
    set_policy(&mut env, "recovery-claude", &["claude"]);
    let before = snapshot(&env.connection);
    restart(&env.runtime, &env.config);
    assert_eq!(
        snapshot(&env.connection),
        before,
        "launch pending 的 job 不得被取代"
    );
    assert_eq!(current_jobs(&env.connection)[0].1, dispatched[0].1);
    assert!(pending(&env.connection).is_some());

    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &env.config,
        &env.connection,
        INSTANCE,
        &mut Vec::new(),
        &process_tree,
    )
    .unwrap();
    assert!(pending(&env.connection).is_none());
    let current = current_jobs(&env.connection);
    assert_eq!(
        (current.len(), current[0].1.as_str()),
        (1, dispatched[0].1.as_str())
    );
    let after_rediscover = snapshot(&env.connection);
    assert_eq!(
        count(
            &env.connection,
            "SELECT count(*) FROM subscription_reservations WHERE released_seq IS NULL"
        ),
        1
    );
    let discoveries = BTreeMap::from([(HarnessKind::Codex, env.codex.clone())]);
    let launched = thala_daemon::launch::launch_ready_jobs(
        &env.config,
        &env.connection,
        INSTANCE,
        Some(JobIsolation::SameUidOptIn),
        &discoveries,
        &mut Vec::new(),
        &mut Vec::new(),
        &process_tree,
    )
    .unwrap();
    assert!(launched.is_empty());
    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(snapshot(&env.connection), after_rediscover);

    restart(&env.runtime, &env.config);
    snapshot(&env.connection);
    let current = current_jobs(&env.connection);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].2, "claude");
    assert_eq!(event_count(&env.connection, "reselected"), 1);
    let settled = snapshot(&env.connection);
    restart(&env.runtime, &env.config);
    assert_eq!(snapshot(&env.connection), settled);
}
