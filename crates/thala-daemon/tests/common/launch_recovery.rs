use std::fs;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::process::Stdio;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::TestRuntime;
use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::job::{LaunchRecord, ProcessFacts, RuntimeRecord};
use thala_testkit::builders::ClaimFactsBuilder;

/// A deterministic process-tree observation for launch recovery fixtures.
pub struct RecoveryProcessTree {
    alive: AtomicBool,
    scan_readable: bool,
    fail_kill: bool,
    spawns: AtomicUsize,
    kills: AtomicUsize,
}

impl RecoveryProcessTree {
    pub fn new(alive: bool, scan_readable: bool, fail_kill: bool) -> Self {
        Self {
            alive: AtomicBool::new(alive),
            scan_readable,
            fail_kill,
            spawns: AtomicUsize::new(0),
            kills: AtomicUsize::new(0),
        }
    }

    pub fn spawn_count(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }

    pub fn kill_count(&self) -> usize {
        self.kills.load(Ordering::SeqCst)
    }
}

impl ProcessTreePort for RecoveryProcessTree {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(LaunchError::Spawn(
            "recovery fixture must not launch a wrapper".into(),
        ))
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        let alive = self.alive.load(Ordering::SeqCst);
        ProcessFacts {
            readable: true,
            leader_present: alive,
            leader_start_time_matches: alive.then_some(true),
            nonce_matches: alive.then_some(true),
            tree_member_count: Some(u32::from(alive)),
        }
    }

    fn nonce_process_exists(&self, _nonce: &str, _launch: &LaunchRecord) -> Option<bool> {
        self.scan_readable
            .then(|| self.alive.load(Ordering::SeqCst))
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Err(LaunchError::Platform(
            "recovery fixture must not kill a runtime tree".into(),
        ))
    }

    fn kill_by_nonce(&self, _launch: &LaunchRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        self.kills.fetch_add(1, Ordering::SeqCst);
        if self.fail_kill {
            return Err(LaunchError::Platform("injected nonce kill failure".into()));
        }
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }
}

pub fn pending_ready_launch_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    build_ready_launch_fixture(true)
}

pub fn ready_launch_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    build_ready_launch_fixture(false)
}

/// Like [`ready_launch_fixture`], but the claim's gate configuration is valid for the real Core:
/// gate sources and the target tip are the fixture repository's HEAD, ship-required gates are pinned
/// with machine-gate criteria, and the skill list is the one the Core scans. Used by tests that need
/// the claim's plan to be accepted, rather than planned again by the Core.
pub fn ready_launch_fixture_with_valid_gates() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    build_ready_launch_fixture_with(false, true)
}

/// Makes `facts` carry a gate configuration the real Core accepts for the fixture repository.
/// Gate sources and the target tip move to `head`; each ship-required gate gets a pin at its latest
/// revision and a machine-gate criterion when missing; the skill list is rebuilt from the fixture's
/// skill root so the claim, its plan, and the Core's rescan agree.
pub fn make_gate_configuration_valid(
    facts: &mut thala_domain::facts::ClaimFacts,
    runtime: &TestRuntime,
    head: &thala_domain::ids::CommitId,
) -> io::Result<()> {
    use thala_domain::gate::ship_required_gate_ids;
    use thala_domain::ids::{AcceptanceCriterionId, Seq};
    use thala_domain::plan::GatePin;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::spec::{AcceptanceCriterion, VerificationKind};

    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    facts.merge_queue.current_tip = head.clone();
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

    super::skills::create_skill(Path::new(&runtime.paths.skills_root), "paulsha-conventions")?;
    let scanned = thala_daemon::skills::scan_skill_root(
        Path::new(&runtime.paths.skills_root),
        Path::new(&runtime.paths.skill_cache_root),
        Seq(0),
    )
    .map_err(|error| io::Error::other(format!("scan fixture skill root: {error}")))?;
    facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            scanned.scanned_seq,
            SnapshotBody::SkillList(scanned.clone()),
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
    );
    let digest = scanned.list_digest();
    if let Some(plan) = facts.plan.as_mut() {
        plan.skill_list_digest = digest;
        for stage in &mut plan.stages {
            stage.required_skill_digests =
                thala_domain::plan::resolve_required_skills(&stage.required_skill_names, &scanned)
                    .map_err(|error| {
                        io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}"))
                    })?;
        }
    }
    for job in &mut facts.jobs {
        job.input.skill_list_digest = digest;
    }

    let ship_ids = ship_required_gate_ids(&facts.gates);
    for id in ship_ids {
        let revision = facts
            .gates
            .iter()
            .filter(|gate| gate.id == id)
            .map(|gate| gate.revision)
            .max()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "ship gate has no revision")
            })?;
        let Some(plan) = facts.plan.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "claim has no plan",
            ));
        };
        if !plan.gate_pins.iter().any(|pin| pin.gate == id) {
            plan.gate_pins.push(GatePin {
                gate: id.clone(),
                revision,
            });
        }
        let has_criterion = facts.spec.acceptance_criteria.iter().any(|criterion| {
            matches!(&criterion.verification, VerificationKind::MachineGate { gate } if *gate == id)
        });
        if !has_criterion {
            facts.spec.acceptance_criteria.push(AcceptanceCriterion {
                id: AcceptanceCriterionId::from(format!("AC-ship-{id}")),
                statement: format!("{id} gate passes"),
                verification: VerificationKind::MachineGate { gate: id.clone() },
                gherkin: Vec::new(),
            });
        }
    }
    Ok(())
}

/// Minimal Core used by WP7 restart fixtures: collect the wrapper's durable terminal record once.
pub fn stub_core_harvest(
    connection: &thala_store::connection::Connection,
    config: &thala_daemon::config::DaemonConfig,
    job: &thala_domain::job::Job,
) -> io::Result<thala_store::write::HarvestOutcome> {
    use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey, Units};
    use thala_domain::ids::{LedgerEntryId, Seq};
    use thala_domain::job::{
        JobOutcome, JobResult, JobResultBinding, RuntimeRecord, TerminalRecord,
    };
    use thala_store::write::HarvestRecord;

    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json"))?;
    let runtime: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json"))?;
    let terminal: TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json"))?;
    let facts = thala_store::facts::load_claim_facts(connection, &job.claim)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let reservation = facts
        .ledger
        .iter()
        .filter(|entry| entry.reservation == job.reservation)
        .max_by_key(|entry| entry.seq)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "reservation ledger is empty"))?;
    let budget = facts
        .budgets
        .iter()
        .find(|budget| budget.id == reservation.budget)
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "reservation budget is missing")
        })?;
    let reserve = facts
        .ledger
        .iter()
        .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "reserve entry is missing"))?;
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: launch.stage_contract_digest,
            input_manifest_digest: launch.input_manifest_digest,
            runtime_instance_id: runtime.envelope.runtime_instance_id.clone(),
            resolved_agent_model: terminal
                .observed_agent_model
                .clone()
                .unwrap_or_else(|| launch.agent_model.clone()),
            actual_build: None,
        },
        outcome: if terminal.exit_code == Some(0) && !terminal.timed_out {
            JobOutcome::Completed {
                payload: terminal.payload.clone().unwrap_or(serde_json::Value::Null),
            }
        } else {
            JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash)
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: terminal.exit_code,
    };
    let record = HarvestRecord {
        job: job.r#ref.clone(),
        result,
        isolation: launch.isolation,
        candidate: None,
        evidence: None,
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("wp7-harvest-settle-{}", job.r#ref.job)),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(0),
            job: Some(job.r#ref.clone()),
            settlement_key: Some(SettlementKey::new(format!(
                "{}:{}:terminal",
                job.r#ref.job, job.r#ref.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("wp7-harvest-release-{}", job.r#ref.job)),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: reserve.amount,
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
        quality: None,
    };
    thala_store::write::harvest_job_result(connection, &record, 1_800_000_000)
        .map_err(|error| io::Error::other(error.to_string()))
}

pub fn crash_launch_subprocess(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    discovery: &DiscoveryRecord,
    point: thala_daemon::crash_point::CrashPoint,
) -> io::Result<std::process::ExitStatus> {
    crash_launch_subprocess_under_instance(runtime, config, discovery, point, "ri-wp7-launch-crash")
}

/// [`crash_launch_subprocess`] with the launch recorded under `runtime_instance_id`, so a test can
/// crash a launch under the runtime instance a daemon recorded before it restarts under a new epoch.
pub fn crash_launch_subprocess_under_instance(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    discovery: &DiscoveryRecord,
    point: thala_daemon::crash_point::CrashPoint,
    runtime_instance_id: &str,
) -> io::Result<std::process::ExitStatus> {
    let input_path = runtime.root.path().join("wp7-launch-crash-input.json");
    fs::write(
        &input_path,
        serde_json::to_vec(&serde_json::json!({
            "config": config,
            "crash_point": point,
            "discovery": discovery,
            "runtime_instance_id": runtime_instance_id,
        }))?,
    )?;
    run_launch_crash_subprocess(runtime, config, &input_path, false)
}

#[cfg(unix)]
pub fn crash_launch_subprocess_with_real_wrapper(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    discovery: &DiscoveryRecord,
    point: thala_daemon::crash_point::CrashPoint,
) -> io::Result<std::process::ExitStatus> {
    let input_path = runtime.root.path().join("wp7-launch-crash-input.json");
    fs::write(
        &input_path,
        serde_json::to_vec(&serde_json::json!({
            "config": config,
            "crash_point": point,
            "discovery": discovery,
            "runtime_instance_id": "ri-wp7-launch-crash",
        }))?,
    )?;
    run_launch_crash_subprocess(runtime, config, &input_path, true)
}

/// Runs the crash-launch helper in a child process. Its stdout and stderr go to runtime-root files,
/// and a launch that returned without reaching the crash point becomes an error that carries the
/// helper's report.
fn run_launch_crash_subprocess(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    input_path: &Path,
    real_wrapper: bool,
) -> io::Result<std::process::ExitStatus> {
    let (stdout, stderr) = launch_subprocess_output_files(config)?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "common::launch_recovery::s11_7_launch_crash_subprocess_helper",
            "--nocapture",
        ])
        .env_clear()
        .env("THALA_TEST_LAUNCH_CRASH_INPUT", input_path)
        .current_dir(runtime.root.path())
        .stdout(stdout)
        .stderr(stderr);
    super::add_git_to_command_path(&mut command);
    if real_wrapper {
        command.env("THALA_TEST_LAUNCH_REAL_WRAPPER", "1");
    }
    let status = command.status()?;
    if let Some(report) = no_crash_report(Path::new(&config.paths.runtime_root)) {
        return Err(io::Error::other(report));
    }
    Ok(status)
}

/// Runtime-root file the no-crash helper writes when a launch returned without reaching its armed
/// crash point. The parent test reads it into its failure message.
pub const LAUNCH_NO_CRASH_REPORT: &str = "wp7-launch-no-crash-report.txt";
const LAUNCH_SUBPROCESS_STDOUT: &str = "wp7-launch-subprocess.stdout.log";
const LAUNCH_SUBPROCESS_STDERR: &str = "wp7-launch-subprocess.stderr.log";
const SUBPROCESS_OUTPUT_TAIL_BYTES: usize = 16 * 1024;

/// Creates the stdout and stderr files for one crash-launch subprocess in the runtime root.
pub fn launch_subprocess_output_files(
    config: &thala_daemon::config::DaemonConfig,
) -> io::Result<(fs::File, fs::File)> {
    let root = Path::new(&config.paths.runtime_root);
    fs::create_dir_all(root)?;
    Ok((
        fs::File::create(root.join(LAUNCH_SUBPROCESS_STDOUT))?,
        fs::File::create(root.join(LAUNCH_SUBPROCESS_STDERR))?,
    ))
}

/// Reads the no-crash report a launch helper left in `runtime_root`, if it did.
pub fn no_crash_report(runtime_root: &Path) -> Option<String> {
    fs::read_to_string(runtime_root.join(LAUNCH_NO_CRASH_REPORT)).ok()
}

/// Writes the no-crash report into the runtime root for the parent test to read.
pub fn record_no_crash_report(config: &thala_daemon::config::DaemonConfig, report: &str) {
    let root = Path::new(&config.paths.runtime_root);
    let _ = fs::create_dir_all(root);
    let _ = fs::write(root.join(LAUNCH_NO_CRASH_REPORT), report);
}

/// Helper output and the no-crash report for a parent-side failure message. Empty when the helper
/// left neither, so ordinary runtime directories print exactly as before.
pub fn subprocess_diagnostic(runtime_root: &Path) -> String {
    let mut diagnostic = String::new();
    if let Some(report) = no_crash_report(runtime_root) {
        diagnostic.push_str(&format!("\nlaunch helper report:\n{report}"));
    }
    for (label, name) in [
        ("stdout", LAUNCH_SUBPROCESS_STDOUT),
        ("stderr", LAUNCH_SUBPROCESS_STDERR),
    ] {
        let Ok(bytes) = fs::read(runtime_root.join(name)) else {
            continue;
        };
        let start = bytes.len().saturating_sub(SUBPROCESS_OUTPUT_TAIL_BYTES);
        diagnostic.push_str(&format!(
            "\nlaunch helper {label} (last {} bytes):\n{}",
            bytes.len() - start,
            String::from_utf8_lossy(&bytes[start..])
        ));
    }
    diagnostic
}

/// Runs one launch with the crash point armed. Only unix runs with THALA_TEST_LAUNCH_REAL_WRAPPER
/// spawn the daemon binary as the wrapper; every other run, including Windows, uses the in-process
/// test process tree.
fn launch_crash_outcome(
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    runtime_instance_id: &str,
    discovery: DiscoveryRecord,
    doctor_entries: &mut Vec<thala_domain::projection::DoctorEntry>,
    wrappers: &mut Vec<Child>,
) -> io::Result<Vec<HarnessKind>> {
    let discoveries = std::collections::BTreeMap::from([(HarnessKind::Codex, discovery)]);
    let isolation = Some(thala_domain::job::JobIsolation::SameUidOptIn);
    #[cfg(unix)]
    if std::env::var_os("THALA_TEST_LAUNCH_REAL_WRAPPER").is_some() {
        return thala_daemon::launch::launch_ready_jobs(
            config,
            connection,
            runtime_instance_id,
            isolation,
            &discoveries,
            doctor_entries,
            wrappers,
            &RealBinaryWrapperTree::new(config),
        );
    }
    thala_daemon::launch::launch_ready_jobs(
        config,
        connection,
        runtime_instance_id,
        isolation,
        &discoveries,
        doctor_entries,
        wrappers,
        &super::launch::TestProcessTree::new(),
    )
}

/// Describes a launch that returned without reaching `point`: its return value, the doctor entries
/// it wrote, and the rows that explain an early return (job state, refusals, worktree records,
/// and the daemon directories that exist).
pub fn launch_return_report(
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    outcome: &io::Result<Vec<HarnessKind>>,
    doctor_entries: &[thala_domain::projection::DoctorEntry],
    point: thala_daemon::crash_point::CrashPoint,
) -> String {
    let mut report = format!("launch_ready_jobs returned {outcome:?} without reaching {point:?}\n");
    report.push_str(&format!("doctor entries ({}):\n", doctor_entries.len()));
    for entry in doctor_entries {
        report.push_str(&format!("  {entry:?}\n"));
    }
    report.push_str("jobs (job_id, attempt, state, is_current, launch_pending_seq):\n");
    report.push_str(&query_rows(
        connection,
        "SELECT job_id, attempt, state, is_current, launch_pending_seq FROM jobs ORDER BY created_seq",
    ));
    report.push_str("launch_refusals (job_id, attempt, refusals_json):\n");
    report.push_str(&query_rows(
        connection,
        "SELECT job_id, attempt, refusals_json FROM launch_refusals",
    ));
    report.push_str("worktree targets (claim/job/attempt under worktree_root):\n");
    report.push_str(&worktree_target_rows(
        connection,
        Path::new(&config.paths.worktree_root),
    ));
    report.push_str("worktrees:\n");
    report.push_str(&query_rows(connection, "SELECT * FROM worktrees"));
    report.push_str("worktree_events:\n");
    report.push_str(&query_rows(connection, "SELECT * FROM worktree_events"));
    for (label, path) in [
        ("runtime_root", &config.paths.runtime_root),
        ("job_home_root", &config.paths.job_home_root),
        ("worktree_root", &config.paths.worktree_root),
        ("isolation_root", &config.paths.isolation_root),
    ] {
        report.push_str(&format!("{label} {path}: {}\n", dir_names(Path::new(path))));
    }
    report
}

/// Runs `sql` and renders each row as its column values, or the query error.
fn query_rows(connection: &thala_store::connection::Connection, sql: &str) -> String {
    let rows = (|| -> rusqlite::Result<Vec<String>> {
        let mut statement = connection.prepare(sql)?;
        let columns = statement.column_count();
        let mapped = statement.query_map([], |row| {
            let values = (0..columns)
                .map(|index| {
                    row.get::<_, rusqlite::types::Value>(index)
                        .map(|value| format!("{value:?}"))
                })
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(values.join(", "))
        })?;
        mapped.collect()
    })();
    match rows {
        Ok(rows) if rows.is_empty() => "  <no rows>\n".to_owned(),
        Ok(rows) => rows.iter().map(|row| format!("  {row}\n")).collect(),
        Err(error) => format!("  <query failed: {error}>\n"),
    }
}

/// One line per job row: whether `<worktree_root>/<claim>/<job>/<attempt>` exists on disk.
fn worktree_target_rows(
    connection: &thala_store::connection::Connection,
    worktree_root: &Path,
) -> String {
    let rows = (|| -> rusqlite::Result<Vec<(String, String, u32)>> {
        let mut statement = connection
            .prepare("SELECT claim_id, job_id, attempt FROM jobs ORDER BY created_seq")?;
        let mapped = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
            ))
        })?;
        mapped.collect()
    })();
    match rows {
        Ok(rows) if rows.is_empty() => "  <no rows>\n".to_owned(),
        Ok(rows) => rows
            .iter()
            .map(|(claim, job, attempt)| {
                let target = worktree_root
                    .join(claim)
                    .join(job)
                    .join(attempt.to_string());
                format!("  {claim}/{job}/{attempt} exists={}\n", target.exists())
            })
            .collect(),
        Err(error) => format!("  <query failed: {error}>\n"),
    }
}

/// Sorted entry names of `path`, or the read error.
fn dir_names(path: &Path) -> String {
    match fs::read_dir(path) {
        Ok(entries) => {
            let mut names = entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            names.sort();
            names.join(", ")
        }
        Err(error) => format!("<read_dir failed: {error}>"),
    }
}

#[test]
fn s11_7_launch_crash_subprocess_helper() {
    let Some(input_path) = std::env::var_os("THALA_TEST_LAUNCH_CRASH_INPUT") else {
        return;
    };
    let input: serde_json::Value = serde_json::from_slice(&fs::read(input_path).unwrap()).unwrap();
    let config: thala_daemon::config::DaemonConfig =
        serde_json::from_value(input["config"].clone()).unwrap();
    let point: thala_daemon::crash_point::CrashPoint =
        serde_json::from_value(input["crash_point"].clone()).unwrap();
    let discovery: DiscoveryRecord = serde_json::from_value(input["discovery"].clone()).unwrap();
    let runtime_instance_id = input["runtime_instance_id"].as_str().unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    thala_daemon::crash_point::arm(Some(point));
    let mut doctor_entries = Vec::new();
    let mut wrappers: Vec<Child> = Vec::new();
    let outcome = launch_crash_outcome(
        &config,
        &connection,
        runtime_instance_id,
        discovery,
        &mut doctor_entries,
        &mut wrappers,
    );
    let report = launch_return_report(&config, &connection, &outcome, &doctor_entries, point);
    record_no_crash_report(&config, &report);
    panic!("launch returned without reaching {point:?}\n{report}");
}

fn build_ready_launch_fixture(
    mark_pending: bool,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    build_ready_launch_fixture_with(mark_pending, false)
}

fn build_ready_launch_fixture_with(
    mark_pending: bool,
    valid_gates: bool,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
) {
    let runtime = TestRuntime::new().unwrap();
    let mut config = super::daemon_config(&runtime).unwrap();
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-ready-launch-recovery").build();
    facts.authorization.same_uid_opt_in = true;
    if valid_gates {
        make_gate_configuration_valid(&mut facts, &runtime, &head).unwrap();
    }
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    // A harness job must report the model it ran and whether it reported skill usage; without them the
    // Core classifies a successful run as a contract violation. The gate-valid variant is the only one
    // that runs the job to completion, so it scripts that report.
    let scenario = runtime
        .write_scenario(&if valid_gates {
            serde_json::json!({"paid_call": false, "model": model, "skill_usage_reported": true})
        } else {
            serde_json::json!({"paid_call": false})
        })
        .unwrap();
    super::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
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
        // Dated a minute back so a wall clock that steps backwards (WSL2) does not make the record look
        // from the future, which would force a discovery reread. The fixture's launch_quota_max_age_secs
        // is 3600, so the record is still fresh (m3-wp7-r12-rulings (e)).
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    #[cfg(unix)]
    if thala_daemon::platform::unix::is_root() {
        initialize_store_as_core(&runtime).unwrap();
    }
    let connection = super::launch::open_test_store(&runtime).unwrap();
    let job = super::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .unwrap();
    if mark_pending {
        assert!(thala_store::write::begin_launch(
            &connection,
            &job.r#ref,
            thala_domain::job::JobIsolation::SameUidOptIn,
        )
        .unwrap());
    }
    (runtime, config, connection, job)
}

/// The store refuses to let root create a missing state database, so a root acceptance run
/// (F-ISO5) hands the state directory to the Core UID and initializes the store in a Core UID
/// child; root then only opens the existing database.
#[cfg(unix)]
fn initialize_store_as_core(runtime: &TestRuntime) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use thala_daemon::platform::unix;

    // The Core child must traverse the private temporary root to reach the state directory.
    fs::set_permissions(runtime.root.path(), fs::Permissions::from_mode(0o711))?;
    unix::set_owner(
        Path::new(&runtime.paths.state_dir),
        super::TEST_CORE_UID,
        super::TEST_CORE_GID,
    )?;
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    unix::run_as_uid(super::TEST_CORE_UID, super::TEST_CORE_GID, move || {
        thala_store::connection::open_path(&database)
            .map(drop)
            .map_err(io::Error::other)
    })
}

/// Runs the daemon binary as the wrapper, with the wrapper environment the daemon itself builds
/// (`inherited_env` overlaid with `launch.env`; m3-wp7-r10-rulings).
#[cfg(any(unix, windows))]
pub struct RealBinaryWrapperTree {
    inherited_env: std::collections::BTreeMap<String, String>,
}

#[cfg(any(unix, windows))]
impl RealBinaryWrapperTree {
    pub fn new(config: &thala_daemon::config::DaemonConfig) -> Self {
        Self {
            inherited_env: config.inherited_env.clone(),
        }
    }
}

/// Windows counterpart of the Unix impl below: the wrapper is the daemon binary, spawned into the
/// named Job Object by the production helper; probe and kill operations use the production port.
#[cfg(windows)]
impl ProcessTreePort for RealBinaryWrapperTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        thala_daemon::platform::windows::spawn_wrapper_with_executable(
            Path::new(env!("CARGO_BIN_EXE_thala-daemon")),
            launch_path,
            config_path,
            launch,
            &self.inherited_env,
        )
    }

    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
        thala_daemon::platform::windows::process_tree_port(self.inherited_env.clone())
            .probe(runtime)
    }

    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool> {
        thala_daemon::platform::windows::process_tree_port(self.inherited_env.clone())
            .nonce_process_exists(nonce, launch)
    }

    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError> {
        thala_daemon::platform::windows::process_tree_port(self.inherited_env.clone())
            .kill_tree(runtime, grace_secs)
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
        thala_daemon::platform::windows::process_tree_port(self.inherited_env.clone())
            .kill_by_nonce(launch, grace_secs)
    }
}

#[cfg(unix)]
impl ProcessTreePort for RealBinaryWrapperTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
        command
            .args([
                "job-wrapper",
                "--launch",
                launch_path,
                "--config",
                config_path,
                &format!("--thala-nonce={}", launch.nonce),
            ])
            .env_clear()
            .envs(thala_daemon::launch::wrapper_process_environment(
                &self.inherited_env,
                &launch.env,
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        thala_daemon::platform::unix::install_session_leader(&mut command);
        command
            .spawn()
            .map_err(|error| LaunchError::Spawn(error.to_string()))
    }

    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
        thala_daemon::platform::unix::process_tree_port(self.inherited_env.clone()).probe(runtime)
    }

    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool> {
        thala_daemon::platform::unix::process_tree_port(self.inherited_env.clone())
            .nonce_process_exists(nonce, launch)
    }

    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError> {
        thala_daemon::platform::unix::process_tree_port(self.inherited_env.clone())
            .kill_tree(runtime, grace_secs)
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
        thala_daemon::platform::unix::process_tree_port(self.inherited_env.clone())
            .kill_by_nonce(launch, grace_secs)
    }
}
