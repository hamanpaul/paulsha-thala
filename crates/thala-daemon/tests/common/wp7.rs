use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use thala_domain::agent::DiscoveryRecord;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, BuildId, CommitId, JobId, LedgerEntryId, ReservationId, Seq};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
use thala_domain::persona::Persona;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

/// Include the runtime artifacts and wrapper-visible logs when launch integration tests time out.
pub fn runtime_directory_diagnostic(runtime_dir: &Path) -> String {
    let mut entries = match fs::read_dir(runtime_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect::<Vec<_>>(),
        Err(error) => {
            return format!(
                "runtime_dir={} read_dir_error={error}{}",
                runtime_dir.display(),
                parent_subprocess_diagnostic(runtime_dir)
            );
        }
    };
    entries.sort();
    let mut diagnostic = format!("runtime_dir={} contents:", runtime_dir.display());
    for path in entries {
        match fs::metadata(&path) {
            Ok(metadata) => diagnostic.push_str(&format!(
                "\n{} ({} bytes)",
                path.file_name().unwrap_or_default().to_string_lossy(),
                metadata.len()
            )),
            Err(error) => diagnostic.push_str(&format!(
                "\n{} (metadata error: {error})",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some(
                "wrapper.stderr.log"
                    | "stdout.log"
                    | "stderr.log"
                    | "runtime.json"
                    | "terminal.json"
            )
        ) {
            match fs::read(&path) {
                Ok(bytes) => {
                    let shown = &bytes[..bytes.len().min(8 * 1024)];
                    diagnostic.push_str(&format!(
                        "\n--- {} ---\n{}",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        String::from_utf8_lossy(shown)
                    ));
                    if bytes.len() > shown.len() {
                        diagnostic.push_str("\n<truncated>");
                    }
                }
                Err(error) => diagnostic.push_str(&format!("\nread error: {error}")),
            }
        }
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("launch.json" | "daemon-config.json")
        ) {
            if let Ok(bytes) = fs::read(&path) {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if path.file_name().and_then(|name| name.to_str()) == Some("launch.json") {
                        let argv0 = value
                            .get("argv")
                            .and_then(serde_json::Value::as_array)
                            .and_then(|argv| argv.first())
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("<missing>");
                        let shell = value
                            .get("shell_program")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("<missing>");
                        let cwd = value
                            .get("worktree_path")
                            .and_then(serde_json::Value::as_str)
                            .or_else(|| value.get("job_home").and_then(serde_json::Value::as_str))
                            .unwrap_or("<missing>");
                        diagnostic.push_str(&format!(
                            "\nlaunch argv[0]={argv0} shell_program={shell} cwd={cwd}"
                        ));
                    } else if let Some(endpoint) = value
                        .pointer("/paths/monitor_endpoint")
                        .and_then(serde_json::Value::as_str)
                    {
                        diagnostic.push_str(&format!("\nmonitor_endpoint={endpoint}"));
                    }
                }
            }
        }
    }
    diagnostic.push_str(&parent_subprocess_diagnostic(runtime_dir));
    diagnostic
}

/// The crash-launch helper writes its output and no-crash report into the runtime root that holds
/// `runtime_dir`; append them so a parent failure shows what the helper saw.
fn parent_subprocess_diagnostic(runtime_dir: &Path) -> String {
    runtime_dir
        .parent()
        .map(super::launch_recovery::subprocess_diagnostic)
        .unwrap_or_default()
}

/// Launch-side state for a timed-out wait on a job (or on any job when `job` is None): every runtime
/// directory and every directory launch isolated under the isolation root, each with its
/// wrapper.stderr.log. When a wrapper never writes runtime.json and is no longer in its Job Object,
/// launch moves the runtime directory to `launch-abandoned-<job>@<attempt>-*` (isolate_unlaunched), so
/// the job's directory is looked up in both roots.
pub fn launch_tree_diagnostic(
    paths: &thala_daemon::config::RuntimePaths,
    job: Option<&JobRef>,
) -> String {
    let runtime_name = job.map(|job| format!("job-{}@{}", job.job, job.attempt));
    let isolated_prefix = job.map(|job| format!("launch-abandoned-{}@{}-", job.job, job.attempt));
    let mut diagnostic = String::new();
    append_directory_listing(
        &mut diagnostic,
        "runtime_root",
        &paths.runtime_root,
        |name| {
            runtime_name
                .as_deref()
                .map_or(true, |wanted| name == wanted)
        },
    );
    append_directory_listing(
        &mut diagnostic,
        "isolation_root",
        &paths.isolation_root,
        |name| {
            isolated_prefix
                .as_deref()
                .map_or(true, |prefix| name.starts_with(prefix))
        },
    );
    diagnostic
}

fn append_directory_listing(
    diagnostic: &mut String,
    label: &str,
    root: &str,
    wanted: impl Fn(&str) -> bool,
) {
    match fs::read_dir(root) {
        Ok(entries) => {
            let mut dirs = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(&wanted)
                })
                .collect::<Vec<_>>();
            dirs.sort();
            diagnostic.push_str(&format!("{label}={root} entries={}", dirs.len()));
            for dir in dirs {
                diagnostic.push('\n');
                diagnostic.push_str(&runtime_directory_diagnostic(&dir));
            }
        }
        Err(error) => diagnostic.push_str(&format!("{label}={root} read_dir_error={error}")),
    }
    diagnostic.push('\n');
}

/// Harness executables as the daemon will run them, with whether each exists. A missing or
/// misplaced fake harness is the first thing to rule out when a job never starts.
pub fn harness_executable_diagnostic(
    harness_executables: &BTreeMap<thala_domain::agent::HarnessKind, String>,
) -> String {
    harness_executables
        .iter()
        .map(|(kind, path)| {
            format!(
                "harness {kind:?}: {path} (exists={})",
                Path::new(path).is_file()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Add a uniquely named Ready builder claim to a shared test store for WP7 capacity fixtures.
#[allow(clippy::too_many_arguments)]
pub fn install_ready_builder_claim(
    connection: &thala_store::connection::Connection,
    facts: &mut ClaimFacts,
    job_id: &str,
    reservation_id: &str,
    budget_id: &str,
    head: CommitId,
    discovery: DiscoveryRecord,
    global_capacity: u32,
    expected_build: Option<BuildId>,
) -> io::Result<Job> {
    install_ready_builder_claim_with_shell(
        connection,
        facts,
        job_id,
        reservation_id,
        budget_id,
        head,
        discovery,
        global_capacity,
        expected_build,
        super::platform_shell(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn install_ready_builder_claim_with_shell(
    connection: &thala_store::connection::Connection,
    facts: &mut ClaimFacts,
    job_id: &str,
    reservation_id: &str,
    budget_id: &str,
    head: CommitId,
    discovery: DiscoveryRecord,
    global_capacity: u32,
    expected_build: Option<BuildId>,
    shell: Shell,
) -> io::Result<Job> {
    let mut sequence_seed = 2_166_136_261_u64;
    for byte in facts.claim.id.as_ref().bytes() {
        sequence_seed = (sequence_seed ^ u64::from(byte)).wrapping_mul(16_777_619);
    }
    let observed_seq = Seq(sequence_seed % 1_000_000 + 10);
    facts.observed_seq = observed_seq;
    let prior_snapshots = std::mem::take(&mut facts.snapshots);
    for (index, (kind, snapshot)) in prior_snapshots.into_iter().enumerate() {
        facts.snapshots.insert(
            kind,
            Snapshot::new(kind, Seq(observed_seq.0 + index as u64 + 1), snapshot.body)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
        );
    }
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
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = global_capacity;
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
            job: JobId::from(job_id),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: model,
        shell,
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
        reservation: ReservationId::from(reservation_id),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = Budget::new(
        BudgetId::from(budget_id),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    facts.budgets.push(budget.clone());
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from(format!("{budget_id}-estimate")),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from(format!("{budget_id}-reserve")),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    facts.jobs.push(job.clone());
    thala_testkit::builders::write_claim_facts_fixture(connection, facts)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(job)
}

/// Add an open claim and reservation budget without dispatching a job.
pub fn install_capacity_claim(
    connection: &thala_store::connection::Connection,
    facts: &mut ClaimFacts,
    head: CommitId,
    discovery: DiscoveryRecord,
    global_capacity: u32,
    budget_id: &str,
) -> io::Result<()> {
    let mut sequence_seed = 2_166_136_261_u64;
    for byte in facts.claim.id.as_ref().bytes() {
        sequence_seed = (sequence_seed ^ u64::from(byte)).wrapping_mul(16_777_619);
    }
    let observed_seq = Seq(sequence_seed % 1_000_000 + 10);
    facts.observed_seq = observed_seq;
    let prior_snapshots = std::mem::take(&mut facts.snapshots);
    for (index, (kind, snapshot)) in prior_snapshots.into_iter().enumerate() {
        facts.snapshots.insert(
            kind,
            Snapshot::new(kind, Seq(observed_seq.0 + index as u64 + 1), snapshot.body)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
        );
    }
    facts.merge_queue.current_tip = head.clone();
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = global_capacity;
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
    facts.budgets.push(
        Budget::new(
            BudgetId::from(budget_id),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(4),
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?,
    );
    thala_testkit::builders::write_claim_facts_fixture(connection, facts)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}
