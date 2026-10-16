#![cfg(all(feature = "test-support", target_os = "linux"))]

mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::Surface;
use thala_domain::closure::Closure;
use thala_domain::decision::DecisionKind;
use thala_domain::evidence::{EvidenceProducer, EvidenceSubject, EvidenceVerdict};
use thala_domain::git_operation::{GitOperationKind, GitOperationResult};
use thala_domain::ids::{BudgetId, Seq};
use thala_domain::next_step::Question;
use thala_domain::projection::{DerivedViewRecord, DoctorView, SubmitRecord};
use thala_domain::snapshot::SnapshotKind;
use thala_testkit::builders::ClaimFactsBuilder;

// F-MQ7. Run on Linux with:
// cargo test -p thala-daemon --features test-support --test m4_merge -- --nocapture
// Linux container integration: docker/tests/wp9-linux.sh
// ci-release acceptance (formal UID layout): docker/tests/wp9.sh CI_RELEASE_IMAGE
// No fixture writes candidates, jobs, evidence, decisions, or merge results to SQLite.
#[test]
fn e0_development_claim_reaches_done_via_local_merge() {
    e0_development(false);
}

// Same acceptance through the real daemon, including monitor startup. Requires Unix sockets.
#[test]
fn e0_development_claim_reaches_done_via_local_merge_with_daemon() {
    e0_development(true);
}

fn e0_development(with_daemon: bool) {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::cli::config(&runtime).unwrap();
    config.core_uid = None;
    config.persona_uids.clear();
    config.tick_interval_ms = 100;
    config.retention_secs = 0;
    config.worktree_capacity = 8;
    config.repo_id = "repo".into();
    // TestRuntime's unrelated empty worktree stub is not part of this scenario.
    fs::remove_dir(Path::new(&config.paths.worktree_root).join("job-test")).unwrap();
    let mut template = ClaimFactsBuilder::new("wp9-e0").build();
    template
        .authorization
        .allowed_agent_models
        .iter_mut()
        .filter(|model| model.harness == "claude")
        .for_each(|model| model.model = "claude-haiku-5-5".into());
    template.authorization.same_uid_opt_in = true;
    template.authorization.max_concurrent_jobs_global = 8;
    template.authorization.allowed_git_operations.extend([
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::DeleteBranch,
        GitOperationKind::RecycleCandidateRef,
    ]);
    for gate in &mut template.gates {
        // Both gates actually inspect the candidate checkout, which the base lacks.
        gate.how_to_execute = "gate.py".into();
        gate.required_environment = "runner=worktree-exec\npackage=wp9_candidate".into();
        gate.evidence_surfaces = if gate.id.as_ref() == "unit" {
            [Surface::WorkDiff, Surface::Spec].into()
        } else {
            [Surface::IntegrationTree, Surface::Base, Surface::Spec].into()
        };
        let directory = runtime.repo_dir.join(".thala/gates");
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join(format!("{}.json", gate.id)),
            serde_json::to_vec(gate).unwrap(),
        )
        .unwrap();
    }
    fs::write(runtime.repo_dir.join("gate.py"), "from pathlib import Path\nimport wp9_candidate\nassert Path('wp9-output.txt').read_text().strip() == wp9_candidate.EXPECTED\n").unwrap();
    fs::write(
        runtime.repo_dir.join("wp9_candidate.py"),
        "EXPECTED = 'WP9 candidate'\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", ".thala"]).unwrap();
    runtime
        .git_fixture(&["add", "gate.py", "wp9_candidate.py"])
        .unwrap();
    runtime
        .git_fixture(&["commit", "-m", "E0 gate definitions"])
        .unwrap();
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let old_tip = git.resolve_ref("refs/heads/main").unwrap().unwrap();
    let submit = SubmitRecord {
        claim: template.claim.id.clone(),
        issue: None,
        repo: "repo".into(),
        target_branch: "main".into(),
        spec: template.spec,
        authorization: template.authorization,
        budget: Budget::new(
            BudgetId::from("wp9-e0-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(template.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
        workflow: template.workflow.kind,
    };
    let input = runtime.root.path().join("submit.json");
    fs::write(&input, serde_json::to_vec(&submit).unwrap()).unwrap();
    let output = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().unwrap()],
    )
    .unwrap();
    assert!(output.status.success(), "submit: {output:?}");
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    for table in ["plans", "candidates", "evidence", "jobs", "decisions"] {
        let count: i64 = connection
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "submit must start without seeded {table}");
    }
    let mut plan = template.plan.take().unwrap();
    let workflow: thala_domain::workflow::Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    plan.workflow = workflow.identity();
    plan.skill_list_digest = thala_daemon::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        Seq(0),
    )
    .unwrap()
    .list_digest();
    plan.required_closing_operations
        .insert(GitOperationKind::DeleteBranch);
    plan.required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    // Three paid-lane invocations, all handled by the local fake executable: planner,
    // builder, independent reviewer. Gate invocations use the real shell runner.
    let sequence = runtime.root.path().join("sequence");
    let scenario = serde_json::json!({
        "harness_from_executable": true, "paid_call": false,
        "login_status": "Logged in", "claude_login_status": "{\"loggedIn\":true}",
        "claude_assistant_identity": true,
        "codex_quota_output": "available", "claude_quota_output": "available",
        "codex_rollout_models": ["gpt-6-luna"],
        "codex_thread_id": "wp9-e0",
        "launch_sequence_state": sequence,
        "launch_sequence": [
            {"status": "success", "payload": plan},
            {"status": "success", "model": "gpt-6-luna", "payload": {},
             "write_file": "wp9-output.txt", "write_content": "WP9 candidate\n",
             "git_actions": [["add", "wp9-output.txt"], ["commit", "-m", "E0 candidate"]]},
            {"status": "success", "model": "claude-haiku-5-5", "payload": {"findings": []},
             "write_file": null, "git_actions": []}
        ]
    });
    common::cli::configure_fake_discovery(&runtime, &mut config, &scenario).unwrap();
    let discoveries = common::discovery::run_fake_discovery(&runtime, &scenario, 1).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: submit.authorization.allowed_agent_models.clone(),
            discovered: discoveries.clone(),
        },
        None,
        now,
    )
    .unwrap();
    let discoveries = discoveries
        .into_iter()
        .map(|record| (record.harness, record))
        .collect();
    let mut daemon = with_daemon.then(|| common::daemon::spawn_daemon(&runtime, &config).unwrap());
    let instance = if with_daemon {
        String::new()
    } else {
        thala_store::write::record_runtime_instance(
            &connection,
            thala_domain::job::RuntimeInstanceSource::Injected,
            "wp9-e0",
            now,
        )
        .unwrap()
        .runtime_instance_id
    };
    let core = (!with_daemon)
        .then(|| common::core_loop::spawn_core(&runtime, &config, &instance).unwrap());
    let process_tree = common::cli::ProcessTree::new();
    let mut wrappers = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut approved = false;
    let mut last_phase = String::new();
    loop {
        if let Some(daemon) = daemon.as_mut() {
            assert!(
                daemon.try_wait().unwrap().is_none(),
                "daemon stopped before Done"
            );
        } else {
            let mut doctor = Vec::new();
            thala_daemon::launch::launch_ready_jobs(
                &config,
                &connection,
                &instance,
                Some(thala_domain::job::JobIsolation::SameUidOptIn),
                &discoveries,
                &mut doctor,
                &mut wrappers,
                &process_tree,
            )
            .unwrap();
            if !doctor.is_empty() {
                eprintln!("E0 launch: {doctor:?}");
            }
            for wrapper in &mut wrappers {
                let _ = wrapper.try_wait().unwrap();
            }
            for job in thala_store::facts::load_launched_jobs_awaiting_exit(&connection).unwrap() {
                let path = Path::new(&config.paths.runtime_root).join(format!(
                    "job-{}@{}/runtime.json",
                    job.r#ref.job, job.r#ref.attempt
                ));
                if let Ok(runtime) =
                    thala_daemon::envelope_io::read_json::<thala_domain::job::RuntimeRecord>(path)
                {
                    let outcome =
                        thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime);
                    thala_daemon::rediscover::record_confirmed_exit(
                        &connection,
                        &job.r#ref,
                        &runtime,
                        outcome,
                        "tree_exited",
                    )
                    .unwrap();
                }
            }
            // The daemon performs this sweep every iteration, including before Close:
            // terminal worktrees must leave before Core can finish required DeleteBranch.
            thala_daemon::worktree::worktree_reconcile(&config, &connection, e0_now());
        }
        let facts = match thala_store::facts::load_claim_facts(&connection, &submit.claim) {
            Ok(facts) => facts,
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "Core did not bootstrap facts: {error}"
                );
                thread::sleep(Duration::from_millis(25));
                continue;
            }
        };
        let phase = format!(
            "plan={} jobs={:?} view={:?}",
            facts.plan.is_some(),
            facts
                .jobs
                .iter()
                .map(|job| (&job.stage, &job.state))
                .collect::<Vec<_>>(),
            thala_store::facts::load_derived_view(&connection, &submit.claim)
                .unwrap()
                .map(|view| view.rendered)
        );
        if phase != last_phase {
            eprintln!(
                "E0: {phase}; view={:?}; evidence={:?}",
                thala_store::facts::load_derived_view(&connection, &submit.claim)
                    .unwrap()
                    .map(|view| view.rendered),
                facts
                    .evidence
                    .iter()
                    .map(|evidence| (&evidence.producer, &evidence.verdict))
                    .collect::<Vec<_>>()
            );
            last_phase = phase;
        }
        assert!(
            facts
                .pending_results
                .iter()
                .all(|result| !matches!(result.outcome, thala_domain::job::JobOutcome::Failed(_))),
            "E0 job failed: failed={:?}; logs={}; core={:?}",
            facts
                .pending_results
                .iter()
                .filter(|result| matches!(result.outcome, thala_domain::job::JobOutcome::Failed(_)))
                .map(|result| (&result.binding.job, &result.outcome))
                .collect::<Vec<_>>(),
            e0_logs(Path::new(&config.paths.runtime_root)),
            core.as_ref().map(|core| core.stderr_diagnostics())
        );
        if facts.claim.closure.is_some() {
            break;
        }
        if !approved {
            if let Some(view) =
                thala_store::facts::load_derived_view(&connection, &submit.claim).unwrap()
            {
                let view: DerivedViewRecord = view;
                if let Some(index) = view
                    .questions
                    .iter()
                    .position(|q| matches!(q, Question::FinalApproval(_)))
                {
                    // Approval is a real CLI request, applied by the next Core tick.
                    assert!(facts
                        .candidates
                        .iter()
                        .any(|candidate| candidate.accepted.is_some()));
                    assert!(facts.evidence.iter().any(|evidence| matches!(
                        evidence.producer,
                        EvidenceProducer::Reviewer { .. }
                    ) && evidence.verdict
                        == EvidenceVerdict::Pass));
                    let answer = runtime.root.path().join("approve.json");
                    fs::write(&answer, b"\"approve\"").unwrap();
                    let output = common::cli::run(
                        &runtime,
                        &config,
                        &[
                            "decide",
                            "--claim",
                            submit.claim.as_ref(),
                            "--question",
                            &index.to_string(),
                            "--answer",
                            answer.to_str().unwrap(),
                        ],
                    )
                    .unwrap();
                    assert!(output.status.success(), "decide: {output:?}");
                    approved = true;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "E0 did not reach Done; view={:?}; refusals={:?}; logs={}; core={:?}",
            thala_store::facts::load_derived_view(&connection, &submit.claim).unwrap(),
            thala_store::facts::load_launch_refusals(&connection, &submit.claim).unwrap(),
            e0_logs(Path::new(&config.paths.runtime_root)),
            core.as_ref().map(|core| core.stderr_diagnostics())
        );
        thread::sleep(Duration::from_millis(25));
    }
    assert!(approved, "E0 must pass through CLI final approval");
    let facts = thala_store::facts::load_claim_facts(&connection, &submit.claim).unwrap();
    let Some(Closure::Done(done)) = &facts.claim.closure else {
        panic!("E0 must close Done");
    };
    assert!(facts.plan.is_some(), "planner output must be adopted");
    for stage in [
        "planning",
        "build",
        "unit-gate",
        "review",
        "integration-gate",
    ] {
        assert!(
            facts.jobs.iter().any(|job| job.stage.as_ref() == stage
                && matches!(
                    job.state,
                    thala_domain::job::JobState::Terminal { collected: true }
                )),
            "missing completed stage {stage}"
        );
    }
    let merges = facts
        .git_operations
        .iter()
        .filter(|op| op.kind == GitOperationKind::Merge)
        .collect::<Vec<_>>();
    assert_eq!(merges.len(), 1);
    assert!(matches!(
        merges[0].result,
        Some(GitOperationResult::Succeeded { .. })
    ));
    assert_ne!(done.merge_commit, old_tip);
    assert_eq!(
        git.resolve_ref("refs/heads/main").unwrap(),
        Some(done.merge_commit.clone())
    );
    let intent = thala_store::facts::load_merge_intent(&connection, &merges[0].id)
        .unwrap()
        .unwrap();
    assert_eq!(intent.planned_commit, done.merge_commit);
    assert!(facts.evidence.iter().any(|evidence| evidence.subject
        == EvidenceSubject::ShipCandidate(done.ship_candidate.clone())
        && evidence.verdict == EvidenceVerdict::Pass));
    assert!(facts
        .decisions
        .iter()
        .any(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_))));
    let queue_entries: i64 = connection
        .query_row(
            "SELECT count(*) FROM merge_queue WHERE claim_id = ?1",
            [submit.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(queue_entries, 0, "HeadMerged must release the queue");
    loop {
        if !with_daemon {
            thala_daemon::worktree::worktree_reconcile(&config, &connection, e0_now());
        }
        let output = common::cli::run(&runtime, &config, &["doctor"]).unwrap();
        assert!(output.status.success(), "doctor: {output:?}");
        let doctor: DoctorView = serde_json::from_slice(&output.stdout).unwrap();
        let refs = thala_store::facts::load_ship_refs(&connection, false).unwrap();
        if doctor.orphan_worktrees == 0
            && doctor.residual_local_branches == 0
            && doctor.temporary_refs == 0
            && !refs.is_empty()
            && refs
                .iter()
                .all(|reference| reference.recycled_seq.is_some())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Cleanup Zero not reached: {doctor:?}, ship refs={refs:?}"
        );
        thread::sleep(Duration::from_millis(25));
    }
    assert!(git.for_each_ref("refs/thala/ship/").unwrap().is_empty());
    assert!(git.for_each_ref("refs/heads/thala/").unwrap().is_empty());
    assert_eq!(fs::read_to_string(sequence).unwrap(), "3");
    assert!(
        thala_store::facts::load_claim_facts(&connection, &submit.claim)
            .unwrap()
            .snapshots
            .contains_key(&SnapshotKind::GitTargetTip)
    );
}

fn e0_logs(runtime_root: &Path) -> String {
    let mut logs = String::new();
    for directory in fs::read_dir(runtime_root).unwrap().flatten() {
        if let Ok(files) = fs::read_dir(directory.path()) {
            for file in files.flatten() {
                if matches!(
                    file.file_name().to_str(),
                    Some("stdout.log" | "stderr.log" | "wrapper.stderr.log" | "terminal.json")
                ) {
                    logs.push_str(&format!(
                        "{}: {}\n",
                        file.path().display(),
                        fs::read_to_string(file.path()).unwrap_or_default()
                    ));
                }
            }
        }
    }
    logs
}

fn e0_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

// F-MQ7's release driver feeds these standard contracts through the real CLI/harness.
#[test]
fn e0_ci_release_inputs_follow_development_contract() {
    let submit: SubmitRecord = serde_json::from_str(include_str!(
        "../../../docker/tests/fixtures/wp9-submit.json"
    ))
    .unwrap();
    let plan: thala_domain::plan::Plan =
        serde_json::from_str(include_str!("../../../docker/tests/fixtures/wp9-plan.json")).unwrap();
    let workflow: thala_domain::workflow::Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    assert!(submit.spec.validate().is_ok());
    assert!(!submit.authorization.same_uid_opt_in);
    assert_eq!(plan.claim, submit.claim);
    assert_eq!(plan.workflow, workflow.identity());
    assert!(matches!(
        thala_domain::plan::validate_plan(&plan, &submit.spec, &workflow),
        thala_domain::plan::PlanValidation::Valid
    ));
    for raw in [
        include_str!("../../../docker/tests/fixtures/wp9-gate-unit.json"),
        include_str!("../../../docker/tests/fixtures/wp9-gate-integration.json"),
    ] {
        let gate: thala_domain::gate::Gate = serde_json::from_str(raw).unwrap();
        assert!(plan
            .gate_pins
            .iter()
            .any(|pin| pin.identity() == gate.identity()));
        assert!(gate.required_environment.contains("runner=worktree-exec"));
        assert_eq!(gate.ship_required, gate.id.as_ref() == "integration");
    }
}
