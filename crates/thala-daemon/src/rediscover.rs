use std::io;

use thala_domain::job::{
    inspect_outcome, InspectOutcome, JobRef, RediscoverOutcome, RuntimeRecord,
};
use thala_domain::projection::{DoctorEntry, DoctorKind};

use crate::platform::ProcessTreePort;

/// Read process identity through the platform implementation and apply the shared fail-closed rule.
pub fn inspect_runtime(
    process_tree: &dyn ProcessTreePort,
    runtime: &RuntimeRecord,
) -> InspectOutcome {
    inspect_outcome(&process_tree.probe(runtime))
}

/// Persist a daemon exit fact only after the process tree is mechanically confirmed absent.
pub fn record_confirmed_exit(
    connection: &rusqlite::Connection,
    job: &JobRef,
    runtime: &RuntimeRecord,
    outcome: InspectOutcome,
    reason: &str,
) -> io::Result<bool> {
    if runtime.job != *job {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime identity does not match the job being reconciled",
        ));
    }
    if !matches!(
        outcome,
        InspectOutcome::Exited | InspectOutcome::ForeignProcess
    ) {
        return Ok(false);
    }
    thala_store::write::record_process_tree_exit(
        connection,
        job,
        &runtime.envelope.runtime_instance_id,
        reason,
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(true)
}

/// Record the exit of a collected job whose runtime and launch records are gone (m3-wp10 round 16). Collection
/// already confirmed the tree absent, so the epoch gate writes `runtime_instance_changed` from that state.
/// The caller checks that the job belongs to the instance being replaced.
pub fn record_exit_from_collection(
    connection: &rusqlite::Connection,
    job: &JobRef,
    instance: &str,
) -> io::Result<()> {
    thala_store::write::record_process_tree_exit(
        connection,
        job,
        instance,
        "runtime_instance_changed",
    )
    .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn record_test_process_tree_exit(
    connection: &rusqlite::Connection,
    job: &JobRef,
    instance: &str,
    reason: &str,
) -> io::Result<()> {
    thala_store::write::record_process_tree_exit(connection, job, instance, reason)
        .map_err(|error| io::Error::other(error.to_string()))
}

/// Apply the daemon-owned effects of one rediscovery decision.
#[allow(clippy::too_many_arguments)]
pub fn record_outcome(
    connection: &rusqlite::Connection,
    claim: &thala_domain::ids::ClaimId,
    job: &JobRef,
    runtime: Option<&RuntimeRecord>,
    outcome: RediscoverOutcome,
    inspect: Option<InspectOutcome>,
    current_instance: &str,
    doctor_entries: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    match outcome {
        RediscoverOutcome::Harvestable
        | RediscoverOutcome::ExitedWithoutTerminal
        | RediscoverOutcome::ConfirmedAbsent => {
            let Some(runtime) = runtime else {
                return Ok(());
            };
            let reason = if runtime.envelope.runtime_instance_id == current_instance {
                "tree_exited"
            } else {
                "runtime_instance_changed"
            };
            record_confirmed_exit(
                connection,
                job,
                runtime,
                inspect.unwrap_or(InspectOutcome::Unreadable),
                reason,
            )?;
        }
        RediscoverOutcome::KeepForDoctor => doctor_entries.push(DoctorEntry {
            kind: DoctorKind::JobUndetermined,
            claim: Some(claim.clone()),
            job: Some(job.clone()),
            detail: "Launched job process tree cannot be determined safely".to_owned(),
        }),
        _ => {}
    }
    Ok(())
}
