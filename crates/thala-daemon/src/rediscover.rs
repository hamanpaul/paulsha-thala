use std::io;

use thala_domain::job::{inspect_outcome, InspectOutcome, JobRef, RuntimeRecord};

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
