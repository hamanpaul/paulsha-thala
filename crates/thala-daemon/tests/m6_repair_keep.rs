//! 退回後的修復沿用原模型（goal (5)、驗收 g）：真正的 thala-core 在單元 gate 失敗後，
//! 第二個 build attempt 仍用產生 candidate 的模型；該模型的 provider 冷卻時等待，不改派。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::evidence::EvidenceVerdict;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, ClaimId, CommitId, JobId, NonEmptyString, Seq,
};
use thala_domain::job::{Job, JobRef, RuntimeInstanceSource};
use thala_domain::next_step::ProduceReason;
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::trial::{ProviderKind, ProviderThrottleRecord};
use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

const RUNTIME_INSTANCE: &str = "ri-m6-repair-keep";
const CLAIM: &str = "claim-m6-repair-keep";

struct Fixture {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    claim: ClaimId,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time after epoch")
        .as_secs()
}

fn wait_until<T>(what: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "等待逾時：{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn discovery(harness: HarnessKind, model: &str, version: &str, observed: u64) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        unavailable_reason: None,
        cli_present: true,
        version: Some(version.into()),
        available_models: vec![model.into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: observed,
        login_failure_valid_until_unix: None,
    }
}

/// 原模型（codex 的 builder_model）產生的 candidate 在單元 gate 失敗；另一個模型 claude-haiku-5-5
/// 排在授權前面。
fn fixture(policy: bool) -> Fixture {
    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    config.worktree_capacity = 8;
    let git = |arguments: &[&str]| {
        let output = Command::new("git")
            .args(arguments)
            .current_dir(&runtime.repo_dir)
            .output()
            .expect("Git is available to prepare the fixture");
        assert!(
            output.status.success(),
            "git {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("Git output is UTF-8")
            .trim()
            .to_owned()
    };
    git(&["config", "user.name", "repair keep fixture"]);
    git(&["config", "user.email", "repair-keep@example.invalid"]);
    let base = CommitId::from(git(&["rev-parse", "HEAD"]));
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]);
    git(&["checkout", "-b", "repair-keep-candidate"]);
    std::fs::write(runtime.repo_dir.join("candidate.txt"), "candidate\n").expect("write file");
    git(&["add", "--all"]);
    git(&["commit", "--quiet", "-m", "candidate"]);
    let commit = CommitId::from(git(&["rev-parse", "HEAD"]));
    git(&["checkout", &branch]);
    let claim = ClaimId::from(CLAIM);
    let identity = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .expect("open repo")
        .candidate_identity_of(&claim, &commit, &base)
        .expect("candidate identity from the real commit");
    let mut facts = ClaimFactsBuilder::new(CLAIM)
        .accepted_candidate_identity(identity)
        .build();
    // 單元 gate 的 evidence 失敗。
    for evidence in facts
        .evidence
        .iter_mut()
        .filter(|e| e.criteria.contains(&AcceptanceCriterionId::from("AC-1")))
    {
        evidence.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
    }
    let original = builder_model();
    assert_eq!(original.harness, "codex");
    let other = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    facts.authorization.allowed_agent_models = vec![other.clone(), original.clone()];
    facts.authorization.independence = IndependenceRequirement::None;
    facts.authorization.retry_limit = 9;
    facts.authorization.same_uid_opt_in = true;
    facts.merge_queue.current_tip = base.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = base.clone());
    let observed = unix_now().saturating_sub(60);
    let capability_seq = facts.observed_seq.0.saturating_add(1);
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(capability_seq),
            SnapshotBody::AgentCapability {
                available: vec![other.clone(), original.clone()],
                discovered: vec![
                    discovery(HarnessKind::Codex, &original.model, "fake-codex", observed),
                    discovery(HarnessKind::Claude, &other.model, "fake-claude", observed),
                ],
            },
        )
        .expect("two-harness capability snapshot"),
    );
    let connection = common::launch::open_test_store(&runtime).expect("open store");
    write_claim_facts_fixture(&connection, &facts).expect("write facts");
    thala_store::write::insert_budget(
        &connection,
        &Budget::new(
            BudgetId::from("budget-m6-repair-keep"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.clone()),
            Units(100),
        )
        .expect("budget"),
    )
    .expect("insert budget");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        RUNTIME_INSTANCE,
        1_800_000_000,
    )
    .expect("record runtime instance");
    if policy {
        let record = SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json"))
            .expect("parse scheduling policy");
        thala_store::write::record_scheduling_policy_version(&connection, &record, observed)
            .expect("record policy version");
        thala_store::write::activate_scheduling_policy(
            &connection,
            &record.revision,
            ProfileNameKind::Balanced,
            None,
            &NonEmptyString::new("測試").unwrap(),
            observed,
        )
        .expect("activate policy");
    }
    Fixture {
        runtime,
        config,
        connection,
        claim,
    }
}

fn build_jobs(f: &Fixture) -> Vec<Job> {
    thala_store::facts::load_jobs(&f.connection, &f.claim)
        .expect("load jobs")
        .into_iter()
        .filter(|job| job.stage.as_ref() == "build")
        .collect()
}

/// 刪除 core-tick.json 後等它重新出現：Core 又完成一個 tick（輪詢，不用固定 sleep）。
fn wait_ticks(f: &Fixture, count: usize) {
    let tick_file = std::path::Path::new(&f.config.paths.state_dir).join("core-tick.json");
    for _ in 0..count {
        let _ = std::fs::remove_file(&tick_file);
        wait_until("下一個 tick", Duration::from_secs(15), || {
            tick_file.is_file().then_some(())
        });
    }
}

fn throttle(f: &Fixture, retry_after_secs: u32) -> u64 {
    let observed = unix_now();
    thala_store::write::record_provider_throttle(
        &f.connection,
        &ProviderThrottleRecord {
            id: String::new(),
            provider: ProviderKind::OpenAi,
            observed_unix: observed,
            retry_after_secs: Some(retry_after_secs),
            job: None,
        },
    )
    .expect("record provider throttle");
    observed
}

fn assert_repair_job_keeps_original_model(f: &Fixture, job: &Job) {
    assert_eq!(job.agent_model, builder_model());
    let trace = thala_store::facts::load_job_selection_trace(&f.connection, &job.r#ref)
        .expect("load selection trace")
        .expect("selection trace is committed with the job");
    assert_eq!(
        trace.reason,
        Some(ProduceReason::SemanticRepair {
            failed_attempt: JobRef {
                job: JobId::from("job-build-1"),
                attempt: 1,
            }
        })
    );
}

fn repair_keeps_the_original_model(policy: bool) {
    let f = fixture(policy);
    let mut core = common::core_loop::spawn_core(&f.runtime, &f.config, RUNTIME_INSTANCE)
        .expect("spawn real Core");
    core.wait_for_runtime_identity().expect("Core identity");
    let job = wait_until("attempt 2 出現", Duration::from_secs(30), || {
        build_jobs(&f)
            .into_iter()
            .find(|job| job.r#ref.attempt == 2)
    });
    assert_repair_job_keeps_original_model(&f, &job);
    wait_ticks(&f, 3);
    assert_eq!(build_jobs(&f).len(), 2, "{:#?}", build_jobs(&f));
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

fn cooling_waits_without_blocking(policy: bool) {
    let f = fixture(policy);
    throttle(&f, 3_600);
    let mut core = common::core_loop::spawn_core(&f.runtime, &f.config, RUNTIME_INSTANCE)
        .expect("spawn real Core");
    core.wait_for_runtime_identity().expect("Core identity");
    wait_ticks(&f, 3);
    assert_eq!(
        build_jobs(&f).len(),
        1,
        "冷卻中不得派 job：{:#?}",
        build_jobs(&f)
    );
    let view = wait_until("畫面", Duration::from_secs(15), || {
        thala_store::facts::load_derived_view(&f.connection, &f.claim).expect("load view")
    });
    assert!(
        view.questions.is_empty()
            && view
                .rendered
                .actions
                .iter()
                .all(|action| !action.contains("目前受阻")),
        "冷卻的原模型要等待，不得受阻或詢問：{:?}",
        view.rendered.actions
    );
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

fn short_cooling_dispatches_the_original_model_after_the_deadline(policy: bool) {
    let f = fixture(policy);
    let observed = throttle(&f, 3);
    let mut core = common::core_loop::spawn_core(&f.runtime, &f.config, RUNTIME_INSTANCE)
        .expect("spawn real Core");
    core.wait_for_runtime_identity().expect("Core identity");
    wait_ticks(&f, 1);
    if unix_now() < observed + 3 {
        assert_eq!(build_jobs(&f).len(), 1, "期限前不得派 job");
    }
    let job = wait_until(
        "冷卻期限後派出 attempt 2",
        Duration::from_secs(30),
        || {
            build_jobs(&f)
                .into_iter()
                .find(|job| job.r#ref.attempt == 2)
        },
    );
    assert!(unix_now() >= observed + 3, "job 不得早於冷卻期限出現");
    assert_repair_job_keeps_original_model(&f, &job);
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn repair_keeps_the_original_model_without_policy() {
    repair_keeps_the_original_model(false);
}

#[test]
fn repair_keeps_the_original_model_with_policy() {
    repair_keeps_the_original_model(true);
}

#[test]
fn cooling_original_model_waits_without_policy() {
    cooling_waits_without_blocking(false);
}

#[test]
fn cooling_original_model_waits_with_policy() {
    cooling_waits_without_blocking(true);
}

#[test]
fn short_cooling_dispatches_the_original_model_without_policy() {
    short_cooling_dispatches_the_original_model_after_the_deadline(false);
}

#[test]
fn short_cooling_dispatches_the_original_model_with_policy() {
    short_cooling_dispatches_the_original_model_after_the_deadline(true);
}
