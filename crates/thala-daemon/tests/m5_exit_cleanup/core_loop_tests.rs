//! M5 出關整合修正包 P2b（owner R62、C-01）：Core 到期回收 candidate ref 的 regression。
//!
//! 本檔是 `core_loop.rs` 檔尾 `m5_exit_cleanup_tests` 子模組的本體（以 `#[path]` 掛入，比照
//! `tests/m5_wp14/core_loop_tests.rs`）：以 production 的私有 `run_tick` 驅動 Core（回收步驟在每個
//! tick 的 `cleanup::run` 之前），再以 `doctor --exit-gate` 與 GC 讀回共用的 `exit_gate_view` 判定。
//! store 用檔案型 SQLite（exit-gate 以唯讀方式重開 `paths.state_db`），Git 用真 repo fixture。
//!
//! `run_tick` 與 exit-gate 都以牆鐘判定是否到期：已到期的 claim 以「牆鐘前 2 小時結案」建立，
//! 「到期前保留」以「剛結案」的另一張 claim 驗證。

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::cli_m5::exit_gate::exit_gate_view;
use thala_domain::candidate::CandidateRefRecord;
use thala_domain::evidence::EvidenceSubject;
use thala_domain::git_operation::{GitOperationFailure, GitOperationResult};
use thala_domain::ids::{CandidateId, ClaimId, CommitId};
use thala_domain::measurement::ExitGateVerdict;
use thala_git::fixture::RepoFixture;
use thala_store::connection::StoreConnectionReceipt;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

/// 正式環境 `daemon.json` 的 `retention_secs`（C-01：結案後 1 小時到期）。
const RETENTION_SECS: i64 = 3600;

struct Site {
    _temp: tempfile::TempDir,
    repo: RepoFixture,
    config: DaemonConfig,
    connection: StoreConnectionReceipt,
}

/// 一張 claim 的兩個 candidate ref：`free` 沒有任何 evidence 引用（generate_select 沒被選上的
/// generator 產出，正式快照 coverage-argon-v4b 的情境），`kept` 被 gate／review evidence 引用。
struct ClaimRefs {
    claim: ClaimId,
    free: RefFixture,
    kept: RefFixture,
}

struct RefFixture {
    candidate: CandidateId,
    reference: String,
    commit: CommitId,
}

fn wall_now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

fn unix(value: i64) -> u64 {
    u64::try_from(value).unwrap()
}

fn site() -> Site {
    let temp = tempfile::tempdir().unwrap();
    let repo = RepoFixture::init(false);
    let mut paths =
        serde_json::to_value(crate::config::runtime_paths_from(temp.path(), temp.path())).unwrap();
    for (name, value) in paths.as_object_mut().unwrap() {
        *value = serde_json::json!(temp.path().join(name));
    }
    let config: DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": paths,
        "repo_dir": repo.dir.path(),
        "harness_tables": [],
        "persona_uids": {},
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {},
        "gate_timeout_secs": 60,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": RETENTION_SECS,
        "tick_interval_ms": 100,
        "worktree_capacity": 2,
        "job_git_identity": ["Test", "test@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {}
    }))
    .unwrap();
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    Site {
        _temp: temp,
        repo,
        config,
        connection,
    }
}

/// 寫入一張有兩個 Git candidate ref 的 claim，並在 Git 建立這兩個 ref；`closed_at` 有值時以該時刻
/// 結案（`cancel_claim`，與正式環境撤回相同的入口），`retain_until`＝結案＋`RETENTION_SECS`。
fn add_claim(site: &Site, name: &str, closed_at: Option<i64>) -> ClaimRefs {
    add_claim_with(site, name, closed_at, |_, _| {})
}

/// 同 `add_claim`；`edit` 在寫入 store 之前調整 facts，第二個參數是 `free` 的 candidate id
/// （P8b：補上產出它的 builder job 的 runtime envelope 與 worktree 登記）。
fn add_claim_with(
    site: &Site,
    name: &str,
    closed_at: Option<i64>,
    edit: impl FnOnce(&mut thala_domain::facts::ClaimFacts, &CandidateId),
) -> ClaimRefs {
    let claim = ClaimId::from(name);
    let base = site
        .repo
        .cli
        .resolve_ref("refs/heads/main")
        .unwrap()
        .unwrap();
    let free_commit = site.repo.commit_file(
        &format!("{name}-free.txt"),
        b"generator output not selected\n",
        "free",
    );
    let kept_commit = site.repo.commit_file(
        &format!("{name}-kept.txt"),
        b"selected generator output\n",
        "kept",
    );
    let identity = |commit: &CommitId| {
        site.repo
            .cli
            .candidate_identity_of(&claim, commit, &base)
            .unwrap()
    };
    let facts = ClaimFactsBuilder::new(name)
        .accepted_candidate_identity(identity(&free_commit))
        .accepted_candidate_identity(identity(&kept_commit))
        .build();
    // 同一個 store 放多張 claim：比照 `s12a_head_merged_advances_queue_next_claim_reevaluates`，
    // builder 的短 job／evidence／reservation id 加上 claim 前綴，snapshot 以目前序號重建。
    fn qualify(value: &mut serde_json::Value, claim: &str) {
        match value {
            serde_json::Value::String(text)
                if ["job-", "ev-", "reservation-"]
                    .iter()
                    .any(|prefix| text.starts_with(prefix)) =>
            {
                *text = format!("{claim}-{text}")
            }
            serde_json::Value::Array(values) => {
                values.iter_mut().for_each(|value| qualify(value, claim))
            }
            serde_json::Value::Object(values) => {
                values.values_mut().for_each(|value| qualify(value, claim))
            }
            _ => {}
        }
    }
    let mut json = serde_json::to_value(facts).unwrap();
    qualify(&mut json, name);
    let mut facts: thala_domain::facts::ClaimFacts = serde_json::from_value(json).unwrap();
    for (kind, snapshot) in &mut facts.snapshots {
        *snapshot = thala_domain::snapshot::Snapshot::new(
            *kind,
            next_facts_seq(&site.connection).unwrap(),
            snapshot.body.clone(),
        )
        .unwrap();
    }
    let base_seq = facts
        .observed_seq
        .0
        .max(next_facts_seq(&site.connection).unwrap().0)
        + 10;
    let free = facts.candidates[0].id.clone();
    let kept = facts.candidates[1].id.clone();
    facts.evidence.retain(
        |evidence| !matches!(&evidence.subject, EvidenceSubject::Candidate(id) if id == &free),
    );
    assert!(
        !facts
            .authorization
            .allowed_git_operations
            .contains(&GitOperationKind::RecycleCandidateRef),
        "比照凍結 v4 範本：授權不含 recycle_candidate_ref"
    );
    let mut refs = Vec::new();
    for (index, (candidate, commit)) in [(&free, &free_commit), (&kept, &kept_commit)]
        .into_iter()
        .enumerate()
    {
        let CandidateIdentity::Git { tree, .. } = &facts
            .candidates
            .iter()
            .find(|record| &record.id == candidate)
            .unwrap()
            .identity
        else {
            panic!("fixture candidate 必須是 Git candidate");
        };
        let operation = OperationId::from(format!("{name}-create-ref-{index}"));
        let seq = base_seq + 2 * u64::try_from(index).unwrap();
        facts.git_operations.push(GitOperation {
            id: operation.clone(),
            claim: claim.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(commit.clone()),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
            ship_candidate: None,
            candidate: Some(candidate.clone()),
            child_candidate: None,
            requested_seq: Seq(seq),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(seq + 1),
            }),
        });
        let reference = format!("refs/thala/candidates/{claim}/{candidate}");
        facts.candidate_refs.push(CandidateRefRecord {
            claim: claim.clone(),
            candidate: candidate.clone(),
            ref_name: reference.clone(),
            created_by: operation,
            recycled_by: None,
            retain_until_unix: None,
        });
        assert!(site
            .repo
            .cli
            .update_ref_cas(&reference, commit, None)
            .unwrap());
        refs.push(RefFixture {
            candidate: candidate.clone(),
            reference,
            commit: commit.clone(),
        });
    }
    edit(&mut facts, &free);
    write_claim_facts_fixture(&site.connection, &facts).unwrap();
    if let Some(closed_at) = closed_at {
        thala_store::write::cancel_claim(
            &site.connection,
            &claim,
            "R62 fixture 撤回",
            closed_at,
            RETENTION_SECS,
        )
        .unwrap();
    }
    let kept = refs.pop().unwrap();
    let free = refs.pop().unwrap();
    ClaimRefs { claim, free, kept }
}

fn registration(site: &Site, reference: &RefFixture) -> Option<String> {
    site.connection
        .query_row(
            "SELECT recycled_by FROM candidate_refs WHERE ref_name = ?1",
            [&reference.reference],
            |row| row.get(0),
        )
        .unwrap()
}

fn git_ref(site: &Site, reference: &RefFixture) -> Option<CommitId> {
    site.repo.cli.resolve_ref(&reference.reference).unwrap()
}

fn recycle_operations(site: &Site, claim: &ClaimRefs) -> Vec<GitOperation> {
    thala_store::facts::load_claim_facts(&site.connection, &claim.claim)
        .unwrap()
        .git_operations
        .into_iter()
        .filter(|operation| operation.kind == GitOperationKind::RecycleCandidateRef)
        .collect()
}

fn assert_kept(site: &Site, reference: &RefFixture, context: &str) {
    assert_eq!(
        git_ref(site, reference),
        Some(reference.commit.clone()),
        "{context}：{} 的 Git ref 必須保留",
        reference.reference
    );
    assert_eq!(
        registration(site, reference),
        None,
        "{context}：{} 不得登記回收",
        reference.reference
    );
}

fn assert_recycled_by(site: &Site, reference: &RefFixture, operation: &GitOperation) {
    assert!(
        matches!(operation.result, Some(GitOperationResult::Succeeded { .. })),
        "回收操作必須成功：{operation:?}"
    );
    assert_eq!(operation.candidate.as_ref(), Some(&reference.candidate));
    assert_eq!(operation.expected_source.as_ref(), Some(&reference.commit));
    assert_eq!(git_ref(site, reference), None, "Git ref 必須已刪除");
    assert_eq!(
        registration(site, reference).as_deref(),
        Some(operation.id.as_ref()),
        "candidate_refs.recycled_by 必須指向該回收操作"
    );
}

fn exit_gate(site: &Site) -> (thala_domain::measurement::CleanupGateView, ExitGateVerdict) {
    exit_gate_view(&site.config).unwrap()
}

/// 一個 production Core tick（牆鐘 now）；`runtime` 換值即模擬 Core 重啟後的新實例。
fn tick(site: &Site, runtime: &str) {
    let mut git = site.repo.cli.clone();
    run_tick(
        &site.connection,
        &site.config,
        runtime,
        JobIsolation::UidSeparated,
        &mut git,
        &mut TargetTipWatch::default(),
    )
    .unwrap();
}

#[test]
fn m5_r62_expired_unreferenced_candidate_ref_is_recycled_and_exit_gate_passes() {
    let now = wall_now();
    let site = site();
    // 已到期：牆鐘前 2 小時結案，retain_until＝牆鐘前 1 小時。
    let expired = add_claim(&site, "r62-expired", Some(now - 2 * RETENTION_SECS));
    // 未到期：剛結案，retain_until＝牆鐘後 1 小時。
    let fresh = add_claim(&site, "r62-fresh", Some(now));

    // 修正前正式環境的狀態（prod-exit-gate.txt）：結案、到期、無引用、未回收 → Fail。
    let (view, verdict) = exit_gate(&site);
    assert_eq!(view.candidate_refs_unaccounted, 1, "{view:?}");
    assert_eq!(view.candidate_refs_retained, 3, "{view:?}");
    assert_eq!(
        verdict,
        ExitGateVerdict::Fail {
            reasons: vec!["candidate_refs_unaccounted=1".into()],
        }
    );

    // Core 的 tick 自動回收已到期、無引用的 ref；授權裡沒有 recycle_candidate_ref 也一樣。
    tick(&site, "r62");
    let operations = recycle_operations(&site, &expired);
    assert_eq!(operations.len(), 1, "只回收無引用的那一個：{operations:?}");
    assert_recycled_by(&site, &expired.free, &operations[0]);
    // 被 evidence 引用的 ref 不回收。
    assert_kept(&site, &expired.kept, "被 evidence 引用");
    // 到期前一律保留，也不寫回收意圖。
    assert_kept(&site, &fresh.free, "到期前");
    assert_kept(&site, &fresh.kept, "到期前");
    assert!(recycle_operations(&site, &fresh).is_empty());

    let (view, verdict) = exit_gate(&site);
    assert_eq!(verdict, ExitGateVerdict::Pass, "{view:?}");
    assert_eq!(view.candidate_refs_unaccounted, 0);
    assert_eq!(view.candidate_refs_retained, 3);

    // 之後的 tick 不重複回收、不新增操作。
    tick(&site, "r62");
    assert_eq!(recycle_operations(&site, &expired), operations);
    assert!(recycle_operations(&site, &fresh).is_empty());
    assert_kept(&site, &expired.kept, "下一個 tick");
}

#[test]
fn m7_reopened_issue_has_its_own_claim_and_retention_deadline() {
    let site = site();
    let mut git = site.repo.cli.clone();
    let closed = wall_now();
    let for_issue = |name: &str, end| {
        add_claim_with(&site, name, end, |facts, _| {
            facts.claim.issue = Some("42".into());
        })
    };
    let first = for_issue("first", Some(closed));
    let recycle = |git: &mut GitCli, now| {
        cleanup::recycle_expired_candidate_refs(&site.connection, git, unix(now));
    };
    let deadline = closed + RETENTION_SECS;
    recycle(&mut git, deadline - 1);
    assert_kept(&site, &first.free, "第一張尚未到期");

    // V1 保留原結案紀錄。重開同一 issue 後，新 claim 仍須出現在下一輪工作清單。
    let reopened = for_issue("reopened", None);
    let open = thala_store::facts::load_open_claims(&site.connection).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, reopened.claim);
    assert_eq!(open[0].issue.as_deref(), Some("42"));
    recycle(&mut git, deadline);
    assert_recycled_by(&site, &first.free, &recycle_operations(&site, &first)[0]);
    assert_kept(&site, &first.kept, "原 claim 的 evidence");
    assert_kept(&site, &reopened.free, "新 claim 仍在進行");

    thala_store::write::cancel_claim(
        &site.connection,
        &reopened.claim,
        "重開後撤回",
        deadline,
        RETENTION_SECS,
    )
    .unwrap();
    recycle(&mut git, deadline + RETENTION_SECS - 1);
    assert_kept(&site, &reopened.free, "新 claim 有自己的保留期限");
    recycle(&mut git, deadline + RETENTION_SECS);
    assert_recycled_by(
        &site,
        &reopened.free,
        &recycle_operations(&site, &reopened)[0],
    );
    assert_kept(&site, &reopened.kept, "新 claim 的 evidence");
    assert_eq!(recycle_operations(&site, &first).len(), 1);
}

#[test]
fn m5_r62_open_claim_candidate_refs_are_not_recycled() {
    let now = wall_now();
    let site = site();
    let claim = add_claim(&site, "r62-open", None);
    // 未結案 claim 的 ref 沒有 retain_until；即使回收步驟的 now 遠在未來也不回收。
    // （直接呼叫回收步驟，不跑整個 tick，避免開放 claim 的推導與派工干擾本守護。）
    let mut git = site.repo.cli.clone();
    cleanup::recycle_expired_candidate_refs(
        &site.connection,
        &mut git,
        unix(now + 365 * 24 * 3600),
    );
    assert_kept(&site, &claim.free, "未結案");
    assert_kept(&site, &claim.kept, "未結案");
    assert!(recycle_operations(&site, &claim).is_empty());
    let (view, verdict) = exit_gate(&site);
    assert_eq!(verdict, ExitGateVerdict::Pass, "{view:?}");
    assert_eq!(view.candidate_refs_unaccounted, 0);
}

#[derive(Debug, Clone, Copy)]
enum CrashWindow {
    /// Core 已提交 RecycleCandidateRef 意圖，Git 尚未執行。
    IntentOnly,
    /// Git 已刪除 ref，結果尚未寫入。
    GitDeletedBeforeResult,
    /// 結果已寫入成功，`recycled_by` 尚未登記。
    ResultBeforeRegistration,
}

#[test]
fn m5_r62_recycle_resumes_after_core_restart_without_duplicate_operation() {
    for window in [
        CrashWindow::IntentOnly,
        CrashWindow::GitDeletedBeforeResult,
        CrashWindow::ResultBeforeRegistration,
    ] {
        let now = wall_now();
        let site = site();
        let claim = add_claim(&site, "r62-restart", Some(now - 2 * RETENTION_SECS));
        match window {
            CrashWindow::IntentOnly | CrashWindow::GitDeletedBeforeResult => {
                let operation = GitOperation {
                    id: OperationId::from("r62-interrupted-recycle"),
                    claim: claim.claim.clone(),
                    kind: GitOperationKind::RecycleCandidateRef,
                    expected_source: Some(claim.free.commit.clone()),
                    expected_target: None,
                    strategy: None,
                    expected_result: None,
                    ship_candidate: None,
                    candidate: Some(claim.free.candidate.clone()),
                    child_candidate: None,
                    requested_seq: next_facts_seq(&site.connection).unwrap(),
                    result: None,
                };
                thala_store::write::insert_git_operation(&site.connection, &operation).unwrap();
                if matches!(window, CrashWindow::GitDeletedBeforeResult) {
                    site.repo
                        .cli
                        .run_with_timeout(
                            [
                                "update-ref",
                                "-d",
                                &claim.free.reference,
                                claim.free.commit.as_ref(),
                            ],
                            Duration::from_secs(10),
                        )
                        .unwrap();
                }
                // 未完成的操作讓 exit-gate 不能 Pass（pending_git_operations）。
                assert_ne!(exit_gate(&site).1, ExitGateVerdict::Pass, "{window:?}");
            }
            CrashWindow::ResultBeforeRegistration => {
                site.connection
                    .execute_batch(
                        "CREATE TEMP TRIGGER r62_crash_before_registration
                         BEFORE UPDATE OF recycled_by ON main.candidate_refs
                         BEGIN SELECT RAISE(ABORT, 'R62 fixture：登記前中斷'); END;",
                    )
                    .unwrap();
                tick(&site, "r62-before-crash");
                let operations = recycle_operations(&site, &claim);
                assert_eq!(operations.len(), 1, "{window:?}");
                assert!(matches!(
                    operations[0].result,
                    Some(GitOperationResult::Succeeded { .. })
                ));
                assert_eq!(git_ref(&site, &claim.free), None);
                assert_eq!(registration(&site, &claim.free), None);
                site.connection
                    .execute_batch("DROP TRIGGER r62_crash_before_registration;")
                    .unwrap();
            }
        }

        // 重啟後的 Core（新的 runtime id）從中間狀態接續，沿用同一個操作。
        tick(&site, "r62-restarted");
        let operations = recycle_operations(&site, &claim);
        assert_eq!(operations.len(), 1, "{window:?}：不得重複建立回收操作");
        assert_recycled_by(&site, &claim.free, &operations[0]);
        assert_kept(&site, &claim.kept, "重啟後");
        assert_eq!(
            exit_gate(&site).1,
            ExitGateVerdict::Pass,
            "{window:?}：重啟後 exit-gate 必須 Pass"
        );

        tick(&site, "r62-restarted");
        assert_eq!(recycle_operations(&site, &claim), operations, "{window:?}");
    }
}

#[test]
fn m5_r62_one_ref_failure_does_not_block_others_and_retries_after_release() {
    let now = wall_now();
    let site = site();
    let blocked = add_claim(&site, "r62-blocked", Some(now - 2 * RETENTION_SECS));
    let other = add_claim(&site, "r62-other", Some(now - 2 * RETENTION_SECS));
    // 以 ref lock 讓 blocked 的回收暫時失敗（比照 DeleteBranch 的重試 fixture）。
    let lock = site
        .repo
        .dir
        .path()
        .join(".git")
        .join(format!("{}.lock", blocked.free.reference));
    std::fs::write(&lock, b"hold ref lock").unwrap();

    tick(&site, "r62");
    let failed = recycle_operations(&site, &blocked);
    assert_eq!(failed.len(), 1);
    assert!(
        matches!(
            &failed[0].result,
            Some(GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { .. },
                ..
            })
        ),
        "{failed:?}"
    );
    assert_kept(&site, &blocked.free, "lock 期間");
    // 同一個 tick 其他 claim 照常回收。
    let recycled = recycle_operations(&site, &other);
    assert_eq!(recycled.len(), 1);
    assert_recycled_by(&site, &other.free, &recycled[0]);

    std::fs::remove_file(&lock).unwrap();
    tick(&site, "r62");
    let retried = recycle_operations(&site, &blocked);
    assert_eq!(retried.len(), 2, "暫時性失敗以新的操作重試：{retried:?}");
    assert_ne!(retried[0].id, retried[1].id);
    assert_recycled_by(&site, &blocked.free, &retried[1]);
    assert_eq!(exit_gate(&site).1, ExitGateVerdict::Pass);
}

#[test]
fn m5_r62_repointed_candidate_ref_fails_once_without_deleting_or_retrying() {
    let now = wall_now();
    let site = site();
    let claim = add_claim(&site, "r62-repointed", Some(now - 2 * RETENTION_SECS));
    // ref 被改指到建立時以外的 commit（非 Thala 寫入）：不得刪除。
    assert!(site
        .repo
        .cli
        .update_ref_cas(
            &claim.free.reference,
            &claim.kept.commit,
            Some(&claim.free.commit)
        )
        .unwrap());

    for _ in 0..3 {
        tick(&site, "r62");
    }
    let operations = recycle_operations(&site, &claim);
    assert_eq!(
        operations.len(),
        1,
        "永久失敗不得每個 tick 新增操作：{operations:?}"
    );
    assert!(
        matches!(
            &operations[0].result,
            Some(GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { code, .. },
                ..
            }) if code == "candidate-ref-content-mismatch"
        ),
        "{operations:?}"
    );
    assert_eq!(
        git_ref(&site, &claim.free),
        Some(claim.kept.commit.clone()),
        "被改指的 ref 不刪除"
    );
    assert_eq!(registration(&site, &claim.free), None);
}

/// M5 出關整合修正包 P8b（R62）：claim 已結案、ref 已到期，但產出 `free` 的 builder worktree 仍是
/// Created（舊 runtime instance 的 job 尚未確認退出，worktree 清理延後）。Core 重啟後 tick 與 daemon 的
/// worktree 清理交錯執行：Core 必須等 worktree 持久標記刪除後才回收 ref，否則 worktree 清理永遠得到
/// `OutputNotPreserved`，worktree 與 builder 分支永久殘留，且 exit-gate 看不到。最後 worktree、builder
/// 分支與 ref 都要正常清掉，exit-gate Pass。
#[test]
fn m5_exit_p8b_r62_ref_waits_for_builder_worktree_deletion_across_restart() {
    use thala_domain::job::{RuntimeEnvelope, RuntimeInstanceSource};
    use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};

    let now = wall_now();
    let site = site();
    let old_runtime = thala_store::write::record_runtime_instance(
        &site.connection,
        RuntimeInstanceSource::Injected,
        "r62-p8b-before-restart",
        unix(now - 3 * RETENTION_SECS),
    )
    .unwrap()
    .runtime_instance_id;
    let root = Path::new(&site.config.paths.worktree_root);
    std::fs::create_dir_all(root).unwrap();
    let root = root.canonicalize().unwrap();
    let mut builder = None;
    let claim = add_claim_with(
        &site,
        "r62-wt",
        Some(now - 2 * RETENTION_SECS),
        |facts, free| {
            let job = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == free)
                .and_then(|candidate| candidate.accepted.as_ref())
                .and_then(|accepted| accepted.by_job.clone())
                .expect("free candidate 由 builder job 產出");
            let record = facts
                .jobs
                .iter_mut()
                .find(|record| record.r#ref == job)
                .expect("builder job");
            assert_eq!(record.persona, thala_domain::persona::Persona::Builder);
            record.last_runtime_envelope = Some(RuntimeEnvelope {
                runtime_instance_id: old_runtime.clone(),
                pid: 4242,
                process_start_time: 1,
                process_group_id: 4242,
                nonce: "r62-p8b".into(),
            });
            let path = root
                .join(facts.claim.id.to_string())
                .join(job.job.to_string())
                .join(job.attempt.to_string());
            let branch = format!("thala/{}/build/{}", facts.claim.id, job.attempt);
            facts.worktrees.push(WorktreeRecord {
                intent: WorktreeIntent {
                    id: thala_domain::ids::WorktreeId(format!("{}@{}", job.job, job.attempt)),
                    job: job.clone(),
                    claim: facts.claim.id.clone(),
                    path: path.to_string_lossy().into_owned(),
                    branch: Some(thala_domain::ids::BranchName::from(branch.clone())),
                    temp_ref: None,
                },
                events: vec![
                    (Seq(1), WorktreeEvent::Intended),
                    (Seq(2), WorktreeEvent::Created),
                ],
            });
            builder = Some((path, branch));
        },
    );
    let (path, branch) = builder.unwrap();
    // The production adapter converts Windows verbatim paths before invoking git.
    #[cfg(windows)]
    site.repo
        .cli
        .worktree_add(&path, &claim.free.commit, Some(&branch.clone().into()))
        .unwrap();
    #[cfg(not(windows))]
    site.repo
        .cli
        .run_with_timeout(
            [
                "worktree",
                "add",
                "-b",
                branch.as_str(),
                path.to_str().unwrap(),
                claim.free.commit.as_ref(),
            ],
            Duration::from_secs(30),
        )
        .unwrap();
    let branch_ref = format!("refs/heads/{branch}");
    let worktree = |site: &Site| {
        thala_store::facts::load_claim_facts(&site.connection, &claim.claim)
            .unwrap()
            .worktrees
            .into_iter()
            .next()
            .expect("builder worktree 登記")
    };
    let reconcile = |site: &Site| {
        crate::worktree::worktree_reconcile(&site.config, &site.connection, unix(wall_now()))
    };

    // 停機前：舊 runtime 的 job 尚未確認退出，worktree 清理延後；Core 的 tick 不得先回收 ref。
    tick(&site, &old_runtime);
    reconcile(&site);
    assert!(
        worktree(&site).is_created(),
        "舊 runtime 期間 worktree 保留"
    );
    assert_kept(&site, &claim.free, "worktree 未標記刪除前");
    assert!(recycle_operations(&site, &claim).is_empty());

    // 停機超過保留期後重啟：新的 runtime instance。Core 的 tick 先跑，仍不得回收。
    let new_runtime = thala_store::write::record_runtime_instance(
        &site.connection,
        RuntimeInstanceSource::Injected,
        "r62-p8b-after-restart",
        unix(now),
    )
    .unwrap()
    .runtime_instance_id;
    assert_ne!(new_runtime, old_runtime);
    tick(&site, &new_runtime);
    assert_kept(
        &site,
        &claim.free,
        "重啟後第一個 tick（worktree 仍 Created）",
    );
    assert!(recycle_operations(&site, &claim).is_empty());

    // daemon 的 worktree 清理：舊 job 已不可能存活、產出 ref 仍在 → 標記刪除並移除目錄。
    reconcile(&site);
    let record = worktree(&site);
    assert!(
        record.is_deleted(),
        "worktree 必須能標記刪除（未得到 OutputNotPreserved）：{record:?}"
    );
    assert!(!path.exists(), "worktree 目錄已移除");

    // 下一個 tick：worktree 已持久標記刪除 → 回收 ref；builder 分支由既有 DeleteBranch 刪除。
    tick(&site, &new_runtime);
    let operations = recycle_operations(&site, &claim);
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert_recycled_by(&site, &claim.free, &operations[0]);
    assert_kept(&site, &claim.kept, "被 evidence 引用");
    assert_eq!(
        site.repo.cli.resolve_ref(&branch_ref).unwrap(),
        None,
        "builder 分支已刪除"
    );
    let (view, verdict) = exit_gate(&site);
    assert_eq!(verdict, ExitGateVerdict::Pass, "{view:?}");
    assert_eq!(view.candidate_refs_unaccounted, 0);
    assert_eq!(view.residual_local_branches, 0);
    assert_eq!(view.orphan_worktrees, 0);

    // 之後的 tick 與清理不再新增操作。
    tick(&site, &new_runtime);
    reconcile(&site);
    assert_eq!(recycle_operations(&site, &claim), operations);
}

#[test]
fn m7_unattempted_missing_branch_skips_facts_until_it_appears() {
    use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};

    let site = site();
    let branch = "thala/late/build/1";
    let claim = add_claim_with(&site, "late", Some(wall_now()), |facts, _| {
        let job = facts.candidates[0]
            .accepted
            .as_ref()
            .unwrap()
            .by_job
            .clone()
            .unwrap();
        let path = Path::new(&site.config.paths.worktree_root)
            .join(facts.claim.id.as_ref())
            .join(job.job.as_ref())
            .join(job.attempt.to_string());
        facts.worktrees.push(WorktreeRecord {
            intent: WorktreeIntent {
                id: thala_domain::ids::WorktreeId(format!("{}@{}", job.job, job.attempt)),
                job,
                claim: facts.claim.id.clone(),
                path: path.to_string_lossy().into_owned(),
                branch: Some(branch.into()),
                temp_ref: None,
            },
            events: vec![
                (Seq(1), WorktreeEvent::Intended),
                (Seq(2), WorktreeEvent::Created),
                (Seq(3), WorktreeEvent::Deleted),
            ],
        });
    });
    let selected = || {
        let mut git = site.repo.cli.clone();
        cleanup::pending_branch_claims(&site.connection, &mut TickGit::Single(&mut git, false))
            .unwrap()
    };
    let attempts = || {
        thala_store::facts::load_git_operations(&site.connection, &claim.claim)
            .unwrap()
            .into_iter()
            .filter(|op| op.kind == GitOperationKind::DeleteBranch)
            .collect::<Vec<_>>()
    };
    let git = &site.repo.cli;
    let reference = format!("refs/heads/{branch}");
    let other = format!("{reference}0");
    assert!(git
        .update_ref_cas(&other, &claim.free.commit, None)
        .unwrap());
    assert!(selected().is_empty(), "同前綴的其他分支不能觸發 facts 載入");
    tick(&site, "absent");
    assert!(attempts().is_empty(), "分支不存在時不補造操作");

    assert!(git
        .update_ref_cas(&reference, &claim.free.commit, None)
        .unwrap());
    assert_eq!(selected(), ["late"]);
    tick(&site, "appeared");
    assert!(git.resolve_ref(&reference).unwrap().is_none());
    assert_eq!(git.resolve_ref(&other).unwrap(), Some(claim.free.commit));
    let ops = attempts();
    assert_eq!(ops.len(), 1);
    assert!(matches!(
        ops[0].result,
        Some(GitOperationResult::Succeeded { .. })
    ));
    assert!(selected().is_empty());
}

#[test]
fn m7_closed_ref_cleanup_is_scoped_to_the_repo_and_exact_claim() {
    use crate::config::RepoRegistrationRecord;
    use thala_domain::projection::DoctorKind;

    let mut site = site();
    let other = RepoFixture::init(false);
    let closed = add_claim(&site, "item", Some(wall_now()));
    let active = add_claim(&site, "item-next", None);
    let owner = thala_store::facts::load_claim_facts(&site.connection, &closed.claim)
        .unwrap()
        .claim
        .repo;
    site.config.same_uid_execution_enabled = true;
    site.config.repos = vec![
        RepoRegistrationRecord {
            repo_id: owner.to_string(),
            repo_dir: std::mem::take(&mut site.config.repo_dir),
            forge: None,
            target_branch: None,
        },
        RepoRegistrationRecord {
            repo_id: "other/repo".into(),
            repo_dir: other.dir.path().to_string_lossy().into_owned(),
            forge: None,
            target_branch: None,
        },
    ];
    site.config.validate().unwrap();
    let orphan = "refs/thala/ship/item/orphan";
    let keep = "refs/thala/ship/item-next/current";
    let branch = "refs/heads/thala/item/build/1";
    let git = &site.repo.cli;
    for name in [orphan, keep, branch] {
        assert!(git.update_ref_cas(name, &closed.free.commit, None).unwrap());
    }
    let other_tip = other.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    assert!(other.cli.update_ref_cas(orphan, &other_tip, None).unwrap());
    let entries =
        crate::worktree::worktree_reconcile(&site.config, &site.connection, unix(wall_now()));
    assert_eq!(git.resolve_ref(orphan).unwrap(), None);
    assert_eq!(other.cli.resolve_ref(orphan).unwrap(), Some(other_tip));
    assert_eq!(
        git.resolve_ref(keep).unwrap(),
        Some(closed.free.commit.clone())
    );
    assert_kept(&site, &active.free, "同前綴的未結案 claim");
    // daemon 只報告本機分支，刪除仍交給 Core 的 git 操作。
    assert!(entries
        .iter()
        .any(|entry| entry.kind == DoctorKind::LocalBranchResidual
            && entry.claim.as_ref() == Some(&closed.claim)
            && entry.detail.contains(branch)));
    assert_eq!(git.resolve_ref(branch).unwrap(), Some(closed.free.commit));
}

#[test]
fn m7_repo_removal_skips_expired_refs_until_readd_then_recycles_only_unreferenced() {
    use crate::config::RepoRegistrationRecord;
    let mut site = site();
    let other = RepoFixture::init(false);
    let refs = add_claim(&site, "m7-removed", Some(wall_now() - 2 * RETENTION_SECS));
    let owner = thala_store::facts::load_claim_facts(&site.connection, &refs.claim)
        .unwrap()
        .claim
        .repo;
    let original = RepoRegistrationRecord {
        repo_id: owner.to_string(),
        repo_dir: std::mem::take(&mut site.config.repo_dir),
        forge: None,
        target_branch: None,
    };
    site.config.same_uid_execution_enabled = true;
    site.config.repos = vec![RepoRegistrationRecord {
        repo_id: "other/repo".into(),
        repo_dir: other.dir.path().to_string_lossy().into_owned(),
        forge: None,
        target_branch: None,
    }];
    site.config.validate().unwrap();
    tick(&site, "removed");
    assert_kept(&site, &refs.free, "已移除 repo 仍保留完整 checkout");
    assert_kept(&site, &refs.kept, "已移除 repo 仍保留 evidence");
    assert!(recycle_operations(&site, &refs).is_empty());
    let removed = crate::disk::collect_refs(&site.config).unwrap();
    assert!(
        removed.records.is_empty() && removed.entries.is_empty(),
        "{removed:?}"
    );
    site.config.repos.push(original);
    site.config.validate().unwrap();
    tick(&site, "readded");
    let operations = recycle_operations(&site, &refs);
    assert_eq!(operations.len(), 1);
    assert_recycled_by(&site, &refs.free, &operations[0]);
    assert_kept(&site, &refs.kept, "重加後仍被 evidence 引用");
    let restored = crate::disk::collect_refs(&site.config).unwrap();
    assert!(
        restored
            .entries
            .iter()
            .any(|e| e.detail.contains("candidate ref：1 個")),
        "{restored:?}"
    );
    tick(&site, "readded");
    assert_eq!(recycle_operations(&site, &refs), operations);
}

#[test]
fn paused_repo_cleans_closed_and_open_branches_and_expired_ref_while_other_repo_advances() {
    use crate::config::RepoRegistrationRecord;
    use thala_domain::projection::PauseKey;
    use thala_domain::worktree::{worktree_intent_for, WorktreeEvent, WorktreeRecord};
    use thala_store::write::pauses;

    let mut site = site();
    let other = RepoFixture::init(false);
    let db = &site.connection;
    let mut beta = ClaimFactsBuilder::new("beta").build();
    beta.claim.repo = "other/repo".into();
    write_claim_facts_fixture(db, &beta).unwrap();
    let mut branches = Vec::new();
    let mut retired = |name, closed_at| {
        add_claim_with(&site, name, closed_at, |facts, _| {
            let job = &facts.jobs[0];
            let stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|s| s.id == job.stage)
                .unwrap();
            let intent = worktree_intent_for(
                &job.r#ref,
                stage,
                &facts.claim.id,
                None,
                &site.config.paths.worktree_root,
            );
            let branch = format!("refs/heads/{}", intent.branch.as_ref().unwrap());
            let commit = site
                .repo
                .cli
                .resolve_ref("refs/heads/main")
                .unwrap()
                .unwrap();
            assert!(site
                .repo
                .cli
                .update_ref_cas(&branch, &commit, None)
                .unwrap());
            branches.push(branch);
            facts.worktrees.push(WorktreeRecord {
                intent,
                events: vec![
                    (Seq(1), WorktreeEvent::Intended),
                    (Seq(2), WorktreeEvent::Created),
                    (Seq(3), WorktreeEvent::Deleted),
                ],
            });
        })
    };
    let closed = retired("paused-closed", Some(wall_now() - 2 * RETENTION_SECS));
    let open = retired("paused-open", None);
    let repo = thala_store::facts::load_claim_facts(db, &open.claim)
        .unwrap()
        .claim
        .repo;
    site.config.same_uid_execution_enabled = true;
    site.config.repos = vec![
        RepoRegistrationRecord {
            repo_id: repo.to_string(),
            repo_dir: std::mem::take(&mut site.config.repo_dir),
            forge: None,
            target_branch: None,
        },
        RepoRegistrationRecord {
            repo_id: beta.claim.repo.to_string(),
            repo_dir: other.dir.path().to_string_lossy().into_owned(),
            forge: None,
            target_branch: None,
        },
    ];
    site.config.validate().unwrap();
    pauses::pause(db, &PauseKey::Repo(repo), "cli", "維護").unwrap();
    assert!(thala_store::facts::load_derived_view(db, &beta.claim.id)
        .unwrap()
        .is_none());
    let mut watch = TargetTipWatch::default();
    let tick = run_tick(
        db,
        &site.config,
        "pause-cleanup",
        JobIsolation::UidSeparated,
        &mut site.repo.cli.clone(),
        &mut watch,
    );
    assert!(
        thala_store::facts::load_derived_view(db, &beta.claim.id)
            .unwrap()
            .is_some(),
        "{:?}",
        watch.messages
    );
    tick.unwrap();
    assert!(watch.messages.is_empty(), "{:?}", watch.messages);
    for branch in branches {
        assert_eq!(
            site.repo.cli.resolve_ref(&branch).unwrap(),
            None,
            "{branch}"
        );
    }
    assert_recycled_by(&site, &closed.free, &recycle_operations(&site, &closed)[0]);
    assert_kept(&site, &closed.kept, "被 evidence 引用");
    assert_kept(&site, &open.free, "未結案");
    assert!(pauses::is_paused(db, &open.claim).unwrap());
}
