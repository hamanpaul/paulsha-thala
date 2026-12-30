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
    set_policy_profile(env, revision, keep, ProfileNameKind::Stable);
}

fn set_policy_profile(env: &mut Env, revision: &str, keep: &[&str], profile: ProfileNameKind) {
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
        profile,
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

// ---- 收取（harvest）交易前後中止的恢復測試（設計 §12.4 第 6 點）----

const WEEK: u64 = 3 * 24 * 3600;

fn reset_unix() -> u64 {
    now_unix() + WEEK
}

/// 寫入 claude 週剩餘 80、codex 40 的 Quota snapshot，讓 balanced 策略讓每張 claim 都先選 claude。
fn seed_quota(env: &Env, reset: u64) {
    for (harness, model, remaining) in [("claude", CLAUDE_MODEL, 80), ("codex", CODEX_MODEL, 40)] {
        let now = now_unix();
        thala_store::write::insert_snapshot_if_changed(
            &env.connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(thala_domain::resource::SubscriptionAvailability {
                subscription: harness.into(),
                agent_model: AgentModel {
                    harness: harness.into(),
                    model: model.into(),
                },
                weekly_remaining_pct: Some(remaining),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: Some(reset),
                five_hour_reset_unix: None,
                observed_unix: Some(now),
                valid_until_unix: Some(reset),
                weekly_observed_unix: Some(now),
                five_hour_observed_unix: None,
            }),
            now,
        )
        .unwrap();
    }
}

/// 每個 harness 最新的 Quota snapshot。
fn latest_quota(
    connection: &rusqlite::Connection,
    harness: &str,
) -> thala_domain::resource::SubscriptionAvailability {
    let mut statement = connection
        .prepare("SELECT body_json FROM snapshots WHERE kind = 'quota' ORDER BY observed_seq DESC, rowid DESC")
        .unwrap();
    let bodies = statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    bodies
        .iter()
        .filter_map(
            |body| match serde_json::from_str::<SnapshotBody>(body).unwrap() {
                SnapshotBody::Quota(quota) => Some(quota),
                _ => None,
            },
        )
        .find(|quota| quota.agent_model.harness == harness)
        .expect("有該 harness 的 Quota snapshot")
}

fn success_scenario() -> serde_json::Value {
    let stdout = [
        serde_json::json!({"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.55,"resetsAt":now_unix() + WEEK}}}}),
        serde_json::json!({"type":"result","total_cost_usd":0.0123,"usage":{"input_tokens":1234,"output_tokens":567,"cache_read_input_tokens":89,"cache_creation_input_tokens":21}}),
    ]
    .iter()
    .map(|line| line.to_string())
    .collect::<Vec<_>>()
    .join("\n");
    serde_json::json!({
        "paid_call": false, "model": CLAUDE_MODEL, "harness_from_executable": true,
        "claude_assistant_identity": true, "payload": {}, "stdout": stdout,
        "write_file": "m6-output.txt", "write_content": "m6 candidate\n",
        "git_actions": [["add", "m6-output.txt"], ["commit", "-m", "m6 candidate"]],
    })
}

fn failure_scenario(stderr: &str) -> serde_json::Value {
    serde_json::json!({
        "paid_call": false, "model": CLAUDE_MODEL, "harness_from_executable": true,
        "claude_assistant_identity": true, "stderr": stderr, "exit_code": 1,
    })
}

/// 把假 claude harness 接進設定；不設 THALA_FAKE_AS，才會用正式的 claude 標記表。
fn install_fake_claude(env: &mut Env, scenario: &serde_json::Value) {
    let path = env.runtime.write_scenario(scenario).unwrap();
    let mut vars = env.runtime.fake_harness_env("claude", &path).unwrap();
    vars.retain(|(key, _)| key != "THALA_FAKE_AS");
    common::launch::add_fake_harness_environment(&mut env.config, vars);
    env.config.inherited_env.remove("THALA_FAKE_AS");
}

/// 啟動指定 claim 的 current claude job 並等 wrapper 結束，得到已結束、尚未收取的 job。
fn finish_job(env: &Env, job_id: &str) {
    let claim = current_jobs(&env.connection)
        .into_iter()
        .find(|job| job.1 == job_id)
        .unwrap()
        .0;
    let facts =
        thala_store::facts::load_claim_facts(&env.connection, &claim.as_str().into()).unwrap();
    let job = facts
        .jobs
        .iter()
        .find(|job| job.current && job.r#ref.job.as_ref() == job_id)
        .unwrap();
    for mut wrapper in
        common::core_loop::launch_fake_ready_job(&env.config, &env.connection, INSTANCE, job)
            .unwrap()
    {
        assert!(wrapper.wait().unwrap().success());
    }
}

/// 以 balanced 策略與 claude／codex 額度，讓 `claims` 張 claim 各預留一個 claude job（每張各中止一次）。
/// 第一個 job 派出後立刻以假 harness 啟動並等 wrapper 結束（已結束、尚未收取），其餘只預留。
fn reserve_claude(
    claims: usize,
    scenario: &serde_json::Value,
) -> (Env, Vec<(String, String, String)>) {
    let mut env = setup(claims);
    set_policy_profile(
        &mut env,
        "recovery-balanced",
        &["claude", "codex"],
        ProfileNameKind::Balanced,
    );
    seed_quota(&env, reset_unix());
    install_fake_claude(&mut env, scenario);
    for round in 1..=claims {
        crash(&env.runtime, &mut env.config, "core_dispatch_after_commit");
        let reserved = current_jobs(&env.connection);
        assert_eq!(reserved.len(), round);
        assert!(reserved.iter().all(|job| job.2 == "claude"));
        if round == 1 {
            finish_job(&env, &reserved[0].1);
        }
    }
    let jobs = current_jobs(&env.connection);
    (env, jobs)
}

fn harvested(connection: &rusqlite::Connection, job_id: &str) -> bool {
    count(
        connection,
        &format!("SELECT count(*) FROM job_results WHERE job_id = '{job_id}'"),
    ) > 0
}

/// 單一 job 在結果、用量、終態時間、帳本、訂閱預留與 candidate 的列內容。
fn harvest_rows(connection: &rusqlite::Connection, job_id: &str) -> Vec<Vec<String>> {
    let queries = [
        "SELECT * FROM job_results WHERE job_id = ?1",
        "SELECT * FROM job_usage WHERE job_id = ?1",
        "SELECT * FROM job_result_clock WHERE job_id = ?1",
        "SELECT * FROM subscription_reservations WHERE job_id = ?1",
        "SELECT l.* FROM budget_ledger l WHERE l.reservation_id IN (SELECT reservation_id FROM jobs WHERE job_id = ?1)",
        "SELECT candidate_id, kind, tree_id, base_commit, work_diff_id, lineage_json, created_seq FROM candidates WHERE accepted_job_id = ?1 OR claim_id IN (SELECT claim_id FROM jobs WHERE job_id = ?1)",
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

fn derive(
    env: &Env,
    claim: &str,
) -> (
    thala_domain::facts::ClaimFacts,
    thala_domain::next_step::NextStep,
) {
    let facts = thala_store::facts::load_claim_facts(&env.connection, &claim.into()).unwrap();
    let git = thala_git::cli::GitCli::open(&env.runtime.repo_dir).unwrap();
    match thala_domain::next_step::derive_next_step(
        &facts,
        &git,
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => (facts, step),
        other => panic!("claim 不應關閉：{other:?}"),
    }
}

fn daily(
    connection: &rusqlite::Connection,
    seq: thala_domain::ids::Seq,
) -> thala_domain::projection::DailySummaryView {
    // 固定的右界，讓不同時間點的查詢可以逐值比較。
    thala_store::facts::load_daily_summary(connection, 0, 4_000_000_000, seq).unwrap()
}

/// 該 job 已收取的 attempt。
fn harvested_attempt(connection: &rusqlite::Connection, job_id: &str) -> u32 {
    connection
        .query_row(
            "SELECT attempt FROM job_results WHERE job_id = ?1",
            [job_id],
            |row| row.get(0),
        )
        .unwrap()
}

/// 提交前中止必須完全回滾；提交後中止時該 job 已收取。回傳（兩次中止當時的序號，提交後 snapshot）。
fn crash_both_points(
    env: &mut Env,
    job_id: &str,
) -> ((thala_domain::ids::Seq, thala_domain::ids::Seq), Tables) {
    let before = snapshot(&env.connection);
    assert!(!harvested(&env.connection, job_id));
    crash(&env.runtime, &mut env.config, "core_harvest_before_commit");
    assert_eq!(snapshot(&env.connection), before, "提交前中止必須完全回滾");
    let before_seq = thala_store::facts::load_current_facts_seq(&env.connection).unwrap();
    crash(&env.runtime, &mut env.config, "core_harvest_after_commit");
    assert!(
        harvested(&env.connection, job_id),
        "提交後中止：該 job 已收取"
    );
    let committed = snapshot(&env.connection);
    let after_seq = thala_store::facts::load_current_facts_seq(&env.connection).unwrap();
    ((before_seq, after_seq), committed)
}

fn restart_twice(env: &Env, committed: &Tables) -> Tables {
    restart(&env.runtime, &env.config);
    let settled = snapshot(&env.connection);
    assert_ne!(&settled, committed, "重啟後 Core 應處理收取的後續");
    restart(&env.runtime, &env.config);
    assert_eq!(snapshot(&env.connection), settled, "再次重啟資料不得改變");
    settled
}

#[test]
fn harvest_crash_collects_success_once() {
    let (mut env, jobs) = reserve_claude(1, &success_scenario());
    let job_id = jobs[0].1.clone();
    let reset = latest_quota(&env.connection, "claude").weekly_reset_unix;
    let ((before_seq, seq), committed) = crash_both_points(&mut env, &job_id);
    let quota = latest_quota(&env.connection, "claude");
    assert_eq!(
        (quota.weekly_remaining_pct, quota.weekly_reset_unix),
        (Some(45), reset)
    );
    let rows = harvest_rows(&env.connection, &job_id);
    let at_crash = daily(&env.connection, seq);
    assert_eq!(at_crash.usage.len(), 1, "提交後中止時用量已有一筆");
    let early = daily(&env.connection, before_seq);
    assert!(early.usage.is_empty(), "提交前中止時沒有用量");

    restart_twice(&env, &committed);
    assert_eq!(
        harvest_rows(&env.connection, &job_id),
        rows,
        "收取內容重啟前後相同"
    );
    assert_eq!(daily(&env.connection, seq), at_crash);
    assert_eq!(daily(&env.connection, before_seq), early);
    let quota = latest_quota(&env.connection, "claude");
    assert_eq!(
        (quota.weekly_remaining_pct, quota.weekly_reset_unix),
        (Some(45), reset)
    );
    let accepted = count(
        &env.connection,
        "SELECT count(*) FROM candidates WHERE accepted_seq IS NOT NULL",
    );
    assert_eq!(accepted, 1, "恰好一個 accepted candidate");
    assert_eq!(
        count(
            &env.connection,
            "SELECT count(DISTINCT job_id) FROM jobs WHERE stage_id != 'build'"
        ),
        1,
        "build 以外恰好一個 job"
    );
    assert_eq!(
        count(
            &env.connection,
            "SELECT count(*) FROM jobs WHERE stage_id != 'build' AND agent_harness = 'local'"
        ),
        1,
        "那個 job 是單元 gate"
    );
    let latest = thala_store::facts::load_current_facts_seq(&env.connection).unwrap();
    let summary = daily(&env.connection, latest);
    assert_eq!(summary.usage.len(), 1);
    let usage = &summary.usage[0];
    assert_eq!(
        (
            usage.harness.as_str(),
            usage.attempts,
            usage.unobserved_attempts
        ),
        ("claude", 1, 0)
    );
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens
        ),
        (Some(1234), Some(567), Some(89), Some(21))
    );
    assert!(
        summary.api_spend.is_empty(),
        "訂閱的 total_cost_usd 不算 API 花費"
    );
    let performance = thala_store::facts::load_model_performance(&env.connection).unwrap();
    assert_eq!(performance.models.len(), 1);
    let progress = &performance.models[0].builder_progress;
    assert_eq!(
        (progress.numerator, progress.denominator, progress.missing),
        (1, 1, 0)
    );
}

#[test]
fn harvest_crash_after_quota_exhaustion_reassigns_once() {
    let (mut env, jobs) = reserve_claude(1, &failure_scenario("weekly quota exhausted"));
    let reset = latest_quota(&env.connection, "claude").weekly_reset_unix;
    let (claim, job_id) = (jobs[0].0.clone(), jobs[0].1.clone());
    let (_, committed) = crash_both_points(&mut env, &job_id);
    let quota = latest_quota(&env.connection, "claude");
    assert_eq!(
        (quota.weekly_remaining_pct, quota.weekly_reset_unix),
        (Some(0), reset)
    );
    restart_twice(&env, &committed);
    let quota = latest_quota(&env.connection, "claude");
    assert_eq!(
        (quota.weekly_remaining_pct, quota.weekly_reset_unix),
        (Some(0), reset)
    );
    let (facts, step) = derive(&env, &claim);
    let stage = facts
        .jobs
        .iter()
        .find(|job| job.r#ref.job.as_ref() == job_id)
        .unwrap()
        .stage
        .clone();
    assert_eq!(step.trace.reconciled.retry_counts.get(&stage), Some(&1));
    let failed_attempt = harvested_attempt(&env.connection, &job_id);
    let successors: Vec<_> = facts
        .jobs
        .iter()
        .filter(|job| job.r#ref.job.as_ref() == job_id && job.r#ref.attempt > failed_attempt)
        .collect();
    assert_eq!(successors.len(), 1);
    let successor = successors[0];
    assert_eq!(successor.agent_model.harness, "codex");
    assert!(successor.current);
    assert!(matches!(
        successor.state,
        thala_domain::job::JobState::Ready
    ));
    let trace = thala_store::facts::load_job_selection_trace(&env.connection, &successor.r#ref)
        .unwrap()
        .expect("有選模紀錄");
    assert_eq!(
        trace.reason,
        Some(thala_domain::next_step::ProduceReason::Reassign)
    );
}

#[test]
fn harvest_crash_after_auth_failure_stops_the_subscription_once() {
    let (mut env, jobs) = reserve_claude(2, &failure_scenario("authentication required"));
    let (failed_claim, failed_job) = (jobs[0].0.clone(), jobs[0].1.clone());
    let other_job = jobs[1].1.clone();
    let (_, committed) = crash_both_points(&mut env, &failed_job);
    let login_required = |env: &Env| {
        count(
            &env.connection,
            "SELECT count(*) FROM snapshots WHERE kind = 'agent_capability' AND body_json LIKE '%login_required%'",
        )
    };
    assert_eq!(login_required(&env), 1);
    restart_twice(&env, &committed);
    assert_eq!(login_required(&env), 1);
    let doctor = common::cli::run(&env.runtime, &env.config, &["doctor", "--json"]).unwrap();
    let stdout = String::from_utf8(doctor.stdout).unwrap();
    assert_eq!(
        stdout.matches("claude：真實 job 認證失敗").count(),
        1,
        "{stdout}"
    );

    let (_, step) = derive(&env, &failed_claim);
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::Blocked {
                reason: thala_domain::next_step::BlockedReason::JobRecoveryBlocked(
                    thala_domain::job::FailureClass::Auth
                )
            }
        )),
        "{:?}",
        step.actions()
    );
    let failed_attempt = harvested_attempt(&env.connection, &failed_job);
    let attempts = |job_id: &str| -> Vec<(u32, bool, String)> {
        env.connection
            .prepare("SELECT attempt, is_current, agent_harness FROM jobs WHERE job_id = ?1 ORDER BY attempt")
            .unwrap()
            .query_map([job_id], |row| {
                Ok((row.get(0)?, row.get::<_, i64>(1)? == 1, row.get(2)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(
        attempts(&failed_job),
        [(failed_attempt, true, "claude".to_owned())],
        "失敗的 job 沒有後繼"
    );
    let other = attempts(&other_job);
    assert_eq!(other.len(), 2, "{other:?}");
    assert_eq!(
        (other[0].1, other[0].2.as_str()),
        (false, "claude"),
        "原本的 claude job 被取代"
    );
    assert_eq!(
        (other[1].1, other[1].2.as_str()),
        (true, "codex"),
        "恰好一個 codex 後繼"
    );
    let successor_ref = thala_domain::job::JobRef {
        job: other_job.as_str().into(),
        attempt: other[1].0,
    };
    let successors = [successor_ref];
    let trace = thala_store::facts::load_job_selection_trace(&env.connection, &successors[0])
        .unwrap()
        .unwrap();
    let scheduling = trace.scheduling.expect("有排程選模紀錄");
    assert!(
        scheduling.reasons.iter().any(|reason| {
            reason.kind
                == thala_domain::scheduling::SelectionReasonKind::SubscriptionDoctorUnavailable
                && reason
                    .agent_model
                    .as_ref()
                    .is_some_and(|model| model.harness == "claude")
        }),
        "{:?}",
        scheduling.reasons
    );
}

#[test]
fn repaired_login_waits_for_explicit_authorization_then_core_dispatches_once() {
    use thala_domain::job::{FailureClass, JobState};
    use thala_domain::next_step::{BlockedReason, NextAction};

    let (mut env, jobs) = reserve_claude(1, &failure_scenario("authentication required"));
    let (claim, id, _) = &jobs[0];
    let (before, _) = derive(&env, claim);
    let working = &before.snapshots[&SnapshotKind::AgentCapability].body;
    crash(&env.runtime, &mut env.config, "core_harvest_after_commit");
    let failed = harvested_attempt(&env.connection, id);
    // 登入修好並刷新探索後，Core 仍不能自行重派。
    thala_store::write::persist_discovery_batch(&env.connection, working, None, now_unix())
        .unwrap();
    restart(&env.runtime, &env.config);
    let (facts, step) = derive(&env, claim);
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::JobRecoveryBlocked(FailureClass::Auth)
            }
        )),
        "{:?}",
        step.actions()
    );
    assert!(!facts
        .jobs
        .iter()
        .any(|job| job.r#ref.job.as_ref() == id && job.r#ref.attempt > failed));

    for args in [
        ["status", "--claim", claim, "--text"].as_slice(),
        ["next-step", "--claim", claim].as_slice(),
    ] {
        let output = common::cli::run(&env.runtime, &env.config, args).unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{args:?} {text}");
        assert!(text.contains("thala refresh --agents"), "{text}");
        assert!(
            text.contains(&format!(
                "thala submit --revise-authorization {claim} --file"
            )),
            "{text}"
        );
    }

    let mut authorization = thala_domain::child_claim::effective_authorization(&facts).clone();
    authorization.version += 1;
    let file = env.runtime.root.path().join("revised.json");
    std::fs::write(&file, serde_json::to_vec(&authorization).unwrap()).unwrap();
    let out = common::cli::run(
        &env.runtime,
        &env.config,
        &[
            "submit",
            "--revise-authorization",
            claim,
            "--file",
            file.to_str().unwrap(),
        ],
    )
    .unwrap();
    assert!(out.status.success(), "{out:?}");
    restart(&env.runtime, &env.config);
    let (resumed, _) = derive(&env, claim);
    let successors: Vec<_> = resumed
        .jobs
        .iter()
        .filter(|job| job.r#ref.job.as_ref() == id && job.r#ref.attempt > failed)
        .collect();
    assert_eq!(successors.len(), 1, "{successors:?}");
    assert_eq!(successors[0].r#ref.attempt, failed + 1);
    assert!(successors[0].current);
    assert_eq!(successors[0].state, JobState::Ready);
    check_every_job(&env.connection);
}
