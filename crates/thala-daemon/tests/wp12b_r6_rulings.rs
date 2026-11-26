#![cfg(feature = "test-support")]
// m3-wp12b-r6-rulings，WP7 後續修正（(a) 與 (b)；(d) 的 fixture 時戳改在各測試檔）。
// (a) 以 CurrentCandidate 為輸入的 job，worktree 以 candidate 自己的 commit 建立（--detach <commit>），
//     驗證比對該 commit。candidate 的 live ref 在 store 或 Git 中無法解析時，job 維持 Ready，寫 doctor
//     WorktreeAddFailed（detail 寫明 candidate ref 無法解析），不 spawn。
// (b) daemon 的 rediscovery 對所有 launched job（含已由 Core 收取者）且尚無退出列者，於 process tree
//     確認退出後寫 tree_exited 退出列，且只寫一次。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::CandidateRefRecord;
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    BudgetId, CandidateId, CommitId, JobId, LedgerEntryId, OperationId, ReservationId, Seq, TreeId,
};
use thala_domain::job::{InputManifest, Job, JobIsolation, JobRef, JobState};
use thala_domain::persona::Persona;
use thala_domain::ports::GitHistoryPort;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_git::cli::GitCli;
use thala_testkit::builders::ClaimFactsBuilder;

/// 測試用 discovery 快照：盤點時戳取「現在減 60 秒」（m3-wp12b-r6-rulings (d)）。
fn discovery_observed_a_minute_back() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .saturating_sub(60)
}

fn git_stdout(git: &GitCli, args: &[&str]) -> String {
    let output = git
        .run_with_timeout(args.iter().copied(), Duration::from_secs(60))
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn job_state(connection: &thala_store::connection::Connection, job: &Job) -> JobState {
    thala_store::facts::load_jobs(connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .expect("the job row exists")
        .state
}

/// Stops the wrappers a launch started. A wrapper that already exited is only reaped.
struct RunningWrappers(Vec<Child>);

impl Drop for RunningWrappers {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 一個以 candidate 為輸入的 Ready reviewer job（stage `review`）。candidate 是 accepted build 的產物，
/// 其 commit 是 repo tip 的子 commit（同一 tree、不同 commit），使 worktree HEAD 能區分 candidate 與 tip。
struct CandidateFixture {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    job: Job,
    discovery: DiscoveryRecord,
    worktree: PathBuf,
    candidate_commit: CommitId,
    tip: CommitId,
}

/// `store_ref`：candidate 的 live ref 是否登記在 store；`git_ref`：Git 中是否真的存在該 ref。
fn candidate_reviewer_fixture(store_ref: bool, git_ref: bool) -> CandidateFixture {
    candidate_reviewer_fixture_with(store_ref, git_ref, false)
}

/// `recycled`：candidate 的 ref 記錄是否已標記 `recycled_by`（已回收，不再是 live ref）。
fn candidate_reviewer_fixture_with(
    store_ref: bool,
    git_ref: bool,
    recycled: bool,
) -> CandidateFixture {
    // The worktree add-failure counter is process-wide and keyed by `job@attempt`, so each fixture
    // needs its own job id; otherwise failures recorded by one test leak into another.
    static FIXTURE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let review_job = format!(
        "job-wp12b-r6-review-{}",
        FIXTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip_text = git
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap()
        .to_string();
    let tree_text = git_stdout(&git, &["rev-parse", &format!("{tip_text}^{{tree}}")]);
    let candidate_text = git_stdout(
        &git,
        &[
            "commit-tree",
            &tree_text,
            "-p",
            &tip_text,
            "-m",
            "m3-wp12b-r6 candidate",
        ],
    );
    let tip = CommitId::from(tip_text.as_str());
    let candidate_commit = CommitId::from(candidate_text.as_str());

    let mut facts = ClaimFactsBuilder::new("claim-wp12b-r6-a")
        .with_same_uid_opt_in(true)
        .accepted_candidate(&tree_text, &tip_text)
        .build();
    let candidate: CandidateId = facts.candidates[0].id.clone();
    let ref_name = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate);
    if git_ref {
        assert!(git
            .update_ref_cas(&ref_name, &candidate_commit, None)
            .unwrap());
    }
    if store_ref {
        let operation = OperationId::from("op-wp12b-r6-create-candidate-ref");
        facts.git_operations.push(GitOperation {
            id: operation.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(candidate_commit.clone()),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from(tree_text.as_str()))),
            ship_candidate: None,
            candidate: Some(candidate.clone()),
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0 + 20),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(facts.observed_seq.0 + 21),
            }),
        });
        if recycled {
            facts.git_operations.push(GitOperation {
                id: OperationId::from("op-wp12b-r6-recycle-candidate-ref"),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::RecycleCandidateRef,
                expected_source: Some(candidate_commit.clone()),
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: Some(candidate.clone()),
                child_candidate: None,
                requested_seq: Seq(facts.observed_seq.0 + 30),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: Seq(facts.observed_seq.0 + 31),
                }),
            });
        }
        facts.candidate_refs.push(CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: candidate.clone(),
            ref_name,
            created_by: operation,
            recycled_by: None,
            retain_until_unix: None,
        });
    }

    let review = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "review")
        .cloned()
        .unwrap();
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .cloned()
        .unwrap();
    let skill_list = match facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .map(|s| &s.body)
    {
        Some(SnapshotBody::SkillList(list)) => list.clone(),
        _ => panic!("the fixture carries a skill list"),
    };
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: discovery_observed_a_minute_back(),
        login_failure_valid_until_unix: None,
    };
    facts.merge_queue.current_tip = tip.clone();
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            facts.observed_seq,
            SnapshotBody::AgentCapability {
                available: vec![model.clone()],
                discovered: vec![discovery.clone()],
            },
        )
        .unwrap(),
    );
    let job = Job {
        r#ref: JobRef {
            job: JobId::from(review_job.as_str()),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: review.id.clone(),
        persona: Persona::Reviewer,
        agent_model: model,
        shell: common::platform_shell(),
        stage_contract_digest: review.contract_digest(),
        input: InputManifest {
            skill_list_digest: skill_list.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(candidate),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-wp12b-r6-review"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = Budget::new(
        BudgetId::from("budget-wp12b-r6-review"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("ledger-wp12b-r6-review-estimate"),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from("ledger-wp12b-r6-review-reserve"),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    facts.jobs.push(job.clone());
    let connection = common::launch::open_test_store(&runtime).unwrap();
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    if recycled {
        // The store only accepts a recycle after the claim closes, which this launch fixture never does.
        // Mark the ref recycled directly: the launch path only reads the column.
        for record in &facts.candidate_refs {
            connection
                .execute(
                    "UPDATE candidate_refs SET recycled_by = ?1 WHERE ref_name = ?2",
                    rusqlite::params![
                        "op-wp12b-r6-recycle-candidate-ref",
                        record.ref_name.as_str()
                    ],
                )
                .unwrap();
        }
    }

    let worktree = PathBuf::from(
        thala_domain::worktree::worktree_intent_for(
            &job.r#ref,
            &review,
            &job.claim,
            None,
            &config.paths.worktree_root,
        )
        .path,
    );
    CandidateFixture {
        runtime,
        config,
        connection,
        job,
        discovery,
        worktree,
        candidate_commit,
        tip,
    }
}

/// Runs one in-process launch pass for the fixture job; returns the wrapper spawns and the doctor entries.
fn launch_candidate_job(fixture: &CandidateFixture) -> (usize, Vec<DoctorEntry>) {
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = RunningWrappers(Vec::new());
    let mut doctor = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &fixture.config,
        &fixture.connection,
        "ri-wp12b-r6-a",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, fixture.discovery.clone())]),
        &mut doctor,
        &mut wrappers.0,
        &process_tree,
    )
    .unwrap();
    (process_tree.spawn_count(), doctor)
}

#[test]
fn m3_wp12b_r6_a_candidate_input_launches_at_candidate_commit() {
    let fixture = candidate_reviewer_fixture(true, true);
    let (spawns, doctor) = launch_candidate_job(&fixture);

    assert_eq!(
        spawns, 1,
        "a reviewer on a current candidate must launch; doctor: {doctor:?}"
    );
    assert!(
        !doctor
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeAddFailed),
        "{doctor:?}"
    );
    assert!(matches!(
        job_state(&fixture.connection, &fixture.job),
        JobState::Launched(_)
    ));
    let head = GitCli::open(fixture.runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&fixture.worktree)
        .unwrap();
    assert_eq!(
        head,
        Some(fixture.candidate_commit.clone()),
        "the worktree must be detached at the candidate commit, not at the tip {}",
        fixture.tip
    );
}

#[test]
fn m3_wp12b_r6_a_candidate_without_live_ref_is_doctor_and_not_launched() {
    let fixture = candidate_reviewer_fixture(false, true);
    let (spawns, doctor) = launch_candidate_job(&fixture);

    assert_eq!(spawns, 0, "an unresolvable candidate ref must not launch");
    let entry = doctor
        .iter()
        .find(|entry| {
            entry.kind == DoctorKind::WorktreeAddFailed
                && entry.job.as_ref() == Some(&fixture.job.r#ref)
        })
        .unwrap_or_else(|| panic!("no WorktreeAddFailed entry: {doctor:?}"));
    assert!(
        entry.detail.contains("candidate ref 無法解析"),
        "{}",
        entry.detail
    );
    assert!(matches!(
        job_state(&fixture.connection, &fixture.job),
        JobState::Ready
    ));
    assert!(!fixture.worktree.exists(), "no worktree may be created");
}

#[test]
fn m3_wp12b_r6_a_recycled_candidate_ref_is_doctor_and_not_launched() {
    // The ref exists in Git and the store record exists, but it is recycled: it is not a live ref,
    // so the candidate must not resolve and the job must not launch.
    let fixture = candidate_reviewer_fixture_with(true, true, true);
    let (spawns, doctor) = launch_candidate_job(&fixture);

    assert_eq!(spawns, 0, "a recycled candidate ref must not launch");
    let entry = doctor
        .iter()
        .find(|entry| {
            entry.kind == DoctorKind::WorktreeAddFailed
                && entry.job.as_ref() == Some(&fixture.job.r#ref)
        })
        .unwrap_or_else(|| panic!("no WorktreeAddFailed entry: {doctor:?}"));
    assert!(
        entry.detail.contains("candidate ref 無法解析"),
        "{}",
        entry.detail
    );
    assert!(matches!(
        job_state(&fixture.connection, &fixture.job),
        JobState::Ready
    ));
    assert!(!fixture.worktree.exists(), "no worktree may be created");
}

#[test]
fn m3_wp12b_r6_a_candidate_ref_missing_in_git_is_doctor_and_not_launched() {
    let fixture = candidate_reviewer_fixture(true, false);
    let (spawns, doctor) = launch_candidate_job(&fixture);

    assert_eq!(spawns, 0, "a candidate ref absent from Git must not launch");
    let entry = doctor
        .iter()
        .find(|entry| {
            entry.kind == DoctorKind::WorktreeAddFailed
                && entry.job.as_ref() == Some(&fixture.job.r#ref)
        })
        .unwrap_or_else(|| panic!("no WorktreeAddFailed entry: {doctor:?}"));
    assert!(
        entry.detail.contains("candidate ref 無法解析") && entry.detail.contains("不存在"),
        "{}",
        entry.detail
    );
    assert!(matches!(
        job_state(&fixture.connection, &fixture.job),
        JobState::Ready
    ));
    assert!(!fixture.worktree.exists(), "no worktree may be created");
}

/// Routes this test process's `git` calls through a logging wrapper (`THALA_GIT_BIN`).
/// The script and log live in `CARGO_TARGET_TMPDIR`, so they outlive the test and concurrent tests never lose their git binary.
#[cfg(unix)]
fn route_git_calls_through_log() -> (std::path::PathBuf, Option<std::ffi::OsString>) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let script = dir.join(format!("git-call-log-{}.sh", std::process::id()));
    let log = dir.join(format!("git-calls-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\t%s\\n' \"$(pwd -P)\" \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    )
    .expect("write git call log wrapper");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make git call log wrapper executable");
    let previous = std::env::var_os("THALA_GIT_BIN");
    std::env::set_var("THALA_GIT_BIN", &script);
    (log, previous)
}

/// Number of logged `git` invocations whose working directory is `repo`.
#[cfg(unix)]
fn git_calls_in(log: &std::path::Path, repo: &std::path::Path) -> usize {
    let repo = std::fs::canonicalize(repo).expect("canonicalize fixture repository");
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| {
            line.split('\t')
                .next()
                .is_some_and(|cwd| std::path::Path::new(cwd) == repo)
        })
        .count()
}

#[cfg(unix)]
#[test]
fn m3_wp7_followup_a_parse_failures_stop_at_three_without_git() {
    let fixture = candidate_reviewer_fixture(true, false);
    let (log, previous) = route_git_calls_through_log();
    let job_doctor = |doctor: &[DoctorEntry]| {
        doctor
            .iter()
            .find(|entry| {
                entry.kind == DoctorKind::WorktreeAddFailed
                    && entry.job.as_ref() == Some(&fixture.job.r#ref)
            })
            .cloned()
            .unwrap_or_else(|| panic!("no WorktreeAddFailed entry: {doctor:?}"))
    };

    for tick in 1..=3 {
        let (spawns, doctor) = launch_candidate_job(&fixture);
        assert_eq!(
            spawns, 0,
            "tick {tick}: an unresolvable candidate must not launch"
        );
        let entry = job_doctor(&doctor);
        assert!(
            entry.detail.contains("candidate ref 無法解析"),
            "tick {tick}: {}",
            entry.detail
        );
        assert!(matches!(
            job_state(&fixture.connection, &fixture.job),
            JobState::Ready
        ));
    }
    let before = git_calls_in(&log, &fixture.runtime.repo_dir);
    assert!(
        before > 0,
        "the wrapper must observe git calls on the failing ticks"
    );

    let (spawns, doctor) = launch_candidate_job(&fixture);
    assert_eq!(spawns, 0, "the fourth tick must not launch");
    assert_eq!(
        git_calls_in(&log, &fixture.runtime.repo_dir),
        before,
        "the fourth tick must not call git"
    );
    let entry = job_doctor(&doctor);
    assert!(entry.detail.contains("停止解析與準備"), "{}", entry.detail);
    assert!(matches!(
        job_state(&fixture.connection, &fixture.job),
        JobState::Ready
    ));
    assert!(!fixture.worktree.exists(), "no worktree may be created");

    match previous {
        Some(value) => std::env::set_var("THALA_GIT_BIN", value),
        None => std::env::remove_var("THALA_GIT_BIN"),
    }
}

/// M5 v8（N-16）：依賴 candidate 的 job 可以在 Core 建立 ref 之前 dispatch。store 還沒有任何 ref 紀錄時
/// 是正常的等待：每輪照常寫 doctor、不啟動，但不累計三次上限；ref 建好之後同一個 attempt 必須能啟動。
#[test]
fn m5_v8_candidate_ref_not_yet_created_is_a_wait_not_a_preparation_failure() {
    // store 尚無任何 ref 紀錄（Core 還沒執行 CreateCandidateRef）；Git 端的 ref 在 Core 成功後才登記。
    let fixture = candidate_reviewer_fixture(false, true);

    // 超過三次上限的輪數：每輪都只是等待。
    for tick in 1..=5 {
        let (spawns, doctor) = launch_candidate_job(&fixture);
        assert_eq!(spawns, 0, "tick {tick}: no ref yet, must not launch");
        let entry = doctor
            .iter()
            .find(|entry| {
                entry.kind == DoctorKind::WorktreeAddFailed
                    && entry.job.as_ref() == Some(&fixture.job.r#ref)
            })
            .unwrap_or_else(|| panic!("tick {tick}: no WorktreeAddFailed entry: {doctor:?}"));
        assert!(
            entry.detail.contains("沒有 live ref") && !entry.detail.contains("停止解析與準備"),
            "tick {tick}: waiting must not reach the cap: {}",
            entry.detail
        );
        assert!(
            !fixture.worktree.exists(),
            "tick {tick}: no worktree may be created"
        );
    }

    // Core 建好 ref（與正式路徑相同：先寫 operation intent，再記成功結果並登記 ref）。
    let candidate = fixture.job.input.candidate_input.clone().unwrap();
    let tree = GitCli::open(fixture.runtime.repo_dir.clone())
        .unwrap()
        .tree_of(&fixture.candidate_commit)
        .unwrap();
    let operation = OperationId::from("op-m5-v8-create-candidate-ref-late");
    thala_store::write::insert_git_operation(
        &fixture.connection,
        &GitOperation {
            id: operation.clone(),
            claim: fixture.job.claim.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(fixture.candidate_commit.clone()),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: None,
            candidate: Some(candidate),
            child_candidate: None,
            requested_seq: Seq(1_000_000),
            result: None,
        },
    )
    .unwrap();
    thala_store::write::record_git_operation_result(
        &fixture.connection,
        &operation,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(1_000_001),
        },
    )
    .unwrap();
    let (spawns, doctor) = launch_candidate_job(&fixture);
    assert_eq!(
        spawns, 1,
        "the ref now exists; the same attempt must launch: {doctor:?}"
    );
    assert!(matches!(
        job_state(&fixture.connection, &fixture.job),
        JobState::Launched(_)
    ));
}

/// M5 v8（N-17）：launch gate 關閉（例如 Drain）時，launcher 不得準備任何 worktree／家目錄／skill mount
/// （以前會準備後在 begin_launch 被拒、整批搬進 isolation，每輪重來）；閘門解除後照常啟動。
#[test]
fn m5_v8_launch_gate_closed_prepares_nothing() {
    let fixture = candidate_reviewer_fixture(true, true);
    thala_daemon::gates::set_gate(&fixture.connection, "Drain", true).unwrap();
    let isolation = PathBuf::from(&fixture.config.paths.isolation_root);
    let job_home = PathBuf::from(&fixture.config.paths.job_home_root).join(format!(
        "{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let skill_mount = PathBuf::from(&fixture.config.paths.skill_mount_root).join(format!(
        "{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let abandoned = || {
        std::fs::read_dir(&isolation)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("launch-abandoned-")
                    })
                    .count()
            })
            .unwrap_or(0)
    };
    for tick in 1..=3 {
        let (spawns, _) = launch_candidate_job(&fixture);
        assert_eq!(spawns, 0, "tick {tick}: the launch gate is closed");
        assert!(
            !fixture.worktree.exists(),
            "tick {tick}: no worktree may be prepared"
        );
        assert!(
            !job_home.exists(),
            "tick {tick}: no job home may be prepared"
        );
        assert!(
            !skill_mount.exists(),
            "tick {tick}: no skill mount may be prepared"
        );
        assert_eq!(
            abandoned(),
            0,
            "tick {tick}: nothing may be moved to isolation"
        );
        assert!(matches!(
            job_state(&fixture.connection, &fixture.job),
            JobState::Ready
        ));
    }
    thala_daemon::gates::set_gate(&fixture.connection, "Drain", false).unwrap();
    let (spawns, doctor) = launch_candidate_job(&fixture);
    assert_eq!(
        spawns, 1,
        "the gate is open again; the job must launch: {doctor:?}"
    );
}

/// R105-F6：包絡 tick 在 Core、launch 在 daemon；需要 fail-closed 但 gate 還沒寫進 store 時，Core 建立的
/// 跨行程屏障檔必須讓 launcher 不準備、不啟動任何 job（與 N-17 同一位置）；屏障檔刪除後照常啟動。
#[test]
fn m5_r105_f6_envelope_fail_closed_marker_blocks_launch_across_processes() {
    let fixture = candidate_reviewer_fixture(true, true);
    let marker = thala_daemon::cli_m5::trial_envelope::envelope_fail_closed_marker(&fixture.config);
    std::fs::write(&marker, b"{}").unwrap();
    for tick in 1..=2 {
        let (spawns, _) = launch_candidate_job(&fixture);
        assert_eq!(
            spawns, 0,
            "tick {tick}: the envelope fail-closed marker is present"
        );
        assert!(
            !fixture.worktree.exists(),
            "tick {tick}: no worktree may be prepared"
        );
        assert!(matches!(
            job_state(&fixture.connection, &fixture.job),
            JobState::Ready
        ));
    }
    std::fs::remove_file(&marker).unwrap();
    let (spawns, doctor) = launch_candidate_job(&fixture);
    assert_eq!(
        spawns, 1,
        "the marker is gone; the job must launch: {doctor:?}"
    );
}

/// The process-tree exit row of one job: (reason, runtime_instance_id, observed_seq).
#[cfg(unix)]
fn exit_row(
    connection: &thala_store::connection::Connection,
    job: &JobRef,
) -> Option<(String, String, i64)> {
    use rusqlite::OptionalExtension;
    connection
        .query_row(
            "SELECT reason, runtime_instance_id, observed_seq FROM process_tree_exits
             WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .unwrap()
}

#[cfg(unix)]
fn wait_for_ready(daemon: &mut Child, runtime: &common::TestRuntime) {
    use std::{fs, path::Path, thread, time::Instant};
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // A SIGKILLed daemon leaves its ready file behind; only this child's file proves readiness.
        let ready = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        if ready.is_some_and(|ready| ready["daemon_pid"] == daemon.id()) {
            return;
        }
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!(
                "daemon exited before ready ({status}): {}",
                common::daemon::stderr_text(daemon)
            );
        }
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(10));
    }
}
/// (b) 的 fixture：一個 launched job，其 process tree 已不存在、尚無退出列，並已由 Core 收取
/// （`state = terminal`、`terminal_collected = 1`）。`with_runtime_json` 為假時，收取後 runtime.json 即被移除，
/// 模擬 runtime 目錄已不可辨識的情形。
#[cfg(unix)]
struct CollectedLaunch {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    job: Job,
    instance_id: String,
}

/// `epoch` 是 launch 前已記錄的 runtime instance 的 epoch。與 daemon 注入的 epoch（`ri-wp7-test`）相同時為同一
/// instance；不同時即跨 epoch（m3-wp7-followup-r2 (c)）。
#[cfg(unix)]
fn collected_absent_launch(epoch: &str, with_runtime_json: bool) -> CollectedLaunch {
    use std::fs;
    use thala_domain::job::{
        LaunchRecord, ProcessTreeRef, RuntimeEnvelope, RuntimeInstanceSource, RuntimeRecord,
        TerminalRecord,
    };

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        epoch,
        1_800_000_000,
    )
    .unwrap();

    // A launch whose process tree is already gone. Every identity field matches what the launch wrote,
    // so the daemon accepts runtime.json and terminal.json as this job's own records.
    const ABSENT_PID: u64 = 2_147_418_112;
    let envelope = RuntimeEnvelope {
        runtime_instance_id: instance.runtime_instance_id.clone(),
        pid: ABSENT_PID,
        process_start_time: 1,
        process_group_id: ABSENT_PID,
        nonce: "wp12b-r6-b-nonce".into(),
    };
    let runtime_dir = PathBuf::from(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch: LaunchRecord = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.persona = job.persona;
    launch.agent_model = job.agent_model.clone();
    launch.stage_contract_digest = job.stage_contract_digest;
    launch.input_manifest_digest = job.input.digest();
    launch.skill_list_digest = job.input.skill_list_digest;
    launch.runtime_instance_id = envelope.runtime_instance_id.clone();
    launch.nonce = envelope.nonce.clone();
    launch.isolation = JobIsolation::SameUidOptIn;
    common::write_launch(&runtime_dir, &launch).unwrap();
    let runtime_path = runtime_dir.join("runtime.json");
    thala_daemon::envelope_io::write_json_atomic(
        &runtime_path,
        &RuntimeRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            envelope: envelope.clone(),
            resolved_agent_model: job.agent_model.clone(),
            process_tree: ProcessTreeRef::ProcessGroup {
                pgid: envelope.process_group_id,
            },
            isolation: JobIsolation::SameUidOptIn,
            launched_unix: 1_800_000_000,
        },
    )
    .unwrap();
    thala_daemon::envelope_io::write_json_atomic(
        runtime_dir.join("terminal.json"),
        &TerminalRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            nonce: envelope.nonce.clone(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: Vec::new(),
            observed_agent_model: None,
            payload: None,
            failure_markers: BTreeSet::new(),
            used_skills: Vec::new(),
            skill_usage_reported: false,
            skills_after: Vec::new(),
            build_location: None,
            workspace_check: None,
        },
    )
    .unwrap();
    thala_store::write::launch_job(&connection, &job.r#ref, &envelope, 1_800_000_000).unwrap();
    // Core collects the terminal first. Harvest reads runtime.json, so it is removed only afterwards.
    common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap();
    if !with_runtime_json {
        fs::remove_file(&runtime_path).unwrap();
    }
    assert!(
        exit_row(&connection, &job.r#ref).is_none(),
        "the fixture starts without an exit row"
    );
    CollectedLaunch {
        runtime,
        config,
        connection,
        job,
        instance_id: instance.runtime_instance_id,
    }
}

#[cfg(unix)]
fn spawn_daemon_for(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> common::daemon::DaemonProcess {
    common::daemon::spawn_daemon_with_env(runtime, config, &common::daemon::FAST_CORE_RESTART_ENV)
        .unwrap()
}

/// 等待 daemon 寫入已收取 job 的退出列；daemon 先退出或逾時皆失敗。
#[cfg(unix)]
fn wait_for_exit_row(
    daemon: &mut common::daemon::DaemonProcess,
    connection: &thala_store::connection::Connection,
    job: &JobRef,
) -> (String, String, i64) {
    use std::{thread, time::Instant};

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(row) = exit_row(connection, job) {
            return row;
        }
        assert!(
            daemon.child().try_wait().unwrap().is_none(),
            "daemon exited before recording the exit: {}",
            common::daemon::stderr_text(daemon.child())
        );
        assert!(
            Instant::now() < deadline,
            "the daemon did not record a tree exit for the collected job"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// (b) 已收取的 launched job、process tree 已不存在、尚無退出列：daemon 跑一輪 rediscovery 後寫入
/// tree_exited，之後的輪次不重複寫入。
#[cfg(unix)]
#[test]
fn m3_wp12b_r6_b_collected_job_without_exit_row_gets_tree_exited_once() {
    use std::thread;

    let CollectedLaunch {
        runtime,
        config,
        connection,
        job,
        instance_id,
    } = collected_absent_launch("ri-wp7-test", true);
    let mut daemon = spawn_daemon_for(&runtime, &config);
    wait_for_ready(daemon.child(), &runtime);

    let first = wait_for_exit_row(&mut daemon, &connection, &job.r#ref);
    assert_eq!(first.0, "tree_exited");
    assert_eq!(first.1, instance_id);

    // Several more rounds run. The row must neither change nor be written again.
    thread::sleep(Duration::from_millis(1_000));
    assert_eq!(
        exit_row(&connection, &job.r#ref),
        Some(first),
        "a later round must not rewrite the exit row"
    );
    let rows: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 1);
    assert!(
        daemon.child().try_wait().unwrap().is_none(),
        "daemon exited: {}",
        common::daemon::stderr_text(daemon.child())
    );
}

/// (c) 已收取的 launched job，其 launch envelope 屬於前一個 runtime instance（跨 epoch）：daemon 換入新 instance
/// 後補寫退出列，reason 為 runtime_instance_changed，runtime_instance_id 為 launch envelope 的 instance，而非新 instance。
#[cfg(unix)]
#[test]
fn m3_wp12b_r6_b_collected_job_from_previous_epoch_gets_runtime_instance_changed() {
    use std::thread;

    let previous_epoch = "ri-wp12b-r6-c-previous";
    let CollectedLaunch {
        runtime,
        config,
        connection,
        job,
        instance_id,
    } = collected_absent_launch(previous_epoch, true);
    let mut daemon = spawn_daemon_for(&runtime, &config);
    wait_for_ready(daemon.child(), &runtime);

    let first = wait_for_exit_row(&mut daemon, &connection, &job.r#ref);
    assert_eq!(first.0, "runtime_instance_changed");
    assert_eq!(
        first.1, instance_id,
        "the row names the launch envelope's instance, not the daemon's new instance"
    );
    let current = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .expect("the daemon recorded its runtime instance");
    assert_ne!(
        current.epoch, previous_epoch,
        "the daemon must run under a new epoch"
    );
    assert_ne!(current.runtime_instance_id, instance_id);

    // Later rounds must not rewrite the row.
    thread::sleep(Duration::from_millis(1_000));
    assert_eq!(
        exit_row(&connection, &job.r#ref),
        Some(first),
        "a later round must not rewrite the exit row"
    );
    assert!(
        daemon.child().try_wait().unwrap().is_none(),
        "daemon exited: {}",
        common::daemon::stderr_text(daemon.child())
    );
}

/// (b) 已收取的 job 若 runtime.json 已不存在，daemon 略過它：沒有 process tree 可探測，不寫退出列，
/// daemon 持續運作。
#[cfg(unix)]
#[test]
fn m3_wp12b_r6_b_collected_job_without_runtime_json_is_skipped() {
    use std::thread;

    let CollectedLaunch {
        runtime,
        config,
        connection,
        job,
        ..
    } = collected_absent_launch("ri-wp7-test", false);
    let mut daemon = spawn_daemon_for(&runtime, &config);
    wait_for_ready(daemon.child(), &runtime);

    // The ready file is written after the startup rediscovery. The pause covers several later rounds.
    thread::sleep(Duration::from_millis(1_000));
    assert_eq!(
        exit_row(&connection, &job.r#ref),
        None,
        "a collected job without runtime.json must not get an exit row"
    );
    assert!(
        daemon.child().try_wait().unwrap().is_none(),
        "daemon exited: {}",
        common::daemon::stderr_text(daemon.child())
    );
}
