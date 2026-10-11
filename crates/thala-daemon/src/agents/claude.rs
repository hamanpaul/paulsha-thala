use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState};
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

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

pub(super) fn collect(stdout_path: &str, stderr_path: &str, payload_path: &str) -> CollectedFacts {
    crate::discovery::collect_for_harness(
        HarnessKind::Claude,
        Some("assistant:/message/model"),
        stdout_path,
        stderr_path,
        payload_path,
    )
}

fn parse_login_status(stdout: &[u8]) -> Option<LoginState> {
    let value: serde_json::Value = serde_json::from_slice(stdout).ok()?;
    match value.get("loggedIn")?.as_bool()? {
        true => Some(LoginState::LoggedIn),
        false => Some(LoginState::LoggedOut),
    }
}
