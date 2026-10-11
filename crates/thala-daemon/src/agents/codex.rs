use thala_domain::agent::{DiscoveryRecord, FailureMarker, HarnessKind, LoginState};
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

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

fn parse_login_status(stdout: &[u8]) -> Option<LoginState> {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(stdout) {
        if let Some(logged_in) = value.get("loggedIn").and_then(serde_json::Value::as_bool) {
            return Some(if logged_in {
                LoginState::LoggedIn
            } else {
                LoginState::LoggedOut
            });
        }
    }
    let normalized = String::from_utf8_lossy(stdout).to_ascii_lowercase();
    if normalized.contains("not logged in")
        || normalized.contains("logged out")
        || normalized.contains("\"loggedin\": false")
        || normalized.contains("\"loggedin\":false")
    {
        Some(LoginState::LoggedOut)
    } else if normalized.contains("logged in")
        || normalized.contains("\"loggedin\": true")
        || normalized.contains("\"loggedin\":true")
    {
        Some(LoginState::LoggedIn)
    } else {
        None
    }
}
