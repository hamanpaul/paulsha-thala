#![cfg(feature = "test-support")]

mod common;

use std::process::Child;
use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::job::{
    InspectOutcome, JobStateKind, ProcessFacts, RediscoverFacts, RediscoverOutcome, RuntimeRecord,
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
fn s11_7_runtime_instance_change_is_held_until_tree_is_mechanically_absent() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: "previous-instance".into(),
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

    let alive = thala_daemon::rediscover::inspect_runtime(&Probe(alive_facts()), &record);
    assert_eq!(alive, InspectOutcome::Alive);
    let live_facts = RediscoverFacts {
        job: launch.job.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(record.clone()),
        sqlite_envelope: None,
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(alive),
        nonce_process_found: None,
        current_runtime_instance_id: "current-instance".into(),
        cancel_requested: false,
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&live_facts),
        RediscoverOutcome::KeepForDoctor
    );
    let confirmed_absent = RediscoverFacts {
        inspect: Some(InspectOutcome::Exited),
        ..live_facts
    };
    assert_eq!(
        thala_domain::job::rediscover_decision(&confirmed_absent),
        RediscoverOutcome::ConfirmedAbsent
    );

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
