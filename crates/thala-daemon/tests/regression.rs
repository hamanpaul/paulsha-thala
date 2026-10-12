#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::io::Read;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::job::RuntimeInstanceSource;

struct RegressionDaemon(std::process::Child);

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
        #[cfg(windows)]
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
            .status();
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

#[test]
fn c3_1307_long_job_does_not_block_control_plane() {
    use std::sync::mpsc;
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::JobState;
    use thala_domain::projection::{
        MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };
    use thala_testkit::builders::ClaimFactsBuilder;

    let (runtime, mut config, connection, first_job) =
        common::launch_recovery::ready_launch_fixture();
    let release = runtime.root.path().join("f-r2-long-job-release");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fake harness scenario is configured")
        .clone();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(&scenario_path).unwrap()).unwrap();
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(30_000);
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
    config.tick_interval_ms = 10;
    drop(connection);

    let daemon = common::daemon::spawn_daemon(&runtime, &config).expect("spawn real daemon");
    let mut daemon = RegressionDaemon(daemon);
    let deadline = Instant::now() + Duration::from_secs(15);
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
        if let Some(status) = daemon.0.try_wait().unwrap() {
            let mut stderr = String::new();
            daemon
                .0
                .stderr
                .take()
                .expect("daemon stderr is captured")
                .read_to_string(&mut stderr)
                .unwrap();
            panic!("daemon exited before both jobs launched ({status}): {stderr}");
        }
        assert!(
            Instant::now() < deadline,
            "Core did not launch claim B while claim A's harness was held"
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
    let writers = [
        "launch_job",
        "record_runtime_instance",
        "begin_launch",
        "clear_launch_pending",
        "record_process_tree_exit",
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
    use thala_domain::next_step::{
        BlockedReason, Derivation, NextAction, NextStep, WaitingCondition,
    };
    use thala_domain::projection::{derived_view_for, next_step_view};
    use thala_testkit::builders::ClaimFactsBuilder;

    fn check_status_actions(
        runtime: &common::TestRuntime,
        config: &thala_daemon::config::DaemonConfig,
        connection: &thala_store::connection::Connection,
        claim: &thala_domain::ids::ClaimId,
    ) {
        let facts = thala_store::facts::load_claim_facts(connection, claim).unwrap();
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let step = match thala_domain::next_step::derive_next_step(
            &facts,
            &git,
            &thala_domain::ports::DeterministicFallback,
        ) {
            Derivation::Continue(step) => step,
            Derivation::Close(closure) => panic!("test claim unexpectedly closed: {closure:?}"),
        };
        let binding_actions = if facts
            .jobs
            .iter()
            .any(|job| job.current && matches!(job.state, thala_domain::job::JobState::Ready))
        {
            let neutral = thala_domain::job::capacity_neutral_facts(&facts);
            match thala_domain::next_step::derive_next_step(
                &neutral,
                &git,
                &thala_domain::ports::DeterministicFallback,
            ) {
                Derivation::Continue(neutral_step) => neutral_step.actions().to_vec(),
                Derivation::Close(_) => step.actions().to_vec(),
            }
        } else {
            step.actions().to_vec()
        };
        let reconciled =
            thala_domain::job::reconcile_pending_ready(&facts, step.actions(), &binding_actions);
        for superseded in &reconciled.supersede {
            thala_store::write::supersede_ready_job(connection, superseded, 1_800_000_000).unwrap();
        }
        let mut actions = reconciled.effective_actions;
        if actions.is_empty() {
            actions.push(NextAction::Blocked {
                reason: BlockedReason::NoLegalPath {
                    diagnostics: step.diagnostics.clone(),
                },
            });
        }
        let effective = NextStep::new(
            actions[0].clone(),
            actions[1..].to_vec(),
            step.diagnostics,
            step.trace,
        );
        let view = derived_view_for(&effective, &facts, &facts.workflow, 1_800_000_000);
        thala_store::write::persist_derived_view(connection, &view).unwrap();

        let output = common::cli::run(
            runtime,
            config,
            &["status", "--claim", claim.as_ref(), "--json"],
        )
        .unwrap();
        assert!(output.status.success(), "status failed: {output:?}");
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let rendered = &status["claims"][0]["rendered"]["actions"];
        assert_eq!(
            rendered,
            &serde_json::to_value(next_step_view(&effective).actions).unwrap(),
            "status must render the same effective action list that Core stores"
        );
        for action in effective.actions() {
            assert!(
                thala_domain::projection::admit(&effective, &Ok(Box::new(action.clone()))).is_ok(),
                "status exposed a non-admittable action: {action:?}"
            );
        }
        let absent = NextAction::Waiting(WaitingCondition::RunningJob(thala_domain::job::JobRef {
            job: thala_domain::ids::JobId::from(format!("j-absent-{}", claim.as_ref())),
            attempt: 1,
        }));
        assert!(thala_domain::projection::admit(&effective, &Ok(Box::new(absent))).is_err());
    }

    // Ten independently seeded derivations cover queue position and candidate state. The eleventh
    // case below exercises Core's effective attempt rewrite for a durable pending Ready job.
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
        check_status_actions(&runtime, &config, &connection, &facts.claim.id);
    }

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    check_status_actions(&runtime, &config, &connection, &job.claim);
}

#[test]
fn s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch() {
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant};

    let (runtime, mut config, _connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario_path = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "codex_login_status_sleep_ms": 60_000,
            "discovery_gate_command": "login",
            "discovery_gate_dir": runtime.root.path().join("discovery-gate"),
            "discovery_gate_timeout_ms": 60_000
        }))
        .unwrap();
    config
        .inherited_env
        .extend(runtime.fake_harness_env("codex", &scenario_path).unwrap());
    let gate_dir = runtime.root.path().join("discovery-gate");
    let cli_config = common::cli::write_config(&runtime, &config).unwrap();
    let mut refresh = Command::new(env!("CARGO_BIN_EXE_thala"))
        .args([
            "--config",
            cli_config.to_str().unwrap(),
            "refresh",
            "--agents",
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .env("HOME", &config.paths.credential_source_home)
        .env("USERPROFILE", &config.paths.credential_source_home)
        .current_dir(runtime.root.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut observed_login = false;
    while Instant::now() < deadline {
        observed_login = fs::read_dir(&gate_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("codex-login-")
            });
        if observed_login {
            break;
        }
        if let Some(status) = refresh.try_wait().unwrap() {
            panic!("refresh exited before the injected login command blocked: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        observed_login,
        "fake Codex login command did not reach the gate"
    );

    let status = common::cli::run(&runtime, &config, &["status", "--json"]).unwrap();
    assert!(
        status.status.success(),
        "status failed during discovery: {status:?}"
    );
    let cancel = common::cli::run(
        &runtime,
        &config,
        &[
            "cancel",
            job.claim.as_ref(),
            "--reason",
            "驗證 discovery 不阻塞取消",
        ],
    )
    .unwrap();
    assert!(
        cancel.status.success(),
        "cancel failed during discovery: {cancel:?}"
    );
    assert!(
        refresh.try_wait().unwrap().is_none(),
        "refresh should still be waiting at the injected command"
    );

    fs::write(
        gate_dir.join("release"),
        b"continue to injected 60 second sleep",
    )
    .unwrap();
    // The real command table bounds free discovery; wait for that bound to terminate the child.
    let refresh_status = common::wait_for_child(refresh, Duration::from_secs(20)).unwrap();
    assert!(
        refresh_status.success(),
        "a timed out optional discovery is reported as an observation, not a CLI failure"
    );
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
            let port = thala_daemon::platform::unix::process_tree_port();
            #[cfg(windows)]
            let port = thala_daemon::platform::windows::process_tree_port();
            let _ = thala_daemon::platform::ProcessTreePort::kill_tree(&port, &self.0, 1);
        }
    }

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 10;
    config.worktree_capacity = 8;
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture has a fake scenario")
        .clone();
    fs::write(
        &scenario_path,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "sleep_secs": 30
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
        .accepted_candidate("tree-c3-1338-harvest", "T0")
        .build();
    common::wp7::install_capacity_claim(
        &connection,
        &mut harvest_claim,
        head.clone(),
        discovery.clone(),
        8,
        "budget-c3-1338-harvest",
    )
    .unwrap();
    let mut question_claim = ClaimFactsBuilder::new("claim-c3-1338-question")
        .queue_position(0, &[])
        .build();
    common::wp7::install_capacity_claim(
        &connection,
        &mut question_claim,
        head,
        discovery.clone(),
        8,
        "budget-c3-1338-question",
    )
    .unwrap();

    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree;
    #[cfg(windows)]
    let process_tree = common::cli::ProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-c3-1338-runtime",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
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

    let mut first_core = common::core_loop::spawn_core(&runtime, &config, "ri-c3-1338-runtime")
        .expect("start first Core");
    first_core.wait_for_runtime_identity().unwrap();
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !fs::read(&tick_path)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<thala_domain::projection::TickStatsView>(&bytes).ok()
        })
        .is_some_and(|stats| stats.open_claims == 3)
    {
        assert!(
            Instant::now() < deadline,
            "first Core did not project all three claims"
        );
        thread::sleep(Duration::from_millis(10));
    }
    first_core.kill().unwrap();
    first_core.wait().unwrap();
    assert_eq!(
        thala_domain::job::inspect_outcome(&thala_daemon::platform::ProcessTreePort::probe(
            &process_tree,
            &runtime_record
        )),
        thala_domain::job::InspectOutcome::Alive,
        "Core restart must not kill a launched job owned by the daemon side"
    );

    let core_identity_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let _ = fs::remove_file(&core_identity_path);
    let mut second_core = common::core_loop::spawn_core(&runtime, &config, "ri-c3-1338-runtime")
        .expect("restart Core over the same store");
    let second_identity = second_core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !fs::read(&tick_path)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<thala_domain::projection::TickStatsView>(&bytes).ok()
        })
        .is_some_and(|stats| stats.open_claims == 3)
    {
        assert!(
            Instant::now() < deadline,
            "restarted Core did not publish a three-claim tick"
        );
        thread::sleep(Duration::from_millis(10));
    }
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
    assert!(second_identity.get("pid").is_some());
    second_core.request_stop().unwrap();
    second_core.wait().unwrap();
    drop(running_tree);
}
