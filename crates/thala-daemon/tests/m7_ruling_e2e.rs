#![cfg(all(feature = "test-support", target_os = "linux"))]
//! 裁定與修訂 spec 的完整流程（#118、#189），以真正的 daemon、CLI、Git 與假 harness 從送件走到合併。
//!
//! 審查只要求改 commit 訊息 → builder 只新增 commit → 主 agent 附說明裁定 → 審查認為 spec 有問題 →
//! 修訂 spec → 重新規劃一次 → builder 產出相同內容 → 依新版審查 → 合併。
mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::Surface;
use thala_domain::closure::Closure;
use thala_domain::decision::DecisionKind;
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{BudgetId, Seq};
use thala_domain::job::{BuilderBlockerKind, JobOutcome};
use thala_domain::next_step::Question;
use thala_domain::projection::SubmitRecord;
use thala_testkit::builders::ClaimFactsBuilder;

const TRAILER: &str = "commit 缺少 trailer，請在檔案內容不變的前提下補齊";
const AMBIGUOUS: &str = "spec 沒有說明輸出檔的用途";
const NOTE: &str = "commit 訊息由主 agent 處理，不用再改";

#[test]
fn ruling_and_spec_revision_reach_done() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::cli::config(&runtime).unwrap();
    config.core_uid = None;
    config.persona_uids.clear();
    config.tick_interval_ms = 100;
    config.retention_secs = 0;
    config.worktree_capacity = 8;
    config.repo_id = "repo".into();
    fs::remove_dir(Path::new(&config.paths.worktree_root).join("job-test")).unwrap();

    let mut template = ClaimFactsBuilder::new("m7-ruling").build();
    template
        .authorization
        .allowed_agent_models
        .iter_mut()
        .filter(|model| model.harness == "claude")
        .for_each(|model| model.model = "claude-haiku-5-5".into());
    template.authorization.same_uid_opt_in = true;
    template.authorization.max_concurrent_jobs_global = 8;
    // 內容不變的修復不能扣重試，所以一次重試就該足夠。
    template.authorization.retry_limit = 1;
    template.authorization.allowed_git_operations.extend([
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::DeleteBranch,
        GitOperationKind::RecycleCandidateRef,
    ]);
    let directory = runtime.repo_dir.join(".thala/gates");
    fs::create_dir_all(&directory).unwrap();
    for gate in &mut template.gates {
        gate.how_to_execute = "gate.py".into();
        gate.required_environment = "runner=worktree-exec\npackage=ruled".into();
        gate.evidence_surfaces = if gate.id.as_ref() == "unit" {
            [Surface::WorkDiff, Surface::Spec].into()
        } else {
            [Surface::IntegrationTree, Surface::Base, Surface::Spec].into()
        };
        let path = directory.join(format!("{}.json", gate.id));
        fs::write(path, serde_json::to_vec(gate).unwrap()).unwrap();
    }
    fs::write(runtime.repo_dir.join("ruled.py"), "EXPECTED = 'ruled'\n").unwrap();
    fs::write(
        runtime.repo_dir.join("gate.py"),
        "from pathlib import Path\nimport ruled\nassert Path('output.txt').read_text().strip() == ruled.EXPECTED\n",
    )
    .unwrap();
    runtime
        .git_fixture(&["add", ".thala", "gate.py", "ruled.py"])
        .unwrap();
    runtime.git_fixture(&["commit", "-m", "gates"]).unwrap();

    let submit = SubmitRecord {
        claim: template.claim.id.clone(),
        issue: None,
        repo: "repo".into(),
        target_branch: "main".into(),
        spec: template.spec,
        authorization: template.authorization,
        budget: Budget::new(
            BudgetId::from("m7-ruling-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(template.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
        workflow: template.workflow.kind,
    };
    let claim = submit.claim.as_ref();
    let input = runtime.root.path().join("input.json");
    let run = |config: &_, args: &[&str], body: &serde_json::Value| {
        fs::write(&input, serde_json::to_vec(body).unwrap()).unwrap();
        let mut args = args.to_vec();
        args.push(input.to_str().unwrap());
        let output = common::cli::run(&runtime, config, &args).unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    run(
        &config,
        &["submit", "--file"],
        &serde_json::to_value(&submit).unwrap(),
    );

    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let workflow: thala_domain::workflow::Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    let mut plan = template.plan.take().unwrap();
    plan.workflow = workflow.identity();
    plan.skill_list_digest = thala_daemon::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        Seq(0),
    )
    .unwrap()
    .list_digest();
    plan.required_closing_operations.extend([
        GitOperationKind::DeleteBranch,
        GitOperationKind::CreateCandidateRef,
    ]);
    let mut revised_plan = plan.clone();
    revised_plan.revision += 1;
    revised_plan.spec_version += 1;

    let build = serde_json::json!({
        "status": "success", "model": "gpt-6-luna", "payload": {},
        "write_file": "output.txt", "write_content": "ruled\n",
        "git_actions": [["add", "output.txt"], ["commit", "-m", "產出"]]
    });
    let review = |findings: serde_json::Value| {
        serde_json::json!({
            "status": "success", "model": "claude-haiku-5-5",
            "payload": {"findings": findings}, "write_file": null, "git_actions": []
        })
    };
    let scenario = serde_json::json!({
        "harness_from_executable": true, "paid_call": false,
        "login_status": "Logged in", "claude_login_status": "{\"loggedIn\":true}",
        "claude_assistant_identity": true,
        "codex_quota_output": "available", "claude_quota_output": "available",
        "codex_rollout_models": ["gpt-6-luna"], "codex_thread_id": "m7-ruling",
        "launch_sequence_state": runtime.root.path().join("sequence"),
        "launch_sequence": [
            {"status": "success", "payload": plan},
            build,
            review(serde_json::json!([{"id": TRAILER, "disposition": "repair"}])),
            {"status": "success", "model": "gpt-6-luna", "payload": {"summary": "補上 trailer"},
             "write_file": null, "git_actions": [["commit", "--allow-empty", "-m", "補 trailer"]]},
            review(serde_json::json!([{"id": AMBIGUOUS, "disposition": "spec_issue"}])),
            {"status": "success", "payload": revised_plan},
            build,
            review(serde_json::json!([])),
        ]
    });
    common::cli::configure_fake_discovery(&runtime, &mut config, &scenario).unwrap();
    let discovered = common::discovery::run_fake_discovery(&runtime, &scenario, 1).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: submit.authorization.allowed_agent_models.clone(),
            discovered,
        },
        None,
        now,
    )
    .unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut step = 0;
    let done = loop {
        let view = thala_store::facts::load_derived_view(&connection, &submit.claim).unwrap();
        let facts = thala_store::facts::load_claim_facts(&connection, &submit.claim);
        if daemon.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            panic!(
                "第 {step} 步沒有前進：{:?}\n{:?}\n{}",
                view.map(|view| view.rendered),
                facts.map(|facts| results(&facts)),
                common::daemon::stderr_text(&daemon)
            );
        }
        if let Ok(facts) = facts {
            assert!(
                facts
                    .pending_results
                    .iter()
                    .all(|result| matches!(result.outcome, JobOutcome::Completed { .. })),
                "{:?}",
                results(&facts)
            );
            if let Some(closure) = &facts.claim.closure {
                assert!(matches!(closure, Closure::Done(_)), "{closure:?}");
                break facts;
            }
        }
        let asked = view.and_then(|view| view.questions.into_iter().next());
        let decide = ["decide", "--claim", claim, "--question", "0", "--answer"];
        match (step, asked) {
            (0, Some(Question::BuilderBlocker { blocker, .. })) => {
                assert_eq!(blocker.kind, BuilderBlockerKind::NotFixableByFileChanges);
                assert_eq!(blocker.finding, TRAILER);
                let ruling = serde_json::json!({"ruling": {
                    "disposition": {"dismissed": {"reason": "不在審查範圍"}}, "note": NOTE
                }});
                run(&config, &decide, &ruling);
                step = 1;
            }
            (1, Some(Question::ApproveSpecChange { .. })) => {
                let mut spec = submit.spec.clone();
                spec.version += 1;
                spec.scope.push_str("（output.txt 供後續流程讀取）");
                run(
                    &config,
                    &["submit", "--revise-spec", claim, "--file"],
                    &serde_json::to_value(&spec).unwrap(),
                );
                step = 2;
            }
            (2, Some(Question::FinalApproval(_))) => {
                run(&config, &decide, &serde_json::json!("approve"));
                step = 3;
            }
            _ => {}
        }
        thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(step, 3, "每一步都要經過主 agent");

    let attempts = |stage: &str| {
        done.jobs
            .iter()
            .filter(|job| job.stage.as_ref() == stage)
            .count()
    };
    assert_eq!(attempts("planning"), 2, "修訂 spec 後只重新規劃一次");
    assert_eq!((attempts("build"), attempts("review")), (3, 3));
    assert_eq!(done.claim.spec.version, submit.spec.version + 1);
    assert_eq!(done.candidates.len(), 1, "相同內容沿用既有 candidate");
    assert!(done.decisions.iter().any(|decision| matches!(
        &decision.kind,
        DecisionKind::SpecAdopted { spec, .. } if spec.version == submit.spec.version + 1
    )));

    // 裁定說明只交給裁定之後、修訂 spec 之前的 reviewer。
    let prompts = |stage: &str| {
        done.jobs
            .iter()
            .filter(|job| job.stage.as_ref() == stage)
            .map(|job| {
                let name = format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt);
                let path = Path::new(&config.paths.runtime_root).join(name);
                (
                    job.r#ref.attempt,
                    fs::read_to_string(path.join("prompt.md")).unwrap(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_values()
            .collect::<Vec<_>>()
    };
    let noted = |stage: &str| {
        prompts(stage)
            .iter()
            .map(|prompt| prompt.contains(NOTE))
            .collect::<Vec<_>>()
    };
    assert_eq!(noted("review"), [false, true, false]);
    let build = prompts("build");
    assert!(build[1].contains(TRAILER));
    assert!(
        !build[2].contains(TRAILER) && !build[2].contains(AMBIGUOUS),
        "依新版建置時不帶舊版的審查意見：{}",
        build[2]
    );
    assert!(build[2].contains("供後續流程讀取"));
}

fn results(facts: &ClaimFacts) -> Vec<String> {
    facts
        .pending_results
        .iter()
        .map(|result| format!("{:?} {:?}", result.binding.job, result.outcome))
        .collect()
}
