use std::io;
use std::path::Path;

use thala_domain::agent::HarnessKind;
use thala_domain::job::{
    inspect_outcome, CancelIntent, InspectOutcome, LaunchRecord, RuntimeRecord,
};

use crate::agents::{adapter_for, HarnessCommandTable};
use crate::platform::{LaunchError, ProcessTreePort};

/// Persist a cancellation before asking the adapter to stop gently and probing the process tree.
/// The process tree is killed only after a readable `Alive` observation.
pub fn cancel_runtime(
    runtime_dir: &Path,
    runtime: &RuntimeRecord,
    intent: &CancelIntent,
    table: &HarnessCommandTable,
    fake_harness: bool,
    process_tree: &dyn ProcessTreePort,
    grace_secs: u64,
) -> Result<bool, LaunchError> {
    let expected_harness = match table.harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    };
    if expected_harness != runtime.resolved_agent_model.harness {
        return Err(LaunchError::Platform(
            "cancel intent, runtime, and command table identities differ".into(),
        ));
    }
    cancel_process_tree(
        runtime_dir,
        runtime,
        intent,
        Some(table),
        fake_harness,
        process_tree,
        grace_secs,
    )
}

/// Persist and execute cancellation for any launched job, including local gate jobs.
/// Process-tree termination is independent of adapters; a table is optional for a gentle stop.
pub fn cancel_process_tree(
    runtime_dir: &Path,
    runtime: &RuntimeRecord,
    intent: &CancelIntent,
    table: Option<&HarnessCommandTable>,
    fake_harness: bool,
    process_tree: &dyn ProcessTreePort,
    grace_secs: u64,
) -> Result<bool, LaunchError> {
    if intent.job != runtime.job {
        return Err(LaunchError::Platform(
            "cancel intent and runtime identities differ".into(),
        ));
    }
    let harness = match runtime.resolved_agent_model.harness.as_str() {
        "codex" => Some(HarnessKind::Codex),
        "claude" => Some(HarnessKind::Claude),
        "agy" => Some(HarnessKind::Agy),
        "pi" => Some(HarnessKind::Pi),
        "copilot" => Some(HarnessKind::Copilot),
        _ => None,
    };
    if table.is_some_and(|table| Some(table.harness) != harness) {
        return Err(LaunchError::Platform(
            "cancel runtime and command table identities differ".into(),
        ));
    }
    crate::envelope_io::write_json_atomic(runtime_dir.join("cancel.json"), intent)
        .map_err(platform_error)?;
    if let (Some(harness), Some(table)) = (harness, table) {
        let adapter = adapter_for(harness, fake_harness, table)
            .ok_or_else(|| LaunchError::Platform("harness command table is invalid".into()))?;
        adapter.cancel(&runtime_dir.to_string_lossy());
    }
    if inspect_outcome(&process_tree.probe(runtime)) != InspectOutcome::Alive {
        return Ok(false);
    }
    process_tree.kill_tree(runtime, grace_secs)?;
    Ok(true)
}

/// Persist cancellation before terminating a wrapper that has not written runtime.json.
pub fn cancel_unlaunched_by_nonce(
    runtime_dir: &Path,
    launch: &LaunchRecord,
    intent: &CancelIntent,
    process_tree: &dyn ProcessTreePort,
    grace_secs: u64,
) -> Result<(), LaunchError> {
    if intent.job != launch.job {
        return Err(LaunchError::Platform(
            "cancel intent and launch identities differ".into(),
        ));
    }
    crate::envelope_io::write_json_atomic(runtime_dir.join("cancel.json"), intent)
        .map_err(platform_error)?;
    process_tree.kill_by_nonce(launch, grace_secs)
}

fn platform_error(error: io::Error) -> LaunchError {
    LaunchError::Platform(format!("could not persist cancel.json: {error}"))
}
