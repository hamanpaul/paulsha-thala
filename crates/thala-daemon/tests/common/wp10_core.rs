use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thala_daemon::config::RuntimePaths;
use thala_domain::projection::{
    MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

pub struct RunningMonitor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
    endpoint: String,
}

impl RunningMonitor {
    pub fn start(paths: &RuntimePaths) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let endpoint = paths.monitor_endpoint.clone();
        let state_db = paths.state_db.clone();
        let state_dir = paths.state_dir.clone();
        let runtime_root = paths.runtime_root.clone();
        let thread = thread::spawn(move || {
            thala_daemon::monitor::server::serve_with_limits(
                &endpoint,
                &state_db,
                &state_dir,
                &runtime_root,
                None,
                server_stop,
                (
                    32,
                    Duration::from_secs(30),
                    Duration::from_secs(10),
                    4 * 1024 * 1024,
                    Duration::from_millis(200),
                ),
            )
        });
        let server = Self {
            stop,
            thread: Some(thread),
            endpoint: paths.monitor_endpoint.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match request(
                &server.endpoint,
                MonitorQuery::Events {
                    after: MonitorCursor(0),
                    limit: 0,
                },
            ) {
                Ok(_) => return server,
                Err(error) => {
                    assert!(
                        Instant::now() < deadline,
                        "monitor server startup failed: {error}"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

impl Drop for RunningMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = request(
            &self.endpoint,
            MonitorQuery::Events {
                after: MonitorCursor(0),
                limit: 0,
            },
        );
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn request(endpoint: &str, query: MonitorQuery) -> io::Result<MonitorReply> {
    thala_daemon::monitor::client::request(
        endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query,
        },
    )
}

/// Report both daemon and Core progress at integration-test timeouts. The daemon log also receives
/// stderr from its Core child; the identity and tick files distinguish startup, a live but stalled
/// Core, and a Core that stopped publishing ticks.
pub fn core_diagnostics(runtime: &super::TestRuntime, daemon: &mut std::process::Child) -> String {
    let state_dir = std::path::Path::new(&runtime.paths.state_dir);
    let core_tick_path = state_dir.join("core-tick.json");
    let core_tick = match std::fs::metadata(&core_tick_path) {
        Ok(metadata) => {
            let age = metadata
                .modified()
                .ok()
                .and_then(|time| time.elapsed().ok());
            let body = std::fs::read_to_string(&core_tick_path)
                .unwrap_or_else(|error| format!("<unreadable: {error}>"));
            format!("written {age:?} ago: {body}")
        }
        Err(error) => format!("<missing: {error}>"),
    };
    format!(
        "core-tick.json {core_tick}; {}",
        super::daemon::core_restart_diagnostic(daemon, runtime)
    )
}

/// Collect a CoreHarvestFixture with the guarded CoreProcess so an assertion panic cannot orphan
/// the directly spawned Core. Returns its stderr after an orderly stop for fixture assertions.
pub fn collect_with_real_core_capturing_stderr(
    fixture: &super::harvest::CoreHarvestFixture,
) -> String {
    let runtime_dir = std::path::Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let runtime: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json"))
            .expect("read isolated fixture runtime identity");
    let mut core = super::core_loop::spawn_core(
        &fixture.runtime,
        &fixture.config,
        &runtime.envelope.runtime_instance_id,
    )
    .expect("spawn guarded real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read terminal collection state");
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect wrapper terminal\n{}",
            core.stderr_diagnostics()
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("request Core shutdown");
    let status = core.wait().expect("wait for Core shutdown");
    let diagnostics = core.stderr_diagnostics();
    assert!(
        status.success(),
        "Core shutdown failed: {status}\n{diagnostics}"
    );
    diagnostics
}

pub struct ReadyLocalGateFixture {
    pub runtime: super::TestRuntime,
    pub config: thala_daemon::config::DaemonConfig,
    pub connection: thala_store::connection::StoreConnectionReceipt,
    pub job: thala_domain::job::Job,
    pub gate_command: String,
}

pub fn ready_local_gate_fixture(name: &str) -> ReadyLocalGateFixture {
    use std::collections::BTreeMap;
    use std::process::Command;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::candidate::CandidateRefRecord;
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, OperationId, ReservationId, Seq};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
    use thala_domain::persona::Persona;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let runtime = super::TestRuntime::new().expect("isolated local-gate runtime");
    let mut config = super::daemon_config(&runtime).expect("local-gate daemon config");
    // The Core rescans skills_root and replaces the fixture's skill list, so the plan's required
    // skill must exist on disk; the plan's stale digest is then skipped as adoption-time drift.
    super::skills::create_skill(
        std::path::Path::new(&runtime.paths.skills_root),
        "paulsha-conventions",
    )
    .expect("install the plan's required skill for the live Core scan");
    // The Ready gate row must carry the input the Core derives, so its skill-list digest is the
    // digest of the list the Core scans from this same root.
    let scanned_skills = thala_daemon::skills::scan_skill_root(
        std::path::Path::new(&runtime.paths.skills_root),
        std::path::Path::new(&runtime.paths.skill_cache_root),
        thala_domain::ids::Seq(0),
    )
    .expect("scan the fixture skill root");
    let scanned_skill_digest = scanned_skills.list_digest();
    config.tick_interval_ms = 10;
    let connection = super::launch::open_test_store(&runtime).expect("open local-gate store");
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git repository");
    let head = git
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    // The accepted candidate must be a real commit on top of HEAD whose identity Git re-derives
    // (tree, base, work diff); a placeholder work-diff id never matches a commit, so the Core
    // could not form the ship candidate and superseded the Ready gate.
    let candidate_commit = commit_candidate_change(&runtime, head.as_ref(), name);
    let tree_output = Command::new("git")
        .args(["rev-parse", &format!("{candidate_commit}^{{tree}}")])
        .current_dir(&runtime.repo_dir)
        .output()
        .expect("read fixture tree");
    assert!(tree_output.status.success(), "fixture tree lookup succeeds");
    let tree = thala_domain::ids::TreeId::from(
        String::from_utf8(tree_output.stdout)
            .expect("Git tree id is UTF-8")
            .trim(),
    );
    let candidate_identity = git
        .candidate_identity_of(
            &thala_domain::ids::ClaimId::from(name),
            &thala_domain::ids::CommitId::from(candidate_commit.as_str()),
            &head,
        )
        .expect("derive the candidate identity from the real candidate commit");
    let mut facts = ClaimFactsBuilder::development_m3()
        .accepted_candidate_identity(candidate_identity)
        .build();
    facts.authorization.same_uid_opt_in = true;
    // The builder records a Pass for the unit gate on this candidate; the unit gate this fixture
    // runs must still be pending, so that pre-recorded result is removed.
    facts.evidence.retain(|evidence| {
        !matches!(
            evidence.producer,
            thala_domain::evidence::EvidenceProducer::Gate { .. }
        )
    });
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body else {
        panic!("fixture target-tip snapshot has Git body");
    };
    target.commit = head.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("updated target-tip snapshot"),
    );
    let gate_command = if cfg!(windows) { "exit 0" } else { "true" };
    facts
        .gates
        .iter_mut()
        .find(|gate| gate.id.as_ref() == "unit")
        .expect("unit gate")
        .how_to_execute = gate_command.into();

    let candidate = facts.candidates[0].clone();
    let reference = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id);
    let mut update_ref = Command::new("git");
    update_ref
        .args(["update-ref", &reference, candidate_commit.as_str()])
        .current_dir(&runtime.repo_dir);
    let status = update_ref.status().expect("create fixture candidate ref");
    assert!(status.success(), "fixture candidate ref must be created");
    let operation_id = OperationId::from(format!("wp10-gate-ref-{name}"));
    let requested_seq = Seq(30_000);
    facts.git_operations.push(GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(head),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree)),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq,
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(requested_seq.0 + 1),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: reference,
        created_by: operation_id,
        recycled_by: None,
        retain_until_unix: None,
    });

    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "unit-gate")
        .unwrap()
        .clone();
    let job_ref = JobRef {
        job: JobId::from(format!("job-{name}")),
        attempt: 1,
    };
    let reservation = ReservationId::from(format!("reservation-{name}"));
    let job = Job {
        r#ref: job_ref,
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: thala_domain::authorization::AgentModel::local_gate(),
        shell: if cfg!(windows) {
            Shell::PowerShell
        } else {
            Shell::Bash
        },
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: scanned_skill_digest,
            required_skill_digests: stage.required_skill_digests.clone(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(candidate.id),
            ship_candidate_input: None,
            memory_bundle: None,
            // The Core binds a Ready row to the build of its candidate; a row without it is superseded.
            expected_build: Some(thala_domain::ids::BuildId::of_candidate(
                &candidate.identity,
            )),
            child_inputs: BTreeMap::new(),
        },
        reservation: reservation.clone(),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    // The job's input must reference a stored skill-list snapshot with the scanned digest.
    facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            scanned_skills.scanned_seq,
            SnapshotBody::SkillList(scanned_skills.clone()),
        )
        .expect("scanned skill-list snapshot matches its kind"),
    );
    for existing in &mut facts.jobs {
        existing.input.skill_list_digest = scanned_skill_digest;
    }
    facts.jobs.push(job.clone());
    let budget = Budget::new(
        BudgetId::from(format!("budget-{name}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10),
    )
    .expect("local-gate budget");
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from(format!("{name}:estimate")),
            budget: budget.id.clone(),
            reservation: reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(30_002),
        },
        LedgerEntry {
            id: LedgerEntryId::from(format!("{name}:reserve")),
            budget: budget.id,
            reservation,
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(30_003),
        },
    ]);
    let plan = facts.plan.as_ref().unwrap();
    let plan_decision = Decision {
        id: thala_domain::ids::DecisionId::from(format!("plan-adopt-{name}")),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(30_004),
    };
    facts.decisions.push(plan_decision.clone());
    write_claim_facts_fixture(&connection, &facts).expect("persist Ready local-gate fixture");
    thala_store::write::adopt_plan(
        &connection,
        &plan.id,
        plan.revision,
        &plan_decision.id,
        &|_| true,
    )
    .expect("adopt the local-gate plan");
    ReadyLocalGateFixture {
        runtime,
        config,
        connection,
        job,
        gate_command: gate_command.into(),
    }
}

/// Commits one file on top of `head` in the fixture repository and returns the commit id. The
/// commit is made with a private index, so the fixture's working tree and branch stay untouched.
fn commit_candidate_change(runtime: &super::TestRuntime, head: &str, name: &str) -> String {
    use std::process::Command;
    let repo = &runtime.repo_dir;
    let index = runtime.root.path().join(format!("candidate-{name}.index"));
    let candidate_file = runtime.root.path().join(format!("candidate-{name}.txt"));
    std::fs::write(&candidate_file, format!("candidate {name}\n")).expect("write candidate file");
    let run = |args: &[&str]| -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("GIT_INDEX_FILE", &index)
            .env("GIT_AUTHOR_NAME", "thala-fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "thala-fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .expect("run git for the candidate commit");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git output is UTF-8")
            .trim()
            .to_owned()
    };
    run(&["read-tree", head]);
    let candidate_path = candidate_file.to_string_lossy().into_owned();
    let blob = run(&["hash-object", "-w", &candidate_path]);
    run(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},candidate.txt"),
    ]);
    let tree = run(&["write-tree"]);
    run(&[
        "commit-tree",
        &tree,
        "-p",
        head,
        "-m",
        "wp10 fixture candidate",
    ])
}
