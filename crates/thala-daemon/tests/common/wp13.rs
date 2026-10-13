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
    command.output()
}

/// Persist Core's effective derived view, query it through the real CLI, and
/// verify every rendered action is accepted by the same effective NextStep.
pub fn assert_status_actions_admitted(
    runtime: &super::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    claim: &ClaimId,
) {
    use thala_domain::next_step::{
        BlockedReason, Derivation, NextAction, NextStep, WaitingCondition,
    };
    use thala_domain::projection::{derived_view_for, next_step_view};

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

    let output = super::cli::run(
        runtime,
        config,
        &["status", "--claim", claim.as_ref(), "--json"],
    )
    .unwrap();
    assert!(output.status.success(), "status failed: {output:?}");
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rendered = status["claims"][0]["rendered"]["actions"]
        .as_array()
        .unwrap();
    let expected = next_step_view(&effective).actions;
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
    let mut expected = expected;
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
}

pub fn run_status_admission_property() {
    use proptest::prelude::*;
    use thala_testkit::builders::ClaimFactsBuilder;

    let (runtime, config, base_connection, pending_job) =
        super::launch_recovery::ready_launch_fixture();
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
                if pending_ready {
                    assert_status_actions_admitted(
                        &runtime,
                        &config,
                        &base_connection,
                        &pending_job.claim,
                    );
                } else {
                    let index = case_index.fetch_add(1, Ordering::Relaxed);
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
