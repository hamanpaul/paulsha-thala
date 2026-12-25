#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use thala_domain::job::RuntimeInstanceSource;

struct RegressionDaemon(common::daemon::DaemonProcess);

impl Drop for RegressionDaemon {
    fn drop(&mut self) {
        match self.0.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {}
        }
        #[cfg(unix)]
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &self.0.id().to_string()])
            .status();
        // Only the daemon process ends, as SIGTERM does on Unix. A tree kill (`/T`) would also end the
        // job wrappers, which the tests expect to outlive the daemon and finish after their release.
        // A panicking test still tears the whole tree down, so no wrapper outlives a failed run.
        #[cfg(windows)]
        if std::thread::panicking() {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
                .status();
        } else {
            let _ = self.0.kill();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Ok(None) => break,
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn failed_builder_attempt(
    facts: &mut thala_domain::facts::ClaimFacts,
    template: &thala_domain::job::Job,
    attempt: u32,
    model: thala_domain::authorization::AgentModel,
    failure: thala_domain::job::FailureClass,
) -> thala_domain::job::Job {
    use thala_domain::job::{JobOutcome, JobRef, JobResult, JobResultBinding, JobState};

    let runtime_instance_id = facts.current_runtime_instance_id.clone();
    let runtime = thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: runtime_instance_id.clone(),
        pid: u64::from(attempt) + 100,
        process_start_time: u64::from(attempt) + 200,
        process_group_id: u64::from(attempt) + 100,
        nonce: format!("f-r1-builder-{attempt}"),
    };
    let mut job = template.clone();
    job.r#ref = JobRef {
        job: template.r#ref.job.clone(),
        attempt,
    };
    job.agent_model = model.clone();
    job.generation = attempt;
    job.input.expected_build = None;
    job.input.candidate_input = None;
    job.state = JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(runtime);
    facts.jobs.push(job.clone());
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id,
            resolved_agent_model: model,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq: thala_domain::ids::Seq(facts.observed_seq.0 + u64::from(attempt)),
        terminal_exit: (failure != thala_domain::job::FailureClass::ProcessCrash).then_some(1),
    });
    job
}

fn continue_live_claim(
    facts: &thala_domain::facts::ClaimFacts,
    runtime: &common::TestRuntime,
) -> thala_domain::next_step::NextStep {
    match thala_domain::next_step::derive_next_step(
        facts,
        &thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git"),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("recoverable builder failure must leave claim open: {closure:?}")
        }
    }
}

fn assert_no_blocked_step(step: &thala_domain::next_step::NextStep) {
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, thala_domain::next_step::NextAction::Blocked { .. })),
        "recoverable failure must not block the claim: {step:#?}"
    );
}

fn ready_builder_retry(
    step: &thala_domain::next_step::NextStep,
    attempt: u32,
) -> thala_domain::next_step::ReadyJob {
    step.actions()
        .iter()
        .find_map(|action| match action {
            thala_domain::next_step::NextAction::ReadyJob(job)
                if job.stage.as_ref() == "build" && job.attempt == attempt =>
            {
                Some(job.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected build#{attempt} dispatch: {step:#?}"))
}

#[test]
fn c3_1306_live_recoverable_failures_never_block() {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::workflow::{KindParams, WorkflowKind};
    use thala_testkit::builders::{builder_model, reviewer_model, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated F-R1 runtime");
    let failure_sequence = [
        ("rate_limited", thala_domain::job::FailureClass::RateLimited),
        ("timeout", thala_domain::job::FailureClass::Timeout),
        (
            "weekly_quota_exhausted",
            thala_domain::job::FailureClass::WeeklyQuotaExhausted,
        ),
        (
            "process_crash",
            thala_domain::job::FailureClass::ProcessCrash,
        ),
    ];
    let sequence_state = runtime.root.path().join("f-r1-sequence.state");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "launch_sequence_state": sequence_state,
            "launch_sequence": failure_sequence.iter().map(|(status, _)| {
                serde_json::json!({"status": status})
            }).collect::<Vec<_>>(),
        }))
        .expect("write deterministic fake harness failure sequence");
    for (status, _) in failure_sequence {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"))
            .arg("exec")
            .env_clear()
            .env("THALA_FAKE_AS", "codex")
            .env("THALA_FAKE_SCENARIO", &scenario)
            .output()
            .expect("run fake harness sequence entry");
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).expect("fake output is UTF-8");
        assert!(stdout
            .to_ascii_lowercase()
            .contains(&status.replace('_', " ")));
        assert!(
            !stdout.contains("agent_model"),
            "failure output omits model identity"
        );
    }
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("f-r1-old-tree", "T0")
        .build();
    facts.candidates.clear();
    facts.evidence.clear();
    facts.candidate_refs.clear();
    facts.candidate_touched_paths.clear();
    facts.workflow.kind = WorkflowKind::SatisfyUntilDone;
    facts.workflow.params = KindParams::SatisfyUntilDone {};
    let identity = facts.workflow.identity();
    facts.claim.workflow = identity.clone();
    facts.plan.as_mut().expect("fixture has a plan").workflow = identity;
    // 改派（WeeklyQuotaExhausted）現在與 Retry 類合計：本序列計入 Timeout、改派、ProcessCrash 三次，
    // 上限需大於 3 才能維持「可恢復失敗不受阻」的原意。
    facts.authorization.retry_limit = 4;
    facts.current_runtime_instance_id = "ri-f-r1-live".into();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("f-r1-live-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("fixture budget matches claim"),
    );
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    if let Some(snapshot) = facts.snapshots.get(&SnapshotKind::GitTargetTip).cloned() {
        let SnapshotBody::GitTargetTip(mut tip) = snapshot.body else {
            panic!("fixture target tip has the expected body");
        };
        tip.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                snapshot.observed_seq,
                SnapshotBody::GitTargetTip(tip),
            )
            .expect("fixture Git target snapshot is valid"),
        );
    }
    let template = facts
        .jobs
        .iter()
        .find(|job| job.stage.as_ref() == "build")
        .expect("candidate helper supplies a builder job")
        .clone();
    facts.jobs.retain(|job| job.r#ref == template.r#ref);
    facts.pending_results.clear();
    let initial_model = builder_model();
    let alternative_model = reviewer_model();
    facts.resources.subscriptions = vec![
        SubscriptionAvailability {
            subscription: "primary".into(),
            agent_model: initial_model.clone(),
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: Some(5),
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        },
        SubscriptionAvailability {
            subscription: "alternate".into(),
            agent_model: alternative_model.clone(),
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        },
    ];

    let first = failed_builder_attempt(
        &mut facts,
        &template,
        1,
        initial_model.clone(),
        failure_sequence[0].1,
    );
    facts.jobs.retain(|job| job.r#ref != template.r#ref);
    facts.jobs.push(first);
    let rate_limited = continue_live_claim(&facts, &runtime);
    assert_no_blocked_step(&rate_limited);
    assert!(
        rate_limited.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
                    retry_after_secs: Some(5),
                    ..
                }
            )
        )),
        "RateLimited must wait for its retry-after snapshot: {rate_limited:#?}"
    );
    facts.resources.subscriptions[0].rate_limited_retry_after_secs = None;
    let retry_after_wait = continue_live_claim(&facts, &runtime);
    assert_no_blocked_step(&retry_after_wait);
    assert_eq!(
        ready_builder_retry(&retry_after_wait, 2).agent_model,
        initial_model
    );

    let timeout_job = failed_builder_attempt(
        &mut facts,
        &template,
        2,
        initial_model.clone(),
        failure_sequence[1].1,
    );
    let timeout_step = continue_live_claim(&facts, &runtime);
    assert_no_blocked_step(&timeout_step);
    assert_eq!(
        ready_builder_retry(&timeout_step, 3).stage,
        timeout_job.stage
    );
    assert!(timeout_step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            reason: thala_domain::next_step::ProduceReason::Retry,
            ..
        }
    )));

    let quota_job = failed_builder_attempt(
        &mut facts,
        &template,
        3,
        initial_model.clone(),
        failure_sequence[2].1,
    );
    let quota_step = continue_live_claim(&facts, &runtime);
    assert_no_blocked_step(&quota_step);
    let reassigned = ready_builder_retry(&quota_step, 4);
    assert_ne!(reassigned.agent_model, quota_job.agent_model);
    assert!(quota_step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            reason: thala_domain::next_step::ProduceReason::Reassign,
            ..
        }
    )));

    let crash_job = failed_builder_attempt(
        &mut facts,
        &template,
        4,
        reassigned.agent_model.clone(),
        failure_sequence[3].1,
    );
    let crash_step = continue_live_claim(&facts, &runtime);
    assert_no_blocked_step(&crash_step);
    assert_eq!(ready_builder_retry(&crash_step, 5).stage, crash_job.stage);
    assert!(crash_step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            reason: thala_domain::next_step::ProduceReason::Retry,
            ..
        }
    )));
    assert!(!format!("{crash_step:#?}")
        .to_ascii_lowercase()
        .contains("needs-human"));

    // Keep the scenario's intended no-model-observation property explicit: failures bind only
    // to the runtime-selected model and do not invent an observed model field.
}

/// Core 只依已採納的 plan 派工；fixture 的 Ready 列需要先採納 plan，否則 Core 會撤銷它們。
fn adopt_fixture_plan(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
    decision: &str,
) {
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{DecisionId, Seq};

    let facts =
        thala_store::facts::load_claim_facts(connection, claim).expect("load fixture claim");
    let plan = facts.plan.as_ref().expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let decision_id = DecisionId::from(decision);
    thala_store::write::insert_decision(
        connection,
        &Decision {
            id: decision_id.clone(),
            claim: Some(claim.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: plan.id.clone(),
                revision: plan.revision,
                plan_review: None,
            },
            seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
        },
    )
    .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &decision_id, &|_| true)
        .expect("adopt the fixture plan for Core dispatch");
}

/// 與 `common::launch_recovery::ready_launch_fixture` 相同的 Ready builder 列，但 gate 來源與 merge queue
/// tip 指向 fixture HEAD（WP10 Core fixture 的同一做法）。未設定時 plan 的 gate 來源不在 target 上，
/// Core 會判 plan 無效、改派 planning，並撤銷這兩列。
fn c3_1307_ready_fixture() -> (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex environment"),
    );
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = ClaimFactsBuilder::new("claim-ready-launch-recovery").build();
    facts.authorization.same_uid_opt_in = true;
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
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
            .expect("system clock after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    };
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .expect("install Ready builder fixture");
    (runtime, config, connection, job)
}

#[test]
fn c3_1307_long_job_does_not_block_control_plane() {
    use std::sync::mpsc;
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::JobState;
    use thala_domain::projection::{
        MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };
    use thala_testkit::builders::ClaimFactsBuilder;

    let (runtime, mut config, connection, first_job) = c3_1307_ready_fixture();
    let release = runtime.root.path().join("f-r2-long-job-release");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fake harness scenario is configured")
        .clone();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(&scenario_path).unwrap()).unwrap();
    scenario["wait_for_release_file"] = serde_json::json!(release);
    // The test's fixed total cap is 120 seconds. Keep the fake harness alive longer so
    // an accidental harness timeout cannot make the control-plane assertions pass.
    scenario["wait_timeout_ms"] = serde_json::json!(150_000);
    fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let first_facts = thala_store::facts::load_claim_facts(&connection, &first_job.claim).unwrap();
    let mut first_authorization = first_facts.authorization.clone();
    first_authorization.version += 1;
    first_authorization.max_concurrent_jobs_global = 2;
    first_authorization.max_concurrent_jobs_per_subscription = 2;
    thala_store::write::insert_authorization_version(
        &connection,
        &first_job.claim,
        first_authorization.version,
        &first_authorization,
    )
    .unwrap();
    let baseline_cursor = connection
        .query_row(
            "SELECT coalesce(max(notification_seq), 0) FROM notifications",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();

    let discovery = first_facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("fixture has a Codex discovery record");
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut second_facts = ClaimFactsBuilder::new("claim-c3-1307-control-plane-b").build();
    second_facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    // 同訂閱（codex）下 A 已佔一格；launch_capacity_ok 以 B 自己的最新授權判斷，B 的逐訂閱上限也須允許並行。
    second_facts
        .authorization
        .max_concurrent_jobs_per_subscription = 2;
    let second_job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut second_facts,
        "job-c3-1307-control-plane-b",
        "reservation-c3-1307-control-plane-b",
        "budget-c3-1307-control-plane-b",
        head,
        discovery,
        2,
        None,
    )
    .unwrap();
    adopt_fixture_plan(
        &connection,
        &first_job.claim,
        "decision-c3-1307-plan-adopt-a",
    );
    adopt_fixture_plan(
        &connection,
        &second_job.claim,
        "decision-c3-1307-plan-adopt-b",
    );
    config.tick_interval_ms = 10;
    drop(connection);

    let daemon = common::daemon::spawn_daemon(&runtime, &config).expect("spawn real daemon");
    let mut daemon = RegressionDaemon(daemon);
    let total_deadline = Instant::now() + Duration::from_secs(120);
    let mut idle_deadline = Instant::now() + Duration::from_secs(15);
    let mut progress = core_progress_signature(&runtime);
    loop {
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let first = thala_store::facts::load_jobs(&connection, &first_job.claim).unwrap();
        let second = thala_store::facts::load_jobs(&connection, &second_job.claim).unwrap();
        let both_launched = [(&first, &first_job), (&second, &second_job)]
            .into_iter()
            .all(|(jobs, expected)| {
                jobs.iter().any(|job| {
                    job.r#ref == expected.r#ref && matches!(job.state, JobState::Launched(_))
                })
            });
        if both_launched {
            break;
        }
        let current_progress = core_progress_signature(&runtime);
        if current_progress != progress {
            progress = current_progress;
            idle_deadline = Instant::now() + Duration::from_secs(15);
        }
        if let Some(status) = daemon.0.try_wait().unwrap() {
            let stderr = common::daemon::stderr_text(&daemon.0);
            panic!("daemon exited before both jobs launched ({status}): {stderr}");
        }
        assert!(
            Instant::now() < total_deadline,
            "Core did not launch claim B within the 120 second total cap; {}",
            common::wp10_core::core_diagnostics(&runtime, &mut daemon.0)
        );
        assert!(
            Instant::now() < idle_deadline,
            "Core made no daemon, tick, or facts progress for 15 seconds while claim A was held; {}",
            common::wp10_core::core_diagnostics(&runtime, &mut daemon.0)
        );
        thread::sleep(Duration::from_millis(10));
    }

    let (event_tx, event_rx) = mpsc::channel();
    let endpoint = config.paths.monitor_endpoint.clone();
    let subscriber = thread::spawn(move || {
        thala_daemon::monitor::client::subscribe(
            &endpoint,
            MonitorCursor(baseline_cursor),
            |event| {
                event_tx.send(event).expect("event receiver stays open");
                false
            },
        )
    });
    event_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Core launch events replay while both long jobs are held");
    assert!(subscriber
        .join()
        .expect("subscriber thread does not panic")
        .is_ok());

    let reply = thala_daemon::monitor::client::request(
        &config.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::Status {
                claim: Some(second_job.claim.clone()),
            },
        },
    )
    .expect("status responds while both harness jobs are held");
    assert!(matches!(reply, MonitorReply::Status(_)));
    assert!(
        !release.exists(),
        "claim A remains held during status query"
    );
    let first_runtime_dir = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        first_job.r#ref.job, first_job.r#ref.attempt
    ));
    assert!(
        !first_runtime_dir.join("terminal.json").exists(),
        "claim A has not published a terminal record while B is launched and status is responsive"
    );
    let first_runtime: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(first_runtime_dir.join("runtime.json"))
            .expect("claim A has a runtime record");
    #[cfg(unix)]
    let process_tree =
        thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
    #[cfg(windows)]
    let process_tree =
        thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
    let first_process =
        thala_daemon::platform::ProcessTreePort::probe(&process_tree, &first_runtime);
    assert!(
        first_process.leader_present && first_process.tree_member_count.unwrap_or(0) > 0,
        "claim A's fake harness tree remains alive until the release file is written: {first_process:?}"
    );

    fs::write(&release, b"release").unwrap();
    drop(daemon);
    for job in [&first_job, &second_job] {
        let terminal = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
            .join("terminal.json");
        let terminal_deadline = Instant::now() + Duration::from_secs(10);
        while !terminal.is_file() {
            assert!(
                Instant::now() < terminal_deadline,
                "job did not exit after release"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn core_progress_signature(
    runtime: &common::TestRuntime,
) -> (
    Option<SystemTime>,
    Option<SystemTime>,
    Option<SystemTime>,
    i64,
) {
    let state = Path::new(&runtime.paths.state_dir);
    let modified = |path: &Path| std::fs::metadata(path).ok()?.modified().ok();
    let connection = common::launch::open_test_store(runtime).expect("open progress snapshot");
    let facts_sequence = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or_default();
    (
        modified(&state.join("core-tick.json")),
        modified(&state.join("daemon-doctor.json")),
        modified(&state.join("daemon-ready.json")),
        facts_sequence,
    )
}

#[test]
fn s7_2_core_loop_always_passes_git() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-git-required",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-git-required")
        .expect("spawn Core with a real GitCli adapter");
    core.wait_for_runtime_identity()
        .expect("Core opened Git and published its runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not publish a Git-backed tick"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(thala_store::facts::load_claim_facts(&connection, &job.claim).is_ok());
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn core_and_cli_do_not_call_runtime_writer_entry_points() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = ["core_loop.rs", "harvest.rs", "cli.rs"];
    // m3-wp10-r14-rulings (d): the daemon-owned writers of spec §5.4 (daemon row) are all listed.
    let writers = [
        "launch_job",
        "record_runtime_instance",
        "begin_launch",
        "clear_launch_pending",
        "record_process_tree_exit",
        "record_launch_refusals",
        "insert_worktree_intent",
        "append_worktree_event",
        "classify_worktree_directory",
        "record_worktree_cleanup_failed",
    ];
    for file in files {
        let path = source.join(file);
        let contents = fs::read_to_string(&path).expect("read governed source file");
        for writer in writers {
            assert!(
                !contents.contains(&format!("{writer}(")),
                "{} must not call runtime writer {writer}",
                path.display()
            );
        }
    }
}

#[test]
fn c3_1170_live_status_shows_exactly_admittable_actions() {
    use thala_testkit::builders::ClaimFactsBuilder;

    // Ten independently seeded Core ticks cover queue position, candidate state, and
    // same-UID authorization. The eleventh fixture forces pending Ready attempt rewriting.
    for index in 0..10 {
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::cli::config(&runtime).unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let claim_name = format!("claim-c3-1170-{index}");
        let mut builder = ClaimFactsBuilder::new(&claim_name).queue_position(0, &[]);
        if index % 2 == 0 {
            builder = builder.accepted_candidate(&format!("tree-c3-1170-{index}"), "T0");
        }
        if index % 3 == 0 {
            builder = builder.with_same_uid_opt_in(true);
        }
        let facts = builder.build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        common::wp13::assert_status_actions_admitted(
            &runtime,
            &config,
            &connection,
            &facts.claim.id,
        );
    }

    let (runtime, config, connection, job) = common::wp13::pending_ready_projection_fixture();
    common::wp13::assert_pending_ready_status_actions_admitted(
        &runtime,
        &config,
        &connection,
        &job.claim,
    );
}

#[test]
fn c3_1170_status_action_set_matches_admit_for_generated_facts() {
    common::wp13::run_status_admission_property();
}

/// Identity of the current daemon-doctor.json, which the daemon replaces (write to a temporary file,
/// then rename) at the end of every loop iteration: a changed identity is one more completed loop.
fn daemon_doctor_identity(path: &Path) -> Option<(u64, u128)> {
    let metadata = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let file = std::os::unix::fs::MetadataExt::ino(&metadata);
    #[cfg(not(unix))]
    let file = 0;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((file, modified))
}

#[test]
fn s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::agent::HarnessKind;
    use thala_domain::authorization::AgentModel;
    use thala_domain::job::JobIsolation;
    use thala_testkit::builders::ClaimFactsBuilder;

    // gates are global in the store, so the first claim fixes every gate source: use the aligned
    // fixture (gate sources on the fixture HEAD) instead of the plain Ready launch fixture.
    let (runtime, mut config, connection, running_job) = c3_1307_ready_fixture();
    let initial_refresh = common::cli::run(&runtime, &config, &["refresh", "--agents"]).unwrap();
    assert!(
        initial_refresh.status.success(),
        "seed durable agent observations"
    );
    let scenario_path = runtime.root.path().join("r5-stuck-codex-scenario.json");
    let release_path = runtime.root.path().join("r5-launch-release");
    let gate_dir = runtime.root.path().join("r5-codex-command-gate");
    let marker_dir = runtime.root.path().join("r5-discovery-markers");
    fs::write(
        &scenario_path,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "harness_from_executable": true,
            "wait_for_release_file": release_path,
            "wait_timeout_ms": 120_000,
            "codex_version_sleep_ms": 60_000,
            "codex_login_status_sleep_ms": 60_000,
            "discovery_gate_command": "--version",
            "discovery_gate_harness": "codex",
            "discovery_gate_dir": gate_dir,
            "discovery_gate_timeout_ms": 60_000,
            "discovery_marker_dir": marker_dir
        }))
        .unwrap(),
    )
    .unwrap();
    config
        .inherited_env
        .extend(runtime.fake_harness_env("codex", &scenario_path).unwrap());
    config.tick_interval_ms = 10;
    config.launch_quota_max_age_secs = 60;
    config.worktree_capacity = 8;
    // The spec's default discovery pool (m3-spec §8.1, `discovery_concurrency` default 3). The shared
    // fixture uses one thread, so a stuck Codex command would also hold the Claude discovery that B
    // needs; B must launch before the Codex command's 10 s timeout (F-R5).
    config.discovery_concurrency = 3;

    let initial_facts =
        thala_store::facts::load_claim_facts(&connection, &running_job.claim).unwrap();
    let codex_discovery = initial_facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let head = common::wp13::live_repo_head(&runtime);
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::cli::ProcessTree::new();
    // The daemon adopts the runtime instance derived from its own environment, so the job launched
    // here must belong to it (see F-R3); a foreign id makes the daemon refuse to start.
    let daemon_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs(),
    )
    .expect("record the runtime instance the daemon will adopt");
    let runtime_instance_id = daemon_instance.runtime_instance_id;
    let mut running_wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(HarnessKind::Codex, codex_discovery.clone())]),
        &mut Vec::new(),
        &mut running_wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(running_wrappers.len(), 1);

    let mut codex_discovery = codex_discovery;
    codex_discovery.observed_unix = 0;
    codex_discovery.quota_readable = false;
    let mut claim_a = ClaimFactsBuilder::new("claim-r5-codex")
        .queue_position(0, &[])
        .build();
    claim_a.authorization.max_concurrent_jobs_per_subscription = 8;
    claim_a
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let job_a = common::wp7::install_ready_builder_claim(
        &connection,
        &mut claim_a,
        "job-r5-codex",
        "reservation-r5-codex",
        "budget-r5-codex",
        head.clone(),
        codex_discovery,
        8,
        None,
    )
    .unwrap();

    let mut claude_discovery = initial_facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    claude_discovery.harness = HarnessKind::Claude;
    claude_discovery.available_models = vec!["haiku".to_owned()];
    claude_discovery.quota_readable = true;
    let mut claim_b = ClaimFactsBuilder::new("claim-r5-claude")
        .queue_position(0, &[])
        .build();
    // B's own Ready row counts against its per-subscription cap; with the default cap of 1 the Core
    // holds and revokes it (the same rule as claim A and c3_1307's second claim). The Core takes the
    // builder model from the claim's allowed models in order, so B authorizes only its Claude model;
    // otherwise it re-derives B as the Codex builder and revokes this Claude row.
    claim_b.authorization.max_concurrent_jobs_per_subscription = 8;
    claim_b.authorization.allowed_agent_models = vec![AgentModel {
        harness: "claude".into(),
        model: "haiku".into(),
    }];
    claim_b
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let job_b = common::wp13::install_ready_job_from_template(
        &connection,
        &mut claim_b,
        &running_job,
        AgentModel {
            harness: "claude".into(),
            model: "haiku".into(),
        },
        claude_discovery,
        "job-r5-claude",
        "reservation-r5-claude",
        "budget-r5-claude",
        head,
    )
    .unwrap();
    adopt_fixture_plan(&connection, &job_a.claim, "decision-r5-codex-adopt");
    adopt_fixture_plan(&connection, &job_b.claim, "decision-r5-claude-adopt");
    drop(connection);

    let mut daemon = common::daemon::spawn_daemon_with_env(
        &runtime,
        &config,
        &[("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "10")],
    )
    .expect("start daemon with discovery running independently");
    let command_deadline = Instant::now() + Duration::from_secs(20);
    let version_pid = loop {
        // The fake harness names its marker `{harness}-{command}-{pid}.started`, with each
        // non-alphanumeric character of the command replaced by `_`: `--version` becomes `__version`.
        if let Some(pid) = common::wp13::discovery_marker_pid(&marker_dir, "codex-__version-") {
            break pid;
        }
        assert!(
            Instant::now() < command_deadline,
            "Codex version discovery did not start"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(common::wp13::process_is_alive(version_pid));
    // A claim's launch is read from its current job. The Core may dispatch a claim's Ready binding again
    // under a new job id once worktree capacity allows (its first tick does so here), so the fixture row
    // id is not a stable identity for either claim.
    let claim_launched = |claim: &thala_domain::ids::ClaimId| -> bool {
        let Ok(connection) =
            thala_store::connection::open_read_only(common::cli::state_db(&config))
        else {
            return false;
        };
        let mut statement = connection
            .prepare("SELECT job_id, attempt FROM jobs WHERE claim_id = ?1 AND is_current = 1")
            .unwrap();
        let current = statement
            .query_map([claim.as_ref()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        current.iter().any(|(job, attempt)| {
            Path::new(&config.paths.runtime_root)
                .join(format!("job-{job}@{attempt}"))
                .join("runtime.json")
                .is_file()
        })
    };
    let launch_deadline = Instant::now() + Duration::from_secs(20);
    while !claim_launched(&job_b.claim) {
        assert!(
            common::wp13::process_is_alive(version_pid),
            "Codex command timed out before Claude B launched"
        );
        assert!(
            Instant::now() < launch_deadline,
            "Claude B was blocked by Codex discovery"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(common::wp13::process_is_alive(version_pid));
    assert!(
        !claim_launched(&job_a.claim),
        "Codex A waits for its pre-launch re-read"
    );

    // D-46: "not delayed by the stuck harness" is judged by event order, not by absolute
    // wall-clock budgets (formerly 2 s for status and 3 s for cancel). The gated Codex `--version`
    // command never finishes by itself (gate and sleep are 60 s); only the daemon's 10 s discovery
    // table timeout ends it. A status or a daemon loop that waited for it could therefore complete
    // only after `version_pid` has exited, however loaded the machine is. B's launch above is
    // bounded by the same oracle.
    let codex_command_stuck = || common::wp13::process_is_alive(version_pid);
    // Status must also be answered by the live monitor (`degraded` is false): a monitor stalled
    // behind discovery makes the CLI wait out its own monitor request timeout and fall back to a
    // degraded store read, which this rejects without measuring time.
    let status = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    assert!(
        status.status.success(),
        "status failed while Codex discovery is blocked: {status:?}"
    );
    assert!(
        codex_command_stuck(),
        "status returned only after the stuck Codex command reached its table timeout"
    );
    let status_value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(
        status_value["degraded"],
        serde_json::Value::Bool(false),
        "status fell back to a degraded read instead of a live monitor answer"
    );
    let codex_status = status_value["runtime"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["agent_model"]["harness"] == "codex")
        .expect("durable Codex observation remains visible during refresh");
    assert!(
        codex_status["observed_unix"].is_number(),
        "status identifies Codex observation freshness"
    );

    let cancel = common::cli::run(
        &runtime,
        &config,
        &[
            "cancel",
            running_job.claim.as_ref(),
            "--reason",
            "Codex 探測期間取消",
        ],
    )
    .unwrap();
    assert!(
        cancel.status.success(),
        "cancel failed during blocked discovery: {cancel:?}"
    );
    // The next daemon loop kills the running tree. A cancelled job that writes terminal.json is
    // harvested, not recorded as a daemon exit (process_tree_exits is only written for an exit without
    // a terminal record), so the observable is the tree itself reaching Exited.
    let running_record: thala_domain::job::RuntimeRecord = thala_daemon::envelope_io::read_json(
        Path::new(&config.paths.runtime_root)
            .join(format!(
                "job-{}@{}",
                running_job.r#ref.job, running_job.r#ref.attempt
            ))
            .join("runtime.json"),
    )
    .expect("running job has its runtime record");
    // "Processed by the next daemon loop" is counted in daemon loops, not milliseconds: every
    // loop iteration ends by replacing daemon-doctor.json (a new file each time), and the cancel
    // request is read and the tree killed (synchronously, with the configured kill grace) earlier
    // in that same iteration. Once the request is durable (the CLI returned), the iteration then in
    // progress may already be past its cancel read; the next one must kill the tree. So the tree
    // has exited by the time a second replacement is seen. A missed replacement between polls only
    // undercounts. Event order as for status: the tree must also exit while the Codex command is
    // still stuck, which a daemon loop blocked behind that command cannot achieve.
    let doctor_path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let mut doctor_identity = daemon_doctor_identity(&doctor_path);
    let mut loops_after_request = 0_u32;
    loop {
        let observation =
            thala_daemon::platform::ProcessTreePort::probe(&process_tree, &running_record);
        if thala_domain::job::inspect_outcome(&observation)
            == thala_domain::job::InspectOutcome::Exited
        {
            break;
        }
        let identity = daemon_doctor_identity(&doctor_path);
        if identity != doctor_identity {
            doctor_identity = identity;
            loops_after_request += 1;
        }
        assert!(
            loops_after_request <= 2,
            "cancel was not processed by the next daemon loop"
        );
        assert!(
            codex_command_stuck(),
            "cancel was processed only after the stuck Codex command reached its table timeout"
        );
        thread::sleep(Duration::from_millis(1));
    }

    fs::write(
        gate_dir.join("release"),
        b"release version discovery into timeout",
    )
    .unwrap();
    let version_timeout_deadline = Instant::now() + Duration::from_secs(15);
    while common::wp13::process_is_alive(version_pid) {
        assert!(
            Instant::now() < version_timeout_deadline,
            "Codex version command exceeded its table timeout"
        );
        assert!(
            !claim_launched(&job_a.claim),
            "Codex A cannot launch before the version timeout"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let login_pid_deadline = Instant::now() + Duration::from_secs(10);
    let login_pid = loop {
        if let Some(pid) = common::wp13::discovery_marker_pid(&marker_dir, "codex-login-") {
            if pid != version_pid {
                break pid;
            }
        }
        assert!(
            Instant::now() < login_pid_deadline,
            "Codex login status command did not start"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(common::wp13::process_is_alive(login_pid));
    assert!(
        !claim_launched(&job_a.claim),
        "Codex A waits for login-status timeout too"
    );
    let login_timeout_deadline = Instant::now() + Duration::from_secs(15);
    while common::wp13::process_is_alive(login_pid) {
        assert!(
            Instant::now() < login_timeout_deadline,
            "Codex login command exceeded its table timeout"
        );
        assert!(
            !claim_launched(&job_a.claim),
            "Codex A cannot launch during its blocked pre-read"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let codex_launch_deadline = Instant::now() + Duration::from_secs(20);
    while !claim_launched(&job_a.claim) {
        assert!(
            Instant::now() < codex_launch_deadline,
            "Codex A was not launched after unreadable quota re-read"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let status_after_timeout = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    assert!(status_after_timeout.status.success());
    let status_after_timeout: serde_json::Value =
        serde_json::from_slice(&status_after_timeout.stdout).unwrap();
    let codex_after_timeout = status_after_timeout["runtime"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["agent_model"]["harness"] == "codex")
        .unwrap();
    let codex_decision = serde_json::to_value(&codex_after_timeout["decision"]).unwrap();
    assert_eq!(codex_decision.as_str(), Some("available_quota_unknown"));
    assert_eq!(codex_after_timeout["discovery"]["quota_readable"], false);
    assert!(codex_after_timeout["observed_unix"].is_number());

    fs::write(release_path, b"release fake launches").unwrap();
    let _ = daemon.kill();
    let _ = daemon.wait();
    drop(running_wrappers);
}

#[test]
fn c3_1338_live_restart_always_has_exit() {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, RuntimeRecord};
    use thala_testkit::builders::ClaimFactsBuilder;

    struct RunningTree(thala_domain::job::RuntimeRecord);
    impl Drop for RunningTree {
        fn drop(&mut self) {
            #[cfg(unix)]
            // kill_tree only signals an existing tree; the inherited environment is not used.
            let port = thala_daemon::platform::unix::process_tree_port(Default::default());
            #[cfg(windows)]
            // kill_tree only signals an existing tree; the inherited environment is not used.
            let port = thala_daemon::platform::windows::process_tree_port(Default::default());
            let _ = thala_daemon::platform::ProcessTreePort::kill_tree(&port, &self.0, 1);
        }
    }

    // Waits while the observed progress keeps changing; the limit applies to a stall, not to total time.
    fn wait_with_progress<T, P: PartialEq>(
        stall: Duration,
        what: &str,
        mut probe: impl FnMut() -> (Option<T>, P),
    ) -> T {
        let mut last: Option<P> = None;
        let mut deadline = Instant::now() + stall;
        loop {
            let (value, progress) = probe();
            if let Some(value) = value {
                return value;
            }
            if last.as_ref() != Some(&progress) {
                last = Some(progress);
                deadline = Instant::now() + stall;
            }
            assert!(
                Instant::now() < deadline,
                "{what} made no progress for {stall:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 10;
    config.worktree_capacity = 8;
    // m5-owner-37：本測試需要兩個 Codex job 並行；兩張 active claim 的訂閱授權皆設為 8。
    let mut authorization = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .authorization;
    authorization.version += 1;
    authorization.max_concurrent_jobs_per_subscription = 8;
    thala_store::write::insert_authorization_version(
        &connection,
        &job.claim,
        authorization.version,
        &authorization,
    )
    .unwrap();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture has a fake scenario")
        .clone();
    let running_release = runtime.root.path().join("c3-1338-running-release");
    fs::write(
        &scenario_path,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": running_release,
            "wait_timeout_ms": 60_000
        }))
        .unwrap(),
    )
    .unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut harvest_claim = ClaimFactsBuilder::new("claim-c3-1338-harvest")
        .queue_position(0, &[])
        .build();
    harvest_claim
        .authorization
        .max_concurrent_jobs_per_subscription = 8;
    let mut question_claim = ClaimFactsBuilder::new("claim-c3-1338-question")
        .queue_position(0, &[])
        .build();
    question_claim.authorization.allowed_agent_models.clear();
    question_claim.blocked_deadline_passed = true;
    common::wp7::install_capacity_claim(
        &connection,
        &mut question_claim,
        head.clone(),
        discovery.clone(),
        8,
        "budget-c3-1338-question",
    )
    .unwrap();

    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::cli::ProcessTree::new();
    // The daemon adopts the runtime instance derived from its own environment (Injected, the
    // THALA_RUNTIME_INSTANCE_ID it is spawned with). Jobs launched in-process here must belong to that
    // instance: a foreign id leaves them unconfirmed, and the daemon then refuses to start over them.
    let daemon_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs(),
    )
    .expect("record the runtime instance the daemon will adopt");
    let runtime_instance_id = daemon_instance.runtime_instance_id;
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
    let harvest_release = runtime.root.path().join("c3-1338-harvest-release");
    let harvest_scenario = runtime.root.path().join("c3-1338-harvest-scenario.json");
    fs::write(
        &harvest_scenario,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": harvest_release,
            "wait_timeout_ms": 60_000
        }))
        .unwrap(),
    )
    .unwrap();
    let mut harvest_config = config.clone();
    harvest_config.inherited_env.extend(
        runtime
            .fake_harness_env("codex", &harvest_scenario)
            .unwrap(),
    );
    let harvest_job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut harvest_claim,
        "job-c3-1338-harvest",
        "reservation-c3-1338-harvest",
        "budget-c3-1338-harvest-ready",
        head,
        discovery.clone(),
        8,
        None,
    )
    .unwrap();
    let launchable_jobs = thala_store::facts::load_launchable_jobs(&connection).unwrap();
    assert!(
        launchable_jobs
            .iter()
            .any(|candidate| candidate.r#ref == harvest_job.r#ref),
        "waiting-harvest fixture must be durably Ready before launch"
    );
    let mut harvest_wrappers = Vec::new();
    let mut harvest_doctor_entries = Vec::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &harvest_config,
        &connection,
        &runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
        &mut harvest_doctor_entries,
        &mut harvest_wrappers,
        &process_tree,
    )
    .unwrap();
    assert!(
        refresh.is_empty(),
        "fresh Codex observation must allow fixture launch: {refresh:?}"
    );
    let harvest_refusals =
        thala_store::facts::load_launch_refusals(&connection, &harvest_job.claim).unwrap();
    assert_eq!(
        harvest_wrappers.len(),
        1,
        "harvest claim should start a real fake job: doctor={harvest_doctor_entries:?}, refusals={harvest_refusals:?}"
    );
    let runtime_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("runtime.json");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !runtime_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "running job did not publish runtime.json"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_path).unwrap();
    let running_tree = RunningTree(runtime_record.clone());
    drop(connection);
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    // Core stops at the harvest boundary of every tick while this marker exists. The first Core and the
    // restarted Core both inherit it, so each waits before harvest until the test releases it. This hook
    // is the cross-platform barrier; SIGSTOP is not used.
    let harvest_pause = runtime.root.path().join("c3-1338-harvest-pause");
    fs::write(&harvest_pause, b"pause Core before harvest").unwrap();
    let mut paused_config = config.clone();
    paused_config.inherited_env.insert(
        "THALA_TEST_CORE_PAUSE_BEFORE_HARVEST".into(),
        harvest_pause.to_string_lossy().into_owned(),
    );
    let core_identity_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
    // A paused Core writes no tick stats. The fixture already holds the three claims, so readiness means a
    // new Core identity (not the previous one) and a derived view for every open claim written by Core.
    let wait_for_core_projection = |previous_pid: Option<u32>| -> u32 {
        wait_with_progress(
            Duration::from_secs(30),
            "Core identity and projection of the three open claims",
            || {
                let pid = fs::read(&core_identity_path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|identity| identity["pid"].as_u64())
                    .map(|pid| pid as u32);
                let connection =
                    thala_store::connection::open_read_only(common::cli::state_db(&config))
                        .unwrap();
                let claims = thala_store::facts::load_open_claims(&connection).unwrap();
                let projected = claims
                    .iter()
                    .filter(|claim| {
                        thala_store::facts::load_derived_view(&connection, &claim.id)
                            .unwrap()
                            .is_some()
                    })
                    .count();
                let fresh = pid.is_some_and(|pid| Some(pid) != previous_pid);
                let ready = fresh && claims.len() == 3 && projected == 3;
                (if ready { pid } else { None }, (pid, projected))
            },
        )
    };
    let daemon_env = [("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "10")];
    let mut daemon = common::daemon::spawn_daemon_with_env(&runtime, &paused_config, &daemon_env)
        .expect("start daemon and Core with running, waiting-harvest, and AskMainAgent claims");
    let first_core_pid = wait_for_core_projection(None);
    let launched_jobs = {
        let connection =
            thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
        thala_store::facts::load_uncollected_launched_jobs(&connection)
            .unwrap()
            .len()
    };
    assert!(
        launched_jobs >= 2,
        "running and waiting-harvest jobs are live or awaiting collection"
    );

    fs::write(
        runtime.root.path().join("c3-1338-harvest-release"),
        b"allow the launched job to exit after Core's first tick",
    )
    .unwrap();
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    wait_with_progress(
        Duration::from_secs(30),
        "daemon observing the exited harvest job",
        || {
            let exits: i64 = connection
                .query_row(
                    "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = 1",
                    [harvest_job.r#ref.job.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            (if exits == 1 { Some(()) } else { None }, exits)
        },
    );
    let harvested_before_restart: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = 1",
            [harvest_job.r#ref.job.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        harvested_before_restart, 0,
        "the frozen Core has not collected the exit; harvest is pending"
    );
    drop(connection);

    common::wp13::kill_daemon_and_core(&mut daemon, first_core_pid)
        .expect("test harness kills daemon and Core together");
    assert_eq!(
        thala_domain::job::inspect_outcome(&thala_daemon::platform::ProcessTreePort::probe(
            &process_tree,
            &runtime_record
        )),
        thala_domain::job::InspectOutcome::Alive,
        "Core restart must not kill a launched job owned by the daemon side"
    );

    let _ = fs::remove_file(&core_identity_path);
    let _ = fs::remove_file(&tick_path);
    #[cfg(unix)]
    let _ = fs::remove_file(&config.paths.monitor_endpoint);
    let mut restarted_daemon =
        common::daemon::spawn_daemon_with_env(&runtime, &paused_config, &daemon_env)
            .expect("restart daemon and Core over the same durable store");
    wait_for_core_projection(Some(first_core_pid));
    let second_identity: serde_json::Value =
        serde_json::from_slice(&fs::read(&core_identity_path).unwrap()).unwrap();
    assert_ne!(
        second_identity["pid"].as_u64(),
        Some(u64::from(first_core_pid)),
        "restart starts a fresh Core process"
    );
    let status = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    assert!(
        status.status.success(),
        "status after Core restart failed: {status:?}"
    );
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    let claims = status["claims"].as_array().unwrap();
    assert_eq!(claims.len(), 3);
    for claim_status in claims {
        let actions = claim_status["rendered"]["actions"].as_array().unwrap();
        assert!(
            !actions.is_empty(),
            "every claim has a recovery action: {claim_status}"
        );
    }
    assert!(
        claims.iter().any(|claim| {
            claim["claim"] == "claim-c3-1338-question"
                && claim["rendered"]["actions"]
                    .as_array()
                    .is_some_and(|actions| {
                        actions
                            .iter()
                            .any(|action| action.as_str().unwrap().contains("請主 agent"))
                    })
        }),
        "the blocked claim recovers to an AskMainAgent action"
    );
    assert_eq!(
        thala_domain::job::inspect_outcome(&thala_daemon::platform::ProcessTreePort::probe(
            &process_tree,
            &runtime_record
        )),
        thala_domain::job::InspectOutcome::Alive,
        "restart must leave the unrelated running job alive"
    );
    fs::remove_file(&harvest_pause).unwrap();
    wait_with_progress(
        Duration::from_secs(30),
        "restarted Core collecting the exited harvest job",
        || {
            let connection =
                thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
            let collected: i64 = connection
                .query_row(
                    "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = 1",
                    [harvest_job.r#ref.job.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            (if collected == 1 { Some(()) } else { None }, collected)
        },
    );
    // Admission compares status with Core's persisted projection. A paused Core cannot refresh that
    // projection after the daemon's exit row, so the check runs once the released Core is ticking again.
    let status: serde_json::Value = serde_json::from_slice(
        &common::cli::run(&runtime, &config, &["status", "--json"])
            .unwrap()
            .stdout,
    )
    .unwrap();
    for claim_status in status["claims"].as_array().unwrap() {
        let claim = thala_domain::ids::ClaimId::from(claim_status["claim"].as_str().unwrap());
        common::wp13::assert_status_actions_admitted_against_live_core(
            &runtime,
            &config,
            &thala_store::connection::open_path(common::cli::state_db(&config)).unwrap(),
            &claim,
        );
    }
    let restarted_core_pid = second_identity["pid"].as_u64().unwrap() as u32;
    common::wp13::kill_daemon_and_core(&mut restarted_daemon, restarted_core_pid)
        .expect("stop restarted daemon and Core");
    for child in harvest_wrappers {
        let _ = common::wait_for_child(child, Duration::from_secs(10));
    }
    drop(running_tree);
}
