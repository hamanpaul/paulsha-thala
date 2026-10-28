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
fn wp9_gap_05_cancel_running_job_terminates_tree_and_result_is_history_only() {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{DecisionId, Seq};
    use thala_domain::worktree::WorktreeFacts;
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = common::TestRuntime::new().expect("isolated cancellation runtime");
    let release = runtime.root.path().join("wp13-cli-cancel-release");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release,
            "wait_timeout_ms": 60_000
        }))
        .expect("write isolated fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex environment"),
    );
    let head = common::wp13::live_repo_head(&runtime);
    let mut facts = ClaimFactsBuilder::new("claim-wp13-cli-cancel").build();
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
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .expect("install launchable Ready builder");
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let plan = facts.plan.as_ref().expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let decision_id = DecisionId::from("decision-wp13-cli-cancel-adopt");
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
            seq: Seq(u64::try_from(next_seq).unwrap()),
        },
    )
    .unwrap();
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision_id, &|_| {
        true
    })
    .unwrap();
    drop(connection);
    config.tick_interval_ms = 10;
    let mut daemon = common::daemon::spawn_daemon_with_env(
        &runtime,
        &config,
        &[("THALA_TEST_DAEMON_TICK_INTERVAL_MS", "10")],
    )
    .expect("start real daemon and its real Core");
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_path = runtime_dir.join("runtime.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    let runtime_record: RuntimeRecord = loop {
        if runtime_path.is_file() {
            break thala_daemon::envelope_io::read_json(&runtime_path).unwrap();
        }
        assert!(
            Instant::now() < deadline,
            "real daemon did not launch the Ready builder; daemon={:?}; stderr={:?}; wrapper stderr={:?}; files={:?}",
            daemon.try_wait(),
            common::daemon::stderr_text(&daemon),
            fs::read_to_string(runtime_dir.join("stderr.log")),
            fs::read_dir(&runtime_dir).map(|entries| entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .collect::<Vec<_>>())
        );
        thread::sleep(Duration::from_millis(10));
    };

    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "cancel",
            job.claim.as_ref(),
            "--reason",
            "測試取消執行中的 builder",
        ],
    )
    .unwrap();
    assert!(output.status.success(), "thala cancel failed: {output:?}");
    let database =
        thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
    let mut accepted_history_only = false;
    let mut exit_row_count = 0_i64;
    let mut cleanup = Err(vec!["daemon cleanup has not completed".to_owned()]);
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        accepted_history_only = database
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM job_results WHERE job_id = ?1 AND attempt = ?2 AND acceptance = 'history_only')",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get::<_, bool>(0),
            )
            .unwrap();
        exit_row_count = database
            .query_row(
                "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2 AND runtime_instance_id = ?3",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt, runtime_record.envelope.runtime_instance_id],
                |row| row.get(0),
            )
            .unwrap();
        let collected = thala_store::facts::load_claim_facts(&database, &job.claim).unwrap();
        let git = thala_git::cli::GitCli::open(&config.repo_dir).unwrap();
        let branch_prefix = format!("thala/{}/", job.claim);
        let local_branches = git
            .local_branches(&branch_prefix)
            .unwrap()
            .into_iter()
            .collect();
        let temporary_ref_prefix = format!("refs/thala/ship/{}/", job.claim);
        let temporary_refs = git
            .for_each_ref(&temporary_ref_prefix)
            .unwrap()
            .into_iter()
            .map(|(reference, _)| reference)
            .collect::<BTreeSet<_>>();
        cleanup = thala_domain::worktree::cleanup_zero(&WorktreeFacts {
            worktrees: collected.worktrees,
            local_branches,
            temporary_refs,
        });
        if accepted_history_only && exit_row_count == 1 && cleanup == Ok(()) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        exit_row_count, 1,
        "daemon must durably observe the terminated process tree"
    );
    assert!(
        accepted_history_only,
        "real Core must collect the result as HistoryOnly"
    );
    // WP13 half: this Cleanup Zero assertion depends on WP12b's daemon worktree_reconcile loop.
    assert_eq!(
        cleanup,
        Ok(()),
        "daemon reconciliation must reach Cleanup Zero"
    );
    let _ = daemon.kill();
    let _ = daemon.wait();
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

fn copilot_runtime_fixture(
    runtime: &common::TestRuntime,
) -> (
    PathBuf,
    RuntimeRecord,
    CancelIntent,
    HarnessCommandTable,
    ProcessPort,
    Arc<AtomicBool>,
) {
    let (directory, mut record, intent, _codex_table) = runtime_record(runtime);
    record.resolved_agent_model.harness = "copilot".into();
    let config = common::daemon_config(runtime).unwrap();
    let copilot_table = config
        .harness_tables
        .into_iter()
        .find(|table| table.harness == HarnessKind::Copilot)
        .unwrap();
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
    (directory, record, intent, copilot_table, port, killed)
}

#[test]
fn m5_cop7_cancel_process_tree_accepts_copilot_table_and_kills_tree() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, record, intent, copilot_table, port, killed) =
        copilot_runtime_fixture(&runtime);

    let sent = thala_daemon::cancel::cancel_process_tree(
        &directory,
        &record,
        &intent,
        Some(&copilot_table),
        true,
        &port,
        1,
    )
    .unwrap();

    assert!(sent);
    assert!(directory.join("cancel.json").is_file());
    assert!(killed.load(Ordering::SeqCst));
}

#[test]
fn m5_cop7_cancel_runtime_accepts_copilot_runtime_and_kills_tree() {
    let runtime = common::TestRuntime::new().unwrap();
    let (directory, record, intent, copilot_table, port, killed) =
        copilot_runtime_fixture(&runtime);

    let sent = thala_daemon::cancel::cancel_runtime(
        &directory,
        &record,
        &intent,
        &copilot_table,
        true,
        &port,
        1,
    )
    .unwrap();

    assert!(sent);
    assert!(directory.join("cancel.json").is_file());
    assert!(killed.load(Ordering::SeqCst));
}
