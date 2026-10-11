use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thala_daemon::config::RuntimePaths;
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, ClaimId, EvidenceId, JobId, Seq, ShipCandidateId};
use thala_domain::job::{JobIsolation, JobRef, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord};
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
    pub candidate: CandidateId,
    pub evidence: EvidenceId,
}

impl Fixture {
    pub fn new() -> Self {
        let runtime = TestRuntime::new().expect("create isolated test runtime");
        let facts = ClaimFactsBuilder::new("monitor-claim")
            .accepted_candidate("monitor-tree", "monitor-base")
            .build();
        let claim = facts.claim.id.clone();
        let job = facts.jobs[0].r#ref.clone();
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
        Self {
            runtime,
            claim,
            view,
            job,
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

pub struct RunningServer {
    endpoint: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl RunningServer {
    fn start(paths: &RuntimePaths) -> Self {
        let endpoint = paths.monitor_endpoint.clone();
        let state_db = paths.state_db.clone();
        let state_dir = paths.state_dir.clone();
        let runtime_root = paths.runtime_root.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server_endpoint = endpoint.clone();
        let thread = thread::spawn(move || {
            thala_daemon::monitor::server::serve(
                &server_endpoint,
                &state_db,
                &state_dir,
                &runtime_root,
                server_stop,
            )
        });

        let startup_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if thread.is_finished() {
                let result = thread.join().expect("monitor server thread must not panic");
                panic!("monitor server exited before becoming ready: {result:?}");
            }
            if (std::path::Path::new(&endpoint).exists() || cfg!(windows))
                && thala_daemon::monitor::client::request(
                    &endpoint,
                    &MonitorRequest {
                        protocol: MonitorProtocolVersion(1),
                        query: MonitorQuery::Events {
                            after: MonitorCursor(0),
                            limit: 0,
                        },
                    },
                )
                .is_ok()
            {
                break;
            }
            assert!(
                Instant::now() < startup_deadline,
                "monitor server did not start"
            );
            thread::sleep(Duration::from_millis(10));
        }

        Self {
            endpoint,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(5);
        if let Some(thread) = self.thread.as_ref() {
            while !thread.is_finished() {
                let _ = thala_daemon::monitor::client::wake(&self.endpoint);
                assert!(
                    Instant::now() < deadline,
                    "monitor server shutdown deadline"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
        if let Some(thread) = self.thread.take() {
            let result = thread.join().expect("monitor server thread must not panic");
            result.expect("monitor server must stop cleanly");
        }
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
    let isolation = JobIsolation::SameUidOptIn;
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
        isolation,
        launched_unix: tick.tick_unix,
    };
    fs::write(
        std::path::Path::new(&fixture.runtime.paths.state_dir).join("core-tick.json"),
        serde_json::to_vec(&tick).expect("serialize monitor tick fixture"),
    )
    .expect("write monitor tick fixture");
    let runtime_dir = std::path::Path::new(&fixture.runtime.paths.runtime_root)
        .join(format!("job-{}@{}", runtime.job.job, runtime.job.attempt));
    fs::create_dir_all(&runtime_dir).expect("create runtime status fixture directory");
    fs::write(
        runtime_dir.join("runtime.json"),
        serde_json::to_vec(&runtime).expect("serialize monitor runtime fixture"),
    )
    .expect("write monitor runtime fixture");
    (tick, isolation)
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
