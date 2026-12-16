use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use super::TestRuntime;
use thala_domain::ids::{ClaimId, CommitId, TreeId};
use thala_domain::job::JobRef;
use thala_domain::ports::GitHistoryPort;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_git::cli::GitCli;

/// Run the real Core against a completed harness job and hold it at the harvest transaction's
/// pre-commit cut point. The pause marker makes the before/after assertions independent of load.
pub fn harvest_with_core_at_cut(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &rusqlite::Connection,
    job: &JobRef,
    runtime_instance_id: &str,
) -> io::Result<()> {
    super::initialize_test_store(config)?;
    let existing_instance =
        thala_store::facts::load_runtime_instance(connection).map_err(io::Error::other)?;
    match existing_instance {
        Some(record) if record.runtime_instance_id != runtime_instance_id => {
            return Err(io::Error::other(format!(
                "Core runtime instance {} does not match launched job instance {runtime_instance_id}",
                record.runtime_instance_id
            )));
        }
        Some(_) => {}
        None => {
            return Err(io::Error::other(
                "real Core harvest fixture requires a recorded runtime instance",
            ));
        }
    }
    let claim = thala_domain::ids::ClaimId::from(
        connection
            .query_row(
                "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get::<_, String>(0),
            )
            .map_err(io::Error::other)?,
    );
    let config_path = runtime.root.path().join("wp12b-core-harvest-config.json");
    fs::write(
        &config_path,
        serde_json::to_vec(config).map_err(io::Error::other)?,
    )?;
    let pause_dir = runtime.root.path().join("wp12b-core-harvest-pause");
    let pause_name = "core_harvest_before_commit";
    let paused_path = pause_dir.join(format!("{pause_name}.paused"));
    let release_path = pause_dir.join(format!("{pause_name}.release"));
    // Core's stderr goes to a file so that a startup failure reports its own message.
    let stderr_path = runtime.root.path().join("wp12b-core-harvest.stderr");
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
    command
        .args([
            "--config",
            &config_path.to_string_lossy(),
            "--isolation",
            "same_uid_opt_in",
            "--runtime-instance",
            runtime_instance_id,
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_CONFIG", &config_path)
        .env("THALA_TEST_PAUSE_AT", pause_name)
        .env("THALA_TEST_PAUSE_DIR", &pause_dir)
        .current_dir(runtime.root.path())
        .stderr(fs::File::create(&stderr_path)?);
    // Core runs `git --version` at startup; see `core_loop::spawn_core` for the Windows PATH rule.
    super::add_git_to_command_path(&mut command);
    let mut child = command.spawn()?;

    let result = (|| {
        wait_for_child_condition(&mut child, "Core harvest pause marker", || {
            let paused = paused_path.is_file();
            Ok((paused, paused))
        })?;
        let (state, collected, results): (String, bool, i64) = connection
            .query_row(
                "SELECT j.state, j.terminal_collected,
                    (SELECT count(*) FROM job_results r
                     WHERE r.job_id = j.job_id AND r.attempt = j.attempt)
             FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(io::Error::other)?;
        if state != "launched" || collected || results != 0 {
            return Err(io::Error::other(format!(
                "Core harvest cut must precede commit; got state={state}, collected={collected}, results={results}"
            )));
        }
        fs::write(&release_path, b"release")?;

        wait_for_child_condition(&mut child, "Core job collection", || {
            let current: (String, bool, i64) = connection
                .query_row(
                    "SELECT j.state, j.terminal_collected,
                        (SELECT count(*) FROM job_results r
                         WHERE r.job_id = j.job_id AND r.attempt = j.attempt)
                 FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
                    rusqlite::params![job.job.as_ref(), job.attempt],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(io::Error::other)?;
            Ok((
                current.0 == "terminal" && current.1 && current.2 == 1,
                current,
            ))
        })?;

        wait_for_child_condition(&mut child, "Core candidate ref registration", || {
            let facts = thala_store::facts::load_claim_facts(connection, &claim)
                .map_err(io::Error::other)?;
            let accepted_outputs = facts
                .candidates
                .iter()
                .filter(|candidate| {
                    candidate.accepted.is_some()
                        && matches!(
                            &candidate.lineage.origin,
                            thala_domain::candidate::CandidateOrigin::JobOutput(origin)
                                if origin == job
                        )
                })
                .map(|candidate| candidate.id.clone())
                .collect::<Vec<_>>();
            let refs = facts
                .candidate_refs
                .iter()
                .filter(|reference| reference.recycled_by.is_none())
                .map(|reference| reference.candidate.clone())
                .collect::<std::collections::BTreeSet<_>>();
            let complete = accepted_outputs
                .iter()
                .all(|candidate| refs.contains(candidate));
            Ok((complete, (accepted_outputs, facts.candidate_refs.len())))
        })?;

        #[cfg(unix)]
        {
            let status = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "failed to request Core shutdown: {status}"
                )));
            }
        }
        #[cfg(windows)]
        fs::write(
            Path::new(&config.paths.state_dir).join("core-stop"),
            b"stop",
        )?;

        wait_for_child_exit(&mut child, "Core shutdown")?;

        let runtime_dir =
            Path::new(&config.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
        let runtime_record: thala_domain::job::RuntimeRecord =
            thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json"))?;
        #[cfg(unix)]
        let process_tree =
            thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
        #[cfg(windows)]
        let process_tree =
            thala_daemon::platform::windows::process_tree_port(config.inherited_env.clone());
        let outcome = thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime_record);
        if !matches!(
            outcome,
            thala_domain::job::InspectOutcome::Exited
                | thala_domain::job::InspectOutcome::ForeignProcess
        ) {
            return Err(io::Error::other(format!(
                "K fixture runtime tree exit remains unconfirmed: {outcome:?}"
            )));
        }
        thala_daemon::rediscover::record_confirmed_exit(
            connection,
            job,
            &runtime_record,
            outcome,
            "tree_exited",
        )?;
        Ok(())
    })();

    if let Err(error) = result {
        let _ = child.kill();
        let _ = child.wait();
        let core_stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
        return Err(io::Error::other(format!(
            "{error}; Core stderr: {}",
            core_stderr.trim()
        )));
    }
    Ok(())
}

fn wait_for_child_condition<T: PartialEq>(
    child: &mut Child,
    description: &str,
    mut observe: impl FnMut() -> io::Result<(bool, T)>,
) -> io::Result<()> {
    const NO_PROGRESS_LIMIT: Duration = Duration::from_secs(600);
    let mut last_progress = Instant::now();
    let mut last_observation = None;
    loop {
        let (ready, observation) = observe()?;
        if ready {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "Core exited before {description}: {status}"
            )));
        }
        if last_observation.as_ref() != Some(&observation) {
            last_observation = Some(observation);
            last_progress = Instant::now();
        }
        if last_progress.elapsed() >= NO_PROGRESS_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("no progress waiting for {description}"),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_child_exit(child: &mut Child, description: &str) -> io::Result<()> {
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Core exited unsuccessfully during {description}: {status}"
        )))
    }
}

pub fn managed_orphan(runtime: &TestRuntime, name: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(name)
        .join("1");
    fs::create_dir_all(path.parent().expect("managed orphan has parent"))?;
    let git = GitCli::open(runtime.repo_dir.clone()).map_err(io::Error::other)?;
    let head = git
        .head_commit(&runtime.repo_dir)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("fixture repository has no HEAD"))?;
    git.worktree_add(&path, &head, None)
        .map_err(io::Error::other)?;
    Ok(path)
}

pub fn ready_builder_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    ready_builder_fixture_with_seed_inputs(std::collections::BTreeMap::new())
}

pub fn ready_builder_fixture_with_seed_inputs(
    seed_inputs: std::collections::BTreeMap<String, thala_domain::digest::Digest>,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    ready_builder_fixture_inner(seed_inputs, false)
}

/// Builder fixture whose unit gate is a real, buildable Cargo crate run through the
/// `runner=cargo-test` path, so the measured build location can bind a BuildId (#1302).
pub fn ready_builder_cargo_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    ready_builder_fixture_inner(std::collections::BTreeMap::new(), true)
}

/// Commit the minimal Cargo crate that the cargo-test unit gate builds. The crate has no
/// dependencies, so the gate needs no network access.
fn commit_cargo_crate_base(runtime: &TestRuntime) {
    let home = PathBuf::from(&runtime.paths.credential_source_home);
    let repo = super::RepoFixture {
        root: runtime.repo_dir.clone(),
    };
    fs::write(
        runtime.repo_dir.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
    )
    .expect("write fixture Cargo.toml");
    fs::create_dir_all(runtime.repo_dir.join("src")).expect("create fixture src directory");
    fs::write(runtime.repo_dir.join("src/lib.rs"), "#[test]\nfn ok() {}\n")
        .expect("write fixture src/lib.rs");
    repo.git(
        &home,
        &runtime.empty_git_config,
        &runtime.xdg_config_dir,
        &["add", "Cargo.toml", "src/lib.rs"],
    )
    .expect("stage fixture Cargo crate");
    repo.git(
        &home,
        &runtime.empty_git_config,
        &runtime.xdg_config_dir,
        &["commit", "--quiet", "-m", "fixture cargo crate"],
    )
    .expect("commit fixture Cargo crate");
}

fn ready_builder_fixture_inner(
    seed_inputs: std::collections::BTreeMap<String, thala_domain::digest::Digest>,
    cargo_gate: bool,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::git_operation::GitOperationKind;
    use thala_domain::ids::Seq;
    use thala_domain::job::RuntimeInstanceSource;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().expect("isolated WP12b runtime");
    if cargo_gate {
        commit_cargo_crate_base(&runtime);
    }
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    let mut config = super::daemon_config(&runtime).expect("injected daemon config");
    super::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness environment"),
    );
    let git = GitCli::open(runtime.repo_dir.clone()).expect("open fixture Git repository");
    let head = git
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = ClaimFactsBuilder::new("claim-wp12b-cleanup").build();
    facts.authorization.same_uid_opt_in = true;
    if cargo_gate {
        let unit = facts
            .gates
            .iter_mut()
            .find(|gate| gate.id.as_ref() == "unit")
            .expect("fixture unit gate");
        unit.how_to_execute = "cargo test --lib".to_owned();
        unit.required_environment = format!("{}\nrunner=cargo-test", unit.required_environment);
    }
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .plan
        .as_mut()
        .expect("fixture has a plan")
        .required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("fixture has target-tip snapshot");
    let SnapshotBody::GitTargetTip(mut target) = snapshot.body.clone() else {
        panic!("target-tip snapshot has its declared body");
    };
    target.commit = head.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("target-tip snapshot matches its kind"),
    );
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
            .expect("system time is after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    };
    let connection = super::launch::open_test_store(&runtime).expect("open fixture store");
    let job = install_ready_builder_fixture_with_seed_inputs(
        &connection,
        &mut facts,
        head,
        discovery,
        seed_inputs,
    )
    .expect("install ready builder fixture");

    let loaded = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .expect("reload fixture facts");
    let plan = loaded.plan.expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("wp12b-plan-adoption"),
        claim: Some(job.claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
    };
    thala_store::write::insert_decision(&connection, &adoption)
        .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption.id, &|_| {
        true
    })
    .expect("adopt the plan used by Core dispatch");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp12b-cleanup",
        1_800_000_000,
    )
    .expect("record fixture runtime instance");
    (runtime, config, connection, job)
}

fn install_ready_builder_fixture_with_seed_inputs(
    connection: &thala_store::connection::Connection,
    facts: &mut thala_domain::facts::ClaimFacts,
    head: CommitId,
    discovery: thala_domain::agent::DiscoveryRecord,
    seed_inputs: std::collections::BTreeMap<String, thala_domain::digest::Digest>,
) -> io::Result<thala_domain::job::Job> {
    use std::collections::BTreeSet;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState};
    use thala_domain::persona::Persona;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages
                .iter()
                .find(|stage| stage.id.as_ref() == "build")
        })
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "builder stage is missing"))?;
    let skill_list = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(list) => Some(list.clone()),
            _ => None,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "skill list is missing"))?;
    facts.merge_queue.current_tip = head.clone();
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            facts.observed_seq,
            SnapshotBody::AgentCapability {
                available: discovery
                    .available_models
                    .iter()
                    .map(|model| thala_domain::authorization::AgentModel {
                        harness: "codex".into(),
                        model: model.clone(),
                    })
                    .collect(),
                discovered: vec![discovery],
            },
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "codex model is not allowed"))?;
    let job = Job {
        r#ref: JobRef {
            // The Deleted pause hook is process-wide and keyed by WorktreeId. Each
            // isolated database must therefore have its own job/attempt identity.
            job: JobId::from(format!(
                "job-launch-e2e-{}",
                thala_domain::digest::Digest::of(connection.path().unwrap().as_bytes())
            )),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: model,
        shell: super::platform_shell(),
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: skill_list.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs,
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: Default::default(),
        },
        reservation: ReservationId::from("reservation-launch-e2e"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = Budget::new(
        BudgetId::from("budget-launch-e2e"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("ledger-launch-e2e-estimate"),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from("ledger-launch-e2e-reserve"),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    thala_testkit::builders::write_claim_facts_fixture(connection, facts)
        .map_err(|error| io::Error::other(error.to_string()))?;
    thala_store::write::insert_job(connection, &job)
        .map_err(|error| io::Error::other(error.to_string()))?;
    facts.jobs.push(job.clone());
    Ok(job)
}

pub fn add_worktree(runtime: &TestRuntime, path: &Path) -> io::Result<CommitId> {
    fs::create_dir_all(path.parent().expect("worktree has parent"))?;
    let git = GitCli::open(runtime.repo_dir.clone()).map_err(io::Error::other)?;
    let head = git
        .head_commit(&runtime.repo_dir)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("fixture repository has no HEAD"))?;
    git.worktree_add(path, &head, None)
        .map_err(io::Error::other)?;
    Ok(head)
}

pub fn reconcile(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    now_unix: u64,
) -> io::Result<Vec<DoctorEntry>> {
    let config = super::daemon_config(runtime)?;
    Ok(thala_daemon::worktree::worktree_reconcile(
        &config, connection, now_unix,
    ))
}

pub fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Whether a path text from `git worktree list` names `path`. Git prints forward slashes on
/// Windows (`C:/x/y`), so a plain `Path` or string comparison with `C:\x\y` never matches there.
pub fn same_worktree_path(git_text: &str, path: &Path) -> bool {
    #[cfg(windows)]
    {
        windows_path_key(Path::new(git_text)) == windows_path_key(path)
    }
    #[cfg(not(windows))]
    {
        Path::new(git_text) == path
    }
}

/// Comparison key for a Windows path: its canonical display form, so an 8.3 short name and git's
/// long name for one directory match. Separators and case are folded.
#[cfg(windows)]
fn windows_path_key(path: &Path) -> String {
    let display = thala_daemon::config::canonical_windows_path_for_display(path)
        .unwrap_or_else(|_| path.to_path_buf());
    display
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase()
}

/// Terminate only the Core process whose PID and start time are recorded in this isolated runtime.
/// This is used to reap a Core child when a crash fixture intentionally kills its test-owned
/// daemon parent.
pub fn terminate_recorded_core(runtime: &TestRuntime) -> io::Result<()> {
    let identity_path = Path::new(&runtime.paths.state_dir).join("core-runtime.json");
    let identity: serde_json::Value = match fs::read(&identity_path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let Some(pid) = identity.get("pid").and_then(serde_json::Value::as_u64) else {
        return Ok(());
    };
    let Some(start_time) = identity
        .get("process_start_time")
        .and_then(serde_json::Value::as_u64)
    else {
        return Ok(());
    };
    let pid = u32::try_from(pid)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Core pid is out of range"))?;
    if thala_daemon::platform::process_start_time(pid).ok() != Some(start_time) {
        return Ok(());
    }
    #[cfg(unix)]
    let status = std::process::Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()?;
    #[cfg(windows)]
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .status()?;
    if status.success() {
        return Ok(());
    }
    // taskkill reports "not found" (exit 128) for a Core that already exited. Its kernel object
    // can outlive the exit while any handle to it stays open, so its start time remains readable;
    // the liveness check must therefore wait on the process handle rather than the start time.
    let deadline = Instant::now() + Duration::from_secs(10);
    while core_is_still_running(pid, start_time)? {
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "failed to terminate test-owned Core process {pid}: {status}"
            )));
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Whether the recorded Core incarnation (PID plus start time) is still running. On Windows an
/// exited process signals its handle, which is the authority; its start time alone can still read
/// back while another handle keeps the process object alive.
fn core_is_still_running(pid: u32, start_time: u64) -> io::Result<bool> {
    #[cfg(windows)]
    {
        Ok(thala_daemon::platform::windows_job::live_process_start_time(pid)? == Some(start_time))
    }
    #[cfg(not(windows))]
    {
        Ok(thala_daemon::platform::process_start_time(pid).ok() == Some(start_time))
    }
}

pub fn assert_no_loss_no_orphan(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    jobs: &[JobRef],
    produced_commits: &[CommitId],
    uncompleted_workspaces: &[PathBuf],
) {
    assert_no_loss_no_orphan_inner(
        runtime,
        connection,
        claim,
        jobs,
        produced_commits,
        uncompleted_workspaces,
    );
}

fn assert_no_loss_no_orphan_inner(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    jobs: &[JobRef],
    produced_commits: &[CommitId],
    uncompleted_workspaces: &[PathBuf],
) {
    let git = GitCli::open(runtime.repo_dir.clone()).expect("open fixture repository");
    let expected_trees = produced_commits
        .iter()
        .map(|commit| {
            git.tree_of(commit)
                .expect("read output commit tree before garbage collection")
        })
        .collect::<Vec<_>>();
    for path in uncompleted_workspaces {
        assert!(
            path.is_dir(),
            "cleanup removed an unfinished workspace before claim close: {}",
            path.display()
        );
    }

    let closed: bool = connection
        .query_row(
            "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id = ?1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .expect("read claim closure state");
    if !closed {
        thala_store::write::cancel_claim(
            connection,
            claim,
            "WP12b crash recovery fixture complete",
            2_000_000_000,
            0,
        )
        .expect("close fixture claim through the cancellation store entry");
    }

    let config = super::daemon_config(runtime).expect("build fixture daemon config");
    let runtime_instance = thala_store::facts::load_runtime_instance(connection)
        .expect("load runtime instance")
        .map(|instance| instance.runtime_instance_id);
    let cleanup_evaluations = runtime_instance.as_deref().map(|runtime_instance| {
        let facts = thala_store::facts::load_claim_facts_with_runtime(
            connection,
            claim,
            runtime_instance,
            2_000_000_001,
        )
        .expect("load live cleanup conditions");
        facts
            .worktrees
            .iter()
            .map(|record| {
                let condition =
                    thala_domain::worktree::worktree_condition_with_exit(&facts, record);
                (
                    record.intent.id.clone(),
                    condition.clone(),
                    thala_domain::worktree::worktree_cleanup(record, &condition),
                )
            })
            .collect::<Vec<_>>()
    });
    let mut doctor = thala_daemon::worktree::worktree_reconcile(&config, connection, 2_000_000_001);
    if let Some(runtime_instance) = runtime_instance.as_deref() {
        thala_daemon::core_loop::cleanup_for_test(
            connection,
            &config,
            runtime_instance,
            2_000_000_002,
        )
        .expect("apply Core-owned DeleteBranch operations");
        doctor.extend(thala_daemon::worktree::worktree_reconcile(
            &config,
            connection,
            2_000_000_003,
        ));
    }
    assert!(
        !doctor
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed),
        "closed claim still reports a current worktree cleanup failure: {doctor:?}"
    );

    let facts = thala_store::facts::load_claim_facts(connection, claim)
        .expect("load closed claim worktree facts");
    let branch_prefix = format!("thala/{claim}/");
    let local_branches = git
        .local_branches(&branch_prefix)
        .expect("list claim branches")
        .into_iter()
        .collect();
    let temporary_ref_prefix = format!("refs/thala/ship/{claim}/");
    let temporary_refs = git
        .for_each_ref(&temporary_ref_prefix)
        .expect("list claim temporary refs")
        .into_iter()
        .map(|(reference, _)| reference)
        .collect();
    let cleanup = thala_domain::worktree::cleanup_zero(&thala_domain::worktree::WorktreeFacts {
        worktrees: facts.worktrees.clone(),
        local_branches,
        temporary_refs,
    });
    assert_eq!(
        cleanup,
        Ok(()),
        "Cleanup Zero must hold after cancellation; worktrees={:#?}; doctor={doctor:#?}; live_conditions={cleanup_evaluations:#?}",
        facts.worktrees,
    );

    let managed_root = PathBuf::from(&runtime.paths.worktree_root)
        .canonicalize()
        .expect("canonicalize managed worktree root");
    let main_checkout = runtime
        .repo_dir
        .canonicalize()
        .expect("canonicalize main checkout");
    let worktrees = git.worktree_list().expect("list Git worktrees");
    let registered = thala_store::facts::load_claim_facts(connection, claim)
        .expect("reload claim worktree facts")
        .worktrees;
    let mut observed = Vec::new();
    for record in worktrees {
        assert!(
            !record.prunable,
            "prunable Git worktree remains: {record:?}"
        );
        let path = PathBuf::from(&record.path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(&record.path));
        if path == main_checkout {
            continue;
        }
        assert!(
            path.starts_with(&managed_root),
            "unexpected worktree exists outside the managed root: {}",
            path.display()
        );
        assert!(
            registered.iter().any(|record| {
                thala_daemon::worktree::worktree_path_matches(&record.intent.path, &path)
            }),
            "unregistered managed worktree remains: {}",
            path.display()
        );
        observed.push(normalized(&path));
    }
    assert!(
        observed.is_empty(),
        "unregistered or undeleted managed worktrees remain: {observed:?}"
    );

    assert!(
        produced_trees_readable_after_gc(&git, &expected_trees),
        "accepted output trees remain readable after cleanup and git gc --prune=now"
    );

    for job in jobs {
        let applied: i64 = connection
            .query_row(
                "SELECT count(*) FROM job_results
                 WHERE job_id = ?1 AND attempt = ?2 AND acceptance = 'applied'",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .expect("count Applied results for the attempt");
        assert!(
            applied <= 1,
            "attempt {}@{} has {applied} Applied results",
            job.job,
            job.attempt
        );

        let runtime_dir =
            Path::new(&runtime.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
        let launch_path = runtime_dir.join("launch.json");
        let launch: Option<thala_domain::job::LaunchRecord> =
            thala_daemon::envelope_io::read_json(&launch_path).ok();
        let attempt_count_path = launch.as_ref().and_then(|launch| {
            let scenario_path = launch.env.get("THALA_FAKE_SCENARIO")?;
            let scenario: serde_json::Value =
                serde_json::from_slice(&fs::read(scenario_path).ok()?).ok()?;
            let count_dir = scenario.get("exec_count_dir")?.as_str()?;
            Some(PathBuf::from(count_dir).join(format!("{}@{}.count", job.job, job.attempt)))
        });
        let count_path = attempt_count_path.as_deref().or_else(|| {
            launch
                .as_ref()
                .and_then(|launch| launch.env.get("THALA_FAKE_EXEC_COUNT"))
                .or_else(|| config.inherited_env.get("THALA_FAKE_EXEC_COUNT"))
                .map(Path::new)
        });
        let count = count_path
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|contents| contents.trim().parse::<u64>().ok())
            .unwrap_or(0);
        assert!(
            count <= 1,
            "attempt {}@{} executed the fake harness {count} times",
            job.job,
            job.attempt
        );
    }
}

/// Run the shared post-cleanup tree-retention check. Returning false for an absent expected tree
/// makes the negative fixture prove that removing its final retained ref is detected.
pub fn produced_trees_readable_after_gc(git: &GitCli, expected_trees: &[TreeId]) -> bool {
    git.run_with_timeout(["gc", "--prune=now"], Duration::from_secs(30))
        .expect("prune unreachable Git objects after cleanup");
    expected_trees.iter().all(|tree| {
        git.run_with_timeout(
            ["cat-file", "-e", &format!("{}^{{tree}}", tree.as_ref())],
            Duration::from_secs(10),
        )
        .is_ok()
    })
}

/// The tail of a job's `stderr.log` and `wrapper.stderr.log` in the runtime root, for a failure
/// message. The fake builder's own errors (for example a failed scenario git action) land in
/// `stderr.log`, so an unexpected job outcome can be explained from the message alone.
pub fn job_stderr_diagnostic(runtime: &TestRuntime, job: &JobRef) -> String {
    let runtime_dir =
        Path::new(&runtime.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
    let tail = |name: &str| {
        let text = fs::read_to_string(runtime_dir.join(name))
            .unwrap_or_else(|error| format!("<unreadable: {error}>"));
        let mut start = text.len().saturating_sub(2048);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        format!("--- {name} (tail) ---\n{}", &text[start..])
    };
    format!("{}\n{}", tail("stderr.log"), tail("wrapper.stderr.log"))
}
