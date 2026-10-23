#![cfg(feature = "test-support")]
// m3-wp7-r9-rulings（縱深防禦）：claim 或 job id 不是安全的單一路徑元件時，launch 必須在建立
// runtime 目錄、worktree、begin_launch 之前拒絕，job 維持 Ready 並寫 doctor WorktreeAddFailed。

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::TestRuntime;
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::job::{Job, JobIsolation, JobState};
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_testkit::builders::ClaimFactsBuilder;

/// 測試庫中的一個 Ready builder job。store 不驗證 id，因此測試可直接寫入不安全的 claim／job id。
struct Fixture {
    runtime: TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    job: Job,
    discovery: DiscoveryRecord,
}

fn builder_fixture(claim: &str, job_id: &str) -> Fixture {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new(claim).build();
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut facts,
        job_id,
        "reservation-wp7-r9",
        "budget-wp7-r9",
        head,
        discovery.clone(),
        1,
        None,
    )
    .unwrap();
    Fixture {
        runtime,
        config,
        connection,
        job,
        discovery,
    }
}

/// launch 會建立的 worktree 路徑，與 launch 使用同一個 domain 函式計算。
fn planned_worktree_path(fixture: &Fixture) -> String {
    let facts =
        thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim).unwrap();
    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages
                .iter()
                .find(|stage| stage.id == fixture.job.stage)
        })
        .unwrap();
    thala_domain::worktree::worktree_intent_for(
        &fixture.job.r#ref,
        stage,
        &fixture.job.claim,
        fixture.job.input.ship_candidate_input.as_ref(),
        &fixture.config.paths.worktree_root,
    )
    .path
}

/// 執行一次 `launch_ready_jobs`，回傳 doctor 條目與 wrapper spawn 次數。
/// 所有 wrapper 子行程在回傳前等待結束，測試結束時不留下行程。
fn launch_once(fixture: &Fixture) -> (Vec<DoctorEntry>, usize) {
    let process_tree = common::launch::TestProcessTree::new();
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &fixture.config,
        &fixture.connection,
        "ri-wp7-r9-rulings",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, fixture.discovery.clone())]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    let spawn_count = process_tree.spawn_count();
    for wrapper in wrappers {
        common::wait_for_child(wrapper, Duration::from_secs(30)).unwrap();
    }
    (doctor_entries, spawn_count)
}

fn assert_unsafe_id_refused_before_worktree(claim: &str, job_id: &str) {
    let fixture = builder_fixture(claim, job_id);
    let planned = planned_worktree_path(&fixture);
    let git = thala_git::cli::GitCli::open(fixture.runtime.repo_dir.clone()).unwrap();
    let registered_before = git.worktree_list().unwrap().len();

    let (doctor_entries, spawn_count) = launch_once(&fixture);

    assert_eq!(spawn_count, 0, "unsafe id must not spawn a wrapper");
    let refusal = doctor_entries
        .iter()
        .find(|entry| {
            entry.kind == DoctorKind::WorktreeAddFailed
                && entry.claim.as_ref() == Some(&fixture.job.claim)
                && entry.job.as_ref() == Some(&fixture.job.r#ref)
        })
        .unwrap_or_else(|| panic!("doctor entries: {doctor_entries:?}"));
    assert!(
        refusal.detail.contains("unsafe"),
        "doctor detail must name the unsafe id: {}",
        refusal.detail
    );
    assert!(
        !Path::new(&planned).exists(),
        "worktree path must not be created: {planned}"
    );
    assert_eq!(
        git.worktree_list().unwrap().len(),
        registered_before,
        "git must not register a worktree for an unsafe id"
    );
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    assert!(
        !runtime_dir.exists(),
        "launch preparation must not create the runtime directory"
    );
    let stored = thala_store::facts::load_jobs(&fixture.connection, &fixture.job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == fixture.job.r#ref)
        .unwrap();
    assert_eq!(stored.state, JobState::Ready);
    assert!(stored.current);
    let launch_pending: Option<i64> = fixture
        .connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        launch_pending, None,
        "begin_launch must not run for an unsafe id"
    );
}

#[test]
fn wp7_r9_claim_id_with_parent_dir_is_refused_before_worktree() {
    assert_unsafe_id_refused_before_worktree("../escape", "job-wp7-r9-parent");
}

#[cfg(unix)]
#[test]
fn wp7_r9_claim_id_with_leading_slash_is_refused_before_worktree() {
    assert_unsafe_id_refused_before_worktree("/escape-wp7-r9", "job-wp7-r9-slash");
}

#[test]
fn wp7_r9_claim_id_with_path_separator_is_refused_before_worktree() {
    assert_unsafe_id_refused_before_worktree("team/escape-wp7-r9", "job-wp7-r9-separator");
}

#[test]
fn wp7_r9_claim_id_with_leading_dot_is_refused_before_worktree() {
    assert_unsafe_id_refused_before_worktree(".hidden-wp7-r9", "job-wp7-r9-dot");
}

#[test]
fn wp7_r9_job_id_with_parent_dir_is_refused_before_worktree() {
    assert_unsafe_id_refused_before_worktree("claim-wp7-r9-job", "../escape-job");
}

#[test]
fn wp7_r9_safe_claim_and_job_ids_still_launch_with_worktree() {
    let fixture = builder_fixture("claim-wp7-r9-safe", "job-wp7-r9-safe");
    let planned = planned_worktree_path(&fixture);
    let git = thala_git::cli::GitCli::open(fixture.runtime.repo_dir.clone()).unwrap();
    let registered_before = git.worktree_list().unwrap().len();

    let (doctor_entries, spawn_count) = launch_once(&fixture);

    assert!(
        !doctor_entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed),
        "safe ids must not be refused: {doctor_entries:?}"
    );
    assert_eq!(spawn_count, 1, "safe ids must still launch");
    assert!(
        Path::new(&planned).is_dir(),
        "safe worktree path is created: {planned}"
    );
    assert_eq!(git.worktree_list().unwrap().len(), registered_before + 1);
}
