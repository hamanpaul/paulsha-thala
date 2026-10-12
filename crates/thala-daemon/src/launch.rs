use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use crate::platform::ProcessTreePort;
use rusqlite::Connection;
use thala_domain::agent::{BuildInputKind, HarnessKind, SkillSupport};
use thala_domain::budget::LedgerKind;
use thala_domain::facts::ClaimFacts;
use thala_domain::job::{
    InputManifest, Job, JobIsolation, LaunchKind, LaunchRecord, RuntimeRecord,
};
use thala_domain::plan::{Stage, StageInput, StageOutput};

/// Build the process argv from the selected command table and the executable resolved by bin
/// main. The executable is kept in argv[0] so the wrapper can spawn it without PATH lookup.
pub fn harness_launch_argv(
    launch: &LaunchRecord,
    table: &crate::agents::HarnessCommandTable,
    executable: &str,
    prompt_file: &str,
    fake_harness: bool,
) -> io::Result<Vec<String>> {
    let executable = Path::new(executable);
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "resolved harness executable must be absolute",
        ));
    }
    let harness = match launch.agent_model.harness.as_str() {
        "codex" => thala_domain::agent::HarnessKind::Codex,
        "claude" => thala_domain::agent::HarnessKind::Claude,
        "agy" => thala_domain::agent::HarnessKind::Agy,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "launch harness is unknown",
            ));
        }
    };
    let adapter = crate::agents::adapter_for(harness, fake_harness, table).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "invalid harness command table")
    })?;
    let arguments = adapter
        .launch_argv(launch, prompt_file)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let mut argv = Vec::with_capacity(arguments.len() + 1);
    argv.push(executable.to_string_lossy().into_owned());
    argv.extend(arguments);
    Ok(argv)
}

/// Record which candidate input the daemon is launching so the wrapper can report the
/// corresponding build-location fact without inferring it from the harness payload.
pub fn build_input_kind(input: &InputManifest) -> BuildInputKind {
    if input.ship_candidate_input.is_some() {
        BuildInputKind::ShipCandidate
    } else if input.candidate_input.is_some() {
        BuildInputKind::CurrentCandidate
    } else {
        BuildInputKind::NoCandidate
    }
}

/// Launch current Ready jobs after their durable facts, pinned inputs, and quota freshness have
/// been rechecked. Harnesses whose quota observation is stale are returned for an async refresh.
#[allow(clippy::too_many_arguments)]
pub fn launch_ready_jobs(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    runtime_instance_id: &str,
    isolation: Option<JobIsolation>,
    discoveries: &BTreeMap<HarnessKind, thala_domain::agent::DiscoveryRecord>,
    wrappers: &mut Vec<Child>,
    process_tree: &dyn ProcessTreePort,
) -> io::Result<Vec<HarnessKind>> {
    let Some(isolation) = isolation else {
        return Ok(Vec::new());
    };
    let mut refresh = BTreeSet::new();
    let jobs = thala_store::facts::load_launchable_jobs(connection).map_err(store_io)?;
    for job in jobs {
        let runtime_dir = runtime_directory(config, &job);
        if path_exists_without_following(&runtime_dir)? {
            continue;
        }
        let now = unix_now();
        let facts = match thala_store::facts::load_claim_facts_with_runtime(
            connection,
            &job.claim,
            runtime_instance_id,
            now,
        ) {
            Ok(facts) => facts,
            Err(error) => {
                eprintln!(
                    "launch facts unavailable for {}@{}: {error}",
                    job.r#ref.job, job.r#ref.attempt
                );
                continue;
            }
        };
        let gate_job = job.agent_model == thala_domain::authorization::AgentModel::local_gate();
        let harness = if gate_job {
            None
        } else {
            match parse_harness(&job.agent_model.harness) {
                Some(harness) => Some(harness),
                None => continue,
            }
        };
        let table = harness.and_then(|harness| {
            config
                .harness_tables
                .iter()
                .find(|table| table.harness == harness)
        });
        if let Some(table) = table {
            let Some(discovery) = discoveries.get(&table.harness) else {
                refresh.insert(table.harness);
                continue;
            };
            if now.saturating_sub(discovery.observed_unix) > config.launch_quota_max_age_secs {
                refresh.insert(table.harness);
                continue;
            }
        }
        if let Err(error) = launch_one(
            config,
            connection,
            runtime_instance_id,
            isolation,
            &job,
            &facts,
            table,
            wrappers,
            process_tree,
        ) {
            eprintln!(
                "launch failed for {}@{}: {error}",
                job.r#ref.job, job.r#ref.attempt
            );
        }
    }
    Ok(refresh.into_iter().collect())
}

#[allow(clippy::too_many_arguments)]
fn launch_one(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    job: &Job,
    initial_facts: &ClaimFacts,
    table: Option<&crate::agents::HarnessCommandTable>,
    wrappers: &mut Vec<Child>,
    process_tree: &dyn ProcessTreePort,
) -> io::Result<()> {
    let runtime_dir = runtime_directory(config, job);
    let job_home = Path::new(&config.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let skill_mount = Path::new(&config.paths.skill_mount_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    if path_exists_without_following(&job_home)? || path_exists_without_following(&skill_mount)? {
        return Ok(());
    }
    let result = launch_one_inner(
        config,
        connection,
        runtime_instance_id,
        isolation,
        job,
        initial_facts,
        table,
        wrappers,
        process_tree,
    );
    if result.is_err() && !runtime_dir.join("launch.json").exists() {
        let _ = isolate_unlaunched(config, job, &[&runtime_dir, &job_home, &skill_mount]);
        let _ = thala_store::write::clear_launch_pending(connection, &job.r#ref);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn launch_one_inner(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    job: &Job,
    initial_facts: &ClaimFacts,
    table: Option<&crate::agents::HarnessCommandTable>,
    wrappers: &mut Vec<Child>,
    process_tree: &dyn ProcessTreePort,
) -> io::Result<()> {
    let stage = initial_facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id == job.stage))
        .ok_or_else(|| invalid_data("Ready job has no matching stage in its plan"))?;
    let gate_kind = if job.agent_model == thala_domain::authorization::AgentModel::local_gate() {
        Some(gate_launch_kind(initial_facts, stage)?)
    } else {
        None
    };
    let gate_job = gate_kind.is_some();
    let skills =
        thala_store::facts::load_skill_list_by_digest(connection, &job.input.skill_list_digest)
            .map_err(store_io)?;
    let slot_usage = thala_store::facts::load_slot_usage(connection).map_err(store_io)?;
    let latest_authorization = initial_facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&initial_facts.authorization);
    let support = table.map_or(SkillSupport::MaterializedDirectory, |table| {
        table.skill_support
    });
    let dispatch_enabled = match table {
        Some(table) => table.dispatch_enabled,
        None => true,
    };
    let usage_reporting = match table {
        Some(table) => table.skill_usage_reporting,
        None => true,
    };
    let reservation_open = reservation_is_open(initial_facts, job);
    let initial_recheck = thala_domain::agent::launch_recheck_for(
        job,
        initial_facts,
        reservation_open,
        skills.is_some(),
        support,
        isolation,
        dispatch_enabled,
        usage_reporting,
        unix_now(),
    );
    if let Err(refusals) = initial_recheck.may_launch() {
        thala_store::write::record_launch_refusals(connection, &job.r#ref, &refusals)
            .map_err(store_io)?;
        return Ok(());
    }
    let needs_worktree = stage_needs_worktree(job, stage);
    if !thala_domain::job::launch_capacity_ok(
        &slot_usage,
        job,
        needs_worktree,
        false,
        latest_authorization,
        config.worktree_capacity,
    ) {
        return Ok(());
    }
    let skill_list = skills.expect("successful launch recheck requires the pinned skill list");
    let runtime_dir = runtime_directory(config, job);
    let job_home = Path::new(&config.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let skill_mount = Path::new(&config.paths.skill_mount_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let owner = if isolation == JobIsolation::UidSeparated {
        config.persona_uids.get(&job.persona).copied()
    } else {
        None
    };
    if isolation == JobIsolation::UidSeparated && owner.is_none() {
        return Err(invalid_data(
            "persona UID/GID is missing for UID-separated launch",
        ));
    }
    let runtime_owner = if isolation == JobIsolation::UidSeparated {
        config.core_uid
    } else {
        None
    };
    if isolation == JobIsolation::UidSeparated && runtime_owner.is_none() {
        return Err(invalid_data("core_uid is missing for UID-separated launch"));
    }
    fs::create_dir_all(&config.paths.runtime_root)?;
    fs::create_dir_all(&config.paths.job_home_root)?;
    fs::create_dir_all(&config.paths.skill_mount_root)?;
    create_owned_directory(&runtime_dir, runtime_owner, true)?;
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::LaunchAfterRuntimeDirCreated);
    if let Err(error) = create_owned_directory(&job_home, owner, false) {
        isolate_unlaunched(config, job, &[&runtime_dir])?;
        return Err(error);
    }
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::LaunchAfterJobHomeCreated);

    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();
    let mut checkout_baseline_digest = None;
    let mut launch_commit = None;
    let mut worktree_path = None;
    let mut worktrees_before = BTreeSet::new();
    if needs_worktree {
        let git = thala_git::cli::GitCli::open(PathBuf::from(&config.repo_dir))
            .map_err(|error| io::Error::other(error.to_string()))?;
        worktrees_before = git
            .worktree_list()
            .map_err(|error| io::Error::other(error.to_string()))?
            .into_iter()
            .map(|record| record.path)
            .collect();
        let checkout = checkout_for_job(initial_facts, job)?;
        let ship_candidate = job.input.ship_candidate_input.as_ref();
        let intent = thala_domain::worktree::worktree_intent_for(
            &job.r#ref,
            stage,
            &job.claim,
            ship_candidate,
            &config.paths.worktree_root,
        );
        let baseline = crate::worktree::ensure_worktree_created(
            config,
            connection,
            job,
            &intent,
            &checkout,
            isolation,
            &mut diagnostics,
            &mut doctor,
        )?;
        if !diagnostics.is_empty() || !doctor.is_empty() {
            isolate_unlaunched(config, job, &[&runtime_dir, &job_home])?;
            return Ok(());
        }
        checkout_baseline_digest = baseline;
        worktree_path = Some(intent.path);
        launch_commit = git
            .head_commit(Path::new(worktree_path.as_deref().unwrap()))
            .map_err(|error| io::Error::other(error.to_string()))?;
    }

    let receipt = match crate::skills::materialize_skills(
        Path::new(&config.paths.skill_cache_root),
        Path::new(&config.paths.skills_root),
        &skill_mount,
        job.r#ref.clone(),
        &skill_list,
    ) {
        Ok(receipt) if receipt.all_match => receipt,
        Ok(_) | Err(_) => {
            thala_store::write::record_launch_refusals(
                connection,
                &job.r#ref,
                &[thala_domain::job::LaunchRefusal::PinnedSnapshotMissing],
            )
            .map_err(store_io)?;
            isolate_unlaunched(config, job, &[&runtime_dir, &job_home, &skill_mount])?;
            return Ok(());
        }
    };
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::LaunchAfterSkillsMaterialized);
    if let Some(table) = table {
        let credential_doctor = crate::skills::copy_credentials(
            Path::new(&config.paths.credential_source_home),
            &job_home,
            &table.credential_files,
            job.r#ref.clone(),
            owner,
        )?;
        doctor.extend(credential_doctor);
    }
    let nonce = random_nonce()?;
    let prompt_path = runtime_dir.join("prompt.md");
    if !gate_job {
        let prompt = build_prompt(initial_facts, stage);
        write_private_file(&prompt_path, prompt.as_bytes(), runtime_owner)?;
    }
    let shell_program = shell_program(config, job.shell)?;
    let kind = gate_kind.unwrap_or(LaunchKind::Harness);
    let fake_harness = table.is_some_and(|table| {
        config
            .inherited_env
            .get("THALA_FAKE_AS")
            .is_some_and(|value| value == harness_name(table.harness))
    });
    let argv = match (&kind, table) {
        (LaunchKind::Harness, Some(table)) => {
            let executable = config
                .harness_executables
                .get(&table.harness)
                .ok_or_else(|| invalid_data("resolved harness executable is missing"))?;
            harness_launch_argv(
                &LaunchRecord {
                    format_version: 1,
                    job: job.r#ref.clone(),
                    claim: job.claim.clone(),
                    stage: job.stage.clone(),
                    persona: job.persona,
                    kind: kind.clone(),
                    agent_model: job.agent_model.clone(),
                    shell: job.shell,
                    shell_program: shell_program.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    skill_list_digest: job.input.skill_list_digest,
                    materialized_skills: receipt.skills.clone(),
                    skill_mount: skill_mount.to_string_lossy().into_owned(),
                    runtime_instance_id: runtime_instance_id.to_owned(),
                    nonce: nonce.clone(),
                    isolation,
                    worktree_path: worktree_path.clone(),
                    job_home: job_home.to_string_lossy().into_owned(),
                    argv: table.launch_argv.clone(),
                    env: config.inherited_env.clone(),
                    uid_gid: owner,
                    timeout_secs: config
                        .job_timeout_secs
                        .get(&job.persona)
                        .copied()
                        .unwrap_or(3600),
                    launch_commit: launch_commit.clone(),
                    worktrees_before: worktrees_before.clone(),
                    seed_digests: job.input.seed_inputs.clone(),
                    checkout_baseline_digest,
                    build_input: Some(build_input_kind(&job.input)),
                },
                table,
                executable,
                &prompt_path.to_string_lossy(),
                fake_harness,
            )?
        }
        (LaunchKind::Gate { .. }, _) => Vec::new(),
        _ => return Err(invalid_data("harness launch has no command table")),
    };
    let launch = LaunchRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        stage: job.stage.clone(),
        persona: job.persona,
        kind,
        agent_model: job.agent_model.clone(),
        shell: job.shell,
        shell_program,
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        skill_list_digest: job.input.skill_list_digest,
        materialized_skills: receipt.skills,
        skill_mount: skill_mount.to_string_lossy().into_owned(),
        runtime_instance_id: runtime_instance_id.to_owned(),
        nonce,
        isolation,
        worktree_path,
        job_home: job_home.to_string_lossy().into_owned(),
        argv,
        env: config.inherited_env.clone(),
        uid_gid: owner,
        timeout_secs: if gate_job {
            config.gate_timeout_secs
        } else {
            config
                .job_timeout_secs
                .get(&job.persona)
                .copied()
                .unwrap_or(3600)
        },
        launch_commit,
        worktrees_before,
        seed_digests: job.input.seed_inputs.clone(),
        checkout_baseline_digest,
        build_input: Some(build_input_kind(&job.input)),
    };
    let refreshed_facts = thala_store::facts::load_claim_facts_with_runtime(
        connection,
        &job.claim,
        runtime_instance_id,
        unix_now(),
    )
    .map_err(store_io)?;
    let refreshed_recheck = thala_domain::agent::launch_recheck_for(
        job,
        &refreshed_facts,
        reservation_is_open(&refreshed_facts, job),
        receipt.all_match,
        support,
        isolation,
        dispatch_enabled,
        usage_reporting,
        unix_now(),
    );
    if let Err(refusals) = refreshed_recheck.may_launch() {
        thala_store::write::record_launch_refusals(connection, &job.r#ref, &refusals)
            .map_err(store_io)?;
        isolate_unlaunched(config, job, &[&runtime_dir, &job_home, &skill_mount])?;
        return Ok(());
    }
    if !thala_store::write::begin_launch(connection, &job.r#ref, isolation).map_err(store_io)? {
        isolate_unlaunched(config, job, &[&runtime_dir, &job_home, &skill_mount])?;
        return Ok(());
    }
    crate::crash_point::crash_point(
        crate::crash_point::CrashPoint::LaunchAfterLaunchPendingRecorded,
    );
    let config_path = runtime_dir.join("daemon-config.json");
    write_private_json(&config_path, config, runtime_owner)?;
    let launch_path = runtime_dir.join("launch.json");
    write_private_json(&launch_path, &launch, runtime_owner)?;
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::LaunchAfterLaunchJson);

    let mut child = match process_tree.spawn_wrapper(
        &launch_path.to_string_lossy(),
        &config_path.to_string_lossy(),
        &launch,
    ) {
        Ok(child) => child,
        Err(error) => {
            isolate_unlaunched(config, job, &[&runtime_dir, &job_home, &skill_mount])?;
            thala_store::write::clear_launch_pending(connection, &job.r#ref).map_err(store_io)?;
            return Err(io::Error::other(error.to_string()));
        }
    };
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::LaunchAfterSpawn);
    let runtime_result = wait_for_spawned_wrapper_runtime(
        &mut child,
        &runtime_dir.join("runtime.json"),
        Duration::from_secs(10),
    );
    wrappers.push(child);
    let runtime = match runtime_result {
        Ok(runtime) => runtime,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            match process_tree.nonce_process_exists(&launch.nonce, &launch) {
                Some(false) => {
                    isolate_unlaunched(config, job, &[&runtime_dir, &job_home, &skill_mount])?;
                    thala_store::write::clear_launch_pending(connection, &job.r#ref)
                        .map_err(store_io)?;
                }
                Some(true) | None => eprintln!(
                    "JobUndetermined {}@{}: runtime.json timeout; launch remains pending",
                    job.r#ref.job, job.r#ref.attempt
                ),
            }
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    crate::crash_point::crash_point(
        crate::crash_point::CrashPoint::LaunchAfterRuntimeObservedBeforeSqlite,
    );
    validate_runtime_identity(&launch, &runtime)?;
    thala_store::write::launch_job(
        connection,
        &job.r#ref,
        &runtime.envelope,
        runtime.launched_unix,
    )
    .map_err(store_io)?;
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::LaunchAfterSqliteLaunch);
    Ok(())
}

fn stage_needs_worktree(job: &Job, stage: &Stage) -> bool {
    job.input.expected_build.is_some()
        || stage.inputs.iter().any(|input| {
            matches!(
                input,
                StageInput::CurrentCandidate | StageInput::ShipCandidate
            )
        })
        || matches!(
            job.persona,
            thala_domain::persona::Persona::Builder | thala_domain::persona::Persona::Reviewer
        )
}

fn gate_launch_kind(facts: &ClaimFacts, stage: &Stage) -> io::Result<LaunchKind> {
    let gate_id = stage
        .outputs
        .iter()
        .find_map(|output| match output {
            StageOutput::Evidence { gate } => Some(gate),
            _ => None,
        })
        .ok_or_else(|| invalid_data("gate stage has no evidence gate output"))?;
    let pin = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.gate_pins.iter().find(|pin| &pin.gate == gate_id))
        .ok_or_else(|| invalid_data("gate stage has no plan pin"))?;
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id == pin.gate && gate.revision == pin.revision)
        .ok_or_else(|| invalid_data("pinned gate is missing from store facts"))?;
    let runner = gate
        .required_environment
        .lines()
        .find_map(|line| match line.trim() {
            "runner=cargo-test" => Some(thala_domain::agent::GateRunnerKind::CargoTest),
            "runner=worktree-exec" => Some(thala_domain::agent::GateRunnerKind::WorktreeExec),
            _ => None,
        });
    Ok(LaunchKind::Gate {
        gate: gate.identity(),
        command: gate.how_to_execute.clone(),
        required_environment: gate.required_environment.clone(),
        runner,
    })
}

fn checkout_for_job(facts: &ClaimFacts, job: &Job) -> io::Result<thala_domain::ids::CommitId> {
    if let Some(candidate_id) = &job.input.candidate_input {
        let reference = facts
            .candidate_refs
            .iter()
            .find(|reference| {
                &reference.candidate == candidate_id && reference.recycled_by.is_none()
            })
            .ok_or_else(|| invalid_data("candidate input has no live ref"))?;
        return Ok(thala_domain::ids::CommitId::from(
            reference.ref_name.clone(),
        ));
    }
    Ok(facts.merge_queue.current_tip.clone())
}

fn reservation_is_open(facts: &ClaimFacts, job: &Job) -> bool {
    facts
        .ledger
        .iter()
        .filter(|entry| entry.reservation == job.reservation)
        .max_by_key(|entry| entry.seq)
        .is_some_and(|entry| entry.kind == LedgerKind::Reserve)
}

fn build_prompt(facts: &ClaimFacts, stage: &Stage) -> String {
    let mut prompt = String::new();
    if !stage.required_skill_names.is_empty() {
        prompt.push_str("Required skills to load: ");
        prompt.push_str(
            &stage
                .required_skill_names
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
        prompt.push_str("\n\n");
    }
    prompt.push_str("Goal:\n");
    prompt.push_str(&facts.spec.goal);
    prompt.push_str("\n\nScope:\n");
    prompt.push_str(&facts.spec.scope);
    if !facts.spec.constraints.is_empty() {
        prompt.push_str("\n\nConstraints:\n");
        for constraint in &facts.spec.constraints {
            prompt.push_str("- ");
            prompt.push_str(constraint);
            prompt.push('\n');
        }
    }
    if !facts.spec.acceptance_criteria.is_empty() {
        prompt.push_str("\nAcceptance criteria:\n");
        for criterion in &facts.spec.acceptance_criteria {
            prompt.push_str("- ");
            prompt.push_str(&criterion.statement);
            prompt.push('\n');
        }
    }
    prompt.push_str("\nComplete the current stage: ");
    prompt.push_str(stage.id.as_ref());
    prompt.push('\n');
    prompt
}

fn shell_program(
    config: &crate::config::DaemonConfig,
    shell: thala_domain::job::Shell,
) -> io::Result<String> {
    match shell {
        thala_domain::job::Shell::PowerShell => {
            resolve_configured_program(&config.powershell_bin, config)
        }
        thala_domain::job::Shell::Bash => resolve_configured_program("bash", config),
    }
}

fn resolve_configured_program(
    program: &str,
    config: &crate::config::DaemonConfig,
) -> io::Result<String> {
    let path = Path::new(program);
    if path.is_absolute() {
        return fs::canonicalize(path).map(|path| path.to_string_lossy().into_owned());
    }
    let search = config
        .inherited_env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    for directory in std::env::split_paths(search) {
        let candidate = directory.join(program);
        if candidate.is_file() {
            return fs::canonicalize(candidate).map(|path| path.to_string_lossy().into_owned());
        }
        #[cfg(windows)]
        for extension in [".exe", ".cmd", ".bat"] {
            let candidate = directory.join(format!("{program}{extension}"));
            if candidate.is_file() {
                return fs::canonicalize(candidate).map(|path| path.to_string_lossy().into_owned());
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("configured executable was not found on inherited PATH: {program}"),
    ))
}

fn parse_harness(harness: &str) -> Option<HarnessKind> {
    match harness {
        "codex" => Some(HarnessKind::Codex),
        "claude" => Some(HarnessKind::Claude),
        "agy" => Some(HarnessKind::Agy),
        _ => None,
    }
}

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
    }
}

fn runtime_directory(config: &crate::config::DaemonConfig, job: &Job) -> PathBuf {
    Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
}

fn random_nonce() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn path_exists_without_following(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn create_owned_directory(path: &Path, owner: Option<(u32, u32)>, runtime: bool) -> io::Result<()> {
    fs::create_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some((uid, gid)) = owner {
            crate::platform::unix::set_owner(path, uid, gid)?;
        }
        let mode = if runtime && owner.is_some() {
            0o2750
        } else {
            0o700
        };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(windows)]
    let _ = (owner, runtime);
    Ok(())
}

fn write_private_json<T: serde::Serialize>(
    path: &Path,
    value: &T,
    owner: Option<(u32, u32)>,
) -> io::Result<()> {
    crate::envelope_io::write_json_atomic(path, value)?;
    set_private_file(path, owner)
}

fn write_private_file(path: &Path, bytes: &[u8], owner: Option<(u32, u32)>) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    set_private_file(path, owner)
}

fn set_private_file(path: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some((uid, gid)) = owner {
            crate::platform::unix::set_owner(path, uid, gid)?;
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o640))?;
    }
    #[cfg(windows)]
    let _ = (path, owner);
    Ok(())
}

fn isolate_unlaunched(
    config: &crate::config::DaemonConfig,
    job: &Job,
    paths: &[&Path],
) -> io::Result<()> {
    fs::create_dir_all(&config.paths.isolation_root)?;
    for (index, path) in paths.iter().enumerate() {
        if !path_exists_without_following(path)? {
            continue;
        }
        let destination = Path::new(&config.paths.isolation_root).join(format!(
            "launch-abandoned-{}@{}-{index}-{}",
            job.r#ref.job,
            job.r#ref.attempt,
            std::process::id()
        ));
        fs::rename(path, destination)?;
    }
    Ok(())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn store_io(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Wait for the wrapper's atomic runtime record. A timeout is an observation only: callers must
/// keep the directory and process intact so rediscovery can adopt a delayed wrapper.
pub fn wait_for_runtime_record(path: &Path, timeout: Duration) -> io::Result<RuntimeRecord> {
    let deadline = Instant::now() + timeout;
    loop {
        match crate::envelope_io::read_json::<RuntimeRecord>(path) {
            Ok(record) => return Ok(record),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "runtime record did not appear before the deadline",
                    ));
                }
                thread::sleep(
                    Duration::from_millis(10)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            Err(error) => return Err(error),
        }
    }
}

/// Wait after spawning a wrapper while leaving the caller's child handle and process untouched
/// on timeout. The caller keeps the handle for reaping and delegates liveness to rediscovery.
pub fn wait_for_spawned_wrapper_runtime(
    _wrapper: &mut Child,
    path: &Path,
    timeout: Duration,
) -> io::Result<RuntimeRecord> {
    wait_for_runtime_record(path, timeout)
}

/// Reject a runtime record from a different launch before it can be adopted into SQLite.
pub fn validate_runtime_identity(launch: &LaunchRecord, runtime: &RuntimeRecord) -> io::Result<()> {
    if runtime.format_version != 1
        || runtime.job != launch.job
        || runtime.envelope.nonce != launch.nonce
        || runtime.envelope.runtime_instance_id != launch.runtime_instance_id
        || runtime.isolation != launch.isolation
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "runtime record identity does not match launch.json",
        ));
    }
    Ok(())
}
