#![cfg(feature = "test-support")]

mod common;

use std::process::{Child, Command};
use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::job::{
    InspectOutcome, JobStateKind, ProcessFacts, RediscoverFacts, RediscoverOutcome,
    RuntimeInstanceSource, RuntimeRecord,
};

struct Probe(ProcessFacts);

impl ProcessTreePort for Probe {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<Child, LaunchError> {
        unreachable!("rediscovery must adopt, not spawn")
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        self.0.clone()
    }

    fn nonce_process_exists(
        &self,
        _nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        None
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        panic!("rediscovery never kills an alive job")
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), LaunchError> {
        panic!("a current launch is not cancelled by rediscovery")
    }
}

fn alive_facts() -> ProcessFacts {
    ProcessFacts {
        readable: true,
        leader_present: true,
        leader_start_time_matches: Some(true),
        nonce_matches: Some(true),
        tree_member_count: Some(1),
    }
}

#[test]
fn c8_c_reused_pid_is_foreign_after_recreate() {
    let cases = [
        (
            "matching identity remains alive",
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(true),
                nonce_matches: Some(true),
                tree_member_count: Some(1),
            },
            InspectOutcome::Alive,
        ),
        (
            "reused pid with no matching process is foreign",
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(false),
                nonce_matches: Some(false),
                tree_member_count: Some(0),
            },
            InspectOutcome::ForeignProcess,
        ),
        (
            "absent pid with an empty tree is exited",
            ProcessFacts {
                readable: true,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: Some(0),
            },
            InspectOutcome::Exited,
        ),
        (
            "unreadable proc data stays indeterminate",
            ProcessFacts {
                readable: false,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: None,
            },
            InspectOutcome::Unreadable,
        ),
    ];

    for (case, facts, expected) in cases {
        assert_eq!(
            thala_domain::job::inspect_outcome(&facts),
            expected,
            "{case}"
        );
    }
}

#[test]
fn s11_7_restart_rediscovery_reattaches_live_job_without_exit_fact() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 31,
            process_start_time: 32,
            process_group_id: 31,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 31 },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    let port = Probe(alive_facts());
    let outcome = thala_daemon::rediscover::inspect_runtime(&port, &record);
    assert_eq!(outcome, InspectOutcome::Alive);

    let facts = RediscoverFacts {
        job: launch.job.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: None,
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(outcome),
        nonce_process_found: None,
        current_runtime_instance_id: launch.runtime_instance_id.clone(),
        cancel_requested: false,
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&facts),
        RediscoverOutcome::Reattach
    );
    assert!(!thala_daemon::rediscover::record_confirmed_exit(
        &rusqlite::Connection::open_in_memory().unwrap(),
        &launch.job,
        &record,
        outcome,
        "tree_exited",
    )
    .unwrap());
}

#[test]
fn c8_c_instance_change_with_live_process_is_not_confirmed_absent() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture injects a fake harness scenario");
    let launch = common::daemon::prompt_launch(&runtime, std::path::Path::new(scenario)).unwrap();
    let old_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "previous-epoch",
        100,
    )
    .unwrap();
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: old_instance.runtime_instance_id.clone(),
            pid: 41,
            process_start_time: 42,
            process_group_id: 41,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model,
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 41 },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &record.envelope, 100).unwrap();

    let alive = thala_daemon::rediscover::inspect_runtime(&Probe(alive_facts()), &record);
    assert_eq!(alive, InspectOutcome::Alive);
    let live_facts = RediscoverFacts {
        job: launch.job.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: Some(record.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(alive),
        nonce_process_found: None,
        current_runtime_instance_id: "current-epoch-instance".into(),
        cancel_requested: false,
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&live_facts),
        RediscoverOutcome::KeepForDoctor
    );
    assert!(
        thala_store::write::record_runtime_instance(
            &connection,
            RuntimeInstanceSource::Injected,
            "current-epoch",
            101,
        )
        .is_err(),
        "a live old-epoch process must keep the runtime-instance gate closed"
    );
    assert_eq!(
        thala_store::facts::load_runtime_instance(&connection)
            .unwrap()
            .unwrap()
            .runtime_instance_id,
        old_instance.runtime_instance_id
    );
    let confirmed_absent = RediscoverFacts {
        inspect: Some(InspectOutcome::Exited),
        ..live_facts
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&confirmed_absent),
        RediscoverOutcome::ConfirmedAbsent
    );
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &record.envelope.runtime_instance_id,
        "runtime_instance_changed",
    )
    .unwrap();
    let new_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "current-epoch",
        102,
    )
    .unwrap();
    assert_ne!(
        new_instance.runtime_instance_id,
        old_instance.runtime_instance_id
    );
    let exit_reason: String = connection
        .query_row(
            "SELECT reason FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exit_reason, "runtime_instance_changed");

    let unreadable = thala_daemon::rediscover::inspect_runtime(
        &Probe(ProcessFacts {
            readable: false,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: None,
        }),
        &record,
    );
    assert_eq!(unreadable, InspectOutcome::Unreadable);
}

#[test]
fn c8_unreadable_process_keeps_worktree_and_reports_doctor() {
    use thala_domain::job::{JobIsolation, JobState};
    use thala_domain::projection::DoctorKind;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let claim_facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let stage = claim_facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id == job.stage))
        .unwrap();
    let intent = thala_domain::worktree::worktree_intent_for(
        &job.r#ref,
        stage,
        &job.claim,
        job.input.ship_candidate_input.as_ref(),
        &config.paths.worktree_root,
    );
    let mut diagnostics = Vec::new();
    let mut setup_doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &claim_facts.merge_queue.current_tip,
        JobIsolation::SameUidOptIn,
        &mut diagnostics,
        &mut setup_doctor,
    )
    .unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert!(setup_doctor.is_empty(), "{setup_doctor:?}");
    let worktree_path = std::path::PathBuf::from(&intent.path);
    assert!(worktree_path.is_dir());

    let instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "unreadable-process-epoch",
        100,
    )
    .unwrap();
    let scenario = std::path::Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_SCENARIO")
            .expect("fixture has a fake harness scenario"),
    );
    let mut launch = common::daemon::prompt_launch(&runtime, scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = instance.runtime_instance_id.clone();
    let record = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: instance.runtime_instance_id.clone(),
            pid: 40,
            process_start_time: 41,
            process_group_id: 40,
            nonce: launch.nonce,
        },
        resolved_agent_model: job.agent_model.clone(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 40 },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &record.envelope, 100).unwrap();

    let unreadable = RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: Some(record.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(InspectOutcome::Unreadable),
        nonce_process_found: None,
        current_runtime_instance_id: instance.runtime_instance_id.clone(),
        cancel_requested: false,
    };
    let outcome = thala_domain::job::rediscover_decision(&unreadable);
    assert_eq!(outcome, RediscoverOutcome::KeepForDoctor);
    let mut doctor_entries = Vec::new();
    thala_daemon::rediscover::record_outcome(
        &connection,
        &job.claim,
        &job.r#ref,
        Some(&record),
        outcome,
        unreadable.inspect,
        &instance.runtime_instance_id,
        &mut doctor_entries,
    )
    .unwrap();
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == DoctorKind::JobUndetermined
            && entry.claim.as_ref() == Some(&job.claim)
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let doctor_snapshot_path =
        std::path::Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    thala_daemon::envelope_io::write_json_atomic(&doctor_snapshot_path, &doctor_entries).unwrap();
    let persisted_doctor: Vec<thala_domain::projection::DoctorEntry> =
        thala_daemon::envelope_io::read_json(doctor_snapshot_path).unwrap();
    assert!(persisted_doctor.iter().any(|entry| {
        entry.kind == DoctorKind::JobUndetermined && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(
        worktree_path.is_dir(),
        "unreadable process lost its worktree"
    );
    let exit_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exit_count, 0, "Unreadable must not write an exit fact");
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));

    let exited = RediscoverFacts {
        inspect: Some(InspectOutcome::Exited),
        ..unreadable
    };
    let outcome = thala_domain::job::rediscover_decision(&exited);
    assert_eq!(outcome, RediscoverOutcome::ExitedWithoutTerminal);
    thala_daemon::rediscover::record_outcome(
        &connection,
        &job.claim,
        &job.r#ref,
        Some(&record),
        outcome,
        exited.inspect,
        &instance.runtime_instance_id,
        &mut doctor_entries,
    )
    .unwrap();
    let exit_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        exit_count, 1,
        "only mechanical exit evidence releases the job"
    );
}

#[test]
fn c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically() {
    use thala_domain::job::{DispatchHoldReason, JobIsolation, JobState};
    use thala_domain::projection::DoctorKind;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "unreadable-manual-release-epoch",
        100,
    )
    .unwrap();
    let scenario = std::path::Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_SCENARIO")
            .expect("fixture has a fake harness scenario"),
    );
    let mut launch = common::daemon::prompt_launch(&runtime, scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = instance.runtime_instance_id.clone();
    let record = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: instance.runtime_instance_id.clone(),
            pid: 40,
            process_start_time: 41,
            process_group_id: 40,
            nonce: launch.nonce,
        },
        resolved_agent_model: job.agent_model.clone(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 40 },
        isolation: JobIsolation::SameUidOptIn,
        launched_unix: 100,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &record.envelope, 100).unwrap();

    let unreadable = RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: Some(record.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(InspectOutcome::Unreadable),
        nonce_process_found: None,
        current_runtime_instance_id: instance.runtime_instance_id.clone(),
        cancel_requested: false,
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&unreadable),
        RediscoverOutcome::KeepForDoctor
    );
    let mut doctor_entries = Vec::new();
    thala_daemon::rediscover::record_outcome(
        &connection,
        &job.claim,
        &job.r#ref,
        Some(&record),
        RediscoverOutcome::KeepForDoctor,
        unreadable.inspect,
        &instance.runtime_instance_id,
        &mut doctor_entries,
    )
    .unwrap();

    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == DoctorKind::JobUndetermined && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));
    assert_eq!(
        thala_store::facts::load_slot_usage(&connection)
            .unwrap()
            .launched_global,
        1,
        "unreadable jobs keep consuming their slot"
    );
    let facts = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &job.claim,
        &instance.runtime_instance_id,
        101,
    )
    .unwrap();
    assert_eq!(
        thala_domain::job::stage_dispatch_holds(&facts).get(&job.stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(job.r#ref.clone()))
    );
    let exit_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exit_count, 0, "Unreadable has no manual release path");
}

#[test]
fn c8_confirm_absent_refused_while_alive() {
    use thala_domain::job::{JobIsolation, JobState};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "confirm-absent-live-epoch",
        100,
    )
    .unwrap();
    let scenario = std::path::Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_SCENARIO")
            .expect("fixture has a fake harness scenario"),
    );
    let mut launch = common::daemon::prompt_launch(&runtime, scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = instance.runtime_instance_id.clone();
    let record = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: instance.runtime_instance_id.clone(),
            pid: 50,
            process_start_time: 51,
            process_group_id: 50,
            nonce: launch.nonce,
        },
        resolved_agent_model: job.agent_model.clone(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 50 },
        isolation: JobIsolation::SameUidOptIn,
        launched_unix: 100,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &record.envelope, 100).unwrap();
    let alive = RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: Some(record.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(InspectOutcome::Alive),
        nonce_process_found: Some(true),
        current_runtime_instance_id: instance.runtime_instance_id.clone(),
        cancel_requested: false,
    };
    let outcome = thala_domain::job::rediscover_decision(&alive);
    assert_eq!(outcome, RediscoverOutcome::Reattach);
    let mut doctor_entries = Vec::new();
    thala_daemon::rediscover::record_outcome(
        &connection,
        &job.claim,
        &job.r#ref,
        Some(&record),
        outcome,
        alive.inspect,
        &instance.runtime_instance_id,
        &mut doctor_entries,
    )
    .unwrap();

    assert!(doctor_entries.is_empty());
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));
    let exit_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exit_count, 0, "a live process is never confirmed absent");
}

#[test]
fn c8_c_epoch_change_is_confirmed_absent_rule_only() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let scenario = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture injects a fake harness scenario");
    let launch = common::daemon::prompt_launch(&runtime, std::path::Path::new(scenario)).unwrap();
    let old_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "epoch-before-restart",
        100,
    )
    .unwrap();
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: old_instance.runtime_instance_id.clone(),
            pid: 51,
            process_start_time: 52,
            process_group_id: 51,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model,
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 51 },
        isolation: launch.isolation,
        launched_unix: 100,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &record.envelope, 100).unwrap();
    let facts = RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: Some(record.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(InspectOutcome::Exited),
        nonce_process_found: None,
        current_runtime_instance_id: "new-epoch-instance".into(),
        cancel_requested: false,
    };

    assert_eq!(
        thala_domain::job::rediscover_decision(&facts),
        RediscoverOutcome::ConfirmedAbsent
    );
    assert!(
        thala_store::write::record_runtime_instance(
            &connection,
            RuntimeInstanceSource::Injected,
            "epoch-after-restart",
            101,
        )
        .is_err(),
        "epoch change must wait for the daemon's durable exit observation"
    );
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &record.envelope.runtime_instance_id,
        "runtime_instance_changed",
    )
    .unwrap();
    let current = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "epoch-after-restart",
        102,
    )
    .unwrap();
    assert_ne!(
        current.runtime_instance_id,
        old_instance.runtime_instance_id
    );
}

#[test]
fn c8_a_core_kill_reattaches_same_attempt_same_generation() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .unwrap();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture injects a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&std::fs::read(scenario_path).unwrap()).unwrap();
    // The job runs until this test writes the release file, after the Core kill and the "still
    // running" check. The timeout only bounds a leaked job after a failed test.
    let release_path = runtime.root.path().join("release-fake-harness");
    scenario["wait_for_release_file"] = serde_json::json!(release_path);
    scenario["wait_timeout_ms"] = serde_json::json!(60_000);
    std::fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut first_core = RunningFakeCore(spawn_fake_core());
    let core_start_time = wait_for_process_start_time(first_core.0.id());
    let core_identity = serde_json::json!({
        "pid": first_core.0.id(),
        "process_start_time": core_start_time,
        "nonce": "0123456789abcdef0123456789abcdef",
        "runtime_instance_id": runtime_instance.runtime_instance_id.clone(),
    });
    let core_runtime = std::path::Path::new(&runtime.paths.state_dir).join("core-runtime.json");
    let core_lock = std::path::Path::new(&runtime.paths.state_dir).join("core.lock");
    std::fs::write(&core_lock, b"{ partial diagnostic only").unwrap();
    let core_lock_holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&core_lock)
        .unwrap();
    core_lock_holder.try_lock().unwrap();
    thala_daemon::envelope_io::write_json_atomic(&core_runtime, &core_identity).unwrap();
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
    let mut wrappers = Vec::new();
    #[cfg(unix)]
    let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
    #[cfg(windows)]
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1, "the first Core launched one attempt");
    wait_for_c8_runtime(&runtime, &job);
    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_before: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    config.harness_tables.clear();
    config.harness_executables.clear();

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_c8_daemon_ready(&mut daemon.0, &runtime);
    first_core.0.kill().unwrap();
    first_core.0.wait().unwrap();
    drop(core_lock_holder);
    let restart_deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let current: serde_json::Value =
            thala_daemon::envelope_io::read_json(&core_runtime).unwrap();
        if current["pid"].as_u64() != Some(u64::from(first_core.0.id())) {
            break;
        }
        assert!(
            std::time::Instant::now() < restart_deadline,
            "daemon did not replace the dead Core identity"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(daemon.0.try_wait().unwrap().is_none());
    #[cfg(unix)]
    let live_facts =
        thala_daemon::platform::unix::process_tree_port(Default::default()).probe(&runtime_before);
    #[cfg(windows)]
    let live_facts = thala_daemon::platform::windows::process_tree_port(Default::default())
        .probe(&runtime_before);
    assert_eq!(
        thala_domain::job::inspect_outcome(&live_facts),
        InspectOutcome::Alive,
        "restarting Core must leave the job process tree running"
    );

    std::fs::write(&release_path, b"release").unwrap();
    wrappers.remove(0).wait().unwrap();
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    // The restarted Core is the real thala-core, which collects the completed job itself. The test
    // waits for that collection and does not harvest on the Core's behalf. It does not wait for the
    // daemon's process_tree_exits row first: a published terminal record is collectible on its own,
    // so the Core may collect before the daemon records the exit. Both orders end collected.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let collected = thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .iter()
            .any(|row| {
                row.r#ref == job.r#ref
                    && matches!(
                        row.state,
                        thala_domain::job::JobState::Terminal {
                            collected: true,
                            ..
                        }
                    )
            });
        if collected {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restarted real Core did not collect the completed job"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let rows = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert_eq!(
        rows.len(),
        1,
        "Core restart must not create another attempt"
    );
    assert_eq!(rows[0].r#ref, job.r#ref);
    assert_eq!(rows[0].generation, job.generation);
    // Collected exactly once: a later tick of the real Core must not add a second result.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(result_count, 1);
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim).unwrap()[0].state,
        thala_domain::job::JobState::Terminal {
            collected: true,
            ..
        }
    ));
    assert!(!std::fs::read(runtime_dir.join("stdout.log"))
        .unwrap()
        .is_empty());
    stop_real_core(&runtime, &mut daemon.0);
}

/// Stops the real Core that the daemon started for this test. The daemon is killed first so that
/// nothing restarts the Core. The shared helper then stops the Core and waits until core.lock is free;
/// that holds even when the exited Core is never reaped.
fn stop_real_core(runtime: &common::TestRuntime, daemon: &mut Child) {
    let _ = daemon.kill();
    let _ = daemon.wait();
    common::daemon::stop_real_core(std::path::Path::new(&runtime.paths.state_dir))
        .unwrap_or_else(|reason| panic!("{reason}"));
}

struct RunningDaemon(common::daemon::DaemonProcess);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_c8_runtime(runtime: &common::TestRuntime, job: &thala_domain::job::Job) {
    let path = std::path::Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("runtime.json");
    let runtime_dir = path.parent().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !path.is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "wrapper did not write runtime.json; {}",
            common::wp7::runtime_directory_diagnostic(runtime_dir)
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn wait_for_c8_daemon_ready(daemon: &mut Child, runtime: &common::TestRuntime) {
    let path = std::path::Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if path.is_file() {
            let _: serde_json::Value = thala_daemon::envelope_io::read_json(&path).unwrap();
            return;
        }
        if let Some(status) = daemon.try_wait().unwrap() {
            let stderr = common::daemon::stderr_text(daemon);
            panic!("daemon exited before ready ({status}): {stderr}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon did not become ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

struct RunningFakeCore(Child);

impl Drop for RunningFakeCore {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_fake_core() -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "c8_fake_core_process_child", "--nocapture"])
        .env_clear()
        .env("THALA_TEST_FAKE_CORE_CHILD", "1")
        .spawn()
        .unwrap()
}

fn wait_for_process_start_time(pid: u32) -> u64 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Ok(start_time) = thala_daemon::platform::process_start_time(pid) {
            return start_time;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fake Core process identity is unavailable"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn c8_fake_core_process_child() {
    if std::env::var_os("THALA_TEST_FAKE_CORE_CHILD").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}
