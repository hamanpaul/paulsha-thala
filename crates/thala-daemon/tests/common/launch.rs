use std::io;
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(windows)]
use std::sync::Mutex;

use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::job::{LaunchRecord, ProcessFacts, RuntimeRecord};

/// Test-only wrapper launcher: the child is the test binary's existing wrapper entry point.
pub struct TestProcessTree {
    spawn_count: AtomicUsize,
    #[cfg(target_os = "linux")]
    subreaper: bool,
    #[cfg(windows)]
    job_handles: Mutex<Vec<std::os::windows::io::OwnedHandle>>,
}

impl TestProcessTree {
    pub fn new() -> Self {
        Self {
            spawn_count: AtomicUsize::new(0),
            #[cfg(target_os = "linux")]
            subreaper: true,
            #[cfg(windows)]
            job_handles: Mutex::new(Vec::new()),
        }
    }

    pub fn spawn_count(&self) -> usize {
        self.spawn_count.load(Ordering::Relaxed)
    }

    /// Inject an escaped session outside the helper's descendant tree. Production wrappers
    /// retain their subreaper; WP8 uses this fault only to exercise Harvestable with a live UID.
    #[cfg(target_os = "linux")]
    pub fn without_subreaper() -> Self {
        Self {
            subreaper: false,
            ..Self::new()
        }
    }
}

impl ProcessTreePort for TestProcessTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        let config = thala_daemon::config::load_config(config_path)
            .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        #[cfg(windows)]
        let job = {
            let name = thala_daemon::platform::windows::job_object_name(launch);
            let handle = thala_daemon::platform::windows_job::create_named_job_object(&name)
                .map_err(|error| LaunchError::Spawn(error.to_string()))?;
            thala_daemon::platform::windows_job::make_job_object_handle_inheritable(&handle)
                .map_err(|error| LaunchError::Spawn(error.to_string()))?;
            handle
        };
        let mut command = super::wrapper_child_command(
            Path::new(launch_path),
            launch,
            &config,
            Path::new(config_path),
        )
        .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        #[cfg(target_os = "linux")]
        if !self.subreaper {
            command.env("THALA_WRAPPER_CHILD_DISABLE_SUBREAPER", "1");
        }
        let child = command
            .spawn()
            .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        super::register_spawned_wrapper_child(&child, Path::new(launch_path));
        #[cfg(windows)]
        {
            thala_daemon::platform::windows_job::make_job_object_handle_noninheritable(&job)
                .map_err(|error| LaunchError::Spawn(error.to_string()))?;
            self.job_handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(job);
        }
        self.spawn_count.fetch_add(1, Ordering::Relaxed);
        Ok(child)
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
        None
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Err(LaunchError::Platform(
            "test process tree does not kill jobs".into(),
        ))
    }

    fn kill_by_nonce(&self, _launch: &LaunchRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Err(LaunchError::Platform(
            "test process tree does not kill jobs".into(),
        ))
    }
}

pub fn add_fake_harness_environment(
    config: &mut thala_daemon::config::DaemonConfig,
    entries: impl IntoIterator<Item = (String, String)>,
) {
    for (key, value) in entries {
        // Windows names are case-insensitive: replace any spelling of the key. A leftover
        // `SYSTEMROOT` beside `SystemRoot` makes discovery drop both as ambiguous, so every
        // harness reads as absent (wrapper_process_environment applies the same rule).
        #[cfg(windows)]
        config
            .inherited_env
            .retain(|existing, _| !existing.eq_ignore_ascii_case(&key));
        config.inherited_env.insert(key, value);
    }
    // Discovery drops every spelling of a name that appears twice (minimal_discovery_environment), so
    // a case-variant pair here would silently make every harness unavailable. Fail at the fixture.
    #[cfg(windows)]
    {
        let mut seen = std::collections::BTreeMap::<String, &String>::new();
        for name in config.inherited_env.keys() {
            if let Some(previous) = seen.insert(name.to_ascii_lowercase(), name) {
                panic!(
                    "inherited_env holds case-variant duplicates {previous:?} and {name:?}; \
                     discovery would drop both"
                );
            }
        }
    }
}

pub fn open_test_store(
    runtime: &super::TestRuntime,
) -> io::Result<thala_store::connection::StoreConnectionReceipt> {
    thala_store::connection::open_path(Path::new(&runtime.paths.state_db))
        .map_err(|error| io::Error::other(error.to_string()))
}

pub fn install_ready_builder_fixture(
    connection: &thala_store::connection::Connection,
    facts: &mut thala_domain::facts::ClaimFacts,
    head: thala_domain::ids::CommitId,
    discovery: thala_domain::agent::DiscoveryRecord,
    expected_build: Option<thala_domain::ids::BuildId>,
) -> io::Result<thala_domain::job::Job> {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState};
    use thala_domain::persona::Persona;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages
                .iter()
                .find(|stage| stage.id.as_ref() == "build")
        })
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "builder stage is missing"))?;
    let skill_list = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(list) => Some(list.clone()),
            _ => None,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "skill list is missing"))?;
    facts.merge_queue.current_tip = head.clone();
    if let Some(snapshot) = facts.snapshots.get(&SnapshotKind::GitTargetTip).cloned() {
        let SnapshotBody::GitTargetTip(mut tip) = snapshot.body else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "target tip has wrong body",
            ));
        };
        tip.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                snapshot.observed_seq,
                SnapshotBody::GitTargetTip(tip),
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
        );
    }
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            facts.observed_seq,
            SnapshotBody::AgentCapability {
                available: discovery
                    .available_models
                    .iter()
                    .map(|model| thala_domain::authorization::AgentModel {
                        harness: "codex".into(),
                        model: model.clone(),
                    })
                    .collect(),
                discovered: vec![discovery],
            },
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "codex model is not allowed"))?;
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("job-launch-e2e"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: model,
        shell: super::platform_shell(),
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: skill_list.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-launch-e2e"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = Budget::new(
        BudgetId::from("budget-launch-e2e"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("ledger-launch-e2e-estimate"),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from("ledger-launch-e2e-reserve"),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    thala_testkit::builders::write_claim_facts_fixture(connection, facts)
        .map_err(|error| io::Error::other(error.to_string()))?;
    thala_store::write::insert_job(connection, &job)
        .map_err(|error| io::Error::other(error.to_string()))?;
    facts.jobs.push(job.clone());
    Ok(job)
}

/// Install a Ready planner job for a claim without a plan. The caller resolves `stage` through
/// `stage_for_ready_job`, so the fixture carries the same contract digest the launch resolves.
pub fn install_ready_planner_fixture(
    connection: &thala_store::connection::Connection,
    facts: &mut thala_domain::facts::ClaimFacts,
    stage: thala_domain::plan::Stage,
    discovery: thala_domain::agent::DiscoveryRecord,
) -> io::Result<thala_domain::job::Job> {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState};
    use thala_domain::persona::Persona;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let skill_list = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(list) => Some(list.clone()),
            _ => None,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "skill list is missing"))?;
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            facts.observed_seq,
            SnapshotBody::AgentCapability {
                available: discovery
                    .available_models
                    .iter()
                    .map(|model| thala_domain::authorization::AgentModel {
                        harness: "codex".into(),
                        model: model.clone(),
                    })
                    .collect(),
                discovered: vec![discovery],
            },
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "codex model is not allowed"))?;
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("job-launch-planning"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Planner,
        agent_model: model,
        shell: super::platform_shell(),
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: skill_list.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-launch-planning"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = Budget::new(
        BudgetId::from("budget-launch-planning"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("ledger-launch-planning-estimate"),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from("ledger-launch-planning-reserve"),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    thala_testkit::builders::write_claim_facts_fixture(connection, facts)
        .map_err(|error| io::Error::other(error.to_string()))?;
    thala_store::write::insert_job(connection, &job)
        .map_err(|error| io::Error::other(error.to_string()))?;
    facts.jobs.push(job.clone());
    Ok(job)
}
