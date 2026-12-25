//! M6 b0authexpd：授權自動還原不得取代啟動中的 job；到期而未還原時不啟動。
//! A 是 claude 的 claude-haiku-5-5（原授權 v2），B 是 codex 的 gpt-6-luna（暫時授權 v3 加入）。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::authorization::{
    AgentModel, AuthorizationExpiryRecord, AuthorizationRestoreKind,
};
use thala_domain::ids::NonEmptyString;
use thala_domain::job::{Job, JobIsolation, JobRef, RuntimeEnvelope};
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::SnapshotBody;
use thala_store::connection::StoreConnectionReceipt;
use thala_testkit::builders::write_expiring_authorization_fixture;

const RUNTIME_INSTANCE: &str = "ri-wp12b-cleanup";
const TABLES: [&str; 4] = [
    "jobs",
    "budget_ledger",
    "subscription_reservations",
    "scheduling_events",
];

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

fn discovery(harness: HarnessKind, model: &str, login: LoginState) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake".into()),
        available_models: vec![model.into()],
        login,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        // 不可晚於現在，否則 launch_ready_jobs 會當成過期而略過。
        observed_unix: now(),
        login_failure_valid_until_unix: None,
    }
}

fn discoveries(codex: LoginState, claude: LoginState) -> Vec<DiscoveryRecord> {
    vec![
        discovery(HarnessKind::Codex, "gpt-6-luna", codex),
        discovery(HarnessKind::Claude, "claude-haiku-5-5", claude),
    ]
}

fn persist(connection: &StoreConnectionReceipt, codex: LoginState, claude: LoginState) {
    let discovered = discoveries(codex, claude);
    let available = vec![
        AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        },
        model_a(),
    ];
    thala_store::write::persist_discovery_batch(
        connection,
        &SnapshotBody::AgentCapability {
            available,
            discovered,
        },
        None,
        now(),
    )
    .unwrap();
}

struct Env {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: StoreConnectionReceipt,
    git: thala_git::cli::GitCli,
    claim: thala_domain::ids::ClaimId,
    stage: thala_domain::ids::StageId,
    expires: u64,
}

impl Env {
    /// 一輪 Core 處理；hook 被呼叫時回報。
    fn tick(&mut self) -> bool {
        let called = Rc::new(Cell::new(false));
        let observed = called.clone();
        thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
            &self.connection,
            &self.config,
            &mut self.git,
            &self.claim,
            now(),
            move |_, _| observed.set(true),
        )
        .unwrap();
        called.get()
    }

    fn stage_jobs(&self) -> Vec<Job> {
        thala_store::facts::load_jobs(&self.connection, &self.claim)
            .unwrap()
            .into_iter()
            .filter(|job| job.stage == self.stage)
            .collect()
    }

    fn current(&self) -> Vec<Job> {
        self.stage_jobs()
            .into_iter()
            .filter(|job| job.current)
            .collect()
    }

    fn restore(&self) {
        thala_store::write::restore_expired_authorization(
            &self.connection,
            &self.claim,
            3,
            self.expires,
        )
        .unwrap();
    }

    fn begin_launch(&self, job: &JobRef) {
        assert!(thala_store::write::begin_launch(
            &self.connection,
            job,
            JobIsolation::SameUidOptIn
        )
        .unwrap());
    }

    fn launch(&self, job: &JobRef) {
        thala_store::write::launch_job(
            &self.connection,
            job,
            &RuntimeEnvelope {
                runtime_instance_id: "launching-runtime".into(),
                pid: 1,
                process_start_time: 1,
                process_group_id: 1,
                nonce: "launching-nonce".into(),
            },
            now(),
        )
        .unwrap();
    }

    fn dump(&self) -> Vec<(&'static str, Vec<Vec<String>>)> {
        TABLES
            .iter()
            .map(|table| {
                let mut statement = self
                    .connection
                    .prepare(&format!("SELECT * FROM {table}"))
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
                (*table, rows)
            })
            .collect()
    }

    fn count(&self, sql: &str) -> i64 {
        self.connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }
}

/// 夾具起點：內建 Ready 列先取代；v2 只有 A，v3 暫時加入 B（到期還原 v2）；
/// codex 已登入、claude 未登入，讓 Core 派出 B；再讓兩者都已登入。
fn setup(with_policy: bool, restored_same_uid: bool, expires_in: i64) -> (Env, Job) {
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
    v2.same_uid_opt_in = restored_same_uid;
    v2.expiry = None;
    thala_store::write::insert_authorization(&connection, &claim, &v2).unwrap();
    let expires = u64::try_from(i64::try_from(now()).unwrap() + expires_in).unwrap();
    let mut v3 = v2.clone();
    v3.version = 3;
    v3.same_uid_opt_in = true;
    v3.allowed_agent_models = vec![thala_testkit::builders::builder_model(), model_a()];
    v3.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: expires,
        restore: AuthorizationRestoreKind::Version(2),
    });
    write_expiring_authorization_fixture(&connection, &claim, &v3).unwrap();
    if with_policy {
        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        thala_store::write::record_scheduling_policy_version(&connection, &policy, now()).unwrap();
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Stable,
            None,
            &NonEmptyString::new("測試").unwrap(),
            now(),
        )
        .unwrap();
    }
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let mut env = Env {
        runtime,
        config,
        connection,
        git,
        claim,
        stage: fixture_job.stage.clone(),
        expires,
    };
    persist(&env.connection, LoginState::LoggedIn, LoginState::LoggedOut);
    env.tick();
    persist(&env.connection, LoginState::LoggedIn, LoginState::LoggedIn);
    let current = env.current();
    assert_eq!(current.len(), 1, "{:#?}", env.stage_jobs());
    assert_eq!(current[0].agent_model.model, "gpt-6-luna");
    let job = current[0].clone();
    (env, job)
}

const CASES: [(bool, bool); 4] = [(false, true), (false, false), (true, true), (true, false)];

#[test]
fn launching_job_survives_automatic_restore() {
    for (with_policy, restored_same_uid) in CASES {
        let label = format!("policy={with_policy} same_uid={restored_same_uid}");
        let (mut env, job) = setup(with_policy, restored_same_uid, 3600);
        env.begin_launch(&job.r#ref);
        env.restore();
        let before = env.dump();
        for _ in 0..2 {
            assert!(!env.tick(), "{label}：不得取代或重選");
        }
        assert_eq!(env.dump(), before, "{label}");
        env.launch(&job.r#ref);
        assert!(!env.tick(), "{label}");
        let current = env.current();
        assert_eq!(current.len(), 1, "{label}");
        assert_eq!(current[0].r#ref, job.r#ref, "{label}");
        assert_eq!(current[0].agent_model, job.agent_model, "{label}");
        assert_eq!(
            env.count("SELECT COUNT(*) FROM job_cancel_requests"),
            0,
            "{label}"
        );
    }
}

#[test]
fn launching_job_is_still_superseded_when_the_binding_really_changes() {
    for with_policy in [false, true] {
        // owner 還原後以相同內容寫入新版本。
        let (mut env, job) = setup(with_policy, true, 3600);
        env.begin_launch(&job.r#ref);
        env.restore();
        let facts = thala_store::facts::load_claim_facts(&env.connection, &env.claim).unwrap();
        let mut same = facts.latest_authorization.clone().unwrap();
        same.version = 5;
        same.expiry = None;
        thala_store::write::insert_authorization(&env.connection, &env.claim, &same).unwrap();
        assert!(env.tick(), "policy={with_policy}：舊 job 應被取代");
        assert_no_second_job(&env, &job, with_policy);

        // 還原後 B 登入失效。
        let (mut env, job) = setup(with_policy, true, 3600);
        env.begin_launch(&job.r#ref);
        env.restore();
        persist(&env.connection, LoginState::LoggedOut, LoginState::LoggedIn);
        assert!(env.tick(), "policy={with_policy}：登入失效應取代");
        assert_no_second_job(&env, &job, with_policy);
    }
}

fn assert_no_second_job(env: &Env, old: &Job, with_policy: bool) {
    let jobs = env.stage_jobs();
    assert!(
        jobs.iter()
            .all(|job| job.r#ref.attempt <= old.r#ref.attempt),
        "policy={with_policy}：不得派出第二個 job：{jobs:#?}"
    );
    assert!(env.current().is_empty(), "policy={with_policy}");
    let old = jobs.iter().find(|job| job.r#ref == old.r#ref).unwrap();
    assert!(!old.current, "policy={with_policy}");
}

#[test]
fn reserved_not_launched_job_is_replaced_by_the_restored_authorization() {
    for with_policy in [false, true] {
        for via_pending in [false, true] {
            let label = format!("policy={with_policy} via_pending={via_pending}");
            let (mut env, job) = setup(with_policy, true, 3600);
            if via_pending {
                env.begin_launch(&job.r#ref);
            }
            env.restore();
            if via_pending {
                thala_store::write::clear_launch_pending(&env.connection, &job.r#ref).unwrap();
            }
            env.tick();
            env.tick();
            let current = env.current();
            assert_eq!(current.len(), 1, "{label}：{:#?}", env.stage_jobs());
            assert_ne!(current[0].r#ref, job.r#ref, "{label}");
            assert_eq!(current[0].agent_model, model_a(), "{label}");
            let revised: i64 = env.count(
                "SELECT COUNT(*) FROM scheduling_events WHERE kind = 'reselected' \
                 AND json_extract(detail_json, '$.cause') = 'authorization_revised'",
            );
            assert_eq!(revised, i64::from(with_policy), "{label}");
            let settled = env.dump();
            env.tick();
            assert_eq!(env.dump(), settled, "{label}：再跑一輪資料不變");
        }
    }
}

#[test]
fn expired_unrestored_authorization_does_not_launch() {
    for with_policy in [false, true] {
        let (env, job) = setup(with_policy, true, 0);
        let skeleton = |env: &Env| -> BTreeMap<String, Vec<String>> {
            let paths = &env.config.paths;
            [
                &paths.runtime_root,
                &paths.job_home_root,
                &paths.worktree_root,
                &paths.isolation_root,
            ]
            .into_iter()
            .map(|root| (root.clone(), list_tree(std::path::Path::new(root))))
            .collect()
        };
        let dirs = skeleton(&env);
        let tables = env.dump();
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        let discovered: BTreeMap<_, _> = discoveries(LoginState::LoggedIn, LoginState::LoggedIn)
            .into_iter()
            .map(|record| (record.harness, record))
            .collect();
        thala_daemon::launch::launch_ready_jobs(
            &env.config,
            &env.connection,
            RUNTIME_INSTANCE,
            Some(JobIsolation::SameUidOptIn),
            &discovered,
            &mut doctor,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .unwrap();
        assert!(wrappers.is_empty(), "policy={with_policy}");
        assert_eq!(env.dump(), tables, "policy={with_policy}");
        assert_eq!(skeleton(&env), dirs, "policy={with_policy}");
        let refusals =
            thala_store::facts::load_launch_refusals(&env.connection, &env.claim).unwrap();
        assert_eq!(
            refusals,
            vec![(
                job.r#ref.clone(),
                vec![thala_domain::job::LaunchRefusal::AuthorizationDoesNotApply]
            )],
            "policy={with_policy}"
        );
        let _ = &env.runtime;
    }
}

fn list_tree(root: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            out.push(path.strip_prefix(root).unwrap().display().to_string());
            if path.is_dir() {
                walk(&path, root, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}
