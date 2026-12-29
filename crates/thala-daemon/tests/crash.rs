#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::job::{
    JobIsolation, JobState, JobStateKind, ProcessFacts, ProcessTreeRef, RediscoverFacts,
    RediscoverOutcome, RuntimeEnvelope, RuntimeRecord, TerminalRecord,
};

#[test]
fn s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", launch.job.job, launch.job.attempt));
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config_path = runtime_dir.join("daemon-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();

    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args([
            "job-wrapper",
            "--launch",
            launch_path.to_str().unwrap(),
            "--config",
            config_path.to_str().unwrap(),
            &format!("--thala-nonce={}", launch.nonce),
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_CRASH_POINT", "wrapper_after_runtime_json")
        .env("HOME", &launch.job_home)
        .env("USERPROFILE", &launch.job_home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    common::add_git_to_command_path(&mut command);
    #[cfg(unix)]
    thala_daemon::platform::unix::install_session_leader(&mut command);
    let status = command.status().unwrap();
    assert!(!status.success(), "wrapper did not stop at the crash point");

    let record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(record.job, launch.job);
    assert_eq!(record.envelope.nonce, launch.nonce);
    assert!(!runtime_dir.join("terminal.json").exists());
    let exec_count = Path::new(launch.env.get("THALA_FAKE_EXEC_COUNT").unwrap());
    assert!(
        !exec_count.exists(),
        "fake harness ran before the crash point"
    );

    #[cfg(unix)]
    let process_tree = thala_daemon::platform::unix::process_tree_port(Default::default());
    #[cfg(windows)]
    let process_tree = thala_daemon::platform::windows::process_tree_port(Default::default());
    let inspect = thala_daemon::rediscover::inspect_runtime(&process_tree, &record);
    assert_eq!(inspect, thala_domain::job::InspectOutcome::Exited);
    let ready = RediscoverFacts {
        job: launch.job.clone(),
        sqlite_state: Some(JobStateKind::Ready),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: None,
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(inspect),
        nonce_process_found: None,
        current_runtime_instance_id: launch.runtime_instance_id.clone(),
        cancel_requested: false,
    };
    let RediscoverOutcome::Adopt(envelope) = thala_domain::job::rediscover_decision(&ready) else {
        panic!("Ready wrapper runtime must be adopted after a confirmed exit");
    };
    assert_eq!(envelope.nonce, launch.nonce);

    let launched = RediscoverFacts {
        sqlite_state: Some(JobStateKind::Launched),
        sqlite_envelope: Some(envelope),
        ..ready
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&launched),
        RediscoverOutcome::ExitedWithoutTerminal
    );
}

struct RecoveryProcessTree {
    alive: bool,
}

impl ProcessTreePort for RecoveryProcessTree {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, LaunchError> {
        Err(LaunchError::Spawn("recovery test must not spawn".into()))
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        ProcessFacts {
            readable: true,
            leader_present: self.alive,
            leader_start_time_matches: self.alive.then_some(true),
            nonce_matches: self.alive.then_some(true),
            tree_member_count: Some(u32::from(self.alive)),
        }
    }

    fn nonce_process_exists(
        &self,
        _nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        Some(self.alive)
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Err(LaunchError::Platform(
            "unexpected kill in recovery test".into(),
        ))
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), LaunchError> {
        Err(LaunchError::Platform(
            "unexpected kill in recovery test".into(),
        ))
    }
}

struct KillByNonceProcessTree {
    alive: AtomicBool,
    kills: AtomicUsize,
    fail_kill: bool,
}

impl KillByNonceProcessTree {
    fn live(fail_kill: bool) -> Self {
        Self {
            alive: AtomicBool::new(true),
            kills: AtomicUsize::new(0),
            fail_kill,
        }
    }
}

impl ProcessTreePort for KillByNonceProcessTree {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, LaunchError> {
        Err(LaunchError::Spawn("recovery test must not spawn".into()))
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        unreachable!("Ready launch recovery must use nonce scan, not runtime probe")
    }

    fn nonce_process_exists(
        &self,
        _nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        Some(self.alive.load(Ordering::SeqCst))
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Err(LaunchError::Platform("unexpected tree kill".into()))
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), LaunchError> {
        self.kills.fetch_add(1, Ordering::SeqCst);
        if self.fail_kill {
            return Err(LaunchError::Platform("injected nonce kill failure".into()));
        }
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn s11_7_noncurrent_ready_wrapper_is_cancelled_by_nonce_before_abandon() {
    use thala_domain::job::CancelReason;

    let (runtime, config, connection, job, _) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = KillByNonceProcessTree::live(false);
    let mut doctor_entries = Vec::new();

    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.kills.load(Ordering::SeqCst), 1);
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists());
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .next()
        .expect("cancelled launch record is isolated for audit")
        .path();
    let cancel: thala_domain::job::CancelIntent =
        thala_daemon::envelope_io::read_json(isolated.join("cancel.json")).unwrap();
    assert_eq!(cancel.job, job.r#ref);
    assert_eq!(cancel.reason, CancelReason::StaleAttempt);
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None);
}

#[test]
fn s11_7_runtime_json_timeout_never_kills_live_wrapper() {
    // (a) A still-current Ready wrapper is held for Doctor without a signal or directory move.
    let (runtime, config, connection, job, _) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
    let process_tree = KillByNonceProcessTree::live(false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kills.load(Ordering::SeqCst), 0);
    assert_eq!(doctor_entries.len(), 1);
    assert_eq!(
        doctor_entries[0].kind,
        thala_domain::projection::DoctorKind::JobUndetermined
    );
    assert!(runtime_dir.is_dir());
    assert!(!runtime_dir.join("cancel.json").exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());

    // (b) A superseded Ready wrapper is cancelled by its nonce, then abandoned after a clear scan.
    let (runtime, config, connection, job, _) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = KillByNonceProcessTree::live(false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kills.load(Ordering::SeqCst), 1);
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None);

    // (c) A failed nonce kill retains the preparation directory and the dispatch hold.
    let (runtime, config, connection, job, _) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = KillByNonceProcessTree::live(true);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kills.load(Ordering::SeqCst), 1);
    assert_eq!(doctor_entries.len(), 1);
    assert_eq!(
        doctor_entries[0].kind,
        thala_domain::projection::DoctorKind::JobUndetermined
    );
    assert!(runtime_dir.is_dir());
    assert!(runtime_dir.join("cancel.json").is_file());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());
}

#[test]
fn s11_7_synthetic_spawned_before_launched_window_never_redispatches_stage() {
    use thala_domain::budget::{LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::JobState;
    use thala_store::write::DispatchRecord;

    let (runtime, config, connection, job, _) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let budget = facts
        .budgets
        .iter()
        .find(|budget| budget.owner == thala_domain::budget::BudgetOwner::Claim(job.claim.clone()))
        .expect("fixture claim budget");
    let mut next_job = job.clone();
    next_job.r#ref.job = "job-wp7-next-attempt".into();
    next_job.r#ref.attempt += 1;
    next_job.reservation = ReservationId::from("reservation-wp7-next-attempt");
    next_job.state = JobState::Ready;
    next_job.last_runtime_envelope = None;
    next_job.current = true;
    let entry = |suffix: &str, kind| LedgerEntry {
        id: LedgerEntryId::from(format!("{suffix}-wp7-next-attempt")),
        budget: budget.id.clone(),
        reservation: next_job.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let contender = DispatchRecord {
        job: next_job.clone(),
        estimate: entry("estimate", LedgerKind::Estimate),
        reserve: entry("reserve", LedgerKind::Reserve),
    };

    // Minimal Core-side stub: exercise the same atomic dispatch entry before recovery.
    assert_eq!(
        thala_store::write::dispatch_job(&connection, &contender, 8, 1_800_000_002).unwrap(),
        thala_store::write::DispatchOutcome::StageOccupied
    );
    let held = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &job.claim,
        "ri-wp7-recovery",
        1_800_000_002,
    )
    .unwrap();
    assert_eq!(
        thala_domain::job::stage_dispatch_holds(&held).get(&job.stage),
        Some(&thala_domain::job::DispatchHoldReason::ExitUnconfirmed(
            job.r#ref.clone()
        ))
    );

    // Daemon confirms the nonce-owned process stopped, isolates the pre-runtime launch, then
    // clears launch_pending; only then may the stub Core dispatch the next attempt.
    let process_tree = KillByNonceProcessTree::live(false);
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut Vec::new(),
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kills.load(Ordering::SeqCst), 1);
    assert_eq!(
        thala_store::write::dispatch_job(&connection, &contender, 8, 1_800_000_003).unwrap(),
        thala_store::write::DispatchOutcome::Dispatched
    );
}

#[cfg(unix)]
#[test]
fn s11_7_spawned_before_launched_window_never_redispatches_stage() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::budget::{LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::{JobState, LaunchRecord};
    use thala_store::write::DispatchRecord;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture injects a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["sleep_secs"] = serde_json::json!(20);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == thala_domain::agent::HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let status = common::launch_recovery::crash_launch_subprocess_with_real_wrapper(
        &runtime,
        &config,
        &discovery,
        thala_daemon::crash_point::CrashPoint::LaunchAfterSpawn,
    )
    .unwrap();
    assert!(
        !status.success(),
        "launch subprocess did not abort after spawn"
    );

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let cleanup = RunningNonceCleanup(launch.clone());
    let exec_count = Path::new(config.inherited_env.get("THALA_FAKE_EXEC_COUNT").unwrap());

    #[cfg(unix)]
    let process_tree = thala_daemon::platform::unix::process_tree_port(Default::default());
    #[cfg(windows)]
    let process_tree = thala_daemon::platform::windows::process_tree_port(Default::default());
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if process_tree.nonce_process_exists(&launch.nonce, &launch) == Some(true)
            && exec_count.is_file()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "spawned fake wrapper did not remain live"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let executions = fs::read_to_string(exec_count).unwrap();
    assert_eq!(executions.lines().count(), 1, "fake harness must run once");

    // Minimal Core supersedes the changed binding. The pending-launch marker and real process
    // keep the stage occupied until daemon rediscovery can mechanically stop that wrapper.
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let budget = facts
        .budgets
        .iter()
        .find(|budget| budget.owner == thala_domain::budget::BudgetOwner::Claim(job.claim.clone()))
        .expect("fixture claim budget");
    let mut next_job = job.clone();
    next_job.r#ref.job = "job-wp7-next-attempt".into();
    next_job.r#ref.attempt += 1;
    next_job.reservation = ReservationId::from("reservation-wp7-next-attempt");
    next_job.state = JobState::Ready;
    next_job.last_runtime_envelope = None;
    next_job.current = true;
    let entry = |suffix: &str, kind| LedgerEntry {
        id: LedgerEntryId::from(format!("{suffix}-wp7-next-attempt")),
        budget: budget.id.clone(),
        reservation: next_job.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let contender = DispatchRecord {
        job: next_job.clone(),
        estimate: entry("estimate", LedgerKind::Estimate),
        reserve: entry("reserve", LedgerKind::Reserve),
    };
    let held = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &job.claim,
        &launch.runtime_instance_id,
        1_800_000_002,
    )
    .unwrap();
    assert_eq!(
        thala_domain::job::stage_dispatch_holds(&held).get(&job.stage),
        Some(&thala_domain::job::DispatchHoldReason::ExitUnconfirmed(
            job.r#ref.clone()
        ))
    );
    assert_eq!(
        thala_store::write::dispatch_job(&connection, &contender, 8, 1_800_000_002).unwrap(),
        thala_store::write::DispatchOutcome::StageOccupied
    );
    assert_eq!(
        process_tree.nonce_process_exists(&launch.nonce, &launch),
        Some(true)
    );
    drop(cleanup);
}

#[cfg(unix)]
struct RunningNonceCleanup(thala_domain::job::LaunchRecord);

#[cfg(unix)]
impl Drop for RunningNonceCleanup {
    fn drop(&mut self) {
        #[cfg(unix)]
        let process_tree = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let process_tree = thala_daemon::platform::windows::process_tree_port(Default::default());
        let _ = process_tree.kill_by_nonce(&self.0, 1);
    }
}

#[test]
fn s11_7_synthetic_crash_after_launch_json_recovery() {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let (runtime, config, connection, job, _) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::remove_file(runtime_dir.join("runtime.json")).unwrap();
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut doctor_entries,
        &RecoveryProcessTree { alive: false },
    )
    .unwrap();
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists(), "abandoned launch must be isolated");

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("fixture contains fresh fake-harness discovery");
    let mut wrappers = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));
    for mut wrapper in wrappers {
        let _ = wrapper.wait();
    }
    let count_path = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .map(Path::new)
        .unwrap();
    assert_eq!(fs::read_to_string(count_path).unwrap().trim(), "1");
}

#[test]
fn s11_7_crash_after_launch_json_relaunches_once() {
    let _ = run_s11_7_crash_after_launch_json_relaunches_once();
}

/// Reads a fake harness execution count. A count that was never written means the harness did not
/// reach its counter, so the failure carries the wrapper's stderr and the job's runtime directory.
fn read_fake_exec_count(count_path: &Path, runtime_dir: &Path) -> String {
    match fs::read_to_string(count_path) {
        Ok(text) => text.trim().to_owned(),
        Err(error) => {
            // The harness shares the wrapper's stderr.log (its "fake harness error" lines land
            // there); wrapper.stderr.log holds the wrapper's own refusals.
            let tail = |name: &str| {
                let text = fs::read_to_string(runtime_dir.join(name))
                    .unwrap_or_else(|read| format!("<unreadable: {read}>"));
                let start = text.len().saturating_sub(4096);
                let start = (start..=text.len())
                    .find(|index| text.is_char_boundary(*index))
                    .unwrap_or(text.len());
                format!("--- {name} (tail) ---\n{}", &text[start..])
            };
            panic!(
                "fake harness execution count is unreadable ({error})\n{}\n{}\n{}",
                tail("stderr.log"),
                tail("wrapper.stderr.log"),
                common::wp7::runtime_directory_diagnostic(runtime_dir)
            )
        }
    }
}

fn run_s11_7_crash_after_launch_json_relaunches_once() -> (
    common::TestRuntime,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::ids::ClaimId,
    Vec<thala_domain::job::JobRef>,
    Vec<PathBuf>,
    thala_domain::ids::CommitId,
) {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    use thala_git::cli::GitCli;

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .expect("load K3 fixture runtime identity")
        .expect("K3 fixture records a runtime identity");
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let scenario_path = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["write_file"] = serde_json::json!("k3-output.txt");
    scenario["write_content"] = serde_json::json!("K3 retained builder output\n");
    scenario["git_actions"] = serde_json::json!([
        ["add", "k3-output.txt"],
        ["commit", "--quiet", "-m", "K3 retained builder output"]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let status = common::launch_recovery::crash_launch_subprocess_under_instance(
        &runtime,
        &config,
        &discovery,
        thala_daemon::crash_point::CrashPoint::LaunchAfterLaunchJson,
        &runtime_instance.runtime_instance_id,
    )
    .unwrap_or_else(|error| {
        panic!(
            "launch crash subprocess failed to start: {error}; {}",
            common::wp7::runtime_directory_diagnostic(&runtime_dir)
        )
    });
    assert!(
        !status.success(),
        "launch subprocess must abort after launch.json; {}",
        common::wp7::runtime_directory_diagnostic(&runtime_dir)
    );
    let recovery = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &mut doctor_entries,
        &recovery,
    )
    .unwrap();
    assert!(doctor_entries.is_empty());
    assert!(
        !runtime_dir.exists(),
        "unspawned launch is isolated before retry"
    );

    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    for mut wrapper in wrappers {
        let _ = wrapper.wait();
    }
    let count_path = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .map(Path::new)
        .unwrap();
    assert_eq!(read_fake_exec_count(count_path, &runtime_dir), "1");
    let worktree_path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let produced_commit = GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&worktree_path)
        .unwrap()
        .expect("K3 fake builder commits its output in the registered worktree");
    (
        runtime,
        connection,
        job.claim,
        vec![job.r#ref],
        vec![worktree_path],
        produced_commit,
    )
}

#[test]
fn s17f_k3_crash_after_launch_json_relaunches_once() {
    let (runtime, connection, claim, jobs, uncompleted_workspaces, produced_commit) =
        run_s11_7_crash_after_launch_json_relaunches_once();
    let config = common::daemon_config(&runtime).expect("injected K3 daemon config");
    let job = thala_store::facts::load_jobs(&connection, &claim)
        .expect("load relaunched K3 job")
        .into_iter()
        .find(|job| job.r#ref == jobs[0])
        .expect("relaunched K3 job exists");
    let JobState::Launched(envelope) = &job.state else {
        panic!("K3 relaunched job must be launched before true Core collection");
    };
    common::worktree_cleanup::harvest_with_core_at_cut(
        &runtime,
        &config,
        &connection,
        &job.r#ref,
        &envelope.runtime_instance_id,
    )
    .expect("K3 real Core collects the relaunched job at the synchronized cut point");
    let core_identity = Path::new(&runtime.paths.state_dir).join("core-runtime.json");
    assert!(
        core_identity.is_file(),
        "K3 must collect through a real Core process"
    );
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &claim,
        &jobs,
        std::slice::from_ref(&produced_commit),
        &uncompleted_workspaces,
    );
}

#[test]
fn s11_7_crash_after_spawn_adopts_running_wrapper() {
    let _ = assert_real_launch_crash_is_adopted(
        thala_daemon::crash_point::CrashPoint::LaunchAfterSpawn,
    );
}

#[test]
fn s17f_k4_crash_after_spawn_adopts_running_wrapper() {
    let (runtime, connection, claim, jobs, produced_commits) = assert_real_launch_crash_is_adopted(
        thala_daemon::crash_point::CrashPoint::LaunchAfterSpawn,
    );
    assert!(
        Path::new(&runtime.paths.state_dir)
            .join("core-runtime.json")
            .is_file(),
        "K4 must collect through a real Core process"
    );
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &claim,
        &jobs,
        &produced_commits,
        &[],
    );
}

#[test]
fn s17f_k1_intent_crash_restarts_launch_without_duplicate_intent() {
    run_worktree_intent_crash_recovery(
        thala_daemon::crash_point::CrashPoint::WorktreeAfterIntent,
        false,
        false,
    );
}

#[test]
fn s17f_k2_add_crash_restarts_launch_without_duplicate_creation() {
    run_worktree_intent_crash_recovery(
        thala_daemon::crash_point::CrashPoint::WorktreeAfterAdd,
        true,
        false,
    );
}

#[test]
fn s17f_k2_add_crash_restarts_launch_without_duplicate_creation_other_process() {
    run_worktree_intent_crash_recovery(
        thala_daemon::crash_point::CrashPoint::WorktreeAfterAdd,
        true,
        true,
    );
}

fn run_worktree_intent_crash_recovery(
    point: thala_daemon::crash_point::CrashPoint,
    directory_exists_after_crash: bool,
    kill_other_process_at_cut: bool,
) {
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["exec_count_dir"] =
        serde_json::json!(Path::new(&config.paths.runtime_root).join("fake-execution-counts"));
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let capability = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .expect("fixture has an agent capability snapshot");
    let SnapshotBody::AgentCapability {
        available,
        discovered,
    } = &capability.body
    else {
        panic!("fixture agent capability snapshot has its declared body");
    };
    let discovery = discovered
        .iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .cloned()
        .expect("fixture has Codex discovery");
    let saved_available = available.clone();
    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .expect("load K2 fixture runtime identity")
        .expect("K2 fixture records a runtime identity");
    let mut other_core = if kill_other_process_at_cut {
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::AgentCapability,
            SnapshotBody::AgentCapability {
                available: Vec::new(),
                discovered: discovered.clone(),
            },
            1_800_000_004,
        )
        .expect("temporarily keep the idle Core from dispatching the K2 job");
        let mut core =
            common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
                .expect("spawn the other process before the K2 cut point");
        core.wait_for_runtime_identity()
            .expect("other Core publishes its process identity");
        Some(core)
    } else {
        None
    };
    let pause_dir = runtime.root.path().join("k2-pause");
    let mut crashing = wp12b_crash_launch_process(
        &runtime,
        &config,
        &discovery,
        point,
        &runtime_instance.runtime_instance_id,
        kill_other_process_at_cut.then_some(pause_dir.as_path()),
    )
    .expect("launch child reaches the configured worktree crash point");
    if let Some(mut other_core) = other_core.take() {
        wait_for_cut_pause(&pause_dir, point);
        other_core
            .kill()
            .expect("externally kill the other K2 Core while launch is paused");
        assert!(
            !other_core.wait().unwrap().success(),
            "the other Core must be confirmed dead before releasing launch"
        );
        fs::write(pause_release_path(&pause_dir, point), b"release").unwrap();
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::AgentCapability,
            SnapshotBody::AgentCapability {
                available: saved_available,
                discovered: discovered.clone(),
            },
            1_800_000_005,
        )
        .expect("restore the fixture's available agent model after K2");
    }
    let status = wait_for_child_with_timeout(
        &mut crashing,
        "released K1/K2 crash point",
        Duration::from_secs(30),
    );
    assert!(!status.success(), "crashed launcher exits unsuccessfully");
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGABRT),
        "K1/K2 launcher must reach its armed crash point"
    );
    let worktree_path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    assert_eq!(
        worktree_path.is_dir(),
        directory_exists_after_crash,
        "crash cut leaves the expected worktree directory state"
    );
    let intents: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktrees WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(intents, 1, "one durable intent exists before restart");
    let created_before_restart: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktree_events WHERE worktree_id = ?1 AND kind = 'created'",
            [format!("{}@{}", job.r#ref.job, job.r#ref.attempt)],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(created_before_restart, 0);

    let mut recovery_doctor = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &mut recovery_doctor,
        &common::launch::TestProcessTree::new(),
    )
    .expect("restart reconciles interrupted launch preparation");
    assert!(recovery_doctor.is_empty());

    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(
        wrappers.len(),
        1,
        "restart launches the existing attempt once"
    );
    assert!(wrappers.remove(0).wait().unwrap().success());
    let created_after_restart: i64 = connection
        .query_row(
            "SELECT count(*) FROM worktree_events WHERE worktree_id = ?1 AND kind = 'created'",
            [format!("{}@{}", job.r#ref.job, job.r#ref.attempt)],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(created_after_restart, 1, "restart registers Created once");

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect restarted attempt"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &runtime_instance.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();
    let results: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(results, 1, "restarted K1/K2 launch is collected once");
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let records = git.worktree_list().unwrap();
    assert!(records.iter().all(|record| !record.prunable));
    assert!(records
        .iter()
        .any(|record| common::worktree_cleanup::same_worktree_path(&record.path, &worktree_path)));
    let count = Path::new(&config.paths.runtime_root)
        .join("fake-execution-counts")
        .join(format!("{}@{}.count", job.r#ref.job, job.r#ref.attempt));
    assert_eq!(fs::read_to_string(count).unwrap().trim(), "1");
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        &[],
        std::slice::from_ref(&worktree_path),
    );
}

fn wp12b_crash_launch_process(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    discovery: &thala_domain::agent::DiscoveryRecord,
    point: thala_daemon::crash_point::CrashPoint,
    runtime_instance_id: &str,
    pause_dir: Option<&Path>,
) -> std::io::Result<std::process::Child> {
    let input_path = runtime.root.path().join("wp12b-launch-crash-input.json");
    fs::write(
        &input_path,
        serde_json::to_vec(&serde_json::json!({
            "config": config,
            "discovery": discovery,
            "crash_point": point,
            "runtime_instance_id": runtime_instance_id,
        }))?,
    )?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "s17f_wp12b_launch_crash_child", "--nocapture"])
        .env_clear()
        .env("THALA_WP12B_LAUNCH_CRASH_INPUT", input_path)
        .current_dir(runtime.root.path());
    // The launch path runs `git --version`; with env_clear the child needs git's directory on PATH
    // (on Windows a missing git makes every launch return early, before any crash point).
    common::add_git_to_command_path(&mut command);
    if let Some(pause_dir) = pause_dir {
        command
            .env("THALA_TEST_PAUSE_AT", serde_point_name(point))
            .env("THALA_TEST_PAUSE_DIR", pause_dir);
    }
    command.spawn()
}

fn serde_point_name(point: thala_daemon::crash_point::CrashPoint) -> String {
    serde_json::to_value(point)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

fn pause_marker_path(directory: &Path, point: thala_daemon::crash_point::CrashPoint) -> PathBuf {
    directory.join(format!("{}.paused", serde_point_name(point)))
}

fn pause_release_path(directory: &Path, point: thala_daemon::crash_point::CrashPoint) -> PathBuf {
    directory.join(format!("{}.release", serde_point_name(point)))
}

fn wait_for_cut_pause(directory: &Path, point: thala_daemon::crash_point::CrashPoint) {
    assert!(
        common::poll_until(std::time::Duration::from_secs(10), || {
            pause_marker_path(directory, point).is_file()
        }),
        "process did not publish the {} pause marker",
        serde_point_name(point)
    );
}

fn wait_for_child_with_timeout(
    child: &mut std::process::Child,
    description: &str,
    timeout: std::time::Duration,
) -> std::process::ExitStatus {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child
            .try_wait()
            .unwrap_or_else(|error| panic!("could not poll {description}: {error}"))
        {
            return status;
        }
        if std::time::Instant::now() >= deadline {
            let stderr = common::daemon::stderr_text(child);
            let _ = child.kill();
            let cleanup_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < cleanup_deadline {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out waiting for {description}; daemon stderr:\n{stderr}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn s17f_wp12b_launch_crash_child() {
    let Some(input_path) = std::env::var_os("THALA_WP12B_LAUNCH_CRASH_INPUT") else {
        return;
    };
    let input: serde_json::Value = serde_json::from_slice(&fs::read(input_path).unwrap()).unwrap();
    let config: thala_daemon::config::DaemonConfig =
        serde_json::from_value(input["config"].clone()).unwrap();
    let discovery: thala_domain::agent::DiscoveryRecord =
        serde_json::from_value(input["discovery"].clone()).unwrap();
    let point: thala_daemon::crash_point::CrashPoint =
        serde_json::from_value(input["crash_point"].clone()).unwrap();
    let runtime_instance_id = input["runtime_instance_id"].as_str().unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    thala_daemon::crash_point::arm(Some(point));
    if let (Ok(pause_at), Some(pause_dir)) = (
        std::env::var("THALA_TEST_PAUSE_AT"),
        std::env::var_os("THALA_TEST_PAUSE_DIR"),
    ) {
        assert_eq!(
            serde_point_name(point),
            pause_at,
            "pause point must match the armed crash point"
        );
        thala_daemon::crash_point::arm_pause(point, PathBuf::from(pause_dir));
    }
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut Vec::new(),
        &common::launch::TestProcessTree::new(),
    )
    .expect("launcher exits through configured worktree crash point");
    panic!("launcher returned without reaching {point:?}; doctor entries: {doctor_entries:?}");
}

fn terminal_temporary_file(runtime_dir: &Path) -> PathBuf {
    let temporaries = fs::read_dir(runtime_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("terminal.json."))
                && path.extension().is_some_and(|extension| extension == "tmp")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        temporaries.len(),
        1,
        "the interrupted terminal write leaves exactly one unique temporary"
    );
    temporaries.into_iter().next().unwrap()
}

#[test]
fn s17f_k5_crash_after_terminal_tmp_keeps_tmp_unharvestable() {
    if let (Some(launch), Some(config)) = (
        std::env::var_os("THALA_K5_LAUNCH"),
        std::env::var_os("THALA_K5_CONFIG"),
    ) {
        let launch_path = Path::new(&launch);
        let launch_record: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(launch_path).unwrap();
        thala_daemon::crash_point::arm(Some(
            thala_daemon::crash_point::CrashPoint::WrapperTerminalTmpWritten,
        ));
        let config = thala_daemon::config::load_config(config).unwrap();
        #[cfg(unix)]
        thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch_record.nonce);
        let args = common::wrapper_args(launch_path, &launch_record.nonce);
        let result = thala_daemon::wrapper::run_wrapper(launch_path, &config, &args);
        panic!("armed K5 crash point returned {result:?}");
    }

    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("s17f-k5");
    let command = if cfg!(windows) {
        "Write-Output K5-terminal"
    } else {
        "printf 'K5-terminal\\n'"
    };
    let launch = common::gate_launch(&runtime, command);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let config_path = runtime.root.path().join("s17f-k5-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "s17f_k5_crash_after_terminal_tmp_keeps_tmp_unharvestable",
        ])
        .env_clear()
        .env("THALA_K5_LAUNCH", &launch_path)
        .env("THALA_K5_CONFIG", &config_path)
        .env("HOME", runtime.root.path().join("home"))
        .env("USERPROFILE", runtime.root.path().join("home"))
        .env("PATH", common::minimal_system_path());
    #[cfg(windows)]
    for key in ["SystemRoot", "TEMP", "TMP", "PATHEXT"] {
        if let Some(value) = common::inherited_environment_value(&config, key) {
            command.env(key, value);
        }
    }
    #[cfg(unix)]
    thala_daemon::platform::unix::install_session_leader(&mut command);
    let status = command.status().unwrap();
    assert!(
        !status.success(),
        "K5 child must abort before terminal rename"
    );
    let terminal_temporary = terminal_temporary_file(&runtime_dir);
    assert!(terminal_temporary.is_file());
    assert!(!runtime_dir.join("terminal.json").exists());
    let temporary: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(terminal_temporary).unwrap();
    assert_eq!(temporary.job, launch.job);
}

#[test]
fn s17f_k5_core_restart_treats_terminal_tmp_as_process_crash() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::job::{JobOutcome, RuntimeRecord};

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.persona = job.persona;
    launch.agent_model = job.agent_model.clone();
    launch.stage_contract_digest = job.stage_contract_digest;
    launch.input_manifest_digest = job.input.digest();
    launch.skill_list_digest = job.input.skill_list_digest;
    launch.runtime_instance_id = runtime_instance.runtime_instance_id.clone();
    launch.nonce = "nonce-wp12b-k5-core".into();
    launch.timeout_secs = 3600;
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config_path = runtime.root.path().join("k5-core-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::create_dir_all(runtime.root.path().join("home")).unwrap();
    #[cfg(windows)]
    let _job_object = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();
    let mut wrapper = Command::new(std::env::current_exe().unwrap());
    wrapper
        .args([
            "--exact",
            "s17f_k5_crash_after_terminal_tmp_keeps_tmp_unharvestable",
        ])
        .env_clear()
        .env("THALA_K5_LAUNCH", &launch_path)
        .env("THALA_K5_CONFIG", &config_path)
        .env("HOME", runtime.root.path().join("home"))
        .env("USERPROFILE", runtime.root.path().join("home"))
        .env("PATH", common::minimal_system_path());
    #[cfg(windows)]
    for key in ["SystemRoot", "TEMP", "TMP", "PATHEXT"] {
        if let Some(value) = common::inherited_environment_value(&config, key) {
            wrapper.env(key, value);
        }
    }
    #[cfg(unix)]
    thala_daemon::platform::unix::install_session_leader(&mut wrapper);
    let status = wrapper.status().unwrap();
    assert!(
        !status.success(),
        "K5 wrapper aborts before terminal rename"
    );
    let terminal_temporary = terminal_temporary_file(&runtime_dir);
    assert!(terminal_temporary.is_file());
    assert!(!runtime_dir.join("terminal.json").exists());
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::launch_job(
        &connection,
        &job.r#ref,
        &runtime_record.envelope,
        1_800_000_001,
    )
    .unwrap();
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &runtime_instance.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        let result = thala_store::facts::load_job_results(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|result| result.binding.job == job.r#ref);
        if let Some(result) = result {
            break result;
        }
        assert!(Instant::now() < deadline, "Core did not recover K5 result");
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    assert_eq!(
        result.outcome,
        JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash),
        "Core must not treat terminal.json.tmp as an authoritative result"
    );
    let collected: bool = connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        collected,
        "Core restart commits the recovered process-crash result"
    );
    assert!(terminal_temporary_file(&runtime_dir).is_file());
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        &[],
        &[],
    );
}

#[test]
fn s17f_k11_crash_after_sqlite_launch_reattaches_without_redispatch() {
    let (runtime, connection, claim, jobs, produced_commits) = assert_real_launch_crash_is_adopted(
        thala_daemon::crash_point::CrashPoint::LaunchAfterSqliteLaunch,
    );
    assert!(
        Path::new(&runtime.paths.state_dir)
            .join("core-runtime.json")
            .is_file(),
        "K11 must collect through a real Core process"
    );
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &claim,
        &jobs,
        &produced_commits,
        &[],
    );
}

#[test]
fn s17f_k6_core_crash_mid_harvest_retries_atomically() {
    run_k6_core_crash_mid_harvest(false);
}

#[test]
fn s17f_k6_core_crash_mid_harvest_retries_atomically_other_process() {
    run_k6_core_crash_mid_harvest(true);
}

fn run_k6_core_crash_mid_harvest(kill_daemon_at_cut: bool) {
    use std::thread;
    use std::time::{Duration, Instant};

    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("K6 fixture has a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    let release = runtime.root.path().join("k6-harness-release");
    if kill_daemon_at_cut {
        scenario["wait_for_release_file"] = serde_json::json!(release);
    }
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-wp12b-cleanup", &job)
            .expect("launch fake harness");
    assert_eq!(wrappers.len(), 1);
    let mut wrapper = wrappers.remove(0);
    if kill_daemon_at_cut {
        let count_path = config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .map(Path::new)
            .unwrap();
        assert!(
            common::poll_until(Duration::from_secs(10), || {
                fs::read_to_string(count_path)
                    .ok()
                    .is_some_and(|contents| contents.trim() == "1")
            }),
            "fake harness did not reach its release synchronization point"
        );
    }
    let worktree_path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    assert!(worktree_path.is_dir(), "K6 worktree exists before harvest");

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_harvest_before_commit".into(),
    );
    let pause_dir = runtime.root.path().join("k6-pause");
    if kill_daemon_at_cut {
        config.inherited_env.insert(
            "THALA_TEST_PAUSE_AT".into(),
            "core_harvest_before_commit".into(),
        );
        config.inherited_env.insert(
            "THALA_TEST_PAUSE_DIR".into(),
            pause_dir.to_string_lossy().into_owned(),
        );
    }
    let mut crashing = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
        .expect("spawn Core with K6 crash point");
    crashing.wait_for_runtime_identity().unwrap();
    let mut daemon_config = config.clone();
    daemon_config.inherited_env.remove("THALA_TEST_CRASH_AT");
    daemon_config.inherited_env.remove("THALA_TEST_PAUSE_AT");
    daemon_config.inherited_env.remove("THALA_TEST_PAUSE_DIR");
    daemon_config.harness_tables.clear();
    daemon_config.harness_executables.clear();
    // The fixture records its runtime instance with the epoch "ri-wp12b-cleanup". The daemon must
    // restart under that same epoch; otherwise it treats the live gated job as belonging to an old
    // instance and refuses to record the new one. Restarts within one boot keep the same epoch.
    let k6_epoch_file = runtime.root.path().join("k6-runtime-epoch.txt");
    fs::write(&k6_epoch_file, b"ri-wp12b-cleanup").unwrap();
    let k6_epoch_path = k6_epoch_file.to_string_lossy().into_owned();
    let mut daemon = if kill_daemon_at_cut {
        let mut daemon = common::daemon::spawn_daemon_with_env(
            &runtime,
            &daemon_config,
            &[("THALA_TEST_RUNTIME_EPOCH_FILE", k6_epoch_path.as_str())],
        )
        .expect("spawn daemon while the K6 Core process owns core.lock");
        let ready = common::poll_until(Duration::from_secs(10), || {
            Path::new(&config.paths.state_dir)
                .join("daemon-ready.json")
                .is_file()
        });
        assert!(
            ready,
            "daemon did not publish its ready marker while Core was held at the harness gate; status={:?}; stderr={}",
            daemon.try_wait().unwrap(),
            common::daemon::stderr_text(&daemon)
        );
        Some(daemon)
    } else {
        None
    };
    if kill_daemon_at_cut {
        fs::write(&release, b"continue to K6 harvest").unwrap();
        wait_for_cut_pause(
            &pause_dir,
            thala_daemon::crash_point::CrashPoint::CoreHarvestBeforeCommit,
        );
    }
    assert!(wrapper.wait().unwrap().success());
    if let Some(mut daemon_child) = daemon.take() {
        daemon_child
            .kill()
            .expect("externally kill the other daemon while Core is paused at K6");
        assert!(
            !wait_for_child_with_timeout(
                daemon_child.child(),
                "killed K6 daemon",
                Duration::from_secs(30),
            )
            .success(),
            "the other daemon must be confirmed dead before releasing Core"
        );
        fs::write(
            pause_release_path(
                &pause_dir,
                thala_daemon::crash_point::CrashPoint::CoreHarvestBeforeCommit,
            ),
            b"release",
        )
        .unwrap();
    }
    let crash_status = crashing.wait().unwrap();
    assert!(
        !crash_status.success(),
        "Core must abort inside the harvest transaction"
    );
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&crash_status),
        Some(libc::SIGABRT),
        "K6 must stop at the configured Core cut point"
    );
    if kill_daemon_at_cut {
        common::worktree_cleanup::terminate_recorded_core(&runtime)
            .expect("reap any remaining Core child only after the paused Core has aborted");
    }
    let (collected, results): (bool, i64) = connection
        .query_row(
            "SELECT terminal_collected, (SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2) FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read transaction state after Core crash");
    assert!(!collected);
    assert_eq!(results, 0, "the killed harvest transaction must roll back");
    assert!(
        worktree_path.is_dir(),
        "aborted harvest retains the worktree"
    );
    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    if kill_daemon_at_cut {
        // K6 檢查到 terminal 收取完成為止。daemon 可能在測試讀回結果前就完成下一次清理。
        // 只在重啟的 daemon 準備寫入 Deleted 時暫停，Core 仍須自行完成收取。
        let cleanup = thala_daemon::crash_point::CrashPoint::WorktreeAfterRefPersistedBeforeDeleted;
        let cleanup_marker = pause_marker_path(&pause_dir, cleanup);
        let mut restarted = common::daemon::spawn_daemon_with_env(
            &runtime,
            &daemon_config,
            &[
                ("THALA_TEST_RUNTIME_EPOCH_FILE", k6_epoch_path.as_str()),
                ("THALA_TEST_PAUSE_AT", &serde_point_name(cleanup)),
                ("THALA_TEST_PAUSE_DIR", pause_dir.to_str().unwrap()),
            ],
        )
        .expect("restart the killed daemon to complete K6 recovery");
        assert!(
            common::poll_until(Duration::from_secs(10), || {
                let deleting = cleanup_marker.is_file();
                let collected = connection
                    .query_row(
                        "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                        rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                        |row| row.get::<_, bool>(0),
                    )
                    .unwrap_or(false);
                assert!(!deleting || collected, "terminal 收取前不得清理工作目錄");
                collected
            }),
            "restarted daemon did not collect the K6 terminal result; {}",
            common::daemon::core_restart_diagnostic(&mut restarted, &runtime)
        );
        restarted.kill().expect("stop restarted test daemon");
        let _ = wait_for_child_with_timeout(
            restarted.child(),
            "K6 restarted daemon shutdown",
            Duration::from_secs(30),
        );
        common::worktree_cleanup::terminate_recorded_core(&runtime)
            .expect("reap the restarted daemon's test-owned Core");
    } else {
        let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
            .expect("restart Core");
        replacement.wait_for_runtime_identity().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (terminal_collected, candidate_count, candidate_ref_count): (bool, i64, i64) =
                connection
                    .query_row(
                        "SELECT j.terminal_collected,
                                (SELECT count(*) FROM candidates WHERE claim_id = j.claim_id),
                                (SELECT count(*) FROM candidate_refs WHERE claim_id = j.claim_id AND recycled_by IS NULL)
                         FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
                        rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .unwrap();
            if terminal_collected {
                assert_eq!(candidate_count, 0, "no-commit builder has no candidate");
                assert_eq!(
                    candidate_ref_count, 0,
                    "no-commit builder has no candidate ref"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "replacement Core did not collect the terminal result: terminal={terminal_collected}, candidates={candidate_count}, refs={candidate_ref_count}"
            );
            thread::sleep(Duration::from_millis(10));
        }
        replacement.request_stop().unwrap();
        assert!(replacement.wait().unwrap().success());
    }
    let results: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(results, 1, "retry must persist exactly one result");
    assert!(
        worktree_path.is_dir(),
        "worktree remains available until terminal collection completes"
    );
    let applied: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2 AND acceptance = 'applied'",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(applied <= 1, "K6 persists at most one Applied result");
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let registered = git.worktree_list().unwrap();
    assert!(registered.iter().all(|record| !record.prunable));
    assert!(registered
        .iter()
        .any(|record| common::worktree_cleanup::same_worktree_path(&record.path, &worktree_path)));
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        &[],
        std::slice::from_ref(&worktree_path),
    );
}

#[test]
fn s17f_f_w4_builder_branch_ref_replay_after_harvest_crash_is_idempotent() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::ports::GitHistoryPort;

    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let (worktree_path, output_commit) =
        wp12b_launch_builder_output(&runtime, &config, &connection, &job, "f-w4-output.txt");
    wp12b_crash_core_at(&runtime, &mut config, "core_harvest_before_commit");

    let branch = format!(
        "refs/heads/thala/{}/{}/{}",
        job.claim, job.stage, job.r#ref.attempt
    );
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let before = git
        .for_each_ref(&branch)
        .unwrap()
        .into_iter()
        .find_map(|(reference, commit)| (reference == branch).then_some(commit))
        .expect("Core updates the branch before the harvest transaction");
    assert_eq!(before, output_commit);

    let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
        .expect("restart Core to replay the interrupted harvest");
    replacement.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not replay F-W4 harvest"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().unwrap();
    assert!(replacement.wait().unwrap().success());
    let after = git
        .for_each_ref(&branch)
        .unwrap()
        .into_iter()
        .find_map(|(reference, commit)| (reference == branch).then_some(commit))
        .expect("replayed harvest keeps the same builder branch ref");
    assert_eq!(after, before, "update_ref_cas retry is idempotent");
    let prefix = format!("refs/heads/thala/{}/{}/", job.claim, job.stage);
    assert_eq!(git.for_each_ref(&prefix).unwrap().len(), 1);
    let tree = git.tree_of(&output_commit).unwrap();
    git.run_with_timeout(["gc", "--prune=now"], Duration::from_secs(30))
        .unwrap();
    git.run_with_timeout(
        ["cat-file", "-e", &format!("{}^{{tree}}", tree.as_ref())],
        Duration::from_secs(10),
    )
    .expect("branch ref keeps F-W4 output tree readable after git gc");
    assert!(
        worktree_path.is_dir(),
        "builder output stays available for review"
    );
    assert!(
        thala_store::facts::load_claim_facts(&connection, &job.claim)
            .unwrap()
            .candidates
            .iter()
            .any(|candidate| candidate.accepted.is_some())
    );
    let execution_count = Path::new(&config.paths.runtime_root)
        .join("fake-execution-counts")
        .join(format!("{}@{}.count", job.r#ref.job, job.r#ref.attempt));
    assert_eq!(fs::read_to_string(execution_count).unwrap().trim(), "1");
}

#[test]
fn s17f_k7_ref_update_outcome_unknown_is_reconciled_after_core_restart() {
    use std::time::Duration;
    use thala_domain::git_operation::{GitOperationKind, GitOperationResult};

    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let (worktree_path, output_commit) =
        wp12b_launch_builder_output(&runtime, &config, &connection, &job, "k7-output.txt");

    wp12b_crash_core_at(&runtime, &mut config, "git_after_ref_update_before_result");

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let operation = facts
        .git_operations
        .iter()
        .find(|operation| operation.kind == GitOperationKind::CreateCandidateRef)
        .expect("K7 persists the candidate ref intent before touching Git");
    assert!(
        operation.result.is_none(),
        "K7 leaves the operation outcome unknown"
    );
    let candidate = operation.candidate.as_ref().unwrap();
    let reference = format!("refs/thala/candidates/{}/{}", job.claim, candidate);
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let refs = git
        .for_each_ref(&format!("refs/thala/candidates/{}/", job.claim))
        .unwrap();
    assert_eq!(refs, vec![(reference.clone(), output_commit.clone())]);

    let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
        .expect("restart Core to reconcile K7's unknown Git outcome");
    replacement.wait_for_runtime_identity().unwrap();
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            thala_store::facts::load_claim_facts(&connection, &job.claim)
                .ok()
                .and_then(|facts| {
                    facts.git_operations.into_iter().find(|candidate| candidate.id == operation.id)
                })
                .is_some_and(|operation| {
                    matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
                })
        }),
        "replacement Core leaves GitAfterRefUpdateBeforeResult as OutcomeUnknown instead of succeeding"
    );
    replacement.request_stop().unwrap();
    assert!(replacement.wait().unwrap().success());

    assert_eq!(
        git.for_each_ref(&format!("refs/thala/candidates/{}/", job.claim))
            .unwrap(),
        vec![(reference, output_commit.clone())],
        "reconciliation re-reads the existing expected ref and creates no duplicate"
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(facts.candidate_refs.len(), 1);
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        std::slice::from_ref(&output_commit),
        std::slice::from_ref(&worktree_path),
    );
}

fn wp12b_launch_builder_output(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    job: &thala_domain::job::Job,
    filename: &str,
) -> (PathBuf, thala_domain::ids::CommitId) {
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("WP12b fixture has fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["write_file"] = serde_json::json!(filename);
    scenario["write_content"] = serde_json::json!("WP12b durable builder output\n");
    scenario["exec_count_dir"] =
        serde_json::json!(Path::new(&config.paths.runtime_root).join("fake-execution-counts"));
    scenario["git_actions"] = serde_json::json!([
        ["add", filename],
        ["commit", "--quiet", "-m", "WP12b durable builder output"]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(config, connection, "ri-wp12b-cleanup", job)
            .expect("launch the WP12b fake builder");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let commit = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&path)
        .unwrap()
        .unwrap();
    (path, commit)
}

fn wp12b_crash_core_at(
    runtime: &common::TestRuntime,
    config: &mut thala_daemon::config::DaemonConfig,
    point: &str,
) {
    config
        .inherited_env
        .insert("THALA_TEST_CRASH_AT".into(), point.into());
    let mut core = common::core_loop::spawn_core(runtime, config, "ri-wp12b-cleanup")
        .expect("spawn real Core subprocess at WP12b crash point");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before the crash point");
    let status = core.wait().expect("Core exits at configured crash point");
    assert!(!status.success(), "Core must abort at {point}");
    config.inherited_env.remove("THALA_TEST_CRASH_AT");
}

#[test]
fn s17f_k8_core_crash_after_candidate_acceptance_precedes_ref_intent() {
    use thala_domain::git_operation::GitOperationKind;
    use thala_domain::ports::GitHistoryPort;

    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let (worktree_path, output_commit) =
        wp12b_launch_builder_output(&runtime, &config, &connection, &job, "k8-output.txt");

    wp12b_crash_core_at(
        &runtime,
        &mut config,
        "core_candidate_accepted_before_ref_intent",
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let accepted = facts
        .candidates
        .iter()
        .find(|candidate| {
            matches!(
                candidate.lineage.origin,
                thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                    if origin == &job.r#ref
            )
        })
        .expect("K8 commits candidate acceptance before the crash");
    assert!(accepted.accepted.is_some());
    let accepted_candidate = accepted.id.clone();
    assert!(
        facts.candidate_refs.is_empty(),
        "K8 has no candidate ref yet"
    );
    assert!(
        worktree_path.is_dir(),
        "K8 retains the worktree before ref intent"
    );
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let output_tree = git.tree_of(&output_commit).unwrap();
    git.run_with_timeout(["gc", "--prune=now"], std::time::Duration::from_secs(30))
        .unwrap();
    git.run_with_timeout(
        [
            "cat-file",
            "-e",
            &format!("{}^{{tree}}", output_tree.as_ref()),
        ],
        std::time::Duration::from_secs(10),
    )
    .expect("builder branch ref keeps K8's accepted tree readable");
    let execution_count = Path::new(&config.paths.runtime_root)
        .join("fake-execution-counts")
        .join(format!("{}@{}.count", job.r#ref.job, job.r#ref.attempt));
    assert_eq!(fs::read_to_string(execution_count).unwrap().trim(), "1");

    common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_010).unwrap();
    let before_ref = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(
        worktree_path.is_dir(),
        "condition (3) is false before the candidate ref exists"
    );
    assert!(before_ref
        .worktrees
        .iter()
        .filter(|record| record.intent.job == job.r#ref)
        .all(|record| !record.is_deleted()));

    let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
        .expect("restart Core to derive the missing K8 candidate-ref operation");
    replacement.wait_for_runtime_identity().unwrap();
    assert!(
        common::poll_until(std::time::Duration::from_secs(10), || {
            thala_store::facts::load_claim_facts(&connection, &job.claim)
                .ok()
                .is_some_and(|facts| {
                    facts.candidate_refs.iter().any(|record| {
                        record.candidate == accepted_candidate && record.recycled_by.is_none()
                    }) && facts.git_operations.iter().any(|operation| {
                        operation.kind == GitOperationKind::CreateCandidateRef
                            && matches!(
                                operation.result,
                                Some(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
                            )
                    })
                })
        }),
        "replacement Core derives and persists K8's candidate-ref operation"
    );
    replacement.request_stop().unwrap();
    assert!(replacement.wait().unwrap().success());
    let candidate_prefix = format!("refs/thala/candidates/{}/", job.claim);
    assert_eq!(
        git.for_each_ref(&candidate_prefix).unwrap(),
        vec![(
            format!("{candidate_prefix}{accepted_candidate}"),
            output_commit.clone()
        )]
    );
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        std::slice::from_ref(&output_commit),
        std::slice::from_ref(&worktree_path),
    );
}

/// Waits for a child that is still making progress. The stall limit restarts whenever `progress`
/// changes (daemon stderr grew or the store advanced); `total_limit` bounds the whole wait.
fn wait_for_child_with_progress<P: PartialEq>(
    child: &mut std::process::Child,
    description: &str,
    stall_limit: std::time::Duration,
    total_limit: std::time::Duration,
    mut progress: impl FnMut(&mut std::process::Child) -> P,
) -> std::process::ExitStatus {
    let started = std::time::Instant::now();
    let mut last_progress = progress(child);
    let mut last_change = std::time::Instant::now();
    loop {
        if let Some(status) = child
            .try_wait()
            .unwrap_or_else(|error| panic!("could not poll {description}: {error}"))
        {
            return status;
        }
        let current = progress(child);
        if current != last_progress {
            last_progress = current;
            last_change = std::time::Instant::now();
        }
        let stalled = last_change.elapsed() >= stall_limit;
        let overall = started.elapsed() >= total_limit;
        if stalled || overall {
            let reason = if stalled {
                format!("no progress for {stall_limit:?}")
            } else {
                format!("exceeded the total limit {total_limit:?}")
            };
            let stderr = common::daemon::stderr_text(child);
            let _ = child.kill();
            let cleanup_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < cleanup_deadline {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out waiting for {description} ({reason}); daemon stderr:\n{stderr}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn s17f_k10_crash_after_deleted_before_remove_retries_remove_on_startup() {
    use std::time::Duration;
    use thala_domain::git_operation::{GitOperationKind, GitOperationResult};

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let (path, output_commit) =
        wp12b_launch_builder_output(&runtime, &config, &connection, &job, "k10-output.txt");
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        "ri-wp12b-cleanup",
        "tree_exited",
    )
    .expect("K10 records the completed builder process tree");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
        .expect("spawn real Core to collect and retain the builder output");
    core.wait_for_runtime_identity().unwrap();
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            thala_store::facts::load_claim_facts(&connection, &job.claim)
                .ok()
                .is_some_and(|facts| {
                    facts.candidates.iter().any(|candidate| {
                        candidate.accepted.is_some()
                            && matches!(
                                candidate.lineage.origin,
                                thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                                    if origin == &job.r#ref
                            )
                    }) && facts.git_operations.iter().any(|operation| {
                        operation.kind == GitOperationKind::CreateCandidateRef
                            && matches!(
                                operation.result,
                                Some(GitOperationResult::Succeeded { .. })
                            )
                    }) && !facts.candidate_refs.is_empty()
                })
        }),
        "K10's real Core harvest must accept the output and persist its candidate ref"
    );
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    let candidate_refs = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .candidate_refs;
    assert_eq!(candidate_refs.len(), 1);
    thala_store::write::cancel_claim(
        &connection,
        &job.claim,
        "K10 real builder cleanup",
        1_800_000_001,
        0,
    )
    .expect("close the claim after real candidate acceptance");

    let epoch_file = runtime.root.path().join("k10-runtime-epoch.txt");
    fs::write(&epoch_file, b"ri-wp12b-cleanup").unwrap();
    let epoch_path = epoch_file.to_string_lossy().into_owned();
    let mut daemon = common::daemon::spawn_daemon_with_env(
        &runtime,
        &config,
        &[
            ("THALA_CRASH_POINT", "worktree_after_deleted_before_remove"),
            ("THALA_TEST_RUNTIME_EPOCH_FILE", &epoch_path),
        ],
    )
    .unwrap();
    // The daemon's stderr goes to a log file (see `common::daemon::spawn_with_stderr_log`).
    let progress_db =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    let status = wait_for_child_with_progress(
        daemon.child(),
        "K10 daemon crash point",
        Duration::from_secs(30),
        Duration::from_secs(120),
        |child| {
            let store_sequence: i64 = progress_db
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            (common::daemon::stderr_text(child).len(), store_sequence)
        },
    );
    let stderr = common::daemon::stderr_text(&daemon);
    assert!(
        !status.success(),
        "daemon must abort after durable Deleted and before remove"
    );
    assert!(
        !stderr.contains("daemon error:"),
        "crash fixture must reach its armed crash point, stderr: {stderr}"
    );
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGABRT),
        "daemon must stop by the configured abort point"
    );
    assert!(
        path.exists(),
        "crash point must leave the worktree in place"
    );

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(
        facts
            .candidate_refs
            .iter()
            .any(|record| record.recycled_by.is_none()),
        "K10 candidate ref remains durable across the daemon crash"
    );
    let mut restarted = common::daemon::spawn_daemon_with_env(
        &runtime,
        &config,
        &[("THALA_TEST_RUNTIME_EPOCH_FILE", &epoch_path)],
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while path.exists() {
        if let Some(status) = restarted.try_wait().unwrap() {
            panic!("restarted daemon exited before removing the worktree: {status}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restarted daemon did not retry worktree removal"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if restarted.try_wait().unwrap().is_none() {
        restarted.kill().unwrap();
    }
    let _ = wait_for_child_with_timeout(
        restarted.child(),
        "K10 restarted daemon shutdown",
        Duration::from_secs(30),
    );
    assert!(
        !path.exists(),
        "a full daemon restart retries the durable removal"
    );
    let events = {
        let worktree_id = format!("{}@{}", job.r#ref.job, job.r#ref.attempt);
        let mut statement = connection
            .prepare("SELECT kind FROM worktree_events WHERE worktree_id = ?1 ORDER BY seq")
            .unwrap();
        statement
            .query_map([worktree_id.as_str()], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(events, ["intended", "created", "deleted"]);
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        std::slice::from_ref(&output_commit),
        &[],
    );
}

#[test]
fn s17f_k_shared_tree_assertion_detects_loss_after_last_ref_is_removed() {
    use std::time::Duration;
    use thala_domain::ports::GitHistoryPort;

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let (path, output_commit) =
        wp12b_launch_builder_output(&runtime, &config, &connection, &job, "negative-tree.txt");
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let output_tree = git.tree_of(&output_commit).unwrap();
    let final_ref = format!("refs/thala/candidates/{}/negative-retention", job.claim);
    git.run_with_timeout(
        ["update-ref", &final_ref, output_commit.as_ref()],
        Duration::from_secs(10),
    )
    .expect("retain the output through one explicit candidate ref");
    assert!(git
        .run_with_timeout(
            [
                "cat-file",
                "-e",
                &format!("{}^{{tree}}", output_tree.as_ref())
            ],
            Duration::from_secs(10),
        )
        .is_ok());

    git.worktree_remove(&path).unwrap();
    git.run_with_timeout(["update-ref", "-d", &final_ref], Duration::from_secs(10))
        .expect("remove the final candidate ref retaining the builder output");
    git.run_with_timeout(
        ["reflog", "expire", "--expire=now", "--all"],
        Duration::from_secs(10),
    )
    .expect("expire reflogs after removing the final output ref");
    assert!(
        !common::worktree_cleanup::produced_trees_readable_after_gc(&git, &[output_tree]),
        "the shared post-cleanup assertion detects a tree lost after its final ref is removed"
    );
}

#[test]
fn s17f_k9_crash_after_candidate_ref_before_deleted_retries_deletion() {
    run_k9_crash_after_candidate_ref_before_deleted(false);
}

#[test]
fn s17f_k9_crash_after_candidate_ref_before_deleted_retries_deletion_other_process() {
    run_k9_crash_after_candidate_ref_before_deleted(true);
}

fn run_k9_crash_after_candidate_ref_before_deleted(kill_core_at_cut: bool) {
    use std::time::Duration;
    use thala_domain::git_operation::{GitOperationKind, GitOperationResult};
    use thala_git::cli::GitCli;

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides fake scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["write_file"] = serde_json::json!("k9-output.txt");
    scenario["write_content"] = serde_json::json!("accepted builder output\n");
    scenario["git_actions"] = serde_json::json!([
        ["add", "k9-output.txt"],
        ["commit", "--quiet", "-m", "accepted builder output"]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-wp12b-cleanup", &job)
            .expect("launch the builder using the plan's declared build stage");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());
    let path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let source_commit = git.head_commit(&path).unwrap().unwrap();
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        "ri-wp12b-cleanup",
        "tree_exited",
    )
    .expect("record mechanical builder exit");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
        .expect("spawn real Core to collect and accept the K9 builder output");
    core.wait_for_runtime_identity()
        .expect("K9 Core publishes its runtime identity");
    assert!(
        common::poll_until(Duration::from_secs(10), || {
            thala_store::facts::load_claim_facts(&connection, &job.claim)
                .ok()
                .is_some_and(|facts| {
                    facts.candidates.iter().any(|candidate| {
                        candidate.accepted.is_some()
                            && matches!(
                                candidate.lineage.origin,
                                thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                                    if origin == &job.r#ref
                            )
                    }) && facts
                        .candidate_refs
                        .iter()
                        .any(|reference| reference.recycled_by.is_none())
                        && facts.git_operations.iter().any(|operation| {
                            operation.kind == GitOperationKind::CreateCandidateRef
                                && matches!(
                                    operation.result,
                                    Some(GitOperationResult::Succeeded { .. })
                                )
                        })
                })
        }),
        "K9 real Core harvest must accept the builder output and persist its candidate ref"
    );
    core.request_stop()
        .expect("stop K9 Core after real harvest");
    assert!(core.wait().expect("wait for K9 Core").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts
        .plan
        .as_ref()
        .is_some_and(|plan| plan.stages.iter().any(|stage| stage.id == job.stage)));
    assert_eq!(facts.candidate_refs.len(), 1);

    thala_store::write::cancel_claim(
        &connection,
        &job.claim,
        "K9 cleanup fixture close",
        1_800_000_001,
        0,
    )
    .unwrap();
    assert!(
        path.is_dir(),
        "candidate output remains available before cleanup"
    );

    let mut other_core = if kill_core_at_cut {
        let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
            .expect("spawn the other Core before daemon K9 reconciliation");
        core.wait_for_runtime_identity()
            .expect("other Core publishes its process identity");
        Some(core)
    } else {
        None
    };

    let config_path = runtime.root.path().join("k9-reconcile-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let pause_dir = runtime.root.path().join("k9-pause");
    let pause_point = thala_daemon::crash_point::CrashPoint::WorktreeAfterRefPersistedBeforeDeleted;
    let mut daemon_env = vec![(
        "THALA_CRASH_POINT",
        "worktree_after_ref_persisted_before_deleted",
    )];
    if kill_core_at_cut {
        daemon_env.push((
            "THALA_TEST_PAUSE_AT",
            "worktree_after_ref_persisted_before_deleted",
        ));
        daemon_env.push((
            "THALA_TEST_PAUSE_DIR",
            pause_dir.to_str().expect("pause path is UTF-8"),
        ));
    }
    let mut crashing_daemon = common::daemon::spawn_daemon_with_env(&runtime, &config, &daemon_env)
        .expect("spawn daemon with K9 crash point");
    if let Some(mut other_core) = other_core.take() {
        wait_for_cut_pause(&pause_dir, pause_point);
        other_core
            .kill()
            .expect("externally kill the other Core while daemon is paused at K9");
        assert!(
            !other_core.wait().unwrap().success(),
            "the other Core must be confirmed dead before releasing daemon"
        );
        fs::write(pause_release_path(&pause_dir, pause_point), b"release").unwrap();
    }
    let status = wait_for_child_with_timeout(
        crashing_daemon.child(),
        "K9 daemon crash point",
        Duration::from_secs(30),
    );
    assert!(
        !status.success(),
        "daemon should abort between ref persistence and Deleted"
    );
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGABRT),
        "K9 must reach the armed crash point"
    );
    assert!(
        path.is_dir(),
        "K9 leaves the worktree intact before Deleted"
    );
    let mut restarted = common::daemon::spawn_daemon(&runtime, &config)
        .expect("restart the daemon with the same RuntimePaths");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while path.exists() {
        if let Some(status) = restarted.try_wait().unwrap() {
            panic!("restarted daemon exited before removing the worktree: {status}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restarted daemon did not finish the K9 cleanup chain"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if restarted.try_wait().unwrap().is_none() {
        restarted.kill().unwrap();
    }
    let _ = wait_for_child_with_timeout(
        restarted.child(),
        "K9 restarted daemon shutdown",
        Duration::from_secs(30),
    );
    common::worktree_cleanup::terminate_recorded_core(&runtime)
        .expect("reap a Core child owned by the restarted test daemon");
    assert!(!path.exists(), "restarted daemon completes K9 deletion");
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let record = facts
        .worktrees
        .iter()
        .find(|record| record.intent.job == job.r#ref)
        .expect("registered builder worktree remains in history");
    assert!(record.is_deleted());
    if kill_core_at_cut {
        // The previous daemon's identity remains after its Core is killed. Clear it so the
        // CoreProcess helper cannot mistake that stale identity for the replacement process.
        let core_identity_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
        if core_identity_path.exists() {
            fs::remove_file(core_identity_path).unwrap();
        }
        let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp12b-cleanup")
            .expect("restart the killed Core after K9 daemon recovery");
        replacement
            .wait_for_runtime_identity()
            .expect("replacement Core publishes its process identity");
        replacement
            .wait_for_first_tick()
            .expect("replacement Core completes at least one tick of its own");
        replacement.request_stop().unwrap();
        let status = replacement.wait().unwrap();
        assert!(
            status.success(),
            "replacement Core exited unsuccessfully: {status}"
        );
    }
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        std::slice::from_ref(&source_commit),
        &[],
    );
}

#[test]
fn s17f_k9_crash_child() {
    let Ok(config_path) = std::env::var("THALA_K9_RECONCILE_CONFIG") else {
        return;
    };
    let config: thala_daemon::config::DaemonConfig =
        serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    thala_daemon::crash_point::arm(Some(
        thala_daemon::crash_point::CrashPoint::WorktreeAfterRefPersistedBeforeDeleted,
    ));
    let _ = thala_daemon::worktree::worktree_reconcile(&config, &connection, 1_800_000_002);
}

#[test]
fn s11_7_crash_after_runtime_json_before_sqlite() {
    let _ = assert_real_launch_crash_is_adopted(
        thala_daemon::crash_point::CrashPoint::LaunchAfterRuntimeObservedBeforeSqlite,
    );
}

#[test]
fn s11_7_synthetic_crash_after_spawn_recovery() {
    let (runtime, config, connection, job, runtime_record) = ready_runtime_fixture();
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut doctor_entries,
        &RecoveryProcessTree { alive: true },
    )
    .unwrap();

    let recovered = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert_eq!(
        recovered.state,
        JobState::Launched(runtime_record.envelope.clone())
    );
    assert!(doctor_entries.is_empty());
    assert!(Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("launch.json")
        .is_file());
}

#[test]
fn s11_7_synthetic_crash_after_runtime_json_recovery() {
    let (_runtime, config, connection, job, runtime_record) = ready_runtime_fixture();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut Vec::new(),
        &RecoveryProcessTree { alive: true },
    )
    .unwrap();
    let recovered = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert_eq!(
        recovered.state,
        JobState::Launched(runtime_record.envelope.clone())
    );
}

fn assert_real_launch_crash_is_adopted(
    point: thala_daemon::crash_point::CrashPoint,
) -> (
    common::TestRuntime,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::ids::ClaimId,
    Vec<thala_domain::job::JobRef>,
    Vec<thala_domain::ids::CommitId>,
) {
    use std::time::{Duration, Instant};
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .expect("load launch-crash fixture runtime identity")
        .expect("launch-crash fixture records a runtime identity");
    let scenario_path = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["sleep_ms"] = serde_json::json!(2_500);
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["write_file"] = serde_json::json!("launch-crash-output.txt");
    scenario["write_content"] = serde_json::json!("launch crash retained builder output\n");
    scenario["git_actions"] = serde_json::json!([
        ["add", "launch-crash-output.txt"],
        [
            "commit",
            "--quiet",
            "-m",
            "launch crash retained builder output"
        ]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let status = common::launch_recovery::crash_launch_subprocess_under_instance(
        &runtime,
        &config,
        &discovery,
        point,
        &runtime_instance.runtime_instance_id,
    )
    .unwrap_or_else(|error| {
        panic!(
            "launch crash subprocess failed to start at {point:?}: {error}; {}",
            common::wp7::runtime_directory_diagnostic(&runtime_dir)
        )
    });
    assert!(
        !status.success(),
        "launch subprocess did not abort at {point:?}; {}",
        common::wp7::runtime_directory_diagnostic(&runtime_dir)
    );

    let runtime_path = runtime_dir.join("runtime.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !runtime_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "wrapper did not write runtime.json; {}",
            common::wp7::runtime_directory_diagnostic(&runtime_dir)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_path).unwrap();

    #[cfg(unix)]
    let process_tree = thala_daemon::platform::unix::process_tree_port(Default::default());
    #[cfg(windows)]
    let process_tree = thala_daemon::platform::windows::process_tree_port(Default::default());
    // wrapper 寫出 runtime.json 後還要建立日誌檔、量測 worktree 才啟動 agent；測試用的命令列沒有 nonce，
    // 要等底下有子程序才判得出 Alive。每 10 毫秒檢查一次，10 秒內得到 Alive 就往下；
    // terminal.json 已出現（wrapper 已結束）仍不是 Alive 就失敗。
    let alive_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let inspected = thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime_record);
        if inspected == thala_domain::job::InspectOutcome::Alive {
            break;
        }
        assert!(
            Instant::now() < alive_deadline && !runtime_dir.join("terminal.json").is_file(),
            "the wrapper must remain live across the launcher's abort; last inspect: {inspected:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert!(doctor_entries.is_empty());
    let adopted = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert!(matches!(adopted.state, JobState::Launched(_)));
    let terminal_path = runtime_dir.join("terminal.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !terminal_path.is_file() {
        assert!(Instant::now() < deadline, "adopted wrapper did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    let count_path = Path::new(config.inherited_env.get("THALA_FAKE_EXEC_COUNT").unwrap());
    assert_eq!(read_fake_exec_count(count_path, &runtime_dir), "1");
    common::worktree_cleanup::harvest_with_core_at_cut(
        &runtime,
        &config,
        &connection,
        &job.r#ref,
        &runtime_record.envelope.runtime_instance_id,
    )
    .expect("real Core collects the adopted wrapper at the synchronized cut point");
    let worktree_path = Path::new(&config.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let produced_commit = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&worktree_path)
        .unwrap()
        .expect("the adopted builder leaves a real output commit for E7 cleanup checks");
    (
        runtime,
        connection,
        job.claim,
        vec![job.r#ref],
        vec![produced_commit],
    )
}

#[test]
fn s11_7_adopt_after_job_already_finished() {
    let (runtime, config, connection, job, runtime_record) = ready_runtime_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let terminal = TerminalRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        runtime_instance_id: runtime_record.envelope.runtime_instance_id.clone(),
        nonce: runtime_record.envelope.nonce.clone(),
        exit_code: Some(0),
        timed_out: false,
        stragglers_killed: 0,
        rate_limit_retry_after_secs: None,
        quota_windows: Vec::new(),
        observed_agent_model: Some(job.agent_model.clone()),
        payload: None,
        failure_markers: Default::default(),
        used_skills: Vec::new(),
        skill_usage_reported: false,
        skills_after: Vec::new(),
        build_location: None,
        workspace_check: None,
    };
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("terminal.json"), &terminal)
        .unwrap();

    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-wp7-recovery",
        &mut Vec::new(),
        &RecoveryProcessTree { alive: false },
    )
    .unwrap();
    let recovered = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert_eq!(recovered.state, JobState::Launched(runtime_record.envelope));
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Terminal { .. }
    ));
    assert_eq!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::AlreadyCollected
    );
}

fn ready_runtime_fixture() -> (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::job::Job,
    RuntimeRecord,
) {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = "ri-wp7-recovery".into();
    launch.isolation = JobIsolation::SameUidOptIn;
    launch.job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt))
        .to_string_lossy()
        .into_owned();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: launch.runtime_instance_id.clone(),
        pid: 9021,
        process_start_time: 9022,
        process_group_id: 9023,
        nonce: launch.nonce.clone(),
    };
    #[cfg(unix)]
    let process_tree = ProcessTreeRef::ProcessGroup {
        pgid: envelope.process_group_id,
    };
    #[cfg(windows)]
    let process_tree = ProcessTreeRef::JobObject {
        name: thala_daemon::platform::windows::job_object_name(&launch),
    };
    let runtime_record = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope,
        resolved_agent_model: job.agent_model.clone(),
        process_tree,
        isolation: JobIsolation::SameUidOptIn,
        launched_unix: 1_800_000_000,
    };
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("launch.json"), &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("runtime.json"), &runtime_record)
        .unwrap();
    (runtime, config, connection, job, runtime_record)
}
