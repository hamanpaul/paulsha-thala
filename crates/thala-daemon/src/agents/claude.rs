use thala_domain::agent::{DiscoveryRecord, FailureMarker, HarnessKind, LoginState};
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandOutcome, CommandRunPort, HarnessCommandTable};

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    crate::discovery::discover_for_harness(HarnessKind::Claude, table, runner, parse_login_status)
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
        HarnessKind::Claude,
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    )
}

fn parse_login_status(outcome: &CommandOutcome) -> Option<LoginState> {
    if outcome.exit_code != Some(0) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&outcome.stdout).ok()?;
    match value.get("loggedIn")?.as_bool()? {
        true => Some(LoginState::LoggedIn),
        false => Some(LoginState::LoggedOut),
    }
}
