//! M6 b0authexpf：暫時授權到期還原的中止與重啟恢復，以真正的 thala-core 程序執行。
//! A 是 claude 的 claude-haiku-5-5（原授權 v2），B 是 codex 的 gpt-6-luna（暫時授權 v3 加入）。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::cell::Cell;
use std::os::unix::process::ExitStatusExt;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::authorization::{
    AgentModel, Authorization, AuthorizationExpiryRecord, AuthorizationRestoreKind,
};
use thala_domain::ids::{ClaimId, NonEmptyString};
use thala_domain::job::{JobIsolation, JobRef, RuntimeEnvelope};
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::SnapshotBody;
use thala_store::connection::StoreConnectionReceipt;
use thala_testkit::builders::write_expiring_authorization_fixture;

const INSTANCE: &str = "ri-wp12b-cleanup";
const JOB_TABLES: [&str; 3] = ["jobs", "budget_ledger", "subscription_reservations"];
const DATA_TABLES: [&str; 8] = [
    "jobs",
    "budget_ledger",
    "subscription_reservations",
    "authorization",
    "scheduling_events",
    "notifications",
    "job_selection_traces",
    "job_cancel_requests",
];

type Dump = Vec<Vec<Vec<String>>>;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn model_a() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    }
}

fn persist(connection: &StoreConnectionReceipt, codex: LoginState, claude: LoginState) {
    let record = |harness, model: &str, login| DiscoveryRecord {
        harness,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake".into()),
        available_models: vec![model.into()],
        login,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now(),
        login_failure_valid_until_unix: None,
    };
    thala_store::write::persist_discovery_batch(
        connection,
        &SnapshotBody::AgentCapability {
            available: vec![
                AgentModel {
                    harness: "codex".into(),
                    model: "gpt-6-luna".into(),
                },
                model_a(),
            ],
            discovered: vec![
                record(HarnessKind::Codex, "gpt-6-luna", codex),
                record(HarnessKind::Claude, "claude-haiku-5-5", claude),
            ],
        },
        None,
        now(),
    )
    .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    NotReserved,
    Reserved,
    LaunchPending,
    Running,
}

const STATES: [State; 4] = [
    State::NotReserved,
    State::Reserved,
    State::LaunchPending,
    State::Running,
];

struct Env {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: StoreConnectionReceipt,
    claim: ClaimId,
    v2: Authorization,
    job: Option<JobRef>,
}

impl Env {
    fn dump(&self, tables: &[&str]) -> Dump {
        tables
            .iter()
            .map(|table| {
                let mut statement = self
                    .connection
                    .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                    .unwrap();
                let columns = statement.column_count();
                let rows = statement
                    .query_map([], |row| {
                        (0..columns)
                            .map(|i| row.get_ref(i).map(|value| format!("{value:?}")))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                rows
            })
            .collect()
    }

    fn count(&self, sql: &str) -> i64 {
        self.connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn events(&self, kind: &str) -> i64 {
        self.connection
            .query_row(
                "SELECT count(*) FROM scheduling_events WHERE kind = ?1",
                [kind],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn latest(&self) -> (u32, Authorization) {
        let (version, content): (u32, String) = self
            .connection
            .query_row(
                "SELECT version, content_json FROM authorization WHERE claim_id = ?1 ORDER BY version DESC LIMIT 1",
                [self.claim.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        (version, serde_json::from_str(&content).unwrap())
    }

    fn current_models(&self) -> Vec<String> {
        self.connection
            .prepare("SELECT agent_model FROM jobs WHERE is_current = 1")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// 以真正的 thala-core 程序在指定切點中止。
    fn crash(&mut self, point: &str) {
        self.config
            .inherited_env
            .insert("THALA_TEST_CRASH_AT".into(), point.into());
        let mut core =
            common::core_loop::spawn_core(&self.runtime, &self.config, INSTANCE).unwrap();
        let status = core.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGABRT), "{point}");
        self.config.inherited_env.remove("THALA_TEST_CRASH_AT");
        common::worktree_cleanup::terminate_recorded_core(&self.runtime).unwrap();
    }

    /// 重啟 Core，等它走過三輪 tick 後正常結束。
    fn restart(&self) {
        let mut core =
            common::core_loop::spawn_core(&self.runtime, &self.config, INSTANCE).unwrap();
        core.wait_for_runtime_identity().unwrap();
        let tick = std::path::Path::new(&self.config.paths.state_dir).join("core-tick.json");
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

    /// 寫入內容與最新版本相同、期限等於現在的下一版（正式入口會拒絕，所以用夾具）。
    fn write_due_revision(&self) {
        let (version, mut content) = self.latest();
        content.version = version + 1;
        content.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: now(),
            restore: AuthorizationRestoreKind::Version(2),
        });
        write_expiring_authorization_fixture(&self.connection, &self.claim, &content).unwrap();
    }
}

fn activate_policy(env: &mut Env) {
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    thala_store::write::record_scheduling_policy_version(&env.connection, &policy, now()).unwrap();
    thala_store::write::activate_scheduling_policy(
        &env.connection,
        &policy.revision,
        ProfileNameKind::Stable,
        None,
        &NonEmptyString::new("測試").unwrap(),
        now(),
    )
    .unwrap();
    env.config.scheduling_policy = Some(policy);
}

/// 在原授權上加入 B，期限到後還原到 v2 的暫時授權。
fn temporary_revision(v2: &Authorization, version: u32, expires_at_unix: u64) -> Authorization {
    let mut temporary = v2.clone();
    temporary.version = version;
    temporary.allowed_agent_models = vec![thala_testkit::builders::builder_model(), model_a()];
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix,
        restore: AuthorizationRestoreKind::Version(2),
    });
    temporary
}

/// 夾具起點：內建 Ready 先取代；v2 只有 A；以正式入口寫入 v3（現在加一小時）加入 B。
fn base(
    with_policy: bool,
    with_v3: bool,
) -> (Env, thala_domain::ids::StageId, thala_git::cli::GitCli) {
    let (runtime, mut config, connection, fixture_job) =
        common::worktree_cleanup::ready_builder_fixture();
    config.worktree_capacity = 8;
    thala_store::write::supersede_ready_job(&connection, &fixture_job.r#ref, now()).unwrap();
    let claim = fixture_job.claim.clone();
    let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    let mut v2 = facts.authorization.clone();
    v2.version = 2;
    v2.allowed_agent_models = vec![model_a()];
    v2.max_concurrent_jobs_global = 8;
    v2.max_concurrent_jobs_per_subscription = 8;
    v2.same_uid_opt_in = true;
    v2.cancel_running_on_tighten = true;
    v2.expiry = None;
    thala_store::write::insert_authorization(&connection, &claim, &v2).unwrap();
    if with_v3 {
        let v3 = temporary_revision(&v2, 3, now() + 3600);
        thala_store::write::insert_authorization(&connection, &claim, &v3).unwrap();
    }
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let mut env = Env {
        runtime,
        config,
        connection,
        claim,
        v2,
        job: None,
    };
    if with_policy {
        activate_policy(&mut env);
    }
    (env, fixture_job.stage.clone(), git)
}

fn setup(state: State, with_policy: bool) -> Env {
    let (mut env, stage, mut git) = base(with_policy, true);
    if state == State::NotReserved {
        persist(&env.connection, LoginState::LoggedIn, LoginState::LoggedIn);
        return env;
    }
    // codex 已登入、claude 未登入：Core 派出 B。
    persist(&env.connection, LoginState::LoggedIn, LoginState::LoggedOut);
    let dispatched = Rc::new(Cell::new(false));
    let observed = dispatched.clone();
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &env.connection,
        &env.config,
        &mut git,
        &env.claim,
        now(),
        move |_, _| observed.set(true),
    )
    .unwrap();
    persist(&env.connection, LoginState::LoggedIn, LoginState::LoggedIn);
    let job = thala_store::facts::load_jobs(&env.connection, &env.claim)
        .unwrap()
        .into_iter()
        .find(|job| job.current && job.stage == stage)
        .expect("Core 派出 B");
    assert_eq!(job.agent_model.model, "gpt-6-luna");
    if state != State::Reserved {
        assert!(thala_store::write::begin_launch(
            &env.connection,
            &job.r#ref,
            JobIsolation::SameUidOptIn
        )
        .unwrap());
    }
    if state == State::Running {
        thala_store::write::launch_job(
            &env.connection,
            &job.r#ref,
            &RuntimeEnvelope {
                runtime_instance_id: "recovery-runtime".into(),
                pid: 1,
                process_start_time: 1,
                process_group_id: 1,
                nonce: "recovery-nonce".into(),
            },
            now(),
        )
        .unwrap();
    }
    env.job = Some(job.r#ref);
    env
}

#[test]
fn restore_crash_keeps_each_attempt_state() {
    for state in STATES {
        for with_policy in [false, true] {
            let label = format!("{state:?} policy={with_policy}");
            let mut env = setup(state, with_policy);
            env.write_due_revision();
            let before = env.dump(&DATA_TABLES);
            let before_jobs = env.dump(&JOB_TABLES);
            env.crash("core_authorization_restore_before_commit");
            assert_eq!(
                env.dump(&DATA_TABLES),
                before,
                "{label}：提交前中止必須完全回滾"
            );

            env.crash("core_authorization_restore_after_commit");
            let (version, mut restored) = env.latest();
            assert_eq!(version, 5, "{label}");
            restored.version = env.v2.version;
            assert_eq!(restored, env.v2, "{label}：還原回 v2 的內容");
            assert_eq!(env.events("authorization_restored"), 1, "{label}");
            assert_eq!(env.dump(&JOB_TABLES), before_jobs, "{label}：job 三表不變");

            env.restart();
            assert_eq!(
                env.count("SELECT count(*) FROM job_cancel_requests"),
                0,
                "{label}"
            );
            match state {
                State::NotReserved | State::Reserved => {
                    assert_eq!(env.current_models(), vec!["claude-haiku-5-5"], "{label}");
                    let expected = i64::from(state == State::Reserved && with_policy);
                    assert_eq!(env.events("reselected"), expected, "{label}");
                }
                State::LaunchPending | State::Running => {
                    assert_eq!(
                        env.dump(&JOB_TABLES),
                        before_jobs,
                        "{label}：沿用啟動中的 job"
                    );
                }
            }
            let settled = env.dump(&DATA_TABLES);
            env.restart();
            assert_eq!(env.dump(&DATA_TABLES), settled, "{label}：再重啟資料不變");

            if state == State::Running {
                let (version, mut same) = env.latest();
                same.version = version + 1;
                thala_store::write::insert_authorization(&env.connection, &env.claim, &same)
                    .unwrap();
                env.restart();
                assert_eq!(
                    env.count("SELECT count(*) FROM job_cancel_requests"),
                    1,
                    "{label}：明確修訂取消模型不在名單內的執行中 job"
                );
            }
        }
    }
}

#[test]
fn owner_revision_after_restore_crash_is_kept() {
    let mut env = setup(State::NotReserved, false);
    env.write_due_revision();
    let before = env.dump(&DATA_TABLES);
    env.crash("core_authorization_restore_before_commit");
    assert_eq!(env.dump(&DATA_TABLES), before);
    let (version, mut owner) = env.latest();
    owner.version = version + 1;
    owner.expiry = None;
    owner.max_concurrent_jobs_global = 7;
    thala_store::write::insert_authorization(&env.connection, &env.claim, &owner).unwrap();
    for round in 0..2 {
        env.restart();
        let (latest, content) = env.latest();
        assert_eq!(latest, owner.version, "第 {round} 次重啟");
        assert_eq!(content, owner, "第 {round} 次重啟：owner 的內容保留");
        assert_eq!(
            env.events("authorization_restore_skipped"),
            1,
            "第 {round} 次重啟"
        );
        assert_eq!(env.events("authorization_restored"), 0, "第 {round} 次重啟");
    }
}

#[test]
fn cli_revision_expires_and_history_shows_the_restore() {
    let (env, _, _) = base(false, false);
    persist(&env.connection, LoginState::LoggedIn, LoginState::LoggedIn);
    let run_thala = |args: &[&str]| {
        let marker = tempfile::tempdir().unwrap();
        let config_path = marker.path().join("daemon.json");
        std::fs::write(&config_path, serde_json::to_vec(&env.config).unwrap()).unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_thala"))
            .arg("--config")
            .arg(&config_path)
            .args(args)
            .env_clear()
            .env("HOME", &env.config.paths.credential_source_home)
            .env("THALA_RUN_DIR", marker.path())
            .output()
            .unwrap()
    };
    let expires = now() + 10;
    assert_eq!(env.latest().0, 2);
    let temporary = temporary_revision(&env.v2, 3, expires);
    let file = tempfile::tempdir().unwrap();
    let path = file.path().join("authorization.json");
    std::fs::write(&path, serde_json::to_vec(&temporary).unwrap()).unwrap();
    let output = run_thala(&[
        "submit",
        "--revise-authorization",
        env.claim.as_ref(),
        "--file",
        path.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(env.latest().0, 3);

    let mut core = common::core_loop::spawn_core(&env.runtime, &env.config, INSTANCE).unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    while env.latest().0 < 4 {
        assert!(
            Instant::now() < deadline,
            "等待還原逾時：{}",
            core.stderr_diagnostics()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());

    let output = run_thala(&["scheduling", "history"]);
    assert!(output.status.success());
    let history: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let restored: Vec<&serde_json::Value> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "authorization_restored")
        .collect();
    assert_eq!(restored.len(), 1, "{history}");
    assert_eq!(
        restored[0]["detail"],
        serde_json::json!({"expired_version": 3, "restored_from": 2})
    );
    assert!(restored[0]["recorded_unix"].as_u64().unwrap() >= expires);
}
