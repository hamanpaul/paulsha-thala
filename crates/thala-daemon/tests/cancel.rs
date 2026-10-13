#![cfg(feature = "test-support")]

mod common;

use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use thala_daemon::agents::HarnessCommandTable;
use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::agent::HarnessKind;
use thala_domain::decision::DecisionOrigin;
use thala_domain::ids::NonEmptyString;
use thala_domain::job::{
    CancelIntent, CancelReason, InspectOutcome, ProcessFacts, ProcessTreeRef, RediscoverFacts,
    RediscoverOutcome, RuntimeEnvelope, RuntimeRecord,
};

struct ProcessPort {
    facts: ProcessFacts,
    killed: Arc<AtomicBool>,
    cancel_path: PathBuf,
}

impl ProcessTreePort for ProcessPort {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<Child, LaunchError> {
        unreachable!("cancel handling must not spawn a wrapper")
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        self.facts.clone()
    }

    fn nonce_process_exists(
        &self,
        _nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        None
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        assert!(
            self.cancel_path.is_file(),
            "kill must follow durable cancel intent"
        );
        self.killed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), LaunchError> {
        unreachable!("launched runtime cancellation uses kill_tree")
    }
}

fn runtime_record(
    runtime: &common::TestRuntime,
) -> (
    std::path::PathBuf,
    RuntimeRecord,
    CancelIntent,
    HarnessCommandTable,
) {
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let config = common::daemon_config(runtime).unwrap();
    let launch = common::daemon::prompt_launch(runtime, &scenario).unwrap();
    let intent = CancelIntent {
        job: launch.job.clone(),
        reason: CancelReason::ClaimRejected,
        detail: NonEmptyString::new("cancel test").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 10,
            process_start_time: 11,
            process_group_id: 10,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 10 },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    let table = config
        .harness_tables
        .into_iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let directory = runtime.root.path().join("cancel-runtime");
    (directory, record, intent, table)
}

#[test]
fn s11_cancel_intent_is_durable_before_a_live_tree_is_killed() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, record, intent, table) = runtime_record(&runtime);
    let port = ProcessPort {
        facts: ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(true),
            nonce_matches: Some(true),
            tree_member_count: Some(1),
        },
        killed: Arc::new(AtomicBool::new(false)),
        cancel_path: directory.join("cancel.json"),
    };

    let sent =
        thala_daemon::cancel::cancel_runtime(&directory, &record, &intent, &table, true, &port, 1)
            .unwrap();

    assert!(sent);
    let stored: CancelIntent =
        thala_daemon::envelope_io::read_json(directory.join("cancel.json")).unwrap();
    assert_eq!(stored, intent);
}

#[test]
fn s11_cancel_does_not_kill_a_tree_that_is_not_alive() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, record, intent, table) = runtime_record(&runtime);
    let killed = Arc::new(AtomicBool::new(false));
    let port = ProcessPort {
        facts: ProcessFacts {
            readable: true,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: Some(0),
        },
        killed: Arc::clone(&killed),
        cancel_path: directory.join("cancel.json"),
    };

    let sent =
        thala_daemon::cancel::cancel_runtime(&directory, &record, &intent, &table, true, &port, 1)
            .unwrap();

    assert!(!sent);
    assert!(!killed.load(Ordering::SeqCst));
    assert_eq!(
        thala_domain::job::inspect_outcome(&port.facts),
        InspectOutcome::Exited
    );
}

#[test]
fn m3_wp7_local_gate_cancel_uses_process_tree_without_harness_adapter() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, mut record, intent, _table) = runtime_record(&runtime);
    record.resolved_agent_model.harness = "local_gate".to_owned();
    let killed = Arc::new(AtomicBool::new(false));
    let port = ProcessPort {
        facts: ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(true),
            nonce_matches: Some(true),
            tree_member_count: Some(1),
        },
        killed: Arc::clone(&killed),
        cancel_path: directory.join("cancel.json"),
    };

    let sent = thala_daemon::cancel::cancel_process_tree(
        &directory, &record, &intent, None, false, &port, 1,
    )
    .unwrap();

    assert!(sent);
    assert!(killed.load(Ordering::SeqCst));
    let stored: CancelIntent =
        thala_daemon::envelope_io::read_json(directory.join("cancel.json")).unwrap();
    assert_eq!(stored, intent);
}

#[test]
fn c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, record, intent, table) = runtime_record(&runtime);
    let killed = Arc::new(AtomicBool::new(false));
    let port = ProcessPort {
        facts: ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(false),
            nonce_matches: Some(false),
            tree_member_count: Some(0),
        },
        killed: Arc::clone(&killed),
        cancel_path: directory.join("cancel.json"),
    };

    let sent =
        thala_daemon::cancel::cancel_runtime(&directory, &record, &intent, &table, true, &port, 1)
            .unwrap();

    assert!(!sent);
    assert!(!killed.load(Ordering::SeqCst));
    assert_eq!(
        thala_domain::job::inspect_outcome(&port.facts),
        InspectOutcome::ForeignProcess
    );
    assert!(directory.join("cancel.json").is_file());
}

#[test]
fn c8_pid_reuse_cancel_never_signals_and_records_process_tree_exit() {
    use thala_domain::job::JobStateKind;
    use thala_domain::projection::DoctorEntry;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let current_instance = thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "cancel-pid-reuse-epoch",
        100,
    )
    .unwrap();
    let scenario = std::path::Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_SCENARIO")
            .expect("test fixture has a fake harness scenario"),
    );
    let mut launch = common::daemon::prompt_launch(&runtime, scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = current_instance.runtime_instance_id.clone();
    let record = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: current_instance.runtime_instance_id.clone(),
            pid: 10,
            process_start_time: 11,
            process_group_id: 10,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: job.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 10 },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &record.envelope, 100).unwrap();
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::ClaimRejected,
        detail: NonEmptyString::new("PID reuse cancellation fixture").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    let directory = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    std::fs::create_dir_all(&directory).unwrap();
    let killed = Arc::new(AtomicBool::new(false));
    let port = ProcessPort {
        facts: ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(false),
            nonce_matches: Some(false),
            tree_member_count: Some(0),
        },
        killed: Arc::clone(&killed),
        cancel_path: directory.join("cancel.json"),
    };

    assert!(!thala_daemon::cancel::cancel_runtime(
        &directory, &record, &intent, table, true, &port, 1
    )
    .unwrap());
    assert!(!killed.load(Ordering::SeqCst));
    let outcome = thala_domain::job::rediscover_decision(&RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: Some(record.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(InspectOutcome::ForeignProcess),
        nonce_process_found: None,
        current_runtime_instance_id: current_instance.runtime_instance_id.clone(),
        cancel_requested: true,
    });
    assert_eq!(outcome, RediscoverOutcome::ExitedWithoutTerminal);
    let mut doctor_entries: Vec<DoctorEntry> = Vec::new();
    thala_daemon::rediscover::record_outcome(
        &connection,
        &job.claim,
        &job.r#ref,
        Some(&record),
        outcome,
        Some(InspectOutcome::ForeignProcess),
        &current_instance.runtime_instance_id,
        &mut doctor_entries,
    )
    .unwrap();

    assert!(doctor_entries.is_empty());
    let exit_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exit_count, 1);
}

#[cfg(unix)]
#[test]
fn s11_2_linux_process_group_kill_reaches_grandchildren_and_records_exit_fact() {
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, JobStateKind, RediscoverFacts};

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let descendant_ready = runtime.root.path().join("fake-harness-descendant.pid");
    config.inherited_env.insert(
        "THALA_FAKE_DESCENDANT_READY".to_owned(),
        descendant_ready.to_string_lossy().into_owned(),
    );
    let scenario = std::path::Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_SCENARIO")
            .expect("fixture has a fake harness scenario"),
    );
    std::fs::write(
        scenario,
        serde_json::to_vec(&serde_json::json!({
            "paid_call": false,
            "spawn_descendant_secs": 30,
            "spawn_descendant_levels": 2,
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
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-pt1-cancel",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record_path = runtime_dir.join("runtime.json");
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_record_path).unwrap();
    let argv_log = std::path::Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_ARGV_LOG")
            .expect("fixture points the fake harness argv log at a temporary file"),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !argv_log.is_file() {
        assert!(
            Instant::now() < deadline,
            "fake harness did not start; terminal={:?}; stderr={:?}; runtime_dir={:?}; argv_log={}; wrapper={:?}",
            thala_daemon::envelope_io::read_json::<thala_domain::job::TerminalRecord>(
                runtime_dir.join("terminal.json")
            ),
            std::fs::read_to_string(runtime_dir.join("stderr.log")),
            std::fs::read_dir(&runtime_dir)
                .map(|entries| entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name())
                    .collect::<Vec<_>>()),
            argv_log.display(),
            wrappers[0].try_wait()
        );
        thread::sleep(Duration::from_millis(10));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !descendant_ready.is_file() {
        assert!(Instant::now() < deadline, "fake grandchild did not start");
        thread::sleep(Duration::from_millis(10));
    }
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let intent = CancelIntent {
        job: job.r#ref.clone(),
        reason: CancelReason::ClaimRejected,
        detail: NonEmptyString::new("PT1 end-to-end process tree cancellation").unwrap(),
        origin: DecisionOrigin::MainAgentCli,
    };
    assert!(thala_daemon::cancel::cancel_runtime(
        &runtime_dir,
        &runtime_record,
        &intent,
        table,
        true,
        &process_tree,
        1,
    )
    .unwrap());

    let deadline = Instant::now() + Duration::from_secs(5);
    let inspect = loop {
        let outcome = thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime_record);
        if matches!(outcome, thala_domain::job::InspectOutcome::Exited) {
            break outcome;
        }
        assert!(
            Instant::now() < deadline,
            "process tree did not become mechanically absent: {outcome:?}"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let terminal_path = runtime_dir.join("terminal.json");
    let terminal_present = terminal_path.is_file();
    let terminal_parseable =
        thala_daemon::envelope_io::read_json::<thala_domain::job::TerminalRecord>(&terminal_path)
            .is_ok_and(|terminal| {
                terminal.job == job.r#ref
                    && terminal.runtime_instance_id == runtime_record.envelope.runtime_instance_id
                    && terminal.nonce == runtime_record.envelope.nonce
            });
    let rediscover_facts = RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(runtime_record.clone()),
        sqlite_envelope: Some(runtime_record.envelope.clone()),
        terminal_present,
        terminal_parseable,
        inspect: Some(inspect),
        nonce_process_found: None,
        current_runtime_instance_id: runtime_record.envelope.runtime_instance_id.clone(),
        cancel_requested: true,
    };
    let outcome = thala_domain::job::rediscover_decision(&rediscover_facts);
    assert!(matches!(
        outcome,
        RediscoverOutcome::Harvestable | RediscoverOutcome::ExitedWithoutTerminal
    ));
    thala_daemon::rediscover::record_outcome(
        &connection,
        &job.claim,
        &job.r#ref,
        Some(&runtime_record),
        outcome,
        Some(inspect),
        &runtime_record.envelope.runtime_instance_id,
        &mut doctor_entries,
    )
    .unwrap();
    for wrapper in wrappers.drain(..) {
        let _ = common::wait_for_child(wrapper, Duration::from_secs(5)).unwrap();
    }

    let exit_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exit_count, 1);
}

#[test]
fn s11_cancel_unreadable_process_is_never_signalled() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, record, intent, table) = runtime_record(&runtime);
    let killed = Arc::new(AtomicBool::new(false));
    let port = ProcessPort {
        facts: ProcessFacts {
            readable: false,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: None,
        },
        killed: Arc::clone(&killed),
        cancel_path: directory.join("cancel.json"),
    };

    let sent =
        thala_daemon::cancel::cancel_runtime(&directory, &record, &intent, &table, true, &port, 1)
            .unwrap();

    assert!(!sent);
    assert!(!killed.load(Ordering::SeqCst));
    assert!(directory.join("cancel.json").is_file());
    assert_eq!(
        thala_domain::job::inspect_outcome(&port.facts),
        InspectOutcome::Unreadable
    );
}
