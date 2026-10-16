//! pi harness（規格 §7.1）。WP0b：空模組；實作屬 WP1（match）與 WP6。

use std::fs;
use std::path::{Component, Path};

use thala_domain::agent::{
    api_profile_login_state, c5_model_matches, ApiProfileRecord, DiscoveryRecord, FailureMarker,
    HarnessKind,
};
use thala_domain::authorization::AgentModel as SelectedAgentModel;
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

const API_RESPONSE_LIMIT: u64 = 16 * 1024 * 1024;
const LAUNCH_RECORD_LIMIT: u64 = 1024 * 1024;

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
    profile: Option<&ApiProfileRecord>,
    credential_source_dir: &Path,
) -> DiscoveryRecord {
    let mut record =
        crate::discovery::discover_for_harness(HarnessKind::Pi, table, runner, |_| None);
    if let Some(profile) = profile {
        record.available_models = profile.models.clone();
        record.login =
            api_profile_login_state(profile, key_file_present(profile, credential_source_dir));
    }
    record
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
    let mut collected = crate::discovery::collect_for_harness(
        HarnessKind::Pi,
        None,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    );
    if identity_pointer != Some("openai_response:/model") {
        collected
            .failure_markers
            .insert(FailureMarker::OutputUnparseable);
        return collected;
    }
    let Some(stdout) = read_bounded(stdout_path, API_RESPONSE_LIMIT) else {
        collected
            .failure_markers
            .insert(FailureMarker::OutputUnparseable);
        return collected;
    };
    let Some((model, _usage)) = parse_api_response(&stdout) else {
        collected
            .failure_markers
            .insert(FailureMarker::OutputUnparseable);
        return collected;
    };

    let observed = SelectedAgentModel {
        harness: "pi".into(),
        model,
    };
    if selected_model(stdout_path).map_or(true, |selected| {
        !c5_model_matches(&selected, &observed, model_aliases)
    }) {
        collected
            .failure_markers
            .insert(FailureMarker::OptionIgnored);
    }
    collected.observed_agent_model = Some(observed);
    collected
}

/// Parse the response fields shared by discovery tests and the later usage writer.
/// Token counts remain unavailable when the response omits or contradicts `total_tokens`.
pub(crate) fn parse_api_response(bytes: &[u8]) -> Option<(String, Option<(u64, u64)>)> {
    let response = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
    let model = response
        .get("model")
        .and_then(serde_json::Value::as_str)?
        .trim();
    if model.is_empty() {
        return None;
    }
    let usage = response.get("usage").and_then(parse_api_usage);
    Some((model.to_owned(), usage))
}

fn parse_api_usage(usage: &serde_json::Value) -> Option<(u64, u64)> {
    let prompt = usage.get("prompt_tokens")?.as_u64()?;
    let completion = usage.get("completion_tokens")?.as_u64()?;
    let total = usage.get("total_tokens")?.as_u64()?;
    (prompt.checked_add(completion) == Some(total)).then_some((prompt, completion))
}

fn selected_model(stdout_path: &str) -> Option<SelectedAgentModel> {
    let runtime_dir = Path::new(stdout_path).parent()?;
    let launch_path = runtime_dir.join("launch.json");
    let launch = read_bounded(&launch_path, LAUNCH_RECORD_LIMIT)?;
    let launch = serde_json::from_slice::<serde_json::Value>(&launch).ok()?;
    Some(SelectedAgentModel {
        harness: launch.pointer("/agent_model/harness")?.as_str()?.to_owned(),
        model: launch.pointer("/agent_model/model")?.as_str()?.to_owned(),
    })
}

fn key_file_present(profile: &ApiProfileRecord, credential_source_dir: &Path) -> bool {
    let relative = Path::new(&profile.key_file);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return false;
    }
    let Some(source) = credential_source_dir.canonicalize().ok() else {
        return false;
    };
    let Some(key_file) = credential_source_dir.join(relative).canonicalize().ok() else {
        return false;
    };
    key_file.starts_with(source) && fs::metadata(key_file).is_ok_and(|metadata| metadata.is_file())
}

fn read_bounded(path: impl AsRef<Path>, limit: u64) -> Option<Vec<u8>> {
    let path = path.as_ref();
    if fs::metadata(path).ok()?.len() > limit {
        return None;
    }
    fs::read(path).ok()
}

#[cfg(test)]
mod tests {
    use super::{collect, discover, parse_api_response};
    use crate::agents::{CommandOutcome, CommandRunPort};
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use thala_domain::agent::{
        classify_failure, ApiEndpointKind, ApiProfileRecord, FailureMarker, HarnessFailureFacts,
        LoginState,
    };
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{BudgetUnitKind, Units};
    use thala_domain::job::FailureClass;

    struct VersionRunner(AtomicUsize);

    impl CommandRunPort for VersionRunner {
        fn run(
            &self,
            program: &str,
            argv: &[String],
            _env: &BTreeMap<String, String>,
            _timeout_secs: u64,
        ) -> CommandOutcome {
            assert_eq!(program, "THALA_PI_BIN");
            assert_eq!(argv, &["--version"]);
            self.0.fetch_add(1, Ordering::SeqCst);
            CommandOutcome {
                exit_code: Some(0),
                stdout: b"pi fake 1.0".to_vec(),
                stderr: Vec::new(),
                not_found: false,
            }
        }
    }

    #[test]
    fn s11_12_pi_discover_six_fields_no_network() {
        let source = tempfile::tempdir().unwrap();
        let key_file = source.path().join("pi.key");
        std::fs::write(&key_file, b"fixture-only-secret").unwrap();
        let endpoint = TcpListener::bind("127.0.0.1:0").unwrap();
        endpoint.set_nonblocking(true).unwrap();
        let profile = ApiProfileRecord {
            profile: "fixture".into(),
            endpoint: ApiEndpointKind::LiteLlm,
            base_url: format!("http://{}/v1", endpoint.local_addr().unwrap()),
            models: vec!["fake-gpt".into()],
            key_file: "pi.key".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
        };
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/pi.json"
        ))
        .unwrap();
        let runner = VersionRunner(AtomicUsize::new(0));

        let record = discover(&table, &runner, Some(&profile), source.path());

        assert_eq!(record.harness, thala_domain::agent::HarnessKind::Pi);
        assert!(record.cli_present);
        assert_eq!(record.version.as_deref(), Some("pi fake 1.0"));
        assert_eq!(record.available_models, vec!["fake-gpt"]);
        assert_eq!(record.login, LoginState::LoggedIn);
        assert!(!record.quota_readable);
        assert_eq!(
            record.skill_support,
            thala_domain::agent::SkillSupport::Unknown
        );
        assert_eq!(runner.0.load(Ordering::SeqCst), 1);
        assert!(matches!(
            endpoint.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));

        std::fs::remove_file(key_file).unwrap();
        let absent = discover(&table, &runner, Some(&profile), source.path());
        assert_eq!(absent.login, LoginState::LoggedOut);
        assert_eq!(runner.0.load(Ordering::SeqCst), 2);
        assert!(matches!(
            endpoint.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn c5_pi_observed_model_equals_selected_fake() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("launch.json"),
            br#"{"agent_model":{"harness":"pi","model":"fake-gpt"}}"#,
        )
        .unwrap();
        std::fs::write(directory.path().join("stderr"), b"").unwrap();
        std::fs::write(
            directory.path().join("payload.json"),
            br#"{"plan":"fixture"}"#,
        )
        .unwrap();
        let stdout = runtime.join("stdout");

        let run = |model: Option<&str>| {
            let response = match model {
                Some(model) => serde_json::json!({
                    "model": model,
                    "usage": {"prompt_tokens": 1200, "completion_tokens": 300, "total_tokens": 1500}
                }),
                None => serde_json::json!({
                    "usage": {"prompt_tokens": 1200, "completion_tokens": 300, "total_tokens": 1500}
                }),
            };
            std::fs::write(&stdout, serde_json::to_vec(&response).unwrap()).unwrap();
            collect(
                Some("openai_response:/model"),
                &[],
                &[],
                stdout.to_str().unwrap(),
                directory.path().join("stderr").to_str().unwrap(),
                directory.path().join("payload.json").to_str().unwrap(),
            )
        };

        let matching = run(Some("fake-gpt"));
        assert_eq!(
            matching.observed_agent_model,
            Some(AgentModel {
                harness: "pi".into(),
                model: "fake-gpt".into(),
            })
        );
        assert!(!matching
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));
        assert_eq!(
            parse_api_response(&std::fs::read(&stdout).unwrap()),
            Some(("fake-gpt".into(), Some((1200, 300))))
        );

        let mismatch = run(Some("other-model"));
        assert_eq!(
            classify_failure(&HarnessFailureFacts {
                exit_code: Some(0),
                timed_out: false,
                killed_without_terminal: false,
                markers: mismatch.failure_markers,
            }),
            Some(FailureClass::ContractViolation)
        );

        let missing = run(None);
        assert_eq!(missing.observed_agent_model, None);
        assert!(missing
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
    }

    #[test]
    fn c5_pi_response_without_model_is_not_observable() {
        let response =
            br#"{"usage":{"prompt_tokens":1200,"completion_tokens":300,"total_tokens":1500}}"#;
        assert!(parse_api_response(response).is_none());
    }

    #[test]
    fn c5_pi_usage_rejects_inconsistent_total_tokens() {
        let response = br#"{"model":"fake-gpt","usage":{"prompt_tokens":1200,"completion_tokens":300,"total_tokens":1499}}"#;
        let parsed = parse_api_response(response).expect("identity remains observable");

        assert_eq!(parsed.0, "fake-gpt");
        assert_eq!(parsed.1, None);
    }

    #[test]
    fn c5_pi_identity_requires_the_shipped_response_pointer() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("stdout"), br#"{"model":"fake-gpt"}"#).unwrap();
        std::fs::write(
            runtime.join("launch.json"),
            br#"{"agent_model":{"harness":"pi","model":"fake-gpt"}}"#,
        )
        .unwrap();
        std::fs::write(directory.path().join("stderr"), b"").unwrap();
        std::fs::write(directory.path().join("payload.json"), br#"{}"#).unwrap();

        let collected = collect(
            Some("assistant:/message/model"),
            &[],
            &[],
            runtime.join("stdout").to_str().unwrap(),
            directory.path().join("stderr").to_str().unwrap(),
            directory.path().join("payload.json").to_str().unwrap(),
        );

        assert_eq!(collected.observed_agent_model, None);
        assert!(collected
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
    }
}
