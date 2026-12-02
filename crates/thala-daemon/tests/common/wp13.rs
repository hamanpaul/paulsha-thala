use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use thala_domain::ids::{BudgetId, ClaimId, CommitId, JobId, LedgerEntryId, ReservationId, Seq};
use thala_domain::job::{Job, JobState};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

pub fn run_cli_with_env(
    runtime: &super::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> io::Result<Output> {
    super::initialize_test_store(config)?;
    let config_path = super::cli::write_config(runtime, config)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
    command
        .arg("--config")
        .arg(config_path)
        .args(args)
        .env_clear()
        .envs(&config.inherited_env)
        .envs(extra_env.iter().copied())
        .env("HOME", &config.paths.credential_source_home)
        .env("USERPROFILE", &config.paths.credential_source_home)
        .current_dir(runtime.root.path());
    // The CLI's live doctor counts run `git`; the explicit PATH above has no Git directory on Windows.
    super::add_git_to_command_path(&mut command);
    command.output()
}

/// A Core this helper started. Dropping it while the Core still runs (an assertion panicked before
/// the normal stop) kills the Core, so it cannot keep the runtime's core.lock for the next case.
struct CoreGuard(Option<super::core_loop::CoreProcess>);

impl Drop for CoreGuard {
    fn drop(&mut self) {
        if let Some(core) = self.0.as_mut() {
            let _ = core.kill();
        }
    }
}

/// Removes a `core-stop` flag left by an earlier Core in the same runtime root. A Windows Core checks
/// that flag before its first tick, so a stale flag makes the next Core exit before it publishes a
/// derived view.
fn clear_stale_core_stop(config: &thala_daemon::config::DaemonConfig) {
    match fs::remove_file(Path::new(&config.paths.state_dir).join("core-stop")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => panic!("remove stale core-stop flag: {error}"),
    }
}

/// Let a real Core tick create the derived view, then verify the CLI projection
/// and the structured actions accepted by the effective step.
pub fn assert_status_actions_admitted(
    runtime: &super::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    claim: &ClaimId,
) {
    assert_status_actions_admitted_with_pending_rewrite(
        runtime, config, connection, claim, false, true,
    );
}

/// Checks status admission against a Core the caller already runs and keeps running. No second Core is
/// spawned: a Core holds core.lock for its state directory, so a second one would exit at once.
pub fn assert_status_actions_admitted_against_live_core(
    runtime: &super::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    claim: &ClaimId,
) {
    assert_status_actions_admitted_with_pending_rewrite(
        runtime, config, connection, claim, false, false,
    );
}

pub fn assert_pending_ready_status_actions_admitted(
    runtime: &super::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    claim: &ClaimId,
) {
    assert_status_actions_admitted_with_pending_rewrite(
        runtime, config, connection, claim, true, true,
    );
}

/// A Core-valid pending Ready builder whose gate sources match the temporary repository HEAD.
pub fn pending_ready_projection_fixture() -> (
    super::TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    Job,
) {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{DecisionId, Seq};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = super::TestRuntime::new().expect("isolated pending Ready runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write fake harness scenario");
    let mut config = super::daemon_config(&runtime).expect("injected daemon config");
    super::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex environment"),
    );
    let head = live_repo_head(&runtime);
    let mut facts = ClaimFactsBuilder::new("claim-wp13-pending-ready")
        .queue_position(0, &[])
        .build();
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
    let connection = super::launch::open_test_store(&runtime).expect("open fixture store");
    let job = super::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .expect("install Ready builder fixture");
    let plan = facts.plan.as_ref().expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let decision_id = DecisionId::from("decision-wp13-pending-ready-adopt");
    thala_store::write::insert_decision(
        &connection,
        &Decision {
            id: decision_id.clone(),
            claim: Some(job.claim.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: plan.id.clone(),
                revision: plan.revision,
                plan_review: None,
            },
            seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
        },
    )
    .expect("record plan adoption decision");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision_id, &|_| {
        true
    })
    .expect("adopt pending Ready plan");
    (runtime, config, connection, job)
}

fn assert_status_actions_admitted_with_pending_rewrite(
    runtime: &super::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    claim: &ClaimId,
    require_pending_rewrite: bool,
    owns_core: bool,
) {
    use thala_domain::next_step::{
        BlockedReason, Derivation, NextAction, NextStep, WaitingCondition,
    };
    use thala_domain::projection::next_step_view;

    let before = thala_store::facts::load_claim_facts(connection, claim).unwrap();
    let before_git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let before_step = continue_step(thala_domain::next_step::derive_next_step(
        &before,
        &before_git,
        &thala_domain::ports::DeterministicFallback,
    ));
    let pending_attempt_rewrite = before.jobs.iter().any(|job| {
        job.current
            && matches!(job.state, thala_domain::job::JobState::Ready)
            && before_step.actions().iter().any(|action| {
                matches!(action, NextAction::ReadyJob(ready)
                    if ready.stage == job.stage && ready.attempt != job.r#ref.attempt)
            })
    });
    if require_pending_rewrite {
        assert!(
            pending_attempt_rewrite,
            "pending Ready fixture must derive a different attempt before Core reconciles it"
        );
    }

    let mut owned_core = CoreGuard(None);
    if owns_core {
        clear_stale_core_stop(config);
        owned_core.0 = Some(
            super::core_loop::spawn_core(
                runtime,
                config,
                &format!("ri-wp13-status-{}", claim.as_ref()),
            )
            .expect("start real Core for the status projection fixture"),
        );
        owned_core
            .0
            .as_mut()
            .expect("Core was stored above")
            .wait_for_runtime_identity()
            .expect("Core publishes its runtime identity");
    }
    let database = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .expect("open Core output read-only");
    // The live daemon may be between begin_launch and launch_job. A plain facts
    // load omits that pending hold (and live slot/quota/exit facts), so it can
    // predict ReadyJob while Core correctly persisted Waiting with no attempt.
    let live_runtime = (!owns_core).then(|| {
        let identity: serde_json::Value = serde_json::from_slice(
            &fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json")).unwrap(),
        )
        .unwrap();
        identity["runtime_instance_id"]
            .as_str()
            .expect("live Core runtime instance")
            .to_owned()
    });
    let runtime_context = live_runtime
        .as_deref()
        .map(|instance| (instance, config.weekly_quota_ttl_secs));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let (view, facts) = loop {
        let (watermark, view, facts) =
            thala_store::facts::load_claim_facts_with_derived_view_for_fixture(
                &database,
                claim,
                runtime_context,
            )
            .unwrap();
        let current_seq = watermark.0;
        if let Some(view) = view {
            if view.facts_seq.0 >= current_seq {
                break (view, facts);
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Core did not publish a current derived view for {} (watermark {current_seq}, view {:?})\n{}",
            claim,
            thala_store::facts::load_derived_view(&database, claim).unwrap().map(|view| view.facts_seq),
            owned_core
                .0
                .as_ref()
                .map_or_else(|| "no Core owned by this helper".to_owned(), |core| core.stderr_diagnostics())
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let persisted_projection = serde_json::to_value(&view.rendered)
        .expect("serialize the projection produced by the real Core tick");
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let step = continue_step(thala_domain::next_step::derive_next_step(
        &facts,
        &git,
        &thala_domain::ports::DeterministicFallback,
    ));
    let mut actions = step.actions().to_vec();
    let mut binding_actions = if facts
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
            Derivation::Close(_) => actions.clone(),
        }
    } else {
        actions.clone()
    };
    if !facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization)
        .same_uid_opt_in
    {
        for action in actions.iter_mut().chain(binding_actions.iter_mut()) {
            if matches!(action, NextAction::ReadyJob(_)) {
                *action = NextAction::Blocked {
                    reason: BlockedReason::NoEligibleAgentModel,
                };
            }
        }
    }
    let reconciled = thala_domain::job::reconcile_pending_ready(&facts, &actions, &binding_actions);
    let mut effective_actions = reconciled.effective_actions;
    if effective_actions.is_empty() {
        effective_actions.push(NextAction::Blocked {
            reason: BlockedReason::NoLegalPath {
                diagnostics: step.diagnostics.clone(),
            },
        });
    }
    let mut effective = NextStep::new(
        effective_actions[0].clone(),
        effective_actions[1..].to_vec(),
        step.diagnostics,
        step.trace,
    );
    effective.selection_traces = step.selection_traces;
    for trace in effective.selection_traces.values_mut() {
        trace.api_estimate = Some(
            config
                .api_profiles
                .first()
                .map_or(thala_domain::budget::Units(1), |profile| {
                    profile.reserve_units_per_job
                }),
        );
    }
    let expected = next_step_view(&effective);
    let persisted_attempts = persisted_projection["action_attempts"]
        .as_array()
        .expect("Core-persisted projection includes action attempts");
    assert_eq!(
        persisted_attempts.len(),
        effective.actions().len(),
        "attempt entries stay aligned with the persisted action order"
    );
    for (index, action) in effective.actions().iter().enumerate() {
        let expected_attempt = match action {
            NextAction::ReadyJob(ready) => serde_json::json!(ready.attempt),
            _ => serde_json::Value::Null,
        };
        assert_eq!(
            persisted_attempts[index], expected_attempt,
            "persisted action attempt at index {index} must match its structured action for {claim}: persisted={:?}, effective={:?}",
            view.rendered.actions, effective.actions()
        );
        assert!(
            thala_domain::projection::admit(&effective, &Ok(Box::new(action.clone()))).is_ok(),
            "persisted action at index {index} must be admitted by the effective step"
        );
    }
    assert_eq!(
        view.rendered, expected,
        "Core-persisted projection must match its structured effective actions"
    );
    if require_pending_rewrite {
        let durable = facts
            .jobs
            .iter()
            .find(|job| job.current && matches!(job.state, thala_domain::job::JobState::Ready))
            .expect("Core must retain the valid pending Ready fixture");
        let raw = actions
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(ready) if ready.stage == durable.stage => Some(ready),
                _ => None,
            })
            .expect("Core tick derives the pending Ready action");
        let effective_ready = effective
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(ready) if ready.stage == durable.stage => Some(ready),
                _ => None,
            })
            .expect("effective Core action preserves the pending Ready job");
        let effective_ready_index = effective
            .actions()
            .iter()
            .position(|action| {
                matches!(action,
                NextAction::ReadyJob(ready) if ready.stage == durable.stage)
            })
            .expect("effective Ready action has a stable projection index");
        assert_eq!(Some(effective_ready.attempt), Some(durable.r#ref.attempt));
        assert_eq!(
            persisted_attempts[effective_ready_index],
            serde_json::json!(durable.r#ref.attempt),
            "Core-persisted attempt is the durable pending Ready attempt"
        );
        assert_ne!(raw.attempt, durable.r#ref.attempt);
        assert_ne!(raw.attempt, effective_ready.attempt);
        assert!(thala_domain::projection::admit(
            &effective,
            &Ok(Box::new(NextAction::ReadyJob(effective_ready.clone())))
        )
        .is_ok());
        assert!(thala_domain::projection::admit(
            &effective,
            &Ok(Box::new(NextAction::ReadyJob(raw.clone())))
        )
        .is_err());
    }

    let output = super::cli::run(
        runtime,
        config,
        &["status", "--claim", claim.as_ref(), "--json"],
    )
    .unwrap();
    assert!(output.status.success(), "status failed: {output:?}");
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        status["claims"][0]["rendered"]["action_attempts"], persisted_projection["action_attempts"],
        "CLI status must expose the same persisted action attempts"
    );
    let rendered = status["claims"][0]["rendered"]["actions"]
        .as_array()
        .unwrap();
    for action in effective.actions() {
        assert!(
            thala_domain::projection::admit(&effective, &Ok(Box::new(action.clone()))).is_ok(),
            "status exposed a non-admittable action: {action:?}"
        );
    }
    let mut rendered = rendered
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let mut expected = expected.actions;
    rendered.sort();
    expected.sort();
    assert_eq!(
        rendered, expected,
        "status must expose exactly the admitted action set"
    );

    let absent = NextAction::Waiting(WaitingCondition::RunningJob(thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from(format!("j-absent-{}", claim.as_ref())),
        attempt: 1,
    }));
    assert!(thala_domain::projection::admit(&effective, &Ok(Box::new(absent))).is_err());
    if let Some(mut core) = owned_core.0.take() {
        core.request_stop()
            .expect("stop Core after status assertion");
        let exit = core.wait().expect("Core exits after status assertion");
        assert!(
            exit.success(),
            "Core exited with {exit} after status assertion\n{}",
            core.stderr_diagnostics()
        );
    }
}

fn continue_step(
    derivation: thala_domain::next_step::Derivation,
) -> thala_domain::next_step::NextStep {
    match derivation {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("test claim unexpectedly closed: {closure:?}")
        }
    }
}

pub fn run_status_admission_property() {
    use proptest::prelude::*;
    use thala_testkit::builders::ClaimFactsBuilder;

    let (runtime, config, base_connection, pending_job) = pending_ready_projection_fixture();
    let mut runner = proptest::test_runner::TestRunner::new(proptest::test_runner::Config {
        cases: 8,
        failure_persistence: None,
        ..Default::default()
    });
    let case_index = AtomicUsize::new(0);
    runner
        .run(
            &(0_u8..8, any::<bool>(), any::<bool>(), any::<bool>()),
            |(position, accepted_candidate, same_uid_opt_in, pending_ready)| {
                let index = case_index.fetch_add(1, Ordering::Relaxed);
                if pending_ready || index == 0 {
                    assert_pending_ready_status_actions_admitted(
                        &runtime,
                        &config,
                        &base_connection,
                        &pending_job.claim,
                    );
                } else {
                    let claim_name = format!("claim-wp13-property-{index}");
                    let ahead = (0..position)
                        .map(|index| format!("ahead-{index}"))
                        .collect::<Vec<_>>();
                    let ahead = ahead.iter().map(String::as_str).collect::<Vec<_>>();
                    let database_path = runtime
                        .root
                        .path()
                        .join(format!("wp13-property-{index}.sqlite"));
                    let connection = thala_store::connection::open_path(&database_path).unwrap();
                    let mut case_config = config.clone();
                    case_config.paths.state_db = database_path.to_string_lossy().into_owned();
                    let mut builder =
                        ClaimFactsBuilder::new(&claim_name).queue_position(position.into(), &ahead);
                    if accepted_candidate {
                        builder = builder.accepted_candidate(&format!("tree-{claim_name}"), "T0");
                    }
                    if same_uid_opt_in {
                        builder = builder.with_same_uid_opt_in(true);
                    }
                    let mut facts = builder.build();
                    let observed_seq = Seq(2_000_000 + index as u64 * 10);
                    facts.observed_seq = observed_seq;
                    let snapshots = std::mem::take(&mut facts.snapshots);
                    for (offset, (kind, snapshot)) in snapshots.into_iter().enumerate() {
                        facts.snapshots.insert(
                            kind,
                            Snapshot::new(
                                kind,
                                Seq(observed_seq.0 + offset as u64 + 1),
                                snapshot.body,
                            )
                            .unwrap(),
                        );
                    }
                    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
                        .unwrap();
                    assert_status_actions_admitted(
                        &runtime,
                        &case_config,
                        &connection,
                        &facts.claim.id,
                    );
                }
                Ok(())
            },
        )
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
pub fn install_ready_job_from_template(
    connection: &thala_store::connection::Connection,
    facts: &mut thala_domain::facts::ClaimFacts,
    template: &Job,
    model: thala_domain::authorization::AgentModel,
    mut discovery: thala_domain::agent::DiscoveryRecord,
    job_id: &str,
    reservation_id: &str,
    budget_id: &str,
    head: CommitId,
) -> io::Result<Job> {
    use thala_domain::agent::HarnessKind;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};

    let mut sequence_seed = 2_166_136_261_u64;
    for byte in facts.claim.id.as_ref().bytes() {
        sequence_seed = (sequence_seed ^ u64::from(byte)).wrapping_mul(16_777_619);
    }
    let observed_seq = Seq(sequence_seed % 1_000_000 + 10);
    facts.observed_seq = observed_seq;
    let prior_snapshots = std::mem::take(&mut facts.snapshots);
    for (index, (kind, snapshot)) in prior_snapshots.into_iter().enumerate() {
        facts.snapshots.insert(
            kind,
            Snapshot::new(kind, Seq(observed_seq.0 + index as u64 + 1), snapshot.body)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
        );
    }
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = 8;
    if let Some(snapshot) = facts.snapshots.get(&SnapshotKind::GitTargetTip).cloned() {
        let SnapshotBody::GitTargetTip(mut tip) = snapshot.body else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "target tip has wrong body",
            ));
        };
        tip.commit = head.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                snapshot.observed_seq,
                SnapshotBody::GitTargetTip(tip),
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
        );
    }
    facts.merge_queue.current_tip = head;
    discovery.harness = match model.harness.as_str() {
        "codex" => HarnessKind::Codex,
        "claude" => HarnessKind::Claude,
        "agy" => HarnessKind::Agy,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown harness",
            ))
        }
    };
    discovery.available_models = vec![model.model.clone()];
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            observed_seq,
            SnapshotBody::AgentCapability {
                available: vec![model.clone()],
                discovered: vec![discovery],
            },
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
    );
    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id == template.stage))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "template stage is missing"))?;
    let mut job = template.clone();
    job.r#ref.job = JobId::from(job_id);
    job.r#ref.attempt = 1;
    job.claim = facts.claim.id.clone();
    job.agent_model = model;
    job.stage_contract_digest = stage.contract_digest();
    job.reservation = ReservationId::from(reservation_id);
    job.state = JobState::Ready;
    job.last_runtime_envelope = None;
    job.current = true;
    job.generation = 1;
    let budget = Budget::new(
        BudgetId::from(budget_id),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from(format!("{budget_id}-estimate")),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from(format!("{budget_id}-reserve")),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(observed_seq.0 + 2),
        },
    ]);
    facts.jobs.push(job.clone());
    thala_testkit::builders::write_claim_facts_fixture(connection, facts)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(job)
}

pub fn live_repo_head(runtime: &super::TestRuntime) -> CommitId {
    thala_git::cli::GitCli::open(&runtime.repo_dir)
        .unwrap()
        .head_commit(Path::new(&runtime.repo_dir))
        .unwrap()
        .unwrap()
}

pub fn discovery_marker_pid(directory: &Path, prefix: &str) -> Option<u32> {
    fs::read_dir(directory)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .filter_map(|entry| fs::read_to_string(entry.path()).ok()?.parse::<u32>().ok())
        .max()
}

pub fn process_is_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(windows)]
    {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
    }
}

pub fn kill_daemon_and_core(daemon: &mut std::process::Child, core_pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let status = Command::new("kill")
            .args(["-KILL", &daemon.id().to_string(), &core_pid.to_string()])
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "failed to kill daemon and Core: {status}"
            )));
        }
    }
    #[cfg(windows)]
    {
        for pid in [daemon.id(), core_pid] {
            let status = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "failed to kill process {pid}: {status}"
                )));
            }
        }
    }
    let _ = daemon.wait()?;
    Ok(())
}
