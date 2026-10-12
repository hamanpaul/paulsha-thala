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
    CancelIntent, CancelReason, InspectOutcome, ProcessFacts, ProcessTreeRef, RuntimeEnvelope,
    RuntimeRecord,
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
