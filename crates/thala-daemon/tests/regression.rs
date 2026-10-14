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
    facts.authorization.retry_limit = 3;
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
    thala_store::connection::Connection,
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
            protocol: MonitorProtocolVersion(1),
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
