//! 單 repo 已派工後，沿用 SQLite 改成兩個 checkout，重啟 Core 後各自完成合併。
#![cfg(all(feature = "test-support", target_os = "linux"))]
mod common;
#[path = "m7_repo_upgrade/online.rs"]
mod online;
#[path = "m7_repo_upgrade/pauses.rs"]
mod pauses;
#[path = "m7_repo_upgrade/sync.rs"]
mod sync;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::TestRuntime;
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerKind, Units};
use thala_domain::candidate::Surface;
use thala_domain::closure::Closure;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{BudgetId, ClaimId, Seq};
use thala_domain::job::{JobOutcome, JobState, RuntimeInstanceSource};
use thala_domain::next_step::Question;
use thala_domain::projection::SubmitRecord;
use thala_domain::snapshot::SnapshotBody;
use thala_store::connection::Connection;
use thala_store::{facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

const ALPHA: &str = "team/alpha";
const BETA: &str = "team/beta";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn submit(
    db: &Connection,
    deploy: &TestRuntime,
    config: &DaemonConfig,
    checkout: &TestRuntime,
    repo: &str,
) -> SubmitRecord {
    let seed = prepare_source(checkout, repo);
    submit_prepared(db, deploy, config, seed, repo)
}

fn prepare_source(checkout: &TestRuntime, repo: &str) -> thala_domain::facts::ClaimFacts {
    let name = repo.rsplit('/').next().unwrap();
    let mut seed = ClaimFactsBuilder::new(&format!("claim-{name}")).build();
    let gates = checkout.repo_dir.join(".thala/gates");
    fs::create_dir_all(&gates).unwrap();
    for gate in &mut seed.gates {
        // 同名、同版 gate 使用各 repo 專屬的檔案，誤用另一邊的定義一定失敗。
        gate.how_to_execute = format!("check_{name}.py");
        gate.required_environment = "runner=worktree-exec\npackage=expected".into();
        gate.evidence_surfaces = if gate.id.as_ref() == "unit" {
            [Surface::WorkDiff, Surface::Spec].into()
        } else {
            [Surface::IntegrationTree, Surface::Base, Surface::Spec].into()
        };
        fs::write(
            gates.join(format!("{}.json", gate.id)),
            serde_json::to_vec(gate).unwrap(),
        )
        .unwrap();
    }
    fs::write(
        checkout.repo_dir.join("expected.py"),
        format!("REPO = '{name}'\n"),
    )
    .unwrap();
    let check = format!(
        "from pathlib import Path\nimport expected\n\
         assert expected.REPO == '{name}'\n\
         assert Path('output.txt').read_text().strip() == 'built'\n"
    );
    fs::write(checkout.repo_dir.join(format!("check_{name}.py")), check).unwrap();
    checkout.git_fixture(&["add", "."]).unwrap();
    checkout.git_fixture(&["commit", "-qm", name]).unwrap();
    seed
}

fn submit_prepared(
    db: &Connection,
    deploy: &TestRuntime,
    config: &DaemonConfig,
    seed: thala_domain::facts::ClaimFacts,
    repo: &str,
) -> SubmitRecord {
    let name = repo.rsplit('/').next().unwrap();
    let mut auth = seed.authorization;
    auth.same_uid_opt_in = true;
    auth.max_concurrent_jobs_global = 2;
    auth.max_concurrent_jobs_per_subscription = 2;
    auth.allowed_git_operations.extend([
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::RecycleCandidateRef,
        GitOperationKind::DeleteBranch,
    ]);
    for model in &mut auth.allowed_agent_models {
        if model.harness == "claude" {
            model.model = "claude-haiku-5-5".into();
        }
    }
    let request = SubmitRecord {
        claim: seed.claim.id.clone(),
        issue: None,
        repo: repo.into(),
        target_branch: "main".into(),
        spec: seed.spec,
        authorization: auth,
        workflow: seed.workflow.kind,
        budget: Budget::new(
            BudgetId::from(format!("budget-{name}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(seed.claim.id),
            Units(100),
        )
        .unwrap(),
    };
    let input = deploy.root.path().join(format!("submit-{name}.json"));
    fs::write(&input, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = common::cli::run(
        deploy,
        config,
        &["submit", "--file", input.to_str().unwrap()],
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");

    // 本案從已準備的 plan 開始，派工、預留與後續狀態由真正的 Core 寫入。
    let workflow: thala_domain::workflow::Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    let mut plan = seed.plan.unwrap();
    plan.workflow = workflow.identity();
    plan.skill_list_digest = thala_daemon::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        Seq(0),
    )
    .unwrap()
    .list_digest();
    plan.required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    write::insert_plan(db, &plan).unwrap();
    request
}

fn tick(deploy: &TestRuntime, config: &DaemonConfig, instance: &str) {
    let mut core = common::core_loop::spawn_core(deploy, config, instance).unwrap();
    core.wait_for_first_tick()
        .unwrap_or_else(|err| panic!("{err}\n{}", core.stderr_diagnostics()));
    core.request_stop().unwrap();
    assert!(
        core.wait().unwrap().success(),
        "{}",
        core.stderr_diagnostics()
    );
}

fn setup(alpha: &TestRuntime) -> (DaemonConfig, serde_json::Value) {
    let mut config = common::daemon_config(alpha).unwrap();
    config.core_uid = None;
    config.persona_uids.clear();
    config.repo_id = ALPHA.into();
    config.worktree_capacity = 8;
    config.retention_secs = 0;
    fs::remove_dir(Path::new(&config.paths.worktree_root).join("job-test")).unwrap();
    let scenario = serde_json::json!({
        "status":"success", "harness_from_executable": true, "paid_call": false,
        "login_status": "Logged in", "claude_login_status": "{\"loggedIn\":true}",
        "claude_assistant_identity": true,
        "codex_quota_output": "available", "claude_quota_output": "available",
        "codex_rollout_models": ["gpt-6-luna"], "codex_thread_id": "m7-upgrade",
        "model_by_harness": {"codex": "gpt-6-luna", "claude": "claude-haiku-5-5"},
        "payload_by_harness": {"codex": {}, "claude": {"findings": []}},
        "write_file_by_harness": {"codex":"output.txt"},
        "write_content_by_harness": {"codex":"built\n"},
        "git_actions_by_harness":{"codex":[["add", "output.txt"], ["commit", "-qm", "build"]]}
    });
    common::cli::configure_fake_discovery(alpha, &mut config, &scenario).unwrap();
    (config, scenario)
}

fn register_both(config: &mut DaemonConfig, alpha: &TestRuntime, beta: &TestRuntime) {
    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = [(BETA, beta), (ALPHA, alpha)]
        .into_iter()
        .map(|(repo, checkout)| RepoRegistrationRecord {
            repo_id: repo.into(),
            repo_dir: checkout.repo_dir.to_str().unwrap().into(),
            target_branch: Some("main".into()),
            forge: None,
        })
        .collect();
    config.validate().unwrap();
}

fn approval(db: &Connection, id: &ClaimId) -> Option<usize> {
    facts::load_derived_view(db, id)
        .unwrap()?
        .questions
        .iter()
        .position(|q| matches!(q, Question::FinalApproval(_)))
}

fn approve(deploy: &TestRuntime, config: &DaemonConfig, id: &ClaimId, index: usize) {
    let answer = deploy.root.path().join("approve.json");
    fs::write(&answer, b"\"approve\"").unwrap();

    let output = common::cli::run(
        deploy,
        config,
        &[
            "decide",
            "--claim",
            id.as_ref(),
            "--question",
            &index.to_string(),
            "--answer",
            answer.to_str().unwrap(),
        ],
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");
}

// 在兩個隊首都等待核准時，讓較晚提交的 beta 先完成，確認 alpha 的分支與合併佇列不受影響。
fn complete(
    deploy: &TestRuntime,
    config: &DaemonConfig,
    db: &Connection,
    alpha: &ClaimId,
    beta: &ClaimId,
) {
    let mut daemon = common::daemon::spawn_daemon(deploy, config).unwrap();
    let original = common::worktree::checkout(deploy);
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut approved_beta, mut approved_alpha) = (false, false);
    loop {
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "{}",
            common::daemon::stderr_text(&daemon)
        );
        // 先讀已發布的問題，再讀入列狀態，避免剛好跨過同一輪入列時讀到舊隊首。
        let approvals = (approval(db, alpha), approval(db, beta));
        let a = facts::load_claim_facts(db, alpha).unwrap();
        let b = facts::load_claim_facts(db, beta).unwrap();
        for state in [&a, &b] {
            assert!(
                !state
                    .pending_results
                    .iter()
                    .any(|r| matches!(r.outcome, JobOutcome::Failed(_))),
                "claim {} 的 job 失敗 {:?} {}",
                state.claim.id,
                state.pending_results,
                common::daemon::stderr_text(&daemon)
            );
        }
        if a.claim.closure.is_some() && b.claim.closure.is_some() {
            break;
        }
        if !approved_beta {
            if let (Some(_), Some(index)) = approvals {
                assert!(a.merge_queue.is_head && b.merge_queue.is_head);
                approve(deploy, config, beta, index);
                approved_beta = true;
            }
        } else if !approved_alpha && b.claim.closure.is_some() {
            assert_eq!(common::worktree::checkout(deploy), original);
            assert!(a.merge_queue.is_head && b.merge_queue.position.is_none());
            approve(
                deploy,
                config,
                alpha,
                approvals.0.expect("alpha 仍應等待核准"),
            );
            approved_alpha = true;
        }
        assert!(
            Instant::now() < deadline,
            "等待合併逾時 {:?} {:?} {}",
            facts::load_derived_view(db, alpha),
            facts::load_derived_view(db, beta),
            common::daemon::stderr_text(&daemon)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(approved_alpha && approved_beta);
}

fn submit_alpha(
    alpha: &TestRuntime,
    config: &DaemonConfig,
    scenario: &serde_json::Value,
) -> (
    thala_store::connection::StoreConnectionReceipt,
    ClaimId,
    String,
) {
    let discovery = common::discovery::run_fake_discovery(alpha, scenario, 1).unwrap();
    let db = common::launch::open_test_store(alpha).unwrap();
    let submitted = submit(&db, alpha, config, alpha, ALPHA);
    let a = submitted.claim;
    let available = submitted.authorization.allowed_agent_models;
    write::persist_discovery_batch(
        &db,
        &SnapshotBody::AgentCapability {
            available,
            discovered: discovery,
        },
        None,
        now(),
    )
    .unwrap();
    let instance =
        write::record_runtime_instance(&db, RuntimeInstanceSource::Injected, "ri-wp7-test", now())
            .unwrap()
            .runtime_instance_id;
    (db, a, instance)
}

#[test]
fn single_repo_upgrades_and_resumes_both_claims_on_the_same_store() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, scenario) = setup(&alpha);
    let (db, a, instance) = submit_alpha(&alpha, &config, &scenario);
    tick(&alpha, &config, &instance);
    let old = facts::load_claim_facts(&db, &a).unwrap();
    assert_eq!(old.gates.len(), 2);
    assert_eq!(old.jobs.len(), 1, "{:?}", facts::load_derived_view(&db, &a));
    assert_eq!(old.jobs[0].stage.as_ref(), "build");
    assert_eq!(old.resources.subscription_reservations.len(), 1);
    drop(db);

    register_both(&mut config, &alpha, &beta);
    let db = common::launch::open_test_store(&alpha).unwrap();
    let b = submit(&db, &alpha, &config, &beta, BETA).claim;
    tick(&alpha, &config, &instance);
    let first = facts::load_claim_facts(&db, &a).unwrap();
    let second = facts::load_claim_facts(&db, &b).unwrap();
    assert_eq!(first.gates, old.gates);
    assert_eq!(first.gate_sources, old.gate_sources);
    assert_eq!(first.ledger, old.ledger);
    assert_eq!(first.jobs, old.jobs);
    assert_eq!(second.gates.len(), 2);
    assert_ne!(first.gates, second.gates);
    assert_eq!(
        second.jobs.len(),
        1,
        "{:?}",
        facts::load_derived_view(&db, &b)
    );
    assert_eq!(second.jobs[0].stage.as_ref(), "build");
    let slots = facts::load_slot_usage(&db).unwrap();
    assert_eq!(slots.pending_ready_global, 2);
    assert_eq!(slots.pending_ready_per_subscription.get("codex"), Some(&2));
    assert_eq!(first.resources.subscription_reservations.len(), 2);
    drop(db);

    tick(&alpha, &config, &instance);
    let db = common::launch::open_test_store(&alpha).unwrap();
    assert_eq!(facts::load_slot_usage(&db).unwrap(), slots);
    for (before, checkout) in [(&first, &alpha), (&second, &beta)] {
        let restored = facts::load_claim_facts(&db, &before.claim.id).unwrap();
        assert_eq!(
            restored.merge_queue.current_tip,
            common::worktree::checkout(checkout)
        );
        assert_eq!(restored.gate_sources.len(), 2);
        assert!(restored
            .gate_sources
            .values()
            .all(|tip| *tip == restored.merge_queue.current_tip));
        assert_eq!(restored.gates, before.gates);
        assert_eq!(restored.jobs, before.jobs);
        assert_eq!(restored.ledger, before.ledger);
        assert!(restored
            .resources
            .subscription_reservations
            .iter()
            .any(|entry| {
                entry.job == restored.jobs[0].r#ref && entry.slot && entry.released_seq.is_none()
            }));
        assert_eq!(
            restored.resources.subscription_reservations,
            before.resources.subscription_reservations
        );
        assert_eq!(
            restored
                .ledger
                .iter()
                .filter(|entry| entry.kind == LedgerKind::Reserve)
                .count(),
            1
        );
    }

    complete(&alpha, &config, &db, &a, &b);
    for (initial, checkout) in [(&first, &alpha), (&second, &beta)] {
        let done = facts::load_claim_facts(&db, &initial.claim.id).unwrap();
        let Some(Closure::Done(record)) = &done.claim.closure else {
            panic!("claim {} 未完成", initial.claim.id);
        };
        assert!(done.merge_queue.position.is_none());
        assert_eq!(done.gates, initial.gates);
        assert_eq!(done.gate_sources, initial.gate_sources);
        assert_ne!(record.merge_commit, initial.merge_queue.current_tip);
        let git = thala_git::cli::GitCli::open(&checkout.repo_dir).unwrap();
        assert_eq!(
            git.resolve_ref("refs/heads/main").unwrap().unwrap(),
            record.merge_commit
        );
        assert_eq!(
            facts::load_merge_intent(&db, &record.merge_operation)
                .unwrap()
                .unwrap()
                .planned_commit,
            record.merge_commit
        );
        for stage in ["build", "unit-gate", "review", "integration-gate"] {
            assert!(
                done.jobs.iter().any(|job| job.stage.as_ref() == stage
                    && matches!(job.state, JobState::Terminal { collected: true })),
                "{stage} 尚未完成"
            );
        }
        assert_eq!(
            done.jobs
                .iter()
                .filter(|j| j.stage.as_ref() == "build")
                .count(),
            1
        );
        assert_eq!(
            done.ledger
                .iter()
                .filter(|entry| entry.reservation == initial.jobs[0].reservation
                    && entry.kind == LedgerKind::Settle)
                .count(),
            1
        );
        assert!(done
            .resources
            .subscription_reservations
            .iter()
            .all(|r| r.released_seq.is_some()));
    }
    let slots = facts::load_slot_usage(&db).unwrap();
    assert_eq!(slots.pending_ready_global, 0);
    assert_eq!(slots.launched_global, 0);
    let audit = facts::load_reservation_audit(&db, now()).unwrap();
    assert!(!audit.is_empty());
    assert!(
        audit.iter().all(|row| row.open_total == 0
            && row.budgets_over_limit.is_empty()
            && row.double_settled.is_empty()
            && row.orphan_reservations.is_empty()),
        "{audit:?}"
    );
}
