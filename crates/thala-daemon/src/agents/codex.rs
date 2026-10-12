use thala_domain::agent::{DiscoveryRecord, FailureMarker, HarnessKind, LoginState};
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandOutcome, CommandRunPort, HarnessCommandTable};

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    crate::discovery::discover_for_harness(HarnessKind::Codex, table, runner, parse_login_status)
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
        HarnessKind::Codex,
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    )
}

fn parse_login_status(outcome: &CommandOutcome) -> Option<LoginState> {
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&outcome.stdout),
        String::from_utf8_lossy(&outcome.stderr)
    )
    .to_ascii_lowercase();
    match outcome.exit_code {
        Some(0) if output.contains("logged in") && !output.contains("not logged in") => {
            Some(LoginState::LoggedIn)
        }
        Some(1) if output.contains("not logged in") => Some(LoginState::LoggedOut),
        _ => None,
    }
}
