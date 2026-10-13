use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use thala_domain::budget::{BudgetOwner, LedgerEntry, LedgerKind};
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::decision::DecisionOrigin;
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateRecord};
use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
use thala_domain::ids::{JobId, LedgerEntryId, OperationId, ReservationId, Seq, SnapshotId};
use thala_domain::job::{
    generation_after, CancelIntent, CancelReason, Job, JobIsolation, JobRef, JobState,
    RuntimeEvent, Shell,
};
use thala_domain::next_step::{
    BlockedReason, Derivation, GitOperationIntent, NextAction, NextStep,
};
use thala_domain::ports::{DeterministicFallback, GitOperationPort};
use thala_domain::projection::TickStatsView;
use thala_domain::skill::SkillListSnapshot;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_git::cli::GitCli;
use thala_store::connection::Connection;
use thala_store::write::DispatchRecord;

use crate::agents::HarnessCommandTable;
use crate::config::DaemonConfig;
use crate::envelope_io::write_json_atomic;
use crate::harvest::harvest_ready_jobs;

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct CoreRuntimeIdentity {
    pid: u32,
    process_start_time: u64,
    nonce: String,
    runtime_instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_group_id: Option<u64>,
}

/// Run the durable Core process. The Core owns its OS lock for its whole lifetime and publishes
/// process identity only after the lock succeeds and its required adapters are available.
pub fn run_core(
    config: DaemonConfig,
    runtime_instance_id: String,
    isolation: JobIsolation,
) -> io::Result<()> {
    let state_dir = PathBuf::from(&config.paths.state_dir);
    let lock_path = state_dir.join("core.lock");
    let lock = open_core_lock(&lock_path)?;
    #[allow(clippy::incompatible_msrv)]
    let lock_result = lock.try_lock();
    lock_result.map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            "another Core process holds core.lock",
        ),
        std::fs::TryLockError::Error(error) => error,
    })?;

    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db))
        .map_err(store_error)?;
    let git =
        GitCli::open(&config.repo_dir).map_err(|error| io::Error::other(error.to_string()))?;

    let mut nonce_bytes = [0_u8; 16];
    getrandom::fill(&mut nonce_bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let nonce = encode_hex(&nonce_bytes);
    #[cfg(target_os = "linux")]
    crate::platform::unix::install_daemon_shutdown_handlers(
        &state_dir.join(format!(".core-stop-signal-{nonce}")),
    )?;

    let identity = CoreRuntimeIdentity {
        pid: std::process::id(),
        process_start_time: crate::platform::process_start_time(std::process::id())?,
        nonce,
        runtime_instance_id: Some(runtime_instance_id.clone()),
        process_group_id: None,
    };
    write_json_atomic(state_dir.join("core-runtime.json"), &identity)?;

    let skills = scan_skills(&connection, &config, unix_now())?;
    insert_skill_snapshot(&connection, skills, unix_now())?;
    run_loop(config, runtime_instance_id, isolation, connection, git)
}

fn run_loop(
    config: DaemonConfig,
    runtime_instance_id: String,
    isolation: JobIsolation,
    connection: Connection,
    mut git: GitCli,
) -> io::Result<()> {
    let interval = Duration::from_millis(config.tick_interval_ms.max(1));
    let state_dir = PathBuf::from(&config.paths.state_dir);
    let tick_path = state_dir.join("core-tick.json");
    let mut slow_tick_streak = 0_u32;
    let mut previous_data_version = data_version(&connection)?;
    let mut immediate_rounds = 0_u8;

    loop {
        if stop_requested(&config.paths.state_dir) {
            break;
        }
        let started = Instant::now();
        let tick = run_tick(
            &connection,
            &config,
            &runtime_instance_id,
            isolation,
            &mut git,
        );
        if let Err(error) = tick {
            eprintln!("Core tick failed: {error}");
        }
        let elapsed = started.elapsed();
        slow_tick_streak = next_slow_tick_streak(slow_tick_streak, elapsed);
        let slot_usage = thala_store::facts::load_slot_usage(&connection).map_err(store_error)?;
        let stats = TickStatsView {
            last_tick_ms: duration_millis(elapsed),
            slowest_claim_ms: 0,
            open_claims: u32::try_from(
                thala_store::facts::load_open_claims(&connection)
                    .map_err(store_error)?
                    .len(),
            )
            .unwrap_or(u32::MAX),
            live_jobs: slot_usage.launched_global,
            live_worktrees: slot_usage.live_worktrees,
            tick_unix: unix_now(),
            slow_tick_streak,
        };
        write_json_atomic(&tick_path, &stats)?;
        if stop_requested(&config.paths.state_dir) {
            break;
        }

        let current_data_version = data_version(&connection)?;
        if current_data_version != previous_data_version && immediate_rounds < 8 {
            previous_data_version = current_data_version;
            immediate_rounds += 1;
            continue;
        }
        previous_data_version = current_data_version;
        immediate_rounds = 0;
        thread::sleep(interval);
    }
    Ok(())
}

fn run_tick(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    git: &mut GitCli,
) -> io::Result<()> {
    let now = unix_now();
    let open_claims = thala_store::facts::load_open_claims(connection).map_err(store_error)?;
    for claim in &open_claims {
        if let Err(error) = bootstrap_gates(connection, git, &claim.id) {
            eprintln!("gate bootstrap failed for {}: {error}", claim.id);
        }
        if let Err(error) = process_claim(
            connection,
            config,
            runtime_instance_id,
            isolation,
            git,
            &claim.id,
            now,
        ) {
            // A malformed claim must not stop other claims from progressing this tick.
            eprintln!("Core could not reconcile claim {}: {error}", claim.id);
        }
    }
    request_job_cancellations(connection, config, runtime_instance_id, isolation, now);
    harvest_ready_jobs(connection, config, runtime_instance_id, git, now)?;
    cleanup::run(connection, config, runtime_instance_id, now)?;
    Ok(())
}

fn request_job_cancellations(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    now: u64,
) {
    let jobs = match thala_store::facts::load_uncollected_launched_jobs(connection) {
        Ok(jobs) => jobs,
        Err(error) => {
            eprintln!("Core could not load launched jobs for cancellation: {error}");
            return;
        }
    };
    let claims = jobs
        .iter()
        .map(|job| job.claim.clone())
        .collect::<std::collections::BTreeSet<_>>();
    for claim in claims {
        let facts = match thala_store::facts::load_claim_facts_with_runtime(
            connection,
            &claim,
            runtime_instance_id,
            now,
        ) {
            Ok(facts) => facts,
            Err(error) => {
                eprintln!("Core could not load {} for cancellation: {error}", claim);
                continue;
            }
        };
        for (reason, detail) in [
            (
                CancelReason::ClaimRejected,
                "claim was rejected while the job was running",
            ),
            (
                CancelReason::AuthorizationTightened,
                "authorization no longer permits this running job",
            ),
            (
                CancelReason::StaleAttempt,
                "a newer attempt superseded this running job",
            ),
        ] {
            for target in thala_domain::agent::cancel_targets(&facts, reason, isolation) {
                if let Err(error) = request_cancel(connection, target, reason, detail) {
                    eprintln!("Core could not request {reason:?} cancellation: {error}");
                }
            }
        }
        for job in facts
            .jobs
            .iter()
            .filter(|job| job.current && matches!(job.state, JobState::Launched(_)))
        {
            let timeout = job_timeout(config, job);
            let launched_unix = connection.query_row(
                "SELECT launched_unix FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get::<_, u64>(0),
            );
            let Ok(launched_unix) = launched_unix else {
                eprintln!("Core could not read launch time for {}", job.r#ref.job);
                continue;
            };
            if timeout_elapsed(launched_unix, now, timeout) {
                if let Err(error) = request_cancel(
                    connection,
                    job.r#ref.clone(),
                    CancelReason::Timeout,
                    "configured job timeout elapsed",
                ) {
                    eprintln!("Core could not request timeout cancellation: {error}");
                }
            }
        }
    }
}

fn request_cancel(
    connection: &Connection,
    job: JobRef,
    reason: CancelReason,
    detail: &str,
) -> io::Result<()> {
    let intent = CancelIntent {
        job,
        reason,
        detail: thala_domain::ids::NonEmptyString::new(detail)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?,
        origin: DecisionOrigin::Core,
    };
    thala_store::write::request_job_cancel(connection, &intent).map_err(store_error)
}

fn job_timeout(config: &DaemonConfig, job: &Job) -> u64 {
    if job.agent_model == thala_domain::authorization::AgentModel::local_gate() {
        return config.gate_timeout_secs;
    }
    config
        .job_timeout_secs
        .get(&job.persona)
        .copied()
        .unwrap_or(match job.persona {
            thala_domain::persona::Persona::Builder => 3600,
            thala_domain::persona::Persona::Reviewer => 1800,
            thala_domain::persona::Persona::Planner => 900,
        })
}

fn timeout_elapsed(launched_unix: u64, now: u64, timeout_secs: u64) -> bool {
    now.saturating_sub(launched_unix) > timeout_secs
}

fn next_slow_tick_streak(previous: u32, elapsed: Duration) -> u32 {
    if elapsed > Duration::from_secs(5) {
        previous.saturating_add(1)
    } else {
        0
    }
}

fn process_claim(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    git: &mut GitCli,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
) -> io::Result<()> {
    let mut facts = match load_claim_facts_for_tick(connection, claim, runtime_instance_id, now) {
        Ok(facts) => facts,
        Err(error) => {
            persist_facts_unavailable_view(connection, claim, now, &error)?;
            return Ok(());
        }
    };
    let mut derivation = derive_core_step(&facts, git, &config.harness_tables);
    let mut step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => {
            thala_store::write::close_claim_with_retention(
                connection,
                claim,
                &closure,
                i64::try_from(now).unwrap_or(i64::MAX),
                i64::try_from(config.retention_secs).unwrap_or(i64::MAX),
            )
            .map_err(store_error)?;
            return Ok(());
        }
    };

    if has_ready_action(&step) {
        let fresh = scan_skills(connection, config, now)?;
        let prior = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list.list_digest()),
                _ => None,
            });
        if prior != Some(fresh.list_digest()) {
            insert_skill_snapshot(connection, fresh, now)?;
            facts = match load_claim_facts_for_tick(connection, claim, runtime_instance_id, now) {
                Ok(facts) => facts,
                Err(error) => {
                    persist_facts_unavailable_view(connection, claim, now, &error)?;
                    return Ok(());
                }
            };
            derivation = derive_core_step(&facts, git, &config.harness_tables);
            let Derivation::Continue(updated) = derivation else {
                return Ok(());
            };
            step = updated;
        }
    }

    let mut actions = step.actions().to_vec();
    let mut binding_actions = if facts
        .jobs
        .iter()
        .any(|job| job.current && matches!(job.state, JobState::Ready))
    {
        let neutral = thala_domain::job::capacity_neutral_facts(&facts);
        match derive_core_step(&neutral, git, &config.harness_tables) {
            Derivation::Continue(neutral_step) => neutral_step.actions().to_vec(),
            Derivation::Close(_) => actions.clone(),
        }
    } else {
        actions.clone()
    };
    if isolation == JobIsolation::SameUidOptIn
        && !facts
            .latest_authorization
            .as_ref()
            .unwrap_or(&facts.authorization)
            .same_uid_opt_in
    {
        let blocked = block_unauthorized_ready_actions(&mut actions, &mut binding_actions);
        if blocked {
            step.diagnostics
                .push(thala_domain::next_step::Diagnostic::ResourcePolicy(
                    "同 UID 執行未經授權 opt-in，未派工".to_owned(),
                ));
        }
    }
    let reconciled = thala_domain::job::reconcile_pending_ready(&facts, &actions, &binding_actions);
    for old in &reconciled.supersede {
        thala_store::write::supersede_ready_job(connection, old, now).map_err(store_error)?;
    }
    let mut effective_actions = reconciled.effective_actions;
    if effective_actions.is_empty() {
        effective_actions.push(NextAction::Blocked {
            reason: BlockedReason::NoLegalPath {
                diagnostics: step.diagnostics.clone(),
            },
        });
    }
    let effective_step = NextStep::new(
        effective_actions[0].clone(),
        effective_actions[1..].to_vec(),
        step.diagnostics,
        step.trace,
    );
    let view =
        thala_domain::projection::derived_view_for(&effective_step, &facts, &facts.workflow, now);
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;

    for action in effective_step.actions() {
        match action {
            NextAction::ReadyJob(ready) => {
                let requested = Ok(Box::new(action.clone()));
                if thala_store::write::admit(connection, &facts, &effective_step, &requested)
                    .is_ok()
                {
                    if let Err(error) = dispatch_ready(connection, config, &facts, ready, now) {
                        eprintln!("Core dispatch failed for {}: {error}", claim);
                    }
                }
            }
            NextAction::GitOperation(intent) => {
                let requested = Ok(Box::new(action.clone()));
                if thala_store::write::admit(connection, &facts, &effective_step, &requested)
                    .is_ok()
                {
                    if let Err(error) = run_git_operation(connection, git, &facts, intent) {
                        eprintln!("Core Git operation failed for {}: {error}", claim);
                    }
                }
            }
            _ => {}
        }
    }
    for (request_id, _) in
        thala_store::facts::load_pending_answer_requests(connection, claim).map_err(store_error)?
    {
        thala_store::write::apply_answer_request(connection, &request_id, &effective_step)
            .map_err(store_error)?;
    }
    Ok(())
}

fn derive_core_step(
    facts: &ClaimFacts,
    git: &mut GitCli,
    harness_tables: &[HarnessCommandTable],
) -> Derivation {
    let initial = thala_domain::next_step::derive_next_step(facts, git, &DeterministicFallback);
    let Derivation::Continue(step) = &initial else {
        return initial;
    };
    if let Some(name) = broken_required_skill_name(facts) {
        return Derivation::Continue(NextStep::new(
            NextAction::Blocked {
                reason: BlockedReason::RequiredSkillInvalid { name },
            },
            Vec::new(),
            step.diagnostics.clone(),
            step.trace.clone(),
        ));
    }
    let required_skill_stages = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(ready) => {
                thala_domain::next_step::stage_for_ready_job(facts, &ready.stage)
                    .filter(|stage| {
                        !stage.required_skill_digests.is_empty()
                            || !stage.required_skill_names.is_empty()
                    })
                    .map(|stage| (stage, ready.agent_model.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    if required_skill_stages.is_empty()
        || required_skill_stages.iter().all(|(stage, model)| {
            model_reports_required_skills(facts, harness_tables, stage, model)
        })
    {
        return initial;
    }

    let mut eligible_facts = facts.clone();
    eligible_facts
        .authorization
        .allowed_agent_models
        .retain(|model| {
            required_skill_stages.iter().all(|(stage, _)| {
                model_reports_required_skills(facts, harness_tables, stage, model)
            })
        });
    thala_domain::next_step::derive_next_step(&eligible_facts, git, &DeterministicFallback)
}

fn broken_required_skill_name(facts: &ClaimFacts) -> Option<String> {
    let plan = facts.plan.as_ref()?;
    if !facts.decisions.iter().any(|decision| {
        decision.claim.as_ref() == Some(&facts.claim.id)
            && matches!(
                &decision.kind,
                thala_domain::decision::DecisionKind::PlanAdopted { plan: adopted, revision, .. }
                    if adopted == &plan.id && *revision == plan.revision
            )
    }) {
        return None;
    }
    let current =
        facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list),
                _ => None,
            })?;
    let adopted = facts.adopted_skill_list.as_ref();
    for stage in &plan.stages {
        for name in &stage.required_skill_names {
            if current.entries.iter().any(|entry| {
                entry.name == *name
                    && matches!(
                        entry.validation,
                        thala_domain::skill::SkillValidation::Invalid { .. }
                    )
            }) {
                return Some(name.clone());
            }
        }
        for digest in &stage.required_skill_digests {
            let previous_name = adopted
                .and_then(|list| list.entries.iter().find(|entry| entry.digest == *digest))
                .map(|entry| entry.name.as_str());
            if let Some(entry) = current
                .entries
                .iter()
                .find(|entry| entry.digest == *digest || previous_name == Some(entry.name.as_str()))
            {
                if matches!(
                    entry.validation,
                    thala_domain::skill::SkillValidation::Invalid { .. }
                ) {
                    return Some(entry.name.clone());
                }
            }
        }
    }
    None
}

fn model_reports_required_skills(
    facts: &ClaimFacts,
    harness_tables: &[HarnessCommandTable],
    stage: &thala_domain::plan::Stage,
    model: &thala_domain::authorization::AgentModel,
) -> bool {
    if model.harness == "local" {
        return true;
    }
    let harness = match model.harness.as_str() {
        "codex" => thala_domain::agent::HarnessKind::Codex,
        "claude" => thala_domain::agent::HarnessKind::Claude,
        "agy" => thala_domain::agent::HarnessKind::Agy,
        _ => return false,
    };
    let Some(table) = harness_tables.iter().find(|table| table.harness == harness) else {
        return false;
    };
    let discovered_supports_skills = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => {
                discovered.iter().find(|record| record.harness == harness)
            }
            _ => None,
        })
        .is_some_and(|record| {
            record.skill_support == thala_domain::agent::SkillSupport::MaterializedDirectory
        });
    table.dispatch_enabled
        && table.skill_usage_reporting
        && table.skill_support == thala_domain::agent::SkillSupport::MaterializedDirectory
        && discovered_supports_skills
        && (!stage.required_skill_digests.is_empty() || !stage.required_skill_names.is_empty())
}

fn persist_facts_unavailable_view(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
    error: &io::Error,
) -> io::Result<()> {
    eprintln!("狀態資料無法載入，見 doctor：claim {claim}: {error}");
    let view = facts_unavailable_projection(
        claim.clone(),
        current_facts_seq(connection).unwrap_or(Seq(0)),
        now,
    );
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;
    Ok(())
}

fn load_claim_facts_for_tick(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    runtime_instance_id: &str,
    now: u64,
) -> io::Result<ClaimFacts> {
    match thala_store::facts::load_claim_facts_with_runtime(
        connection,
        claim,
        runtime_instance_id,
        now,
    ) {
        Ok(facts) => Ok(facts),
        Err(error) => {
            let snapshot = match &error {
                thala_store::connection::StoreError::InvalidData(message) => {
                    snapshot_id_from_invalid_data(message)
                }
                _ => None,
            };
            let Some(snapshot) = snapshot else {
                return Err(store_error(error));
            };
            thala_store::write::isolate_snapshot(
                connection,
                &SnapshotId::from(snapshot),
                "Core 在 facts 載入時發現無效 snapshot",
            )
            .map_err(store_error)?;
            thala_store::facts::load_claim_facts_with_runtime(
                connection,
                claim,
                runtime_instance_id,
                now,
            )
            .map_err(store_error)
        }
    }
}

fn snapshot_id_from_invalid_data(message: &str) -> Option<String> {
    let (_, tail) = message.split_once("snapshot ")?;
    let id = tail.split_whitespace().next()?;
    (id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| id.to_owned())
}

fn facts_unavailable_projection(
    claim: thala_domain::ids::ClaimId,
    facts_seq: Seq,
    now: u64,
) -> thala_domain::projection::DerivedViewRecord {
    use std::collections::BTreeMap;
    use thala_domain::ids::CommitId;
    use thala_domain::next_step::{
        DefinitionStatus, DerivationTrace, Diagnostic, ReconcileSummary,
    };
    use thala_domain::projection::{DerivedViewRecord, WorkflowProgress};

    let message = "狀態資料無法載入，見 doctor";
    let diagnostic = Diagnostic::ResourcePolicy(message.to_owned());
    let step = NextStep::new(
        NextAction::Blocked {
            reason: BlockedReason::NoLegalPath {
                diagnostics: vec![diagnostic.clone()],
            },
        },
        Vec::new(),
        vec![diagnostic],
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: CommitId::from("unavailable"),
                current_source: None,
                active_ship: None,
                children_terminal: BTreeMap::new(),
                running_current: Vec::new(),
                retry_counts: BTreeMap::new(),
                adversarial_rounds: 0,
            },
            definitions: DefinitionStatus {
                ok: false,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: Vec::new(),
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        },
    );
    DerivedViewRecord {
        claim,
        facts_seq,
        rendered: thala_domain::projection::next_step_view(&step),
        questions: Vec::new(),
        progress: WorkflowProgress::Criteria {
            satisfied: 0,
            total: 0,
        },
        closed: false,
        derived_unix: now,
    }
}

fn current_facts_seq(connection: &Connection) -> io::Result<Seq> {
    let next: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .map_err(store_error)?;
    u64::try_from(next.saturating_sub(1))
        .map(Seq)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "facts sequence 超出範圍"))
}

fn core_generated_job_id(identity: &Digest) -> JobId {
    let identity = identity.to_string();
    JobId::from(format!("j-{}", &identity[..16]))
}

fn dispatch_ready(
    connection: &Connection,
    config: &DaemonConfig,
    facts: &ClaimFacts,
    ready: &thala_domain::next_step::ReadyJob,
    now: u64,
) -> io::Result<()> {
    // Same resolution as the daemon's launch (m3-wp10-r2-rulings): a planning ReadyJob without a
    // valid plan resolves to the bootstrap planner instead of failing the dispatch.
    let stage = thala_domain::next_step::stage_for_ready_job(facts, &ready.stage)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ReadyJob stage 不存在"))?;
    let identity = Digest::of(&(&facts.claim.id, &ready.stage, ready.stage_contract_digest));
    let job_id = core_generated_job_id(&identity);
    let job_ref = JobRef {
        job: job_id.clone(),
        attempt: ready.attempt,
    };
    let reservation = ReservationId::from(format!("r-{job_id}@{}", ready.attempt));
    let previous = facts
        .jobs
        .iter()
        .filter(|job| job.stage == ready.stage)
        .max_by_key(|job| job.r#ref.attempt);
    let generation = previous.map_or(0, |previous| {
        if facts.exited_process_trees.contains(&previous.r#ref) {
            // The durable process-tree exit reason distinguishes a new runtime generation.
            let changed = thala_store::facts::load_process_tree_exits(connection, &facts.claim.id)
                .ok()
                .and_then(|exits| exits.get(&previous.r#ref).cloned())
                .is_some_and(|reason| reason == "runtime_instance_changed");
            if changed {
                generation_after(previous.generation, &RuntimeEvent::ConfirmedAbsent)
            } else {
                previous.generation
            }
        } else {
            previous.generation
        }
    });
    let shell = if cfg!(windows) {
        Shell::PowerShell
    } else {
        Shell::Bash
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: stage.persona,
        agent_model: ready.agent_model.clone(),
        shell,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: reservation.clone(),
        generation,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = facts
        .budgets
        .iter()
        .find(|budget| match &budget.owner {
            BudgetOwner::Claim(claim) => claim == &facts.claim.id,
            BudgetOwner::Round { claim, .. } => claim == &facts.claim.id,
            _ => false,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "claim budget 不存在"))?;
    let make_entry = |suffix: &str, kind| LedgerEntry {
        id: LedgerEntryId::from(format!("{job_id}:{}:{suffix}", ready.attempt)),
        budget: budget.id.clone(),
        reservation: reservation.clone(),
        kind,
        amount: ready.estimated_units,
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let record = DispatchRecord {
        job,
        estimate: make_entry("estimate", LedgerKind::Estimate),
        reserve: make_entry("reserve", LedgerKind::Reserve),
    };
    let outcome =
        thala_store::write::dispatch_job(connection, &record, config.worktree_capacity, now)
            .map_err(store_error)?;
    if outcome == thala_store::write::DispatchOutcome::Dispatched {
        crate::crash_point::crash_point(crate::crash_point::CrashPoint::CoreDispatchAfterCommit);
    }
    match outcome {
        thala_store::write::DispatchOutcome::Dispatched
        | thala_store::write::DispatchOutcome::AlreadyDispatched
        | thala_store::write::DispatchOutcome::CapacityFull
        | thala_store::write::DispatchOutcome::StageOccupied
        | thala_store::write::DispatchOutcome::BudgetExhausted => Ok(()),
    }
}

fn run_git_operation(
    connection: &Connection,
    git: &mut GitCli,
    facts: &ClaimFacts,
    intent: &GitOperationIntent,
) -> io::Result<()> {
    let seq = next_facts_seq(connection)?;
    let operation_digest = Digest::of(&(&facts.claim.id, intent, seq)).to_string();
    let operation_id = OperationId::from(format!("go-{}", &operation_digest[..16]));
    let mut operation = match intent {
        GitOperationIntent::Resync {
            source,
            source_commit,
            new_base,
        } => {
            let candidate = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == source)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "Resync candidate 不存在")
                })?;
            let Some(operation) = prepare_resync_operation(
                git,
                &facts.claim.id,
                candidate,
                source_commit,
                new_base,
                operation_id,
                seq,
            )?
            else {
                return Ok(());
            };
            operation
        }
        GitOperationIntent::CreateCandidateRef {
            candidate,
            source_commit,
        } => {
            // The 0003 guard requires the result tree that the candidate row records, so the
            // operation carries the tree of this candidate's own identity.
            let tree = facts
                .candidates
                .iter()
                .find(|record| &record.id == candidate)
                .and_then(|record| match &record.identity {
                    CandidateIdentity::Git { tree, .. } => Some(tree.clone()),
                    CandidateIdentity::Blob { .. } => None,
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "candidate ref 需要 Git candidate 的 result tree",
                    )
                })?;
            GitOperation {
                id: operation_id,
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::CreateCandidateRef,
                expected_source: Some(source_commit.clone()),
                expected_target: None,
                strategy: None,
                expected_result: Some(ExpectedResult::ResultTree(tree)),
                ship_candidate: None,
                candidate: Some(candidate.clone()),
                child_candidate: None,
                requested_seq: seq,
                result: None,
            }
        }
        GitOperationIntent::FormShipCandidate {
            source,
            source_commit,
            target,
            strategy,
        } => GitOperation {
            id: operation_id,
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source_commit.clone()),
            expected_target: Some(target.clone()),
            strategy: Some(*strategy),
            expected_result: None,
            ship_candidate: None,
            candidate: Some(source.clone()),
            child_candidate: None,
            requested_seq: seq,
            result: None,
        },
        _ => return Ok(()),
    };
    thala_store::write::insert_git_operation(connection, &operation).map_err(store_error)?;
    if let Ok(result) = git.execute(&operation) {
        if operation.kind == GitOperationKind::CreateCandidateRef
            && matches!(
                result,
                thala_domain::git_operation::GitOperationResult::Succeeded { .. }
            )
        {
            crate::crash_point::crash_point(
                crate::crash_point::CrashPoint::GitAfterRefUpdateBeforeResult,
            );
        }
        operation.result = Some(result.clone());
        thala_store::write::record_git_operation_result(connection, &operation.id, &result)
            .map_err(store_error)?;
    }
    Ok(())
}

fn prepare_resync_operation(
    git: &GitCli,
    claim: &thala_domain::ids::ClaimId,
    source: &Candidate,
    source_commit: &thala_domain::ids::CommitId,
    new_base: &thala_domain::ship_candidate::TargetTip,
    operation_id: OperationId,
    seq: Seq,
) -> io::Result<Option<GitOperation>> {
    let Some((child, tree)) = preview_resync_candidate(git, source, source_commit, new_base)?
    else {
        return Ok(None);
    };
    Ok(Some(GitOperation {
        id: operation_id,
        claim: claim.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(new_base.clone()),
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree)),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: Some(child.id),
        requested_seq: seq,
        result: None,
    }))
}

fn preview_resync_candidate(
    git: &GitCli,
    source: &Candidate,
    source_commit: &thala_domain::ids::CommitId,
    new_base: &thala_domain::ship_candidate::TargetTip,
) -> io::Result<Option<(Candidate, thala_domain::ids::TreeId)>> {
    let source_base = match &source.identity {
        CandidateIdentity::Git { base, .. } => base,
        CandidateIdentity::Blob { .. } => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Resync source candidate 必須是 Git candidate",
            ));
        }
    };
    let (tree, work_diff, merge_base) = git
        .resync_preview(source_commit, &new_base.commit)
        .map_err(|error| io::Error::other(error.to_string()))?;
    if &merge_base != source_base {
        eprintln!(
            "{}",
            resync_base_mismatch_diagnostic(&merge_base, source_base)
        );
        return Ok(None);
    }
    let child = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: tree.clone(),
            base: new_base.commit.clone(),
            work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Resync {
                from: source.id.clone(),
                new_base: new_base.commit.clone(),
            },
        },
        None,
    );
    Ok(Some((child, tree)))
}

fn resync_base_mismatch_diagnostic(
    merge_base: &thala_domain::ids::CommitId,
    candidate_base: &thala_domain::ids::CommitId,
) -> String {
    format!("merge base 與 candidate base 不符：{merge_base} != {candidate_base}")
}

fn bootstrap_gates(
    connection: &Connection,
    git: &GitCli,
    claim: &thala_domain::ids::ClaimId,
) -> io::Result<()> {
    let claim_facts =
        thala_store::facts::load_claim_facts(connection, claim).map_err(store_error)?;
    let base = thala_domain::ports::GitHistoryPort::tip(
        git,
        &claim_facts.claim.repo,
        &claim_facts.claim.target_branch,
    );
    let paths = git
        .list_tree_at(&base, ".thala/gates")
        .map_err(|error| io::Error::other(error.to_string()))?;
    for path in paths {
        let Some(filename) = path.strip_prefix(".thala/gates/") else {
            continue;
        };
        if filename.contains('/') || !filename.ends_with(".json") {
            continue;
        }
        let expected_id = filename.trim_end_matches(".json");
        let Some(bytes) = git
            .read_blob_at(&base, &path)
            .map_err(|error| io::Error::other(error.to_string()))?
        else {
            continue;
        };
        let gate: Gate = match serde_json::from_slice(&bytes) {
            Ok(gate) => gate,
            Err(error) => {
                eprintln!("invalid gate definition at {path}: {error}");
                continue;
            }
        };
        if gate.id.as_ref() != expected_id || gate.validate().is_err() {
            eprintln!("gate definition rejected at {path}: file id or gate contract invalid");
            continue;
        }
        if gate
            .required_environment
            .lines()
            .any(|line| line.trim() == "runner=cargo-test")
            && crate::gate_runner::split_cargo_test_args(&gate.how_to_execute).is_err()
        {
            eprintln!("gate 命令無法由 runner 忠實執行：{path}");
            continue;
        }
        let record = GateRecord {
            content_digest: Digest::of(&gate),
            gate,
            source_commit: base.clone(),
            created_seq: next_facts_seq(connection)?,
        };
        if let Err(error) = thala_store::write::insert_gate(connection, &record) {
            eprintln!("gate bootstrap rejected {path}: {error}");
        }
    }
    Ok(())
}

fn scan_skills(
    connection: &Connection,
    config: &DaemonConfig,
    _now: u64,
) -> io::Result<SkillListSnapshot> {
    let sequence = next_facts_seq(connection)?;
    crate::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        sequence,
    )
}

fn insert_skill_snapshot(
    connection: &Connection,
    snapshot: SkillListSnapshot,
    now: u64,
) -> io::Result<()> {
    thala_store::write::insert_snapshot_if_changed(
        connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(snapshot),
        now,
    )
    .map(|_| ())
    .map_err(store_error)
}

fn has_ready_action(step: &NextStep) -> bool {
    step.actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(_)))
}

fn block_unauthorized_ready_actions(
    actions: &mut [NextAction],
    binding_actions: &mut [NextAction],
) -> bool {
    let mut blocked = false;
    for action in actions.iter_mut().chain(binding_actions.iter_mut()) {
        if matches!(action, NextAction::ReadyJob(_)) {
            *action = NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel,
            };
            blocked = true;
        }
    }
    blocked
}

fn next_facts_seq(connection: &Connection) -> io::Result<Seq> {
    let next: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .map_err(store_error)?;
    u64::try_from(next)
        .map(Seq)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "facts sequence 超出範圍"))
}

fn open_core_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

fn stop_requested(_state_dir: &str) -> bool {
    #[cfg(target_os = "linux")]
    if crate::platform::unix::shutdown_requested() {
        return true;
    }
    #[cfg(windows)]
    if Path::new(_state_dir).join("core-stop").exists() {
        return true;
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    let _ = _state_dir;
    false
}

fn data_version(connection: &Connection) -> io::Result<i64> {
    connection
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .map_err(store_error)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default()
}

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push(HEX[(byte >> 4) as usize] as char);
        value.push(HEX[(byte & 0x0f) as usize] as char);
    }
    value
}

fn store_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::process::Command;
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BranchName, BudgetId, ClaimId, CommitId, RepoId, StageId};
    use thala_domain::job::InputManifest;
    use thala_domain::next_step::ReadyJob;
    use thala_domain::persona::Persona;

    #[test]
    fn s11_6_same_uid_opt_in_blocks_both_dispatch_and_binding_actions() {
        let ready = ReadyJob {
            stage: StageId::from("builder"),
            persona: Persona::Builder,
            attempt: 1,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "m-test".into(),
            },
            input: InputManifest {
                skill_list_digest: Digest::of(&"skills"),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            stage_contract_digest: Digest::of(&"contract"),
            estimated_units: Units(1),
        };
        let mut actions = vec![NextAction::ReadyJob(ready.clone())];
        let mut binding_actions = vec![NextAction::ReadyJob(ready)];

        let blocked = block_unauthorized_ready_actions(&mut actions, &mut binding_actions);

        assert!(blocked);
        assert!(actions.iter().all(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
        assert!(binding_actions.iter().all(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
    }

    #[test]
    fn s9_6_unreported_usage_harness_ineligible_for_required_skill_stage() {
        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "core fixture\n")
            .expect("write target commit fixture");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "target"]);
        git_output(repository.path(), &["branch", "-m", "main"]);
        let mut git = GitCli::open(repository.path()).expect("open temporary Git repository");
        let head = git
            .head_commit(repository.path())
            .expect("read target commit")
            .expect("target commit exists");

        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
        facts.authorization.same_uid_opt_in = true;
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let target_snapshot = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("target tip snapshot");
        let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
            panic!("target tip snapshot has the declared body");
        };
        target.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target),
            )
            .expect("updated target-tip snapshot"),
        );
        let skill_list = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list.clone()),
                _ => None,
            })
            .expect("skill-list snapshot");
        let skill_digest = skill_list.entries[0].digest;
        let plan = facts.plan.as_mut().expect("development plan");
        plan.skill_list_digest = skill_list.list_digest();
        let builder = plan
            .stages
            .iter_mut()
            .find(|stage| {
                stage.persona == Persona::Builder
                    && stage
                        .outputs
                        .contains(&thala_domain::plan::StageOutput::Candidate)
            })
            .expect("builder stage");
        builder
            .required_skill_names
            .insert("paulsha-conventions".into());
        builder.required_skill_digests = BTreeSet::from([skill_digest]);
        facts.budgets.push(
            Budget::new(
                BudgetId::from("s9-6-unreported-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("valid test claim budget"),
        );
        let codex = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .expect("Codex is initially authorized")
            .clone();
        facts.authorization.allowed_agent_models = vec![codex];

        let mut tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");
        tables
            .iter_mut()
            .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
            .expect("Codex table")
            .skill_usage_reporting = false;

        let derived = derive_core_step(&facts, &mut git, &tables);
        let Derivation::Continue(step) = derived else {
            panic!("open claim unexpectedly closed: {derived:?}");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::NoEligibleAgentModel
                }
            )),
            "{step:#?}"
        );
        assert!(step.actions().iter().all(|action| !matches!(
            action,
            NextAction::ReadyJob(ready) if ready.stage.as_ref() == "build"
        )));
        let view = thala_domain::projection::derived_view_for(
            &step,
            &facts,
            &facts.workflow,
            facts.observed_seq.0,
        );
        assert!(view
            .rendered
            .actions
            .iter()
            .any(|action| action.contains("沒有可用的 agent model")));
    }

    #[test]
    fn s9_6_1_broken_required_skill_is_reported_in_core_projection() {
        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "core fixture\n")
            .expect("write target commit fixture");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "target"]);
        git_output(repository.path(), &["branch", "-m", "main"]);
        let mut git = GitCli::open(repository.path()).expect("open temporary Git repository");
        let head = git
            .head_commit(repository.path())
            .expect("read target commit")
            .expect("target commit exists");

        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
        facts.authorization.same_uid_opt_in = true;
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let target_snapshot = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("target tip snapshot");
        let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
            panic!("target tip snapshot has its declared body");
        };
        target.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target),
            )
            .expect("updated target-tip snapshot"),
        );
        let mut skill_list = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list.clone()),
                _ => None,
            })
            .expect("skill-list snapshot");
        let adopted_skill_list = skill_list.clone();
        let required_skill = skill_list.entries.first_mut().expect("fixture skill");
        let skill_name = required_skill.name.clone();
        let skill_digest = required_skill.digest;
        required_skill.validation = thala_domain::skill::SkillValidation::Invalid {
            reason: "corrupted required skill".into(),
        };
        facts.snapshots.insert(
            SnapshotKind::SkillList,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::SkillList,
                skill_list.scanned_seq,
                SnapshotBody::SkillList(skill_list.clone()),
            )
            .expect("invalid skill-list snapshot"),
        );
        let plan = facts.plan.as_mut().expect("development plan");
        let builder = plan
            .stages
            .iter_mut()
            .find(|stage| {
                stage.persona == Persona::Builder
                    && stage
                        .outputs
                        .contains(&thala_domain::plan::StageOutput::Candidate)
            })
            .expect("builder stage");
        builder.required_skill_names.insert(skill_name.clone());
        builder.required_skill_digests = BTreeSet::from([skill_digest]);
        let plan_identity = (plan.id.clone(), plan.revision);
        facts.adopted_skill_list = Some(adopted_skill_list);
        facts.decisions.push(thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("s9-6-broken-skill-plan-adopted"),
            claim: Some(facts.claim.id.clone()),
            kind: thala_domain::decision::DecisionKind::PlanAdopted {
                plan: plan_identity.0,
                revision: plan_identity.1,
                plan_review: None,
            },
            seq: Seq(facts.observed_seq.0.saturating_add(1)),
        });
        facts.budgets.push(
            Budget::new(
                BudgetId::from("s9-6-broken-skill-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("valid test claim budget"),
        );
        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");

        let derived = derive_core_step(&facts, &mut git, &tables);
        let Derivation::Continue(step) = derived else {
            panic!("open claim unexpectedly closed: {derived:?}");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::RequiredSkillInvalid { name }
                } if name == &skill_name
            )),
            "{step:#?}"
        );
        let view = thala_domain::projection::derived_view_for(
            &step,
            &facts,
            &facts.workflow,
            facts.observed_seq.0,
        );
        assert!(view
            .rendered
            .actions
            .iter()
            .any(|action| action.contains(&format!("必要 skill {skill_name} 無效"))));
    }

    #[test]
    fn s7_1_timeout_requires_elapsed_time_to_exceed_configured_deadline() {
        assert!(!timeout_elapsed(1_000, 1_060, 60));
        assert!(timeout_elapsed(1_000, 1_061, 60));
        assert!(!timeout_elapsed(2_000, 1_000, 1));
    }

    #[test]
    fn m3_wp11_slow_tick_streak_counts_only_ticks_over_five_seconds() {
        assert_eq!(next_slow_tick_streak(0, Duration::from_secs(5)), 0);
        assert_eq!(
            next_slow_tick_streak(2, Duration::from_secs(5) + Duration::from_nanos(1)),
            3
        );
        assert_eq!(
            next_slow_tick_streak(u32::MAX, Duration::from_secs(6)),
            u32::MAX
        );
        assert_eq!(next_slow_tick_streak(3, Duration::from_secs(4)), 0);
    }

    #[test]
    fn m3_wp7_r9_core_generated_job_id_is_a_safe_path_component() {
        let id = core_generated_job_id(&Digest::of(&"core-job-identity"));
        let value = id.as_ref();
        assert!((1..=128).contains(&value.len()));
        assert!(!value.starts_with('.'));
        assert!(value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)));
    }

    #[test]
    fn m3_wp5_resync_preview_requires_candidate_base_and_populates_child_candidate() {
        let repository = tempfile::tempdir().expect("temporary git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("base.txt"), "base\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "base"]);
        let base = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        std::fs::write(repository.path().join("candidate.txt"), "candidate\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "candidate"]);
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        git_output(repository.path(), &["reset", "--hard", base.as_ref()]);
        std::fs::write(repository.path().join("target.txt"), "target\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "target"]);
        let target_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        let claim = ClaimId::from("claim-resync-preview");
        let git = GitCli::open(repository.path()).expect("open GitCli");
        let identity = git
            .candidate_identity_of(&claim, &source_commit, &base)
            .expect("candidate identity from source commit");
        let candidate = Candidate::new(
            claim,
            identity,
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let target = thala_domain::ship_candidate::TargetTip {
            repo: RepoId::from("repo-resync-preview"),
            branch: BranchName::from("main"),
            commit: target_commit.clone(),
        };

        let operation = prepare_resync_operation(
            &git,
            &candidate.claim,
            &candidate,
            &source_commit,
            &target,
            OperationId::from("resync-matching-base"),
            Seq(3),
        )
        .expect("preview succeeds")
        .expect("candidate base matches the preview merge base");
        assert_eq!(operation.kind, GitOperationKind::Resync);
        assert_eq!(operation.candidate.as_ref(), Some(&candidate.id));
        assert!(operation.child_candidate.is_some());
        assert_eq!(operation.requested_seq, Seq(3));

        let mismatched_identity = git
            .candidate_identity_of(&candidate.claim, &source_commit, &target_commit)
            .expect("candidate identity with mismatched base");
        let mismatched = Candidate::new(
            candidate.claim.clone(),
            mismatched_identity,
            candidate.spec_version,
            candidate.lineage.clone(),
            None,
        );
        assert!(prepare_resync_operation(
            &git,
            &mismatched.claim,
            &mismatched,
            &source_commit,
            &target,
            OperationId::from("resync-mismatched-base"),
            Seq(4),
        )
        .expect("preview succeeds")
        .is_none());
        assert_eq!(
            resync_base_mismatch_diagnostic(&base, &target_commit),
            format!("merge base 與 candidate base 不符：{base} != {target_commit}")
        );
    }

    fn git_output(directory: &std::path::Path, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(arguments)
            .output()
            .expect("git executable is available");
        assert!(
            output.status.success(),
            "git {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git output is UTF-8")
            .trim()
            .to_owned()
    }

    #[test]
    fn c6_invalid_snapshot_error_identifies_only_a_concrete_snapshot_id() {
        let id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            snapshot_id_from_invalid_data(&format!("snapshot {id} 無法載入：bad JSON")),
            Some(id.to_owned())
        );
        assert_eq!(
            snapshot_id_from_invalid_data("snapshot id 不符合 body"),
            None
        );
        assert_eq!(
            snapshot_id_from_invalid_data("facts row is malformed"),
            None
        );
    }

    #[test]
    fn c6_facts_load_failure_projection_is_nonempty_and_blocked() {
        let view = facts_unavailable_projection(
            thala_domain::ids::ClaimId::from("claim-facts-unavailable"),
            Seq(17),
            1_800_000_000,
        );

        assert_eq!(view.facts_seq, Seq(17));
        assert_eq!(view.rendered.actions.len(), 1);
        assert_eq!(view.rendered.actions[0], "目前受阻：目前找不到合法的下一步");
        assert!(view.questions.is_empty());
    }
}

mod cleanup {
    use std::collections::BTreeSet;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use thala_domain::digest::Digest;
    use thala_domain::git_operation::{
        GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{OperationId, Seq};
    use thala_domain::ports::GitOperationPort;
    use thala_domain::ship_candidate::TargetTip;
    use thala_git::cli::GitCli;
    use thala_store::connection::Connection;

    use crate::config::DaemonConfig;
    use crate::worktree::safe_managed_worktree_path;

    const DELETE_BRANCH_RETRYABLE_CODE: &str = "delete-branch-retryable";

    #[cfg(feature = "test-support")]
    pub fn run_for_test(
        connection: &Connection,
        config: &DaemonConfig,
        runtime_instance_id: &str,
        now_unix: u64,
    ) -> io::Result<()> {
        run(connection, config, runtime_instance_id, now_unix)
    }

    /// Apply Core-owned Git operations after the daemon has durably retired and removed a worktree.
    pub(super) fn run(
        connection: &Connection,
        config: &DaemonConfig,
        runtime_instance_id: &str,
        now_unix: u64,
    ) -> io::Result<()> {
        let claims = {
            let mut statement = connection
                .prepare("SELECT DISTINCT claim_id FROM worktrees WHERE deleted_seq IS NOT NULL ORDER BY claim_id")
                .map_err(|error| io::Error::other(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| io::Error::other(error.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| io::Error::other(error.to_string()))?
        };
        let mut git = GitCli::open(PathBuf::from(&config.repo_dir))
            .map_err(|error| io::Error::other(error.to_string()))?;
        reconcile_pending_candidate_refs(connection, &mut git)?;
        register_succeeded_candidate_refs(connection)?;
        for claim in claims {
            let claim = thala_domain::ids::ClaimId::from(claim);
            let facts = match thala_store::facts::load_claim_facts_with_runtime(
                connection,
                &claim,
                runtime_instance_id,
                now_unix,
            ) {
                Ok(facts) => facts,
                Err(error) => {
                    eprintln!("Core could not load worktree cleanup facts for {claim}: {error}");
                    continue;
                }
            };
            for record in &facts.worktrees {
                if !record.is_deleted() {
                    continue;
                }
                if safe_managed_worktree_path(
                    Path::new(&config.paths.worktree_root),
                    &record.intent.path,
                )
                .is_err()
                {
                    continue;
                }
                let path = safe_managed_worktree_path(
                    Path::new(&config.paths.worktree_root),
                    &record.intent.path,
                )
                .map_err(|error| io::Error::other(error.to_string()))?;
                if !matches!(fs::symlink_metadata(&path), Err(error) if error.kind() == io::ErrorKind::NotFound)
                {
                    continue;
                }
                let Some(branch) = record.intent.branch.as_ref() else {
                    continue;
                };
                let prefix = format!("thala/{}/", record.intent.claim);
                if !branch.as_ref().starts_with(&prefix) {
                    continue;
                }
                let matching_operations = facts
                    .git_operations
                    .iter()
                    .filter(|operation| {
                        operation.kind == GitOperationKind::DeleteBranch
                            && operation
                                .expected_target
                                .as_ref()
                                .is_some_and(|target| target.branch == *branch)
                    })
                    .collect::<Vec<_>>();
                let prior = matching_operations.last().copied();
                let retrying_temporary_failure = prior.is_some_and(|operation| {
                    matches!(
                        operation.result.as_ref(),
                        Some(GitOperationResult::Failed {
                            failure: GitOperationFailure::ProviderRejected { code, .. },
                            ..
                        }) if code == DELETE_BRANCH_RETRYABLE_CODE
                    )
                });
                if prior.is_some_and(|operation| {
                    operation.result.is_some() && !retrying_temporary_failure
                }) {
                    continue;
                }
                let reference = format!("refs/heads/{branch}");
                let current = git
                    .for_each_ref(&reference)
                    .map_err(|error| io::Error::other(error.to_string()))?
                    .into_iter()
                    .find_map(|(name, commit)| (name == reference).then_some(commit));
                if let Some(operation) = prior {
                    if operation.result.is_none() && current.is_none() {
                        let completed_seq = next_facts_seq(connection)?;
                        let result = GitOperationResult::Succeeded {
                            receipt: None,
                            ship_candidate: None,
                            pr_number: None,
                            resync: None,
                            archive: None,
                            completed_seq,
                        };
                        thala_store::write::record_git_operation_result(
                            connection,
                            &operation.id,
                            &result,
                        )
                        .map_err(store_error)?;
                        continue;
                    }
                    if operation.result.is_none() {
                        execute_delete_branch(connection, &mut git, (*operation).clone())?;
                        continue;
                    }
                }
                let commit = prior
                    .and_then(|operation| operation.expected_target.as_ref())
                    .map(|target| target.commit.clone())
                    .or(current);
                let Some(commit) = commit else {
                    continue;
                };
                let requested_seq = next_facts_seq(connection)?;
                let digest = Digest::of(&(
                    &record.intent.claim,
                    &record.intent.id,
                    branch,
                    requested_seq,
                ))
                .to_string();
                let operation = GitOperation {
                    id: OperationId::from(format!("go-{}", &digest[..16])),
                    claim: record.intent.claim.clone(),
                    kind: GitOperationKind::DeleteBranch,
                    expected_source: None,
                    expected_target: Some(TargetTip {
                        repo: facts.claim.repo.clone(),
                        branch: branch.clone(),
                        commit,
                    }),
                    strategy: None,
                    expected_result: None,
                    ship_candidate: None,
                    candidate: None,
                    child_candidate: None,
                    requested_seq,
                    result: None,
                };
                thala_store::write::insert_git_operation(connection, &operation)
                    .map_err(store_error)?;
                execute_delete_branch(connection, &mut git, operation)?;
            }
        }
        Ok(())
    }

    /// Keep the candidate-ref facts aligned with already successful operations. This closes the
    /// result-persisted/ref-row crash window without changing the existing WP10 operation path.
    fn register_succeeded_candidate_refs(connection: &Connection) -> io::Result<()> {
        let claims = {
            let mut statement = connection
                .prepare(
                    "SELECT DISTINCT claim_id FROM git_operations
                     WHERE kind = 'create_candidate_ref' AND result_kind = 'succeeded'
                     ORDER BY claim_id",
                )
                .map_err(store_error)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(store_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(store_error)?
        };
        for claim in claims {
            let claim = thala_domain::ids::ClaimId::from(claim);
            let facts =
                thala_store::facts::load_claim_facts(connection, &claim).map_err(store_error)?;
            let mut registered_candidates = facts
                .candidate_refs
                .iter()
                .map(|record| record.candidate.as_ref().to_owned())
                .collect::<BTreeSet<_>>();
            for operation in facts.git_operations.iter().filter(|operation| {
                operation.kind == GitOperationKind::CreateCandidateRef
                    && matches!(
                        operation.result,
                        Some(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
                    )
            }) {
                let Some(candidate) = operation.candidate.as_ref() else {
                    continue;
                };
                if !registered_candidates.insert(candidate.as_ref().to_owned()) {
                    continue;
                }
                thala_store::write::insert_candidate_ref(
                    connection,
                    &thala_domain::candidate::CandidateRefRecord {
                        claim: claim.clone(),
                        candidate: candidate.clone(),
                        ref_name: format!("refs/thala/candidates/{claim}/{candidate}"),
                        created_by: operation.id.clone(),
                        recycled_by: None,
                        retain_until_unix: None,
                    },
                )
                .map_err(store_error)?;
            }
        }
        Ok(())
    }

    /// Resolve a candidate-ref intent whose Git update may have completed before Core persisted
    /// its result. GitCli re-reads the canonical ref and returns Succeeded when it already points
    /// at the expected source commit, so replay never creates a second ref.
    fn reconcile_pending_candidate_refs(
        connection: &Connection,
        git: &mut GitCli,
    ) -> io::Result<()> {
        let claims = {
            let mut statement = connection
                .prepare(
                    "SELECT DISTINCT claim_id FROM git_operations
                     WHERE kind = 'create_candidate_ref' AND result_kind IS NULL
                     ORDER BY claim_id",
                )
                .map_err(store_error)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(store_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(store_error)?
        };
        for claim in claims {
            let claim = thala_domain::ids::ClaimId::from(claim);
            let facts =
                thala_store::facts::load_claim_facts(connection, &claim).map_err(store_error)?;
            for operation in facts.git_operations.iter().filter(|operation| {
                operation.kind == GitOperationKind::CreateCandidateRef && operation.result.is_none()
            }) {
                match git.execute(operation) {
                    Ok(result) => {
                        thala_store::write::record_git_operation_result(
                            connection,
                            &operation.id,
                            &result,
                        )
                        .map_err(store_error)?;
                    }
                    Err(error) => eprintln!(
                        "Core candidate-ref outcome remains unknown for {}: {error:?}",
                        operation.id
                    ),
                }
            }
        }
        Ok(())
    }

    fn execute_delete_branch(
        connection: &Connection,
        git: &mut GitCli,
        operation: GitOperation,
    ) -> io::Result<()> {
        let attempted = git.execute(&operation);
        let target = operation
            .expected_target
            .as_ref()
            .ok_or_else(|| io::Error::other("DeleteBranch 缺少 expected target"))?;
        let reference = format!("refs/heads/{}", target.branch);
        let current = match git.for_each_ref(&reference) {
            Ok(refs) => refs
                .into_iter()
                .find_map(|(name, commit)| (name == reference).then_some(commit)),
            Err(error) => {
                let result = GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                        message: format!("ref observation failed after DeleteBranch: {error}"),
                    },
                    completed_seq: next_facts_seq(connection)?,
                };
                return thala_store::write::record_git_operation_result(
                    connection,
                    &operation.id,
                    &result,
                )
                .map_err(store_error);
            }
        };
        let result = match current {
            None => GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: next_facts_seq(connection)?,
            },
            Some(actual) if actual != target.commit => GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                completed_seq: next_facts_seq(connection)?,
            },
            Some(_) => match attempted {
                Ok(GitOperationResult::Succeeded { .. }) => GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                        message:
                            "DeleteBranch returned success but the expected ref is still present"
                                .into(),
                    },
                    completed_seq: next_facts_seq(connection)?,
                },
                Ok(GitOperationResult::Failed { failure, .. }) => match failure {
                    GitOperationFailure::ProviderRejected { code, message } => {
                        GitOperationResult::Failed {
                            failure: GitOperationFailure::ProviderRejected {
                                code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                                message: format!("{code}: {message}"),
                            },
                            completed_seq: next_facts_seq(connection)?,
                        }
                    }
                    failure => GitOperationResult::Failed {
                        failure,
                        completed_seq: next_facts_seq(connection)?,
                    },
                },
                Err(error) => GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                        message: format!("GitOperationPort outcome unknown: {error:?}"),
                    },
                    completed_seq: next_facts_seq(connection)?,
                },
            },
        };
        thala_store::write::record_git_operation_result(connection, &operation.id, &result)
            .map_err(store_error)
    }

    fn next_facts_seq(connection: &Connection) -> io::Result<Seq> {
        super::next_facts_seq(connection)
    }

    fn store_error(error: impl std::fmt::Display) -> io::Error {
        io::Error::other(error.to_string())
    }
}

#[cfg(feature = "test-support")]
pub use cleanup::run_for_test as cleanup_for_test;
