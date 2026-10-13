#![cfg(feature = "test-support")]
// m3-wp7-r12-rulings
// (c) A `job-*` runtime directory with no jobs row: a live process tree keeps it for Doctor, and a
//     confirmed-absent one is isolated and stays listed (§6.1.1 step 5; table 6-2 #2 and #3).
// (d) The epoch gate records no exit while any previous-instance job is alive, and records every
//     candidate as runtime_instance_changed once all of them are confirmed absent (§6.8).
// (f)(2) A runtime timeout that finds only a matching terminal.json keeps the directory and the
//     pending launch (src/launch.rs, terminal re-read after the runtime timeout).

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
#[cfg(unix)]
use std::{thread, time::Instant};

use common::launch_recovery;
#[cfg(unix)]
use thala_daemon::config::DaemonConfig;
use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::agent::{DiscoveryRecord, HarnessKind};
#[cfg(unix)]
use thala_domain::authorization::AgentModel;
#[cfg(unix)]
use thala_domain::ids::JobId;
use thala_domain::job::{
    Job, JobIsolation, JobState, LaunchRecord, ProcessFacts, RuntimeInstanceSource, RuntimeRecord,
    TerminalRecord,
};
#[cfg(unix)]
use thala_domain::job::{JobRef, ProcessTreeRef, RuntimeEnvelope};
use thala_domain::projection::DoctorKind;
#[cfg(unix)]
use thala_domain::projection::{
    DoctorEntry, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

#[cfg(unix)]
struct RunningDaemon(Child);

#[cfg(unix)]
impl Drop for RunningDaemon {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!(
                "daemon stderr:\n{}",
                common::daemon::stop_daemon_and_read_stderr(&mut self.0)
            );
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Stops and reaps the wrapper children a test launched.
struct RunningWrappers(Vec<Child>);

impl Drop for RunningWrappers {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
fn wait_for_ready(daemon: &mut Child, runtime: &common::TestRuntime) -> serde_json::Value {
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // A SIGKILLed daemon leaves its ready file behind; only this child's file proves readiness.
        if let Some(ready) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .filter(|ready| ready["daemon_pid"] == daemon.id())
        {
            return ready;
        }
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!(
                "daemon exited before ready ({status}): {}",
                common::daemon::stderr_text(daemon)
            );
        }
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
/// Polls the monitor's Doctor view until an entry satisfies `wanted`, and returns that entry.
fn wait_for_doctor_entry(
    config: &DaemonConfig,
    daemon: &mut Child,
    wanted: impl Fn(&DoctorEntry) -> bool,
) -> DoctorEntry {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(MonitorReply::Doctor(doctor)) = thala_daemon::monitor::client::request(
            &config.paths.monitor_endpoint,
            &MonitorRequest {
                protocol: MonitorProtocolVersion(1),
                query: MonitorQuery::Doctor,
            },
        ) {
            if let Some(entry) = doctor.entries.into_iter().find(|entry| wanted(entry)) {
                return entry;
            }
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon exited while Doctor was awaited: {}",
            common::daemon::stderr_text(daemon)
        );
        assert!(
            Instant::now() < deadline,
            "Doctor did not list the expected entry; daemon stderr:\n{}",
            common::daemon::stderr_text(daemon)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn model() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    }
}

#[cfg(unix)]
fn runtime_record(
    job: &JobRef,
    envelope: RuntimeEnvelope,
    agent_model: AgentModel,
) -> RuntimeRecord {
    RuntimeRecord {
        format_version: 1,
        job: job.clone(),
        process_tree: ProcessTreeRef::ProcessGroup {
            pgid: envelope.process_group_id,
        },
        envelope,
        resolved_agent_model: agent_model,
        isolation: JobIsolation::SameUidOptIn,
        launched_unix: 1_800_000_000,
    }
}

#[cfg(unix)]
fn write_runtime_json(directory: &Path, record: &RuntimeRecord) {
    fs::create_dir_all(directory).unwrap();
    thala_daemon::envelope_io::write_json_atomic(directory.join("runtime.json"), record).unwrap();
}

/// A session leader whose argv carries `--thala-nonce=<nonce>`. It is the shape the Linux probe reads
/// as a live process tree. It blocks on stdin, so killing it leaves no child behind.
#[cfg(unix)]
struct LiveProcess(Child);

#[cfg(unix)]
impl LiveProcess {
    fn spawn(nonce: &str) -> Self {
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "read _; true",
                "sh",
                &format!("--thala-nonce={nonce}"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        thala_daemon::platform::unix::install_session_leader(&mut command);
        Self(command.spawn().expect("start the live process fixture"))
    }
}

#[cfg(unix)]
impl Drop for LiveProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// (c) A live process tree named by the orphan's runtime.json keeps the directory untouched and listed.
#[cfg(unix)]
#[test]
fn m3_wp7_r12_orphan_runtime_directory_with_live_tree_is_kept_and_listed() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let job = JobRef {
        job: JobId::from("r12-orphan-live"),
        attempt: 1,
    };
    let nonce = "r12-orphan-live-nonce";
    let live = LiveProcess::spawn(nonce);
    let pid = u64::from(live.0.id());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "ri-r12-orphan".into(),
        pid,
        process_start_time: thala_daemon::platform::process_start_time(live.0.id()).unwrap(),
        process_group_id: pid,
        nonce: nonce.into(),
    };
    let directory = Path::new(&config.paths.runtime_root).join("job-r12-orphan-live@1");
    write_runtime_json(&directory, &runtime_record(&job, envelope, model()));

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let entry = wait_for_doctor_entry(&config, &mut daemon.0, |entry| {
        entry.job.as_ref() == Some(&job)
    });
    assert_eq!(entry.kind, DoctorKind::JobUndetermined);
    assert!(entry.claim.is_none(), "{entry:?}");
    assert!(entry.detail.contains("kept"), "{entry:?}");
    assert!(
        directory.join("runtime.json").is_file(),
        "an orphan with a live process tree must stay in the runtime root"
    );
    assert!(
        thala_daemon::platform::process_start_time(live.0.id()).is_ok(),
        "the daemon must not signal a live orphan tree"
    );
}

/// (c) A runtime directory whose process tree is confirmed absent is moved to the isolation root, and
/// the Doctor entry stays listed after the move.
#[cfg(unix)]
#[test]
fn m3_wp7_r12_orphan_runtime_directory_with_dead_tree_is_isolated_and_listed() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let job = JobRef {
        job: JobId::from("r12-orphan-dead"),
        attempt: 1,
    };
    // Above any PID the kernel can assign, so no process can hold it and the tree is confirmed absent.
    const ABSENT_PID: u64 = 2_147_418_111;
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "ri-r12-orphan".into(),
        pid: ABSENT_PID,
        process_start_time: 1,
        process_group_id: ABSENT_PID,
        nonce: "r12-orphan-dead-nonce".into(),
    };
    let directory = Path::new(&config.paths.runtime_root).join("job-r12-orphan-dead@1");
    write_runtime_json(&directory, &runtime_record(&job, envelope, model()));

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let entry = wait_for_doctor_entry(&config, &mut daemon.0, |entry| {
        entry.job.as_ref() == Some(&job)
    });
    assert_eq!(entry.kind, DoctorKind::JobUndetermined);
    assert!(entry.detail.contains("isolated"), "{entry:?}");
    assert!(
        !directory.exists(),
        "an orphan with a confirmed-absent tree must leave the runtime root"
    );
    let isolated = fs::read_dir(&config.paths.isolation_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("runtime-orphan-r12-orphan-dead@1-"))
        .collect::<Vec<_>>();
    assert_eq!(isolated.len(), 1, "isolated entries: {isolated:?}");
    assert!(
        Path::new(&config.paths.isolation_root)
            .join(&isolated[0])
            .join("runtime.json")
            .is_file(),
        "the isolated directory keeps its runtime.json"
    );

    // Several ticks later the directory is no longer scanned, but its entry is still listed.
    thread::sleep(Duration::from_millis(500));
    let later = wait_for_doctor_entry(&config, &mut daemon.0, |entry| {
        entry.job.as_ref() == Some(&job)
    });
    assert!(later.detail.contains("isolated"), "{later:?}");
}

/// Job state of the fixture job, read the way the daemon reads it.
fn job_state(connection: &thala_store::connection::Connection, job: &Job) -> JobState {
    thala_store::facts::load_jobs(connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .expect("the job row exists")
        .state
}

fn codex_discovery(connection: &thala_store::connection::Connection, job: &Job) -> DiscoveryRecord {
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    let facts = thala_store::facts::load_claim_facts(connection, &job.claim).unwrap();
    facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("the fixture stores a Codex discovery record")
}

/// (d) Two launches of the previous instance. F is the fixture's job, created first, and its process tree is
/// already absent. A is a live process tree, created after F. While A lives the gate stays closed and writes
/// no exit row, not even for F. Once A exits, both rows are written as runtime_instance_changed, and the new
/// instance is recorded only after that. Candidates are read in creation order, so F is probed before A, and a
/// gate that wrote F's row before probing A would be caught.
#[cfg(unix)]
#[test]
fn m3_wp7_r12_epoch_gate_writes_no_exit_while_any_previous_job_is_alive() {
    let (runtime, config, connection, job_f) = launch_recovery::ready_launch_fixture();
    let previous = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .unwrap();

    // F: launched under the previous instance, its process tree already gone.
    const ABSENT_PID: u64 = 2_147_418_112;
    let envelope_f = RuntimeEnvelope {
        runtime_instance_id: previous.runtime_instance_id.clone(),
        pid: ABSENT_PID,
        process_start_time: 1,
        process_group_id: ABSENT_PID,
        nonce: "r12-old-dead-nonce".into(),
    };
    write_runtime_json(
        &Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job_f.r#ref.job, job_f.r#ref.attempt)),
        &runtime_record(&job_f.r#ref, envelope_f.clone(), job_f.agent_model.clone()),
    );
    thala_store::write::launch_job(&connection, &job_f.r#ref, &envelope_f, 1_800_000_000).unwrap();

    // A: a live process tree of the previous instance, created after F.
    let mut live = LiveProcess::spawn("r12-alive-nonce");
    let live_pid = u64::from(live.0.id());
    let envelope_a = RuntimeEnvelope {
        runtime_instance_id: previous.runtime_instance_id.clone(),
        pid: live_pid,
        process_start_time: thala_daemon::platform::process_start_time(live.0.id()).unwrap(),
        process_group_id: live_pid,
        nonce: "r12-alive-nonce".into(),
    };
    let job_a_ref = JobRef {
        job: JobId::from("r12-alive"),
        attempt: 1,
    };
    let mut job_a = job_f.clone();
    job_a.r#ref = job_a_ref.clone();
    job_a.current = false;
    job_a.state = JobState::Launched(envelope_a.clone());
    job_a.last_runtime_envelope = Some(envelope_a.clone());
    thala_store::write::insert_job(&connection, &job_a).unwrap();
    write_runtime_json(
        &Path::new(&config.paths.runtime_root).join("job-r12-alive@1"),
        &runtime_record(&job_a_ref, envelope_a, job_a.agent_model.clone()),
    );

    let epoch_file = runtime.root.path().join("r12-epoch.txt");
    fs::write(&epoch_file, b"ri-wp7-r12-next").unwrap();
    let epoch_path = epoch_file.to_string_lossy().into_owned();
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &[("THALA_TEST_RUNTIME_EPOCH_FILE", epoch_path.as_str())],
        )
        .unwrap(),
    );
    let ready = wait_for_ready(&mut daemon.0, &runtime);
    assert_eq!(ready["runtime_instance_id"], previous.runtime_instance_id);

    // The gate reports A as alive. The same tick ran rediscovery over F, whose tree is already absent.
    wait_for_doctor_entry(&config, &mut daemon.0, |entry| {
        entry.kind == DoctorKind::JobUndetermined && entry.job.as_ref() == Some(&job_a_ref)
    });
    let exit_rows = |connection: &thala_store::connection::Connection| -> i64 {
        connection
            .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    assert_eq!(
        exit_rows(&connection),
        0,
        "a closed epoch gate must not record any exit, including the absent job F"
    );
    let ready_while_alive: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(&runtime.paths.state_dir).join("daemon-ready.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        ready_while_alive["runtime_instance_id"], previous.runtime_instance_id,
        "the new runtime instance must not be recorded while job A lives"
    );

    live.0.kill().unwrap();
    live.0.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let ready_path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let updated = loop {
        let ready: serde_json::Value =
            serde_json::from_slice(&fs::read(&ready_path).unwrap()).unwrap();
        if ready["runtime_instance_id"] != previous.runtime_instance_id {
            break ready;
        }
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "daemon must stay alive through the epoch change: {}",
            common::daemon::stderr_text(&daemon.0)
        );
        assert!(
            Instant::now() < deadline,
            "the gate did not pass after job A exited"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let next = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .expect("the daemon records a runtime instance");
    assert_eq!(next.epoch, "ri-wp7-r12-next");
    assert_eq!(updated["runtime_instance_id"], next.runtime_instance_id);
    assert_ne!(next.runtime_instance_id, previous.runtime_instance_id);

    for job_ref in [&job_f.r#ref, &job_a_ref] {
        let rows: Vec<(String, String)> = connection
            .prepare(
                "SELECT reason, runtime_instance_id FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
            )
            .unwrap()
            .query_map(
                rusqlite::params![job_ref.job.as_ref(), job_ref.attempt],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![(
                "runtime_instance_changed".to_owned(),
                previous.runtime_instance_id.clone()
            )],
            "the gate must record {job_ref:?} as runtime_instance_changed under the previous instance"
        );
    }
    assert_eq!(exit_rows(&connection), 2);
}

/// Wrapper stand-in for (f)(2): it writes a terminal.json naming the launch's own nonce and never
/// writes runtime.json, then exits. The launch's runtime wait therefore times out with only a terminal.
struct TerminalOnlyTree;

impl ProcessTreePort for TerminalOnlyTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        _config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        let runtime_dir = Path::new(launch_path)
            .parent()
            .ok_or_else(|| LaunchError::Spawn("launch.json has no runtime directory".into()))?;
        let terminal = TerminalRecord {
            format_version: 1,
            job: launch.job.clone(),
            runtime_instance_id: launch.runtime_instance_id.clone(),
            nonce: launch.nonce.clone(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            observed_agent_model: None,
            payload: None,
            failure_markers: BTreeSet::new(),
            used_skills: Vec::new(),
            skill_usage_reported: false,
            skills_after: Vec::new(),
            build_location: None,
            workspace_check: None,
        };
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("terminal.json"), &terminal)
            .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        // The stand-in process exits at once; a filter that matches no test makes it a no-op.
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "r12_no_such_test_stand_in", "--nocapture"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| LaunchError::Spawn(error.to_string()))
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        ProcessFacts {
            readable: false,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: None,
        }
    }

    fn nonce_process_exists(&self, _nonce: &str, _launch: &LaunchRecord) -> Option<bool> {
        Some(false)
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Ok(())
    }

    fn kill_by_nonce(&self, _launch: &LaunchRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Ok(())
    }
}

/// (f)(2) With only a matching terminal.json after the runtime timeout, the launch reports JobUndetermined,
/// keeps the runtime directory where it is, and keeps the pending launch for Doctor.
#[test]
fn m3_wp7_r12_runtime_timeout_with_only_terminal_keeps_directory_and_pending_launch() {
    let (_runtime, config, connection, job) = launch_recovery::ready_launch_fixture();
    let previous = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .unwrap();
    let discoveries = BTreeMap::from([(HarnessKind::Codex, codex_discovery(&connection, &job))]);
    let mut doctor = Vec::new();
    let mut wrappers = RunningWrappers(Vec::new());
    thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
        &config,
        &connection,
        &previous.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &discoveries,
        &mut doctor,
        &mut wrappers.0,
        &TerminalOnlyTree,
        Duration::from_millis(50),
    )
    .unwrap();
    assert_eq!(wrappers.0.len(), 1, "the launch spawned one stand-in");

    assert!(
        doctor
            .iter()
            .any(|entry| entry.kind == DoctorKind::JobUndetermined
                && entry.job.as_ref() == Some(&job.r#ref)
                && entry
                    .detail
                    .contains("terminal appeared without a matching runtime record")),
        "doctor entries: {doctor:?}"
    );
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(
        runtime_dir.is_dir(),
        "the directory must not be moved while its terminal is unadopted"
    );
    assert_eq!(job_state(&connection, &job), JobState::Ready);
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        pending.is_some(),
        "the launch must stay pending for Doctor, not be cleared"
    );
    let isolated = fs::read_dir(&config.paths.isolation_root)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(isolated, 0, "nothing may be isolated for this job");
}
