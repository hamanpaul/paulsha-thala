//! M6 WP-B-INT：一張 claim 在同一個 Core 程序內走完「守門線排除、週額度用盡改派、
//! 未啟動時切換策略重選、執行中切換策略不受影響、收取、選模紀錄核對」。
//!
//! 選模、預留、重選與收取全部由真正的 thala-core 執行；啟動用正式的 `launch_ready_jobs`
//! 加假 harness；切換策略與查詢用真正的 `thala` 命令。測試本身不寫入 job、預留、結果或調度事件。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{types::ValueRef, Connection};
use serde_json::{json, Value};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId, Seq};
use thala_domain::job::{Job, RuntimeInstanceSource};
use thala_domain::resource::FallbackTrace;
use thala_domain::scheduling::SelectionReasonKind;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const INSTANCE: &str = "ri-m6-e2e";
const DAY: u64 = 86_400;
const AGY: &str = "gemini-4-neon-high";
const CLAUDE: &str = "claude-sonnet-5-5";
const CODEX: &str = "gpt-6.1-terra";
const CLAUDE_REVIEW: &str = "claude-opus-5-5";
const CODEX_REVIEW: &str = "gpt-6.1-sol";
const WAIT: Duration = Duration::from_secs(30);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn model(harness: &str, model: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: model.into(),
    }
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "等待逾時：{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Env {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    claims: Vec<ClaimId>,
    exec_count_dir: PathBuf,
}

impl Env {
    /// 暫存 runtime、設定與資料庫。假 harness 的環境在第一個 CLI 與 Core 啟動之前就設好。
    fn new(tick_interval_ms: u64) -> Self {
        let runtime = common::TestRuntime::new().unwrap();
        let scenario = runtime.write_scenario(&json!({})).unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.tick_interval_ms = tick_interval_ms;
        config.worktree_capacity = 8;
        config.reviewer_tier_rule =
            thala_domain::capability::ReviewerTierRuleKind::ReviewerAboveBuilder;
        // 比照 docker/generate-default-config.py：capability_tiers 由 scheduling.json 的 models 轉成。
        let policy: Value =
            serde_json::from_str(include_str!("../../../config/scheduling.json")).unwrap();
        let entries: Vec<Value> = policy["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                json!({
                    "agent_model": m["agent_model"], "tier": m["tier"],
                    "evidence_source": m["evidence_source"],
                    "evidence_revision": m["evidence_revision"],
                })
            })
            .collect();
        config.capability_tiers = Some(
            serde_json::from_value(json!({"revision": policy["revision"], "entries": entries}))
                .unwrap(),
        );
        for harness in ["codex", "claude", "agy"] {
            common::launch::add_fake_harness_environment(
                &mut config,
                runtime.fake_harness_env(harness, &scenario).unwrap(),
            );
        }
        // 不設 THALA_FAKE_AS，才會用正式的失敗標記表，且以執行檔名判斷 harness。
        config.inherited_env.remove("THALA_FAKE_AS");
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let exec_count_dir = runtime.root.path().join("exec-counts");
        Env {
            runtime,
            config,
            connection,
            claims: Vec::new(),
            exec_count_dir,
        }
    }

    /// 比照 agy_harvest_wiring.rs 的 install_claim。
    fn install_claim(&mut self, name: &str) {
        let mut facts = ClaimFactsBuilder::new(name).build();
        facts.authorization.allowed_agent_models = vec![
            model("claude", CLAUDE),
            model("codex", CODEX),
            model("agy", AGY),
            model("claude", CLAUDE_REVIEW),
            model("codex", CODEX_REVIEW),
        ];
        facts.authorization.same_uid_opt_in = true;
        facts.authorization.max_concurrent_jobs_global = 8;
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
        let git = thala_git::cli::GitCli::open(&self.runtime.repo_dir).unwrap();
        let head = git.head_commit(&self.runtime.repo_dir).unwrap().unwrap();
        common::launch_recovery::make_gate_configuration_valid(&mut facts, &self.runtime, &head)
            .unwrap();
        let seq: u64 = self
            .connection
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        facts.snapshots = facts
            .snapshots
            .into_iter()
            .enumerate()
            .map(|(i, (kind, snapshot))| {
                (
                    kind,
                    Snapshot::new(kind, Seq(seq + i as u64 + 1), snapshot.body).unwrap(),
                )
            })
            .collect();
        write_claim_facts_fixture(&self.connection, &facts).unwrap();
        thala_store::write::insert_budget(
            &self.connection,
            &Budget::new(
                BudgetId::from(format!("{name}-budget")),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        )
        .unwrap();
        self.claims.push(facts.claim.id);
    }

    /// 寫入 claim 之後：三個 harness 的探索紀錄，以及三個 builder 模型的週額度。
    /// `quotas` 為（harness, 模型, 週剩餘 %, 距離重置的秒數）。
    fn seed_resources(&self, quotas: [(&str, &str, u8, u64); 3]) {
        let observed = now();
        let record = |harness, models: &[&str]| DiscoveryRecord {
            harness,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake".into()),
            available_models: models.iter().map(|m| (*m).into()).collect(),
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: observed,
            login_failure_valid_until_unix: None,
        };
        thala_store::write::persist_discovery_batch(
            &self.connection,
            &SnapshotBody::AgentCapability {
                available: vec![
                    model("claude", CLAUDE),
                    model("claude", CLAUDE_REVIEW),
                    model("codex", CODEX),
                    model("codex", CODEX_REVIEW),
                    model("agy", AGY),
                ],
                discovered: vec![
                    record(HarnessKind::Claude, &[CLAUDE, CLAUDE_REVIEW]),
                    record(HarnessKind::Codex, &[CODEX, CODEX_REVIEW]),
                    record(HarnessKind::Agy, &[AGY]),
                ],
            },
            None,
            observed,
        )
        .unwrap();
        for (harness, name, remaining, reset_in) in quotas {
            thala_store::write::insert_snapshot_if_changed(
                &self.connection,
                SnapshotKind::Quota,
                SnapshotBody::Quota(thala_domain::resource::SubscriptionAvailability {
                    subscription: harness.into(),
                    agent_model: model(harness, name),
                    weekly_remaining_pct: Some(remaining),
                    five_hour_exhausted: false,
                    rate_limited_retry_after_secs: None,
                    credential_ok: true,
                    cli_present: true,
                    weekly_reset_unix: Some(observed + reset_in),
                    five_hour_reset_unix: None,
                    observed_unix: Some(observed),
                    valid_until_unix: Some(observed + reset_in),
                    weekly_observed_unix: Some(observed),
                    five_hour_observed_unix: None,
                }),
                observed,
            )
            .unwrap();
        }
        thala_store::write::record_runtime_instance(
            &self.connection,
            RuntimeInstanceSource::Injected,
            INSTANCE,
            1_800_000_000,
        )
        .unwrap();
    }

    /// 以 scheduling.json 為底，改 revision、只留指定 harness 的 models 與訂閱規則。
    fn policy_file(
        &self,
        revision: &str,
        harnesses: &[&str],
        configure: impl FnOnce(&mut Value),
    ) -> PathBuf {
        let mut policy: Value =
            serde_json::from_str(include_str!("../../../config/scheduling.json")).unwrap();
        policy["revision"] = json!(revision);
        policy["models"]
            .as_array_mut()
            .unwrap()
            .retain(|m| harnesses.contains(&m["agent_model"]["harness"].as_str().unwrap()));
        policy["subscriptions"]
            .as_object_mut()
            .unwrap()
            .retain(|name, _| harnesses.contains(&name.as_str()));
        configure(&mut policy["subscriptions"]);
        let path = self
            .runtime
            .root
            .path()
            .join(format!("policy-{revision}.json"));
        fs::write(&path, serde_json::to_vec_pretty(&policy).unwrap()).unwrap();
        path
    }

    fn cli(&self, args: &[&str]) -> std::process::Output {
        common::cli::run(&self.runtime, &self.config, args).unwrap()
    }

    fn cli_json(&self, args: &[&str]) -> Value {
        let output = self.cli(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// scheduling apply：回傳（activated_seq, policy_digest）。
    fn apply(&self, file: &Path, expected: &str, reason: &str) -> (u64, String) {
        let out = self.cli_json(&[
            "scheduling",
            "apply",
            "--file",
            file.to_str().unwrap(),
            "--profile",
            "balanced",
            "--expected-active-seq",
            expected,
            "--reason",
            reason,
        ]);
        (
            out["activated_seq"].as_u64().unwrap(),
            out["policy_digest"].as_str().unwrap().to_owned(),
        )
    }

    fn tick_file(&self) -> PathBuf {
        Path::new(&self.config.paths.state_dir).join("core-tick.json")
    }

    /// 刪除 core-tick.json 再等它重新出現；等 n 次至少有 n−1 個完整 tick。
    fn wait_ticks(&self, n: usize) {
        for _ in 0..n {
            let _ = fs::remove_file(self.tick_file());
            wait_until("下一個 tick", || {
                self.tick_file().is_file().then_some(())
            });
        }
    }

    fn try_job(&self, claim: &ClaimId, attempt: u32) -> Option<Job> {
        thala_store::facts::load_jobs(&self.connection, claim)
            .unwrap()
            .into_iter()
            .find(|job| {
                job.persona == thala_domain::persona::Persona::Builder
                    && job.r#ref.attempt == attempt
            })
    }

    /// 某張 claim 的 build job（persona 為 builder）數量。
    fn build_attempts(&self, claim: &ClaimId) -> i64 {
        self.connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE claim_id = ?1 AND persona = 'builder'",
                [claim.as_ref()],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn is_current(&self, job: &Job) -> bool {
        self.connection
            .query_row(
                "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn trace(&self, job: &Job) -> FallbackTrace {
        let json: String = self
            .connection
            .query_row(
                "SELECT trace_json FROM job_selection_traces WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        serde_json::from_str(&json).unwrap()
    }

    /// 以假 harness 啟動（正式的 launch_ready_jobs）；scenario 先覆寫同一個檔案。
    fn launch(&self, scenario: &Value, job: &Job) -> Vec<Child> {
        self.runtime.write_scenario(scenario).unwrap();
        common::core_loop::launch_fake_ready_job(&self.config, &self.connection, INSTANCE, job)
            .unwrap()
    }

    fn job_result(&self, job: &Job) -> Option<(String, Option<String>, String)> {
        self.connection
            .query_row(
                "SELECT outcome, failure_class, acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .ok()
    }

    /// 該 job 在 jobs、subscription_reservations、job_selection_traces、budget_ledger 的所有列，
    /// 另含 job_cancel_requests。
    fn rows(&self, job: &Job) -> Vec<Vec<Vec<String>>> {
        let key = rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt];
        [
            "SELECT * FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            "SELECT * FROM subscription_reservations WHERE job_id = ?1 AND attempt = ?2",
            "SELECT * FROM job_selection_traces WHERE job_id = ?1 AND attempt = ?2",
            "SELECT * FROM budget_ledger WHERE reservation_id = (SELECT reservation_id FROM jobs WHERE job_id = ?1 AND attempt = ?2) ORDER BY seq, entry_id",
            "SELECT * FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
        ]
        .iter()
        .map(|sql| dump(&self.connection, sql, key))
        .collect()
    }

    /// 測試期間 Core 之外沒有人另外執行 harness：假 harness 只會被 launch_ready_jobs 執行。
    fn exec_counts(&self) -> Vec<(String, String)> {
        let mut counts: Vec<_> = fs::read_dir(&self.exec_count_dir)
            .map(|dir| {
                dir.filter_map(Result::ok)
                    .map(|entry| {
                        (
                            entry.file_name().to_string_lossy().into_owned(),
                            fs::read_to_string(entry.path()).unwrap().trim().to_owned(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        counts.sort();
        counts
    }

    /// 驗收 (a)：以一個查詢核對 jobs 的每一列。
    fn check_reservations(&self) {
        let mut statement = self
            .connection
            .prepare(
                "SELECT j.job_id, j.attempt, j.is_current, j.agent_harness,
                   (SELECT count(*) FROM budget_ledger l WHERE l.reservation_id = j.reservation_id AND l.kind = 'reserve'),
                   (SELECT count(*) FROM budget_ledger l WHERE l.reservation_id = j.reservation_id AND l.kind = 'release'),
                   (SELECT count(*) FROM subscription_reservations s WHERE s.job_id = j.job_id AND s.attempt = j.attempt),
                   (SELECT count(*) FROM subscription_reservations s WHERE s.job_id = j.job_id AND s.attempt = j.attempt AND s.released_seq IS NOT NULL),
                   EXISTS(SELECT 1 FROM job_results r WHERE r.job_id = j.job_id AND r.attempt = j.attempt)
                 FROM jobs j ORDER BY j.created_seq",
            )
            .unwrap();
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, String>(3)?,
                    [4, 5, 6, 7].map(|i| row.get::<_, i64>(i).unwrap()),
                    row.get::<_, bool>(8)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(!rows.is_empty());
        for (job, attempt, current, harness, [reserve, release, held, released], harvested) in rows
        {
            let label = format!(
                "{job}@{attempt} harness={harness} current={current} harvested={harvested}"
            );
            let subscription = i64::from(harness != "local");
            assert_eq!(reserve, 1, "{label}：reserve 恰好一筆");
            assert_eq!(held, subscription, "{label}：訂閱預留");
            if current && !harvested {
                assert_eq!(release, 0, "{label}：不得有 release");
                assert_eq!(released, 0, "{label}：訂閱預留不得釋放");
            } else {
                assert_eq!(release, 1, "{label}：恰好一筆 release");
                assert_eq!(released, subscription, "{label}：訂閱預留須已釋放");
            }
        }
    }
}

/// 把查詢結果的每個欄位轉成字串，供前後比對。
fn dump(connection: &Connection, sql: &str, params: impl rusqlite::Params) -> Vec<Vec<String>> {
    let mut statement = connection.prepare(sql).unwrap();
    let columns = statement.column_count();
    statement
        .query_map(params, |row| {
            (0..columns)
                .map(|i| {
                    row.get_ref(i).map(|value| match value {
                        ValueRef::Null => "NULL".to_owned(),
                        ValueRef::Integer(v) => v.to_string(),
                        ValueRef::Real(v) => v.to_string(),
                        ValueRef::Text(v) => String::from_utf8_lossy(v).into_owned(),
                        ValueRef::Blob(v) => format!("{v:?}"),
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn has_reason(trace: &FallbackTrace, harness: &str, kind: SelectionReasonKind) -> bool {
    trace.scheduling.as_ref().is_some_and(|scheduling| {
        scheduling.reasons.iter().any(|reason| {
            reason.kind == kind
                && reason
                    .agent_model
                    .as_ref()
                    .is_some_and(|m| m.harness == harness)
        })
    })
}

fn policy_seq(trace: &FallbackTrace) -> u64 {
    trace.scheduling.as_ref().unwrap().policy.activated_seq.0
}

fn policy_digest(trace: &FallbackTrace) -> Value {
    serde_json::to_value(trace.scheduling.as_ref().unwrap().policy.policy_digest).unwrap()
}

#[test]
fn one_claim_through_guard_line_reassignment_and_policy_switches() {
    let mut env = Env::new(10);
    fs::create_dir_all(&env.exec_count_dir).unwrap();
    env.install_claim("m6-e2e");
    let claim = env.claims[0].clone();
    // claude 預留 5% 後剛好剩 10%，達到 v1、v2 的 90% 守門線且未低於共用下限。
    let guard_line =
        |subscriptions: &mut Value| subscriptions["claude"]["max_used_pct"] = json!(90);
    env.seed_resources([
        ("claude", CLAUDE, 15, 5 * DAY),
        ("codex", CODEX, 16, 6 * DAY),
        ("agy", AGY, 60, 2 * DAY),
    ]);

    // 步驟 1：啟動 Core 之前先啟用 v1（三個 harness）。
    let v1_file = env.policy_file("e2e-v1", &["claude", "codex", "agy"], guard_line);
    let (v1_seq, v1_digest) = env.apply(&v1_file, "none", "v1");
    let mut core = common::core_loop::spawn_core(&env.runtime, &env.config, INSTANCE).unwrap();
    core.wait_for_first_tick().unwrap();
    let first = wait_until("attempt 1", || env.try_job(&claim, 1));
    assert_eq!(
        first.agent_model,
        model("agy", AGY),
        "{}",
        core.stderr_diagnostics()
    );
    let trace1 = env.trace(&first);
    assert!(has_reason(
        &trace1,
        "claude",
        SelectionReasonKind::GuardLineReached
    ));
    assert!(has_reason(&trace1, "agy", SelectionReasonKind::ExpiryFirst));
    assert_eq!(trace1.selected, Some(model("agy", AGY)));
    assert_eq!(policy_seq(&trace1), v1_seq);

    // 步驟 2：agy 以真實訊息回報週額度用盡。
    let before_launch = now();
    let scenario = json!({
        "paid_call": false, "harness_from_executable": true,
        "exec_count_dir": env.exec_count_dir,
        "stdout": format!("{}\n{}\n",
            json!({"event": "init", "init": {"model": AGY}}),
            "{\"event\":\"result\",\"result\":{\"status\":\"ERROR\",\"error\":\"Individual quota reached…\"}}"),
        "stderr": "error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 95h35m49s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429): Individual quota reached. …\",\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,…,\"retryable\":true,…}\n",
        "exit_code": 3,
    });
    for mut wrapper in env.launch(&scenario, &first) {
        assert!(wrapper.wait().unwrap().success());
    }
    let result = wait_until("attempt 1 收取", || env.job_result(&first));
    assert_eq!(result.0, "failed");
    assert_eq!(result.1.as_deref(), Some("weekly_quota_exhausted"));
    let quota = latest_quota(&env.connection, "agy");
    assert_eq!(quota.weekly_remaining_pct, Some(0));
    let reset = quota.weekly_reset_unix.unwrap();
    assert!(
        (before_launch + 344_149..=now() + 344_149).contains(&reset),
        "{reset}"
    );

    // 步驟 3：改派 codex。
    let second = wait_until("attempt 2", || env.try_job(&claim, 2));
    assert_eq!(second.agent_model, model("codex", CODEX));
    let trace2 = env.trace(&second);
    assert_eq!(
        trace2.reason,
        Some(thala_domain::next_step::ProduceReason::Reassign)
    );
    assert!(has_reason(
        &trace2,
        "agy",
        SelectionReasonKind::ReassignExcludesPrevious
    ));
    assert!(has_reason(
        &trace2,
        "agy",
        SelectionReasonKind::WeeklyQuotaLow
    ));
    let rows2 = env.rows(&second);
    env.wait_ticks(10);
    assert_eq!(env.build_attempts(&claim), 2);
    assert_eq!(env.rows(&second), rows2, "attempt 2 的列不得改變");
    assert_eq!(retry_count(&env, &claim), 1);

    // 步驟 4：啟用 v2（claude、codex）：尚未啟動的 attempt 2 釋放並重選。
    let v2_file = env.policy_file("e2e-v2", &["claude", "codex"], guard_line);
    let (v2_seq, v2_digest) = env.apply(&v2_file, &v1_seq.to_string(), "v2");
    let third = wait_until("attempt 3", || env.try_job(&claim, 3));
    env.wait_ticks(3);
    assert_eq!(env.build_attempts(&claim), 3);
    assert!(!env.is_current(&second));
    assert_eq!(third.agent_model, model("codex", CODEX));
    let trace3 = env.trace(&third);
    assert_eq!(policy_seq(&trace3), v2_seq);
    assert_eq!(policy_digest(&trace3), json!(v2_digest));
    let events = dump(
        &env.connection,
        "SELECT kind, job_id, attempt, successor_job_id, successor_attempt, policy_digest FROM scheduling_events WHERE claim_id = ?1",
        [claim.as_ref()],
    );
    assert_eq!(
        events,
        vec![vec![
            "reselected".to_owned(),
            second.r#ref.job.as_ref().to_owned(),
            "2".into(),
            third.r#ref.job.as_ref().to_owned(),
            "3".into(),
            v2_digest.clone(),
        ]]
    );

    // 步驟 5：attempt 3 執行中啟用 v3（只有 claude），不受影響。
    let release = env.runtime.root.path().join("release-attempt-3");
    let codex_usage = json!({"input_tokens": 1234, "output_tokens": 567});
    let scenario = json!({
        "paid_call": false, "harness_from_executable": true,
        "exec_count_dir": env.exec_count_dir,
        "codex_thread_id": "thread-m6-e2e", "model": CODEX,
        "wait_for_release_file": release, "wait_timeout_ms": 60_000,
        "stdout": format!("{}\n", json!({"type": "turn.completed", "usage": codex_usage})),
        "write_file": "m6-e2e-output.txt", "write_content": "m6 e2e candidate\n",
        "git_actions": [["add", "m6-e2e-output.txt"], ["commit", "-m", "m6 e2e candidate"]],
    });
    let mut wrappers = env.launch(&scenario, &third);
    assert_eq!(wrappers.len(), 1);
    let count_file = env
        .exec_count_dir
        .join(format!("{}@3.count", third.r#ref.job.as_ref()));
    wait_until("attempt 3 已在執行", || {
        count_file.is_file().then_some(())
    });
    let rows3 = env.rows(&third);
    let v3_file = env.policy_file("e2e-v3", &["claude"], |_| {});
    let (v3_seq, v3_digest) = env.apply(&v3_file, &v2_seq.to_string(), "v3");
    env.wait_ticks(3);
    assert_eq!(env.rows(&third), rows3, "attempt 3 的列不得改變");
    assert!(
        wrappers[0].try_wait().unwrap().is_none(),
        "假 harness 仍在執行"
    );
    assert_eq!(env.build_attempts(&claim), 3);

    // 步驟 6：放行後收取，接著派出審查 job。
    fs::write(&release, "go").unwrap();
    assert!(wrappers.remove(0).wait().unwrap().success());
    let result = wait_until("attempt 3 收取", || env.job_result(&third));
    assert_eq!(result.0, "completed");
    assert_eq!(result.2, "applied");
    let review = wait_until("審查 job", || {
        thala_store::facts::load_jobs(&env.connection, &claim)
            .unwrap()
            .into_iter()
            .find(|job| {
                job.persona == thala_domain::persona::Persona::Reviewer
                    && job.agent_model.harness != "local"
            })
    });
    assert_eq!(review.agent_model, model("claude", CLAUDE_REVIEW));
    let review_trace = env.trace(&review);
    assert_eq!(policy_seq(&review_trace), v3_seq);
    assert_eq!(policy_digest(&review_trace), json!(v3_digest));
    env.check_reservations();
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    assert_eq!(env.build_attempts(&claim), 3);
    assert_eq!(retry_count(&env, &claim), 1);

    // 步驟 7：核對選模紀錄與實際模型一致，並以查詢命令核對彙整、歷史、表現與額度。
    let root = Path::new(&env.config.paths.runtime_root);
    for (job, expected) in [(&first, model("agy", AGY)), (&third, model("codex", CODEX))] {
        let (job_id, attempt) = (job.r#ref.job.as_ref(), job.r#ref.attempt);
        let key = rusqlite::params![job_id, attempt];
        let pair = |sql: &str| -> AgentModel {
            env.connection
                .query_row(sql, key, |row| {
                    Ok(model(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?))
                })
                .unwrap()
        };
        assert_eq!(env.trace(job).selected, Some(expected.clone()));
        assert_eq!(
            pair("SELECT agent_harness, agent_model FROM jobs WHERE job_id = ?1 AND attempt = ?2"),
            expected
        );
        let dir = root.join(format!("job-{job_id}@{attempt}"));
        let read = |name: &str| -> Value {
            serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap()
        };
        let argv: Vec<String> = read("launch.json")["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            Path::new(&argv[0]).file_name().unwrap().to_str().unwrap(),
            expected.harness
        );
        let flag = argv
            .iter()
            .position(|a| a == "-m" || a == "--model")
            .unwrap();
        assert_eq!(argv[flag + 1], expected.model);
        assert_eq!(
            read("terminal.json")["observed_agent_model"],
            json!({"harness": expected.harness, "model": expected.model})
        );
        let binding: String = env
            .connection
            .query_row(
                "SELECT binding_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
                key,
                |row| row.get(0),
            )
            .unwrap();
        let binding: Value = serde_json::from_str(&binding).unwrap();
        assert_eq!(
            binding["resolved_agent_model"],
            json!({"harness": expected.harness, "model": expected.model})
        );
        assert_eq!(
            pair("SELECT agent_harness, agent_model FROM job_usage WHERE job_id = ?1 AND attempt = ?2"),
            expected
        );
    }

    // scheduling history：由新到舊是 v3、reselected、v2、v1。
    let history = env.cli_json(&["scheduling", "history"]);
    let events: Vec<(&str, u64)> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["kind"].as_str().unwrap(),
                e["recorded_seq"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events.iter().map(|e| e.0).collect::<Vec<_>>(),
        [
            "policy_activated",
            "reselected",
            "policy_activated",
            "policy_activated"
        ]
    );
    assert_eq!(history["events"][0]["recorded_seq"], v3_seq);
    assert_eq!(history["events"][0]["policy_digest"], v3_digest);
    assert_eq!(history["events"][1]["policy_digest"], v2_digest);
    assert_eq!(history["events"][2]["recorded_seq"], v2_seq);
    assert_eq!(history["events"][3]["recorded_seq"], v1_seq);
    assert_eq!(history["events"][3]["policy_digest"], v1_digest);
    assert!(events[0].1 > events[1].1 && events[1].1 > events[2].1 && events[2].1 > events[3].1);

    // scheduling daily：UTC 日期搭配 --utc-offset，當地就是中午，不會跨日。
    let (date, offset) = local_noon_date_and_offset(now());
    let daily = env.cli_json(&[
        "scheduling",
        "daily",
        "--date",
        &date,
        "--utc-offset",
        &offset,
    ]);
    let usage = daily["usage"].as_array().unwrap();
    assert_eq!(usage.len(), 2);
    let agy_usage = usage.iter().find(|u| u["harness"] == "agy").unwrap();
    assert_eq!(
        (
            agy_usage["attempts"].as_u64(),
            agy_usage["unobserved_attempts"].as_u64()
        ),
        (Some(1), Some(1))
    );
    assert!(agy_usage["input_tokens"].is_null());
    let codex_row = usage.iter().find(|u| u["harness"] == "codex").unwrap();
    assert_eq!(
        (
            codex_row["attempts"].as_u64(),
            codex_row["unobserved_attempts"].as_u64()
        ),
        (Some(1), Some(0))
    );
    let stored: (i64, i64) = env
        .connection
        .query_row(
            "SELECT sum(input_tokens), sum(output_tokens) FROM job_usage WHERE agent_harness = 'codex'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, (1234, 567));
    assert_eq!(codex_row["input_tokens"], codex_usage["input_tokens"]);
    assert_eq!(codex_row["output_tokens"], codex_usage["output_tokens"]);
    assert_eq!(codex_row["input_tokens"], stored.0);
    assert_eq!(codex_row["output_tokens"], stored.1);
    assert_eq!(
        daily["reassignments"],
        json!({"after_failure": 1, "reselected": 1, "slots_full": 0, "reason_unknown_attempts": 0})
    );
    assert_eq!(
        daily["splits"],
        json!({"child_claims": 0, "parent_claims": 0})
    );
    let changes: Vec<(&str, &Value)> = daily["policy_changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["revision"].as_str().unwrap(), &c["policy_digest"]))
        .collect();
    assert_eq!(
        changes,
        [
            ("e2e-v1", &json!(v1_digest)),
            ("e2e-v2", &json!(v2_digest)),
            ("e2e-v3", &json!(v3_digest))
        ]
    );

    // scheduling performance：builder_progress agy 0／1、codex 1／1。
    let performance = env.cli_json(&["scheduling", "performance", "--json"]);
    let progress = |harness: &str| -> (u64, u64) {
        let row = performance["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["harness"] == harness)
            .unwrap();
        (
            row["builder_progress"]["numerator"].as_u64().unwrap(),
            row["builder_progress"]["denominator"].as_u64().unwrap(),
        )
    };
    assert_eq!((progress("agy"), progress("codex")), ((0, 1), (1, 1)));

    // status --text：agy 週額度剩餘 0%、3 天 23 小時後重置。
    let status = String::from_utf8(env.cli(&["status", "--text"]).stdout).unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with(&format!("週額度 agy/{AGY}")))
        .unwrap_or_else(|| panic!("{status}"));
    assert!(
        line.contains("剩餘 0%") && line.contains("3 天 23 小時後重置"),
        "{line}"
    );

    // 對帳與稽核。
    for view in thala_store::facts::load_reservation_audit(&env.connection, now()).unwrap() {
        assert!(view.double_settled.is_empty(), "{view:?}");
        assert!(view.orphan_reservations.is_empty(), "{view:?}");
        assert!(view.budgets_over_limit.is_empty(), "{view:?}");
    }
    assert!(thala_store::facts::witness_check(&env.connection)
        .unwrap()
        .is_empty());
    assert!(thala_store::facts::mutation_audit_findings(&env.connection)
        .unwrap()
        .is_empty());

    // 選模、切換與查詢都沒有另外執行 harness：只有 attempt 1、3 各一次。
    let job_id = first.r#ref.job.as_ref();
    assert_eq!(
        env.exec_counts(),
        vec![
            (format!("{job_id}@1.count"), "1".to_owned()),
            (format!("{job_id}@3.count"), "1".to_owned())
        ]
    );
    assert_eq!(common::discovery::argv_log(&env.runtime).unwrap().len(), 2);
}

#[test]
fn full_subscription_slot_sends_the_second_claim_to_another_subscription() {
    // tick 間隔 600,000 毫秒：先寫入兩張授權相同的 claim 再啟動 Core，只有第一個 tick。
    let mut env = Env::new(600_000);
    env.install_claim("m6-e2e-first");
    env.install_claim("m6-e2e-second");
    env.seed_resources([
        ("claude", CLAUDE, 80, 5 * DAY),
        ("codex", CODEX, 60, 2 * DAY),
        ("agy", AGY, 60, 2 * DAY),
    ]);
    // 策略只列 claude 與 codex，codex 固定 1 格。
    let file = env.policy_file("e2e-slots", &["claude", "codex"], |subscriptions| {
        subscriptions["codex"]["concurrency_rules"] = json!([{"remaining_gte_pct": 0, "slots": 1}]);
    });
    env.apply(&file, "none", "slots");
    let mut core = common::core_loop::spawn_core(&env.runtime, &env.config, INSTANCE).unwrap();
    core.wait_for_first_tick().unwrap();
    let (first, second) = (env.claims[0].clone(), env.claims[1].clone());
    let first_job = wait_until("第一張 claim 的 build job", || env.try_job(&first, 1));
    let second_job = wait_until("第二張 claim 的 build job", || env.try_job(&second, 1));
    assert_eq!(
        env.build_attempts(&first),
        1,
        "{}",
        core.stderr_diagnostics()
    );
    assert_eq!(env.build_attempts(&second), 1);
    assert_eq!(first_job.agent_model, model("codex", CODEX));
    assert!(has_reason(
        &env.trace(&first_job),
        "codex",
        SelectionReasonKind::ExpiryFirst
    ));
    assert_eq!(second_job.agent_model, model("claude", CLAUDE));
    assert!(has_reason(
        &env.trace(&second_job),
        "codex",
        SelectionReasonKind::SubscriptionSlotsFull
    ));
    let other_events: i64 = env
        .connection
        .query_row(
            "SELECT count(*) FROM scheduling_events WHERE kind != 'policy_activated'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(other_events, 0);
    env.check_reservations();
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}

/// 以 UTC 日期搭配 `--utc-offset`（12 減去目前 UTC 小時），當地就是中午，不會跨日。
fn local_noon_date_and_offset(now: u64) -> (String, String) {
    let hours = 12 - (now % DAY / 3600) as i64;
    let offset = format!("{}{:02}:00", if hours < 0 { '-' } else { '+' }, hours.abs());
    // 民用曆（days since 1970-01-01 轉年月日）。
    let z = (now / DAY) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (format!("{year:04}-{month:02}-{day:02}"), offset)
}

fn latest_quota(
    connection: &Connection,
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

/// derive_next_step 的重試計數（build stage）。
fn retry_count(env: &Env, claim: &ClaimId) -> u32 {
    let facts = thala_store::facts::load_claim_facts(&env.connection, claim).unwrap();
    let git = thala_git::cli::GitCli::open(&env.runtime.repo_dir).unwrap();
    match thala_domain::next_step::derive_next_step(
        &facts,
        &git,
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => *step
            .trace
            .reconciled
            .retry_counts
            .get(&thala_domain::ids::StageId::from("build"))
            .unwrap_or(&0),
        other => panic!("claim 不應關閉：{other:?}"),
    }
}
