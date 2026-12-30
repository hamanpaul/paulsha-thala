//! 單 repo 已派工後，沿用 SQLite 改成兩個 checkout，重啟 Core 再核對原有紀錄。
#![cfg(all(feature = "test-support", target_os = "linux"))]
mod common;

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use common::TestRuntime;
use thala_daemon::config::{DaemonConfig, RepoConfig};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerKind, Units};
use thala_domain::candidate::Surface;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{BudgetId, ClaimId, Seq};
use thala_domain::job::RuntimeInstanceSource;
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
) -> ClaimId {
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
    fs::write(checkout.repo_dir.join(format!("check_{name}.py")),format!(
        "from pathlib import Path\nimport expected\nassert expected.REPO == '{name}'\nassert Path('output.txt').read_text().strip() == 'built'\n"
    )).unwrap();
    checkout.git_fixture(&["add", "."]).unwrap();
    checkout.git_fixture(&["commit", "-qm", name]).unwrap();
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
    request.claim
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

#[test]
fn single_repo_upgrades_and_resumes_both_claims_on_the_same_store() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&alpha).unwrap();
    config.core_uid = None;
    config.persona_uids.clear();
    config.repo_id = ALPHA.into();
    config.worktree_capacity = 8;
    config.retention_secs = 0;
    fs::remove_dir(Path::new(&config.paths.worktree_root).join("job-test")).unwrap();
    let scenario = serde_json::json!({
        "harness_from_executable": true, "paid_call": false,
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
    common::cli::configure_fake_discovery(&alpha, &mut config, &scenario).unwrap();
    let discovery = common::discovery::run_fake_discovery(&alpha, &scenario, 1).unwrap();
    let db = common::launch::open_test_store(&alpha).unwrap();
    let a = submit(&db, &alpha, &config, &alpha, ALPHA);
    let mut available = ClaimFactsBuilder::new("models")
        .build()
        .authorization
        .allowed_agent_models;
    available
        .iter_mut()
        .find(|m| m.harness == "claude")
        .unwrap()
        .model = "claude-haiku-5-5".into();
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
    tick(&alpha, &config, &instance);
    let old = facts::load_claim_facts(&db, &a).unwrap();
    assert_eq!(old.gates.len(), 2);
    assert_eq!(old.jobs.len(), 1, "{:?}", facts::load_derived_view(&db, &a));
    assert_eq!(old.jobs[0].stage.as_ref(), "build");
    assert_eq!(old.resources.subscription_reservations.len(), 1);
    drop(db);

    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = [(BETA, &beta), (ALPHA, &alpha)]
        .into_iter()
        .map(|(repo, checkout)| RepoConfig {
            repo_id: repo.into(),
            repo_dir: checkout.repo_dir.to_str().unwrap().into(),
            target_branch: Some("main".into()),
            forge: None,
        })
        .collect();
    config.validate().unwrap();
    let db = common::launch::open_test_store(&alpha).unwrap();
    let b = submit(&db, &alpha, &config, &beta, BETA);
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
    assert_eq!(facts::load_slot_usage(&db).unwrap().pending_ready_global, 2);
    assert_eq!(first.resources.subscription_reservations.len(), 2);
    drop(db);

    tick(&alpha, &config, &instance);
    let db = common::launch::open_test_store(&alpha).unwrap();
    for (before, checkout) in [(&first, &alpha), (&second, &beta)] {
        let restored = facts::load_claim_facts(&db, &before.claim.id).unwrap();
        assert_eq!(
            restored.merge_queue.current_tip,
            common::worktree::checkout(checkout)
        );
        assert_eq!(restored.jobs, before.jobs);
        assert_eq!(restored.ledger, before.ledger);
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
}
