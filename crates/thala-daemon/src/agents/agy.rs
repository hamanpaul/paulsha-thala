use thala_domain::agent::{DiscoveryRecord, FailureMarker, HarnessKind};
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    crate::discovery::discover_for_harness(HarnessKind::Agy, table, runner, |_| None)
}

pub(super) fn launch_argv(
    launch: &LaunchRecord,
    prompt_file: &str,
) -> Result<Vec<String>, AgentError> {
    crate::discovery::expand_launch_argv(launch, prompt_file)
}

pub(super) fn collect(
    identity_pointer: Option<&str>,
    markers: &[(String, FailureMarker)],
    model_aliases: &[(String, String)],
    stdout_path: &str,
    stderr_path: &str,
    payload_path: &str,
) -> CollectedFacts {
    crate::discovery::collect_for_harness(
        HarnessKind::Agy,
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    )
}
