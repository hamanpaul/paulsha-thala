#![cfg(all(unix, feature = "test-support"))]
//! M6 b0neutral：builder 預留後，Core 每個 tick 重新推導也不得因自己的預留而取代它。
//! 兩張 claim 共用 codex 訂閱，週剩餘 21%：builder 預留 5%、reviewer 預留 3%、下限 10%。
//! 真正的 thala-core 程序跑 10 個 tick，每張 claim 仍恰好一個 Ready job，再啟動兩個 job。

mod common;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
    ReviewerTierRuleKind,
};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{BudgetId, NonEmptyString, Seq};
use thala_domain::job::RuntimeInstanceSource;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const INSTANCE: &str = "ri-m6-reviewer-headroom";
const TICKS: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(60);

fn luna() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    }
}

fn sol() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "gpt-6.1-sol".into(),
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn tier_entry(agent_model: AgentModel, tier: CapabilityTierKind) -> ModelCapabilityRecord {
    ModelCapabilityRecord {
        agent_model,
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "headroom".into(),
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
        id: thala_domain::ids::DecisionId::from(format!("headroom-adoption-{name}")),
        claim: Some(claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).unwrap()),
    };
    thala_store::write::insert_decision(connection, &adoption).unwrap();
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &adoption.id, &|_| true)
        .unwrap();
}

struct Env {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
}

fn setup(policy: bool) -> Env {
    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    config.worktree_capacity = 8;
    config.tick_interval_ms = 20;
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    config.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "headroom".into(),
        entries: vec![
            tier_entry(luna(), CapabilityTierKind::Tier1),
            tier_entry(sol(), CapabilityTierKind::Tier2),
        ],
    });
    let connection = common::launch::open_test_store(&runtime).expect("open store");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    for index in 1..=2u64 {
        let name = format!("headroom-{index}");
        let mut facts = ClaimFactsBuilder::new(&format!("claim-{name}")).build();
        facts.authorization.same_uid_opt_in = true;
        facts.authorization.allowed_agent_models = vec![luna(), sol()];
        facts.authorization.max_concurrent_jobs_global = 8;
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        facts
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .insert(GitOperationKind::CreateCandidateRef);
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        // snapshot id 由種類、序號與內容決定：第二張 claim 用不同序號重建，避免主鍵重複。
        facts.observed_seq = Seq(index * 1000);
        let prior = std::mem::take(&mut facts.snapshots);
        for (offset, (kind, snapshot)) in prior.into_iter().enumerate() {
            let mut body = snapshot.body;
            if let SnapshotBody::GitTargetTip(tip) = &mut body {
                tip.commit = head.clone();
            }
            facts.snapshots.insert(
                kind,
                Snapshot::new(kind, Seq(index * 1000 + offset as u64 + 1), body).unwrap(),
            );
        }
        facts
            .budgets
            .retain(|budget| budget.scope != BudgetScope::Claim);
        facts.budgets.push(
            Budget::new(
                BudgetId::from(format!("budget-{name}")),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );
        write_claim_facts_fixture(&connection, &facts).unwrap();
        adopt_plan(&connection, &facts.claim.id, &name);
    }
    let now = now_unix();
    for agent_model in [luna(), sol()] {
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(SubscriptionAvailability {
                subscription: "codex".into(),
                agent_model,
                weekly_remaining_pct: Some(21),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: Some(now + 86_400),
                five_hour_reset_unix: Some(now + 3600),
                observed_unix: Some(now),
                valid_until_unix: None,
                weekly_observed_unix: Some(now),
                five_hour_observed_unix: Some(now),
            }),
            now,
        )
        .unwrap();
    }
    let codex = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![luna().model, sol().model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now,
        login_failure_valid_until_unix: None,
    };
    thala_store::write::persist_discovery_batch(
        &connection,
        &SnapshotBody::AgentCapability {
            available: vec![luna(), sol()],
            discovered: vec![codex],
        },
        None,
        now,
    )
    .unwrap();
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        INSTANCE,
        1_800_000_000,
    )
    .unwrap();
    if policy {
        let mut scheduling =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        scheduling.revision = "headroom-codex".into();
        scheduling
            .models
            .retain(|model| model.agent_model.harness == "codex");
        thala_store::write::record_scheduling_policy_version(&connection, &scheduling, now)
            .unwrap();
        thala_store::write::activate_scheduling_policy(
            &connection,
            &scheduling.revision,
            ProfileNameKind::Stable,
            None,
            &NonEmptyString::new("測試").unwrap(),
            now,
        )
        .unwrap();
        config.scheduling_policy = Some(scheduling);
    }
    Env {
        runtime,
        config,
        connection,
    }
}

fn count(connection: &rusqlite::Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

/// 輪詢直到每張 claim 都有一個 current Ready job。
fn wait_for_reservations(env: &Env, core: &common::core_loop::CoreProcess) {
    let deadline = Instant::now() + TIMEOUT;
    while count(
        &env.connection,
        "SELECT count(DISTINCT claim_id) FROM jobs WHERE is_current = 1 AND state = 'ready'",
    ) < 2
    {
        assert!(
            Instant::now() < deadline,
            "等待兩張 claim 預留逾時：{}",
            core.stderr_diagnostics()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 等 Core 再完成 `ticks` 個 tick：每次清掉 core-tick.json 後輪詢它重新出現。
fn wait_for_ticks(env: &Env, core: &common::core_loop::CoreProcess, ticks: usize) {
    let tick = std::path::Path::new(&env.config.paths.state_dir).join("core-tick.json");
    for _ in 0..ticks {
        match std::fs::remove_file(&tick) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => panic!("{e}"),
        }
        let deadline = Instant::now() + TIMEOUT;
        while !tick.is_file() {
            assert!(
                Instant::now() < deadline,
                "等待 Core tick 逾時：{}",
                core.stderr_diagnostics()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn run(policy: bool) {
    let env = setup(policy);
    let mut core = common::core_loop::spawn_core(&env.runtime, &env.config, INSTANCE).unwrap();
    core.wait_for_runtime_identity().unwrap();
    wait_for_reservations(&env, &core);
    wait_for_ticks(&env, &core, TICKS);
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());

    let connection: &rusqlite::Connection = &env.connection;
    for index in 1..=2 {
        let claim = format!("claim-headroom-{index}");
        let rows: Vec<(String, u32, i64, String, String)> = connection
            .prepare(
                "SELECT job_id, attempt, is_current, agent_model, state FROM jobs WHERE claim_id = ?1",
            )
            .unwrap()
            .query_map([&claim], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 1, "{claim} 應恰有一個 job：{rows:?}");
        let (_, attempt, current, model, state) = &rows[0];
        assert_eq!(
            (*attempt, *current, model.as_str(), state.as_str()),
            (1, 1, "gpt-6-luna", "ready"),
            "{claim}"
        );
    }
    assert_eq!(
        count(
            connection,
            "SELECT count(*) FROM subscription_reservations WHERE released_seq IS NULL"
        ),
        2,
        "未釋放的訂閱預留應恰好兩筆"
    );

    // 停止 Core 後啟動：一次啟動全部 Ready job，兩個 job 各一個程序。
    let first = thala_store::facts::load_claim_facts(
        connection,
        &thala_domain::ids::ClaimId::from("claim-headroom-1"),
    )
    .unwrap()
    .jobs
    .into_iter()
    .find(|job| job.current)
    .unwrap();
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&env.config, &env.connection, INSTANCE, &first)
            .unwrap();
    assert_eq!(wrappers.len(), 2, "兩個 job 各啟動一個程序");
    let deadline = Instant::now() + TIMEOUT;
    while count(
        connection,
        "SELECT count(*) FROM jobs WHERE is_current = 1 AND state = 'launched'",
    ) < 2
    {
        assert!(Instant::now() < deadline, "等待 job 變成 Launched 逾時");
        std::thread::sleep(Duration::from_millis(20));
    }
    for wrapper in &mut wrappers {
        wrapper.wait().unwrap();
    }
}

#[test]
fn reserved_builders_survive_core_ticks_near_the_quota_floor() {
    for policy in [false, true] {
        run(policy);
    }
}
