use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thala_daemon::config::RuntimePaths;
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, ClaimId, EvidenceId, JobId, Seq, ShipCandidateId};
use thala_domain::job::{
    Job, JobIsolation, JobOutcome, JobRef, JobResult, JobResultBinding, ProcessTreeRef,
    RuntimeEnvelope, RuntimeRecord,
};
use thala_domain::next_step::Question;
use thala_domain::projection::TickStatsView;
use thala_domain::projection::{
    DerivedViewRecord, MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply,
    MonitorRequest, NextStepView, WorkflowProgress,
};
use thala_domain::skill::{SkillListEntry, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::connection::{open_path, Connection};
use thala_store::write::persist_derived_view;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

use super::TestRuntime;

pub struct Fixture {
    pub runtime: TestRuntime,
    pub claim: ClaimId,
    pub view: DerivedViewRecord,
    pub job: JobRef,
    pub job_record: Job,
    pub job_runtime: RuntimeRecord,
    pub job_result: JobResult,
    pub baseline_cursor: MonitorCursor,
    pub candidate: CandidateId,
    pub evidence: EvidenceId,
}

impl Fixture {
    pub fn new() -> Self {
        let runtime = TestRuntime::new().expect("create isolated test runtime");
        let mut facts = ClaimFactsBuilder::new("monitor-claim")
            .accepted_candidate("monitor-tree", "monitor-base")
            .build();
        let claim = facts.claim.id.clone();
        let job = facts.jobs[0].r#ref.clone();
        let selected_job = facts.jobs[0].clone();
        let job_runtime = RuntimeRecord {
            format_version: 1,
            job: job.clone(),
            envelope: RuntimeEnvelope {
                runtime_instance_id: "monitor-historical-instance".to_owned(),
                pid: 11,
                process_start_time: 12,
                process_group_id: 13,
                nonce: "monitor-job-nonce".to_owned(),
            },
            resolved_agent_model: selected_job.agent_model.clone(),
            process_tree: ProcessTreeRef::ProcessGroup { pgid: 13 },
            isolation: JobIsolation::UidSeparated,
            launched_unix: 1_800_000_111,
        };
        facts.jobs[0].last_runtime_envelope = Some(job_runtime.envelope.clone());
        // Snapshot the job after stamping its launch envelope: the store persists that envelope and
        // Inspect returns it, so the expected record must carry it as well.
        let job_record = facts.jobs[0].clone();
        let job_result = JobResult {
            binding: JobResultBinding {
                job: job.clone(),
                stage_contract_digest: selected_job.stage_contract_digest,
                input_manifest_digest: selected_job.input.digest(),
                runtime_instance_id: job_runtime.envelope.runtime_instance_id.clone(),
                resolved_agent_model: selected_job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"fixture": "monitor-inspect"}),
            },
            used_skills: Vec::new(),
            result_seq: facts.observed_seq,
            terminal_exit: Some(0),
        };
        facts.pending_results.push(job_result.clone());
        let candidate = facts.candidates[0].id.clone();
        let evidence = facts.evidence[0].id.clone();
        let connection = open_path(runtime_db(&runtime)).expect("create fixture state database");
        write_claim_facts_fixture(&connection, &facts).expect("write store fixture");
        let facts_seq = connection
            .query_row(
                "SELECT next - 1 FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("read fixture facts sequence");
        let view = derived_view(claim.clone(), facts_seq as u64);
        persist_derived_view(&connection, &view).expect("persist fixture monitor view");
        let baseline_cursor = connection
            .query_row(
                "SELECT coalesce(max(notification_seq), 0) FROM notifications",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("read fixture notification cursor");
        let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root)
            .join(format!("job-{}@{}", job.job, job.attempt));
        fs::create_dir_all(&runtime_dir).expect("create inspect runtime directory");
        fs::write(
            runtime_dir.join("runtime.json"),
            serde_json::to_vec(&job_runtime).expect("serialize inspect runtime fixture"),
        )
        .expect("write inspect runtime fixture");
        Self {
            runtime,
            claim,
            view,
            job,
            job_record,
            job_runtime,
            job_result,
            baseline_cursor: MonitorCursor(baseline_cursor),
            candidate,
            evidence,
        }
    }

    pub fn seed_claim(&self, claim_name: &str) -> (ClaimId, DerivedViewRecord) {
        let mut facts = ClaimFactsBuilder::new(claim_name).build();
        // Snapshot identity is global. Give this monitor-only claim distinct observations while
        // keeping its plan's required skill set empty.
        facts.snapshots.remove(&SnapshotKind::GitTargetTip);
        let skill_snapshot = facts
            .snapshots
            .remove(&SnapshotKind::SkillList)
            .expect("claim fixture has its required skill-list snapshot");
        let SnapshotBody::SkillList(mut skill_list) = skill_snapshot.body else {
            panic!("skill-list snapshot must have a skill-list body");
        };
        skill_list.entries.push(SkillListEntry {
            name: format!("monitor-{claim_name}"),
            description: "invalid observation used to isolate monitor fixtures".to_owned(),
            digest: Digest::of(claim_name),
            validation: SkillValidation::Invalid {
                reason: "monitor fixture only".to_owned(),
            },
        });
        let skill_list_digest = skill_list.list_digest();
        facts
            .plan
            .as_mut()
            .expect("claim fixture has a plan")
            .skill_list_digest = skill_list_digest;
        facts.snapshots.insert(
            SnapshotKind::SkillList,
            Snapshot::new(
                SnapshotKind::SkillList,
                skill_snapshot.observed_seq,
                SnapshotBody::SkillList(skill_list),
            )
            .expect("distinct fixture skill-list snapshot is valid"),
        );
        let claim = facts.claim.id.clone();
        let connection = open_path(runtime_db(&self.runtime)).expect("open fixture state database");
        write_claim_facts_fixture(&connection, &facts).expect("write second claim fixture");
        let facts_seq = connection
            .query_row(
                "SELECT next - 1 FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("read second claim facts sequence");
        let view = derived_view(claim.clone(), facts_seq as u64);
        persist_derived_view(&connection, &view).expect("persist second monitor view");
        (claim, view)
    }

    pub fn open_database(&self) -> Connection {
        open_path(runtime_db(&self.runtime)).expect("open fixture state database")
    }

    pub fn start_server(&self) -> RunningServer {
        RunningServer::start(&self.runtime.paths)
    }

    pub fn start_server_at(&self, endpoint: String) -> RunningServer {
        RunningServer::start_at(&self.runtime.paths, endpoint)
    }

    pub fn request(&self, query: MonitorQuery) -> MonitorReply {
        request(&self.runtime.paths.monitor_endpoint, query)
    }
}

pub fn derived_view(claim: ClaimId, facts_seq: u64) -> DerivedViewRecord {
    DerivedViewRecord {
        claim,
        facts_seq: Seq(facts_seq),
        rendered: NextStepView {
            actions: vec!["等候下一步".to_owned()],
        },
        questions: vec![Question::FinalApproval(ShipCandidateId::from(
            "ship-monitor",
        ))],
        progress: WorkflowProgress::Criteria {
            satisfied: 1,
            total: 2,
        },
        closed: false,
        derived_unix: 1_800_000_000,
    }
}

pub fn request(endpoint: &str, query: MonitorQuery) -> MonitorReply {
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(1),
        query,
    };
    thala_daemon::monitor::client::request(endpoint, &request).expect("monitor request")
}

pub fn runtime_db(runtime: &TestRuntime) -> &std::path::Path {
    std::path::Path::new(&runtime.paths.state_db)
}

pub fn seed_large_replay(fixture: &Fixture, count: u32, event_id_bytes: usize) {
    let connection = fixture.open_database();
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("begin large monitor replay fixture transaction");
    let event_id_prefix = "x".repeat(event_id_bytes);
    for index in 0..count {
        connection
            .execute(
                "INSERT INTO notifications(event_id, claim_id, kind, cursor_seq, created_at_core)
                 VALUES (?1, ?2, 'next_step_changed', ?3, 1800000000)",
                rusqlite::params![
                    format!("{event_id_prefix}-{index}"),
                    fixture.claim.as_ref(),
                    fixture.view.facts_seq.0 as i64
                ],
            )
            .expect("insert large monitor replay fixture event");
    }
    connection
        .execute_batch("COMMIT")
        .expect("commit large monitor replay fixture transaction");
}

pub struct RunningServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
    finished: mpsc::Receiver<()>,
}

pub(crate) fn format_probe_error(error: &io::Error) -> String {
    format!("OS error code {:?}: {error}", error.raw_os_error())
}

impl RunningServer {
    fn start(paths: &RuntimePaths) -> Self {
        Self::start_at(paths, paths.monitor_endpoint.clone())
    }

    fn start_at(paths: &RuntimePaths, endpoint: String) -> Self {
        #[cfg(unix)]
        if let Some(parent) = std::path::Path::new(&endpoint).parent() {
            if parent.is_dir() {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                    .expect("make monitor fixture endpoint directory private");
            }
        }
        let state_db = paths.state_db.clone();
        let state_dir = paths.state_dir.clone();
        let runtime_root = paths.runtime_root.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server_endpoint = endpoint.clone();
        let (finished_tx, finished) = mpsc::channel();
        let thread = thread::spawn(move || {
            let result = thala_daemon::monitor::server::serve(
                &server_endpoint,
                &state_db,
                &state_dir,
                &runtime_root,
                server_stop,
            );
            let _ = finished_tx.send(());
            result
        });

        let startup_deadline = Instant::now() + Duration::from_secs(5);
        let mut last_probe_error = None;
        loop {
            if thread.is_finished() {
                let result = thread.join();
                panic!(
                    "monitor server exited before becoming ready: {result:?}; last connect/request error: {}; server diagnostics:\n{}",
                    last_probe_error.as_deref().unwrap_or("no probe attempted"),
                    monitor_server_diagnostics()
                );
            }
            if std::path::Path::new(&endpoint).exists() || cfg!(windows) {
                match thala_daemon::monitor::client::request(
                    &endpoint,
                    &MonitorRequest {
                        protocol: MonitorProtocolVersion(1),
                        query: MonitorQuery::Events {
                            after: MonitorCursor(0),
                            limit: 0,
                        },
                    },
                ) {
                    Ok(_) => break,
                    Err(error) => last_probe_error = Some(format_probe_error(&error)),
                }
            }
            if Instant::now() >= startup_deadline {
                panic!(
                    "monitor server did not start; last connect/request error: {}; server diagnostics:\n{}",
                    last_probe_error.as_deref().unwrap_or("no probe attempted"),
                    monitor_server_diagnostics()
                );
            }
            thread::sleep(Duration::from_millis(10));
        }

        Self {
            stop,
            thread: Some(thread),
            finished,
        }
    }

    pub fn stop_with_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.stop.store(true, Ordering::Release);
        if self.thread.is_none() {
            return Ok(());
        }
        self.finished
            .recv_timeout(timeout)
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "monitor shutdown deadline"))?;
        let thread = self.thread.take().expect("listener thread checked above");
        thread
            .join()
            .map_err(|_| io::Error::other("monitor listener thread panicked"))?
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!(
                "monitor server diagnostics:\n{}",
                monitor_server_diagnostics()
            );
            if let Err(error) = self.stop_with_timeout(Duration::from_secs(5)) {
                eprintln!("monitor server did not stop during test failure: {error}");
            }
        } else {
            self.stop_with_timeout(Duration::from_secs(5))
                .expect("monitor server must stop cleanly within five seconds");
        }
    }
}

fn monitor_server_diagnostics() -> String {
    #[cfg(windows)]
    {
        thala_daemon::monitor::windows::diagnostics_snapshot()
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

pub fn insert_event(fixture: &Fixture, kind: &str) {
    let connection = fixture.open_database();
    thala_store::write::insert_notification(&connection, Some(&fixture.claim), kind)
        .expect("insert monitor outbox event");
}

pub fn seed_runtime_status_inputs(fixture: &Fixture) -> (TickStatsView, JobIsolation) {
    let tick = TickStatsView {
        last_tick_ms: 17,
        slowest_claim_ms: 8,
        open_claims: 1,
        live_jobs: 2,
        live_worktrees: 3,
        tick_unix: 1_800_000_123,
    };
    // A historical job runtime deliberately disagrees with the daemon's current trust mode.
    let historical_isolation = JobIsolation::UidSeparated;
    let runtime = RuntimeRecord {
        format_version: 1,
        job: JobRef {
            job: JobId::from("runtime-status-fixture"),
            attempt: 1,
        },
        envelope: RuntimeEnvelope {
            runtime_instance_id: "runtime-status-fixture".to_owned(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "runtime-status-fixture".to_owned(),
        },
        resolved_agent_model: AgentModel::local_gate(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 1 },
        isolation: historical_isolation,
        launched_unix: tick.tick_unix,
    };
    fs::write(
        std::path::Path::new(&fixture.runtime.paths.state_dir).join("core-tick.json"),
        serde_json::to_vec(&tick).expect("serialize monitor tick fixture"),
    )
    .expect("write monitor tick fixture");
    fs::write(
        std::path::Path::new(&fixture.runtime.paths.state_dir).join("daemon-ready.json"),
        serde_json::json!({
            "runtime_instance_id": "monitor-ready-instance",
            "isolation": JobIsolation::SameUidOptIn,
        })
        .to_string(),
    )
    .expect("write current daemon-ready fixture");
    let runtime_dir = std::path::Path::new(&fixture.runtime.paths.runtime_root)
        .join(format!("job-{}@{}", runtime.job.job, runtime.job.attempt));
    fs::create_dir_all(&runtime_dir).expect("create runtime status fixture directory");
    fs::write(
        runtime_dir.join("runtime.json"),
        serde_json::to_vec(&runtime).expect("serialize monitor runtime fixture"),
    )
    .expect("write monitor runtime fixture");
    (tick, JobIsolation::SameUidOptIn)
}

pub fn wait_for_event<T>(receiver: &std::sync::mpsc::Receiver<T>, timeout: Duration) -> T {
    receiver
        .recv_timeout(timeout)
        .expect("monitor event deadline")
}

pub fn monitor_request(query: MonitorQuery, protocol: u32) -> MonitorRequest {
    MonitorRequest {
        protocol: MonitorProtocolVersion(protocol),
        query,
    }
}
