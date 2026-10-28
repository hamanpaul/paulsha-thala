//! pi harness（規格 §7.1；m4-wp14-vendor-rulings）。
//!
//! 真實 pi CLI（npm `@earendil-works/pi-coding-agent`）以 `--mode json` 輸出 JSONL 事件流：
//! 每則完成的 assistant 訊息以 `{"type":"message_end","message":{"role":"assistant",...}}`
//! 出現，帶 `provider`、`model`（必要時 `responseModel`）與
//! `usage{input,output,cacheRead,cacheWrite,totalTokens}`。身分與 usage 都只取自這些事件。

use std::fs;
use std::path::{Component, Path};

use thala_domain::agent::{
    api_profile_login_state, c5_model_matches, ApiEndpointKind, ApiProfileRecord, DiscoveryRecord,
    FailureMarker, HarnessKind, LoginState,
};
use thala_domain::authorization::AgentModel as SelectedAgentModel;
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

/// 出貨表 `identity_pointer`：assistant `message_end` 的 `/message/model`
/// （API 回應模型不同時 pi 另記 `responseModel`，以它為準）。
pub(crate) const PI_IDENTITY_POINTER: &str = "message_end:/message/model";
const LAUNCH_RECORD_LIMIT: u64 = 1024 * 1024;

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
    profiles: &[ApiProfileRecord],
    credential_home: &Path,
) -> DiscoveryRecord {
    let mut record =
        crate::discovery::discover_for_harness(HarnessKind::Pi, table, runner, |_| None);
    apply_profile_discovery(&mut record, profiles, credential_home);
    record
}

fn apply_profile_discovery(
    record: &mut DiscoveryRecord,
    profiles: &[ApiProfileRecord],
    credential_home: &Path,
) {
    if profiles.is_empty() {
        return;
    }
    // 單一非 Vertex profile 維持既有 M4 盤點的相容例外：key 不在時仍回報該 profile
    // 宣告的 models（M1 discovery 以 `api_profiles.first()` 讀單一 profile；M4 的
    // LiteLLM fixture 也要求此行為）。Vertex 依 §9.4(6) 只列 key 檔存在之 profile，
    // 所以單一 Vertex 且 key 不存在時仍走下方分支，`available_models` 為空。
    if profiles.len() == 1 && profiles[0].endpoint != ApiEndpointKind::GoogleVertex {
        let profile = &profiles[0];
        let present = key_file_present(profile, credential_home);
        eprintln!("{}", profile_discovery_line(profile, present));
        record.available_models = profile.models.clone();
        record.login = api_profile_login_state(profile, present);
        return;
    }
    let mut models = Vec::new();
    let mut any_logged_in = false;
    let mut all_keys_missing = true;
    for profile in profiles {
        let present = key_file_present(profile, credential_home);
        if present {
            all_keys_missing = false;
        }
        eprintln!("{}", profile_discovery_line(profile, present));
        if present && api_profile_login_state(profile, present) == LoginState::LoggedIn {
            any_logged_in = true;
            for model in &profile.models {
                if !models.contains(model) {
                    models.push(model.clone());
                }
            }
        }
    }
    record.available_models = models;
    record.login = if any_logged_in {
        LoginState::LoggedIn
    } else if all_keys_missing {
        LoginState::LoggedOut
    } else {
        LoginState::Unknown
    };
}

/// 一行一個 profile：名稱、端點、key 檔是否存在。不讀、不寫 key 內容。
fn profile_discovery_line(profile: &ApiProfileRecord, key_present: bool) -> String {
    let name = profile.profile.replace(['\n', '\r'], " ");
    format!(
        "pi discovery profile={name} endpoint={} key_present={key_present}",
        endpoint_label(profile.endpoint)
    )
}

fn endpoint_label(endpoint: ApiEndpointKind) -> &'static str {
    match endpoint {
        ApiEndpointKind::AzureOpenAi => "azure_open_ai",
        ApiEndpointKind::LiteLlm => "lite_llm",
        ApiEndpointKind::Anthropic => "anthropic",
        ApiEndpointKind::GoogleVertex => "google_vertex",
    }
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
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    );
    if identity_pointer != Some(PI_IDENTITY_POINTER) {
        collected.observed_agent_model = None;
        collected
            .failure_markers
            .insert(FailureMarker::OutputUnparseable);
        return collected;
    }
    let Some(observed) = collected.observed_agent_model.clone() else {
        collected
            .failure_markers
            .insert(FailureMarker::OutputUnparseable);
        return collected;
    };
    if selected_model(stdout_path).map_or(true, |selected| {
        !c5_model_matches(&selected, &observed, model_aliases)
    }) {
        collected
            .failure_markers
            .insert(FailureMarker::OptionIgnored);
    }
    collected
}

/// 一則 assistant 訊息的實際模型：`responseModel`（API 回應與請求不同時才有）優先，否則 `model`。
pub(crate) fn observed_model_of_message(message: &serde_json::Value) -> Option<String> {
    ["responseModel", "model"].into_iter().find_map(|key| {
        message
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_owned)
    })
}

/// pi 一次 API 呼叫回報的 token 計數（`usage.input/output/cacheRead/cacheWrite`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PiUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl PiUsage {
    pub(crate) fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            input: self.input.checked_add(other.input)?,
            output: self.output.checked_add(other.output)?,
            cache_read: self.cache_read.checked_add(other.cache_read)?,
            cache_write: self.cache_write.checked_add(other.cache_write)?,
        })
    }
}

/// 帶計費 usage 的 pi 事件：`message_end` 的 assistant 訊息，或帶 `usage` 的 toolResult
/// （巢狀呼叫）。job 的 usage＝所有這類事件的總和；任一筆欄位不合法則整個 job 不可觀測。
pub(crate) fn is_usage_event(event: &serde_json::Value) -> bool {
    if event.get("type").and_then(serde_json::Value::as_str) != Some("message_end") {
        return false;
    }
    let Some(message) = event.get("message") else {
        return false;
    };
    match message.get("role").and_then(serde_json::Value::as_str) {
        Some("assistant") => true,
        Some("toolResult") => message.get("usage").is_some_and(|usage| !usage.is_null()),
        _ => false,
    }
}

/// 解析單一 usage 事件；`totalTokens` 必須等於四項總和，否則視為不可觀測。
pub(crate) fn parse_usage_event(event: &serde_json::Value) -> Option<PiUsage> {
    if !is_usage_event(event) {
        return None;
    }
    let usage = event.pointer("/message/usage")?;
    let field = |key: &str| usage.get(key)?.as_u64();
    let parsed = PiUsage {
        input: field("input")?,
        output: field("output")?,
        cache_read: field("cacheRead")?,
        cache_write: field("cacheWrite")?,
    };
    let total = parsed
        .input
        .checked_add(parsed.output)?
        .checked_add(parsed.cache_read)?
        .checked_add(parsed.cache_write)?;
    (field("totalTokens")? == total).then_some(parsed)
}

/// 整段 pi JSONL 的 usage 總和。沒有任何 usage 事件或任一筆不合法 → None（不可觀測）。
pub(crate) fn sum_usage<'a>(
    events: impl IntoIterator<Item = &'a serde_json::Value>,
) -> Option<PiUsage> {
    let mut total: Option<PiUsage> = None;
    for event in events {
        if !is_usage_event(event) {
            continue;
        }
        let usage = parse_usage_event(event)?;
        total = Some(total.unwrap_or_default().checked_add(usage)?);
    }
    total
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

fn key_file_present(profile: &ApiProfileRecord, credential_home: &Path) -> bool {
    let relative = Path::new(&profile.key_file);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return false;
    }
    let Some(source) = credential_home.canonicalize().ok() else {
        return false;
    };
    let Some(key_file) = credential_home.join(relative).canonicalize().ok() else {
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
    use super::{collect, discover, parse_usage_event, sum_usage, PiUsage, PI_IDENTITY_POINTER};
    use crate::agents::{CommandOutcome, CommandRunPort};
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use thala_domain::agent::{
        classify_failure, ApiEndpointKind, ApiProfileRecord, FailureMarker, HarnessFailureFacts,
        LoginState,
    };
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{
        settlement_for, BudgetUnitKind, Units, UsageRecord, UsageSourceKind,
    };
    use thala_domain::ids::JobId;
    use thala_domain::job::{FailureClass, JobRef};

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
                stdout: b"1.3.0".to_vec(),
                stderr: Vec::new(),
                not_found: false,
            }
        }
    }

    fn assistant_end(model: Option<&str>, usage: serde_json::Value) -> serde_json::Value {
        let mut message = serde_json::json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "OK"}],
            "api": "anthropic-messages",
            "provider": "anthropic",
            "usage": usage,
            "stopReason": "stop"
        });
        if let Some(model) = model {
            message["model"] = model.into();
        }
        serde_json::json!({"type": "message_end", "message": message})
    }

    fn usage(input: u64, output: u64, cache_read: u64, cache_write: u64) -> serde_json::Value {
        serde_json::json!({
            "input": input,
            "output": output,
            "cacheRead": cache_read,
            "cacheWrite": cache_write,
            "totalTokens": input + output + cache_read + cache_write,
            "cost": {"total": 0}
        })
    }

    fn jsonl(events: &[serde_json::Value]) -> Vec<u8> {
        let mut bytes = br#"{"type":"session","version":3,"id":"fixture"}"#.to_vec();
        bytes.push(b'\n');
        for event in events {
            bytes.extend(serde_json::to_vec(event).unwrap());
            bytes.push(b'\n');
        }
        bytes
    }

    #[test]
    fn pi_adapter_discovers_declared_profile_without_network() {
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(source.path().join("pi")).unwrap();
        let key_file = source.path().join("pi/key");
        std::fs::write(&key_file, b"fixture-only-secret").unwrap();
        let endpoint = TcpListener::bind("127.0.0.1:0").unwrap();
        endpoint.set_nonblocking(true).unwrap();
        let profile = ApiProfileRecord {
            profile: "fixture".into(),
            endpoint: ApiEndpointKind::Anthropic,
            base_url: format!("http://{}", endpoint.local_addr().unwrap()),
            models: vec!["claude-haiku-5-5".into()],
            key_file: "pi/key".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: Default::default(),
        };
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/pi.json"
        ))
        .unwrap();
        assert_eq!(table.credential_files, vec!["pi/key".to_owned()]);
        let runner = VersionRunner(AtomicUsize::new(0));

        let record = discover(
            &table,
            &runner,
            std::slice::from_ref(&profile),
            source.path(),
        );

        assert_eq!(record.harness, thala_domain::agent::HarnessKind::Pi);
        assert!(record.cli_present);
        assert_eq!(record.version.as_deref(), Some("1.3.0"));
        assert_eq!(record.available_models, vec!["claude-haiku-5-5"]);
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
        let absent = discover(
            &table,
            &runner,
            std::slice::from_ref(&profile),
            source.path(),
        );
        assert_eq!(absent.login, LoginState::LoggedOut);
        assert_eq!(runner.0.load(Ordering::SeqCst), 2);
        assert!(matches!(
            endpoint.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn s11_12_pi_discovery_profile_line_names_endpoint_and_key_presence() {
        let secret = "vertex-profile-fixture-secret";
        let profile = ApiProfileRecord {
            profile: "google-vertex".into(),
            endpoint: ApiEndpointKind::GoogleVertex,
            base_url: "https://example.invalid".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: "pi/vertex-key".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: Default::default(),
        };
        let absent = super::profile_discovery_line(&profile, false);
        assert_eq!(
            absent,
            "pi discovery profile=google-vertex endpoint=google_vertex key_present=false"
        );
        assert!(!absent.contains(secret));
        assert!(!absent.contains(&profile.key_file));
        let present = super::profile_discovery_line(&profile, true);
        assert!(present.contains("key_present=true"));
        assert!(!present.contains(secret));
    }

    #[test]
    fn s11_12_pi_vertex_single_profile_without_key_reports_no_models() {
        // 單一 Vertex profile 且 key 不存在：依 §9.4(6)，`available_models` 應為空，
        // 不把 gemini-4-argon 列入（這是 finding #1 要求消除的退化）。
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(source.path().join("pi")).unwrap();
        let endpoint = TcpListener::bind("127.0.0.1:0").unwrap();
        endpoint.set_nonblocking(true).unwrap();
        let profile = ApiProfileRecord {
            profile: "google-vertex".into(),
            endpoint: ApiEndpointKind::GoogleVertex,
            base_url: format!("http://{}", endpoint.local_addr().unwrap()),
            models: vec!["gemini-4-argon".into()],
            key_file: "pi/vertex-key".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: Default::default(),
        };
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/pi.json"
        ))
        .unwrap();
        let runner = VersionRunner(AtomicUsize::new(0));

        let absent = discover(
            &table,
            &runner,
            std::slice::from_ref(&profile),
            source.path(),
        );
        assert!(
            absent.available_models.is_empty(),
            "key 不存在時不得回報任何 model"
        );
        assert_eq!(absent.login, LoginState::LoggedOut);
        assert_eq!(runner.0.load(Ordering::SeqCst), 1);

        // key 到位後，單一 Vertex profile 才回報其宣告的 model（相容例外不適用於 Vertex）。
        std::fs::write(source.path().join("pi/vertex-key"), b"fixture").unwrap();
        let present = discover(
            &table,
            &runner,
            std::slice::from_ref(&profile),
            source.path(),
        );
        assert_eq!(present.available_models, vec!["gemini-4-argon".to_owned()]);
        assert_eq!(present.login, LoginState::LoggedIn);
        assert_eq!(runner.0.load(Ordering::SeqCst), 2);
        assert!(matches!(
            endpoint.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn pi_shipped_table_targets_real_cli_json_mode_with_anthropic_provider() {
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/pi.json"
        ))
        .unwrap();
        assert_eq!(
            table.launch_argv,
            [
                "--mode",
                "json",
                "--provider",
                "{provider}",
                "--model",
                "{model}",
                "--no-session"
            ]
        );
        // dispatch 表不得把 prompt 放進 argv；wrapper 一律以 stdin 交付 prompt。
        assert!(!table
            .launch_argv
            .iter()
            .any(|part| part.contains("{prompt}")));
        assert_eq!(table.identity_pointer.as_deref(), Some(PI_IDENTITY_POINTER));
        assert!(!table.dispatch_enabled);
        assert!(crate::agents::harness_table_free_commands_valid(&table));
    }

    #[test]
    fn c5_pi_observed_model_equals_selected_fake() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("launch.json"),
            br#"{"agent_model":{"harness":"pi","model":"claude-haiku-5-5"}}"#,
        )
        .unwrap();
        std::fs::write(directory.path().join("stderr"), b"").unwrap();
        std::fs::write(
            directory.path().join("payload.json"),
            br#"{"plan":"fixture"}"#,
        )
        .unwrap();
        let stdout = runtime.join("stdout");

        let run = |events: &[serde_json::Value]| {
            std::fs::write(&stdout, jsonl(events)).unwrap();
            collect(
                Some(PI_IDENTITY_POINTER),
                &[],
                &[],
                stdout.to_str().unwrap(),
                directory.path().join("stderr").to_str().unwrap(),
                directory.path().join("payload.json").to_str().unwrap(),
            )
        };

        let matching = run(&[assistant_end(Some("claude-haiku-5-5"), usage(12, 2, 0, 0))]);
        assert_eq!(
            matching.observed_agent_model,
            Some(AgentModel {
                harness: "pi".into(),
                model: "claude-haiku-5-5".into(),
            })
        );
        assert!(!matching
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));

        let mismatch = run(&[assistant_end(Some("other-model"), usage(1, 1, 0, 0))]);
        assert_eq!(
            classify_failure(&HarnessFailureFacts {
                exit_code: Some(0),
                timed_out: false,
                killed_without_terminal: false,
                markers: mismatch.failure_markers,
            }),
            Some(FailureClass::ContractViolation)
        );

        // responseModel 記錄 API 實際回應的模型，與請求不同時以它為準。
        let mut redirected = assistant_end(Some("claude-haiku-5-5"), usage(1, 1, 0, 0));
        redirected["message"]["responseModel"] = "claude-sonnet-5-5".into();
        let redirected = run(&[redirected]);
        assert_eq!(
            redirected
                .observed_agent_model
                .as_ref()
                .map(|model| model.model.as_str()),
            Some("claude-sonnet-5-5")
        );
        assert!(redirected
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));

        // 兩則 assistant 訊息模型不一致：身分不可觀測，不是 silent success。
        let split = run(&[
            assistant_end(Some("claude-haiku-5-5"), usage(1, 1, 0, 0)),
            assistant_end(Some("other-model"), usage(1, 1, 0, 0)),
        ]);
        assert_eq!(split.observed_agent_model, None);
        assert!(split
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        let missing = run(&[assistant_end(None, usage(1, 1, 0, 0))]);
        assert_eq!(missing.observed_agent_model, None);
        assert!(missing
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        // 舊的 OpenAI 相容單一物件不再被當成 pi 的回應。
        std::fs::write(
            &stdout,
            br#"{"model":"claude-haiku-5-5","usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
        )
        .unwrap();
        let legacy = collect(
            Some(PI_IDENTITY_POINTER),
            &[],
            &[],
            stdout.to_str().unwrap(),
            directory.path().join("stderr").to_str().unwrap(),
            directory.path().join("payload.json").to_str().unwrap(),
        );
        assert_eq!(legacy.observed_agent_model, None);
        assert!(legacy
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
    }

    #[test]
    fn c5_pi_error_message_maps_to_shipped_markers() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("launch.json"),
            br#"{"agent_model":{"harness":"pi","model":"claude-haiku-5-5"}}"#,
        )
        .unwrap();
        std::fs::write(directory.path().join("stderr"), b"").unwrap();
        std::fs::write(directory.path().join("payload.json"), b"{}").unwrap();
        let mut failed = assistant_end(Some("claude-haiku-5-5"), usage(0, 0, 0, 0));
        failed["message"]["stopReason"] = "error".into();
        failed["message"]["errorMessage"] =
            r#"401 {"type":"error","error":{"type":"authentication_error"}}"#.into();
        std::fs::write(runtime.join("stdout"), jsonl(&[failed])).unwrap();
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/pi.json"
        ))
        .unwrap();

        let collected = collect(
            table.identity_pointer.as_deref(),
            &table.markers,
            &table.model_aliases,
            runtime.join("stdout").to_str().unwrap(),
            directory.path().join("stderr").to_str().unwrap(),
            directory.path().join("payload.json").to_str().unwrap(),
        );

        assert!(collected
            .failure_markers
            .contains(&FailureMarker::AuthRequired));
    }

    /// pi-ai 1.3.0 的 `formatProviderError` 對 Vertex 429 輸出 `<status>: <body>` 或 SDK 訊息本文；
    /// 真字串留 WP18 RC 驗證（PLAUSIBLE）。三種形狀都必須分類成 RateLimited。
    #[test]
    fn f_thr1_pi_vertex_429_error_message_maps_to_rate_limited() {
        let cases = [
            r#"429: {"error":{"code":429,"message":"Resource exhausted. Please try again later.","status":"RESOURCE_EXHAUSTED"}}"#,
            r#"got status: RESOURCE_EXHAUSTED. {"error":{"message":"Quota exceeded for aiplatform.googleapis.com"}}"#,
            "429 Too Many Requests",
        ];
        for text in cases {
            let directory = tempfile::tempdir().unwrap();
            let runtime = directory.path().join("runtime");
            std::fs::create_dir_all(&runtime).unwrap();
            std::fs::write(
                runtime.join("launch.json"),
                br#"{"agent_model":{"harness":"pi","model":"gemini-4-argon"}}"#,
            )
            .unwrap();
            std::fs::write(directory.path().join("stderr"), b"").unwrap();
            std::fs::write(directory.path().join("payload.json"), b"{}").unwrap();
            let mut failed = assistant_end(Some("gemini-4-argon"), usage(0, 0, 0, 0));
            failed["message"]["stopReason"] = "error".into();
            failed["message"]["errorMessage"] = text.into();
            std::fs::write(runtime.join("stdout"), jsonl(&[failed])).unwrap();
            let table = crate::agents::load_harness_command_table(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/harness/pi.json"
            ))
            .unwrap();
            let collected = collect(
                table.identity_pointer.as_deref(),
                &table.markers,
                &table.model_aliases,
                runtime.join("stdout").to_str().unwrap(),
                directory.path().join("stderr").to_str().unwrap(),
                directory.path().join("payload.json").to_str().unwrap(),
            );
            assert!(
                collected
                    .failure_markers
                    .contains(&FailureMarker::RateLimited),
                "未分類為 RateLimited：{text}"
            );
        }
    }

    /// 只跑 pi 的出貨 marker 表，回傳其判定的 failure markers（stderr 與 errorMessage 皆可餵入）。
    fn pi_failure_markers(
        stderr: &[u8],
        error_message: Option<&str>,
    ) -> std::collections::BTreeSet<FailureMarker> {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("launch.json"),
            br#"{"agent_model":{"harness":"pi","model":"gemini-4-argon"}}"#,
        )
        .unwrap();
        std::fs::write(directory.path().join("stderr"), stderr).unwrap();
        std::fs::write(directory.path().join("payload.json"), b"{}").unwrap();
        let events = match error_message {
            Some(text) => {
                let mut failed = assistant_end(Some("gemini-4-argon"), usage(0, 0, 0, 0));
                failed["message"]["stopReason"] = "error".into();
                failed["message"]["errorMessage"] = text.into();
                vec![failed]
            }
            None => Vec::new(),
        };
        std::fs::write(runtime.join("stdout"), jsonl(&events)).unwrap();
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/pi.json"
        ))
        .unwrap();
        collect(
            table.identity_pointer.as_deref(),
            &table.markers,
            &table.model_aliases,
            runtime.join("stdout").to_str().unwrap(),
            directory.path().join("stderr").to_str().unwrap(),
            directory.path().join("payload.json").to_str().unwrap(),
        )
        .failure_markers
    }

    /// 裸 `429` 數字（行號、埠號）與 `quota exceeded`（配額耗盡，非限流）都不得判成 RateLimited（審查 #9）。
    #[test]
    fn f_thr1_pi_bare_429_digits_and_quota_exceeded_are_not_rate_limited() {
        for text in ["connect failed at line 429", "listening on port 429"] {
            let markers = pi_failure_markers(text.as_bytes(), None);
            assert!(
                !markers.contains(&FailureMarker::RateLimited),
                "誤判為 RateLimited（stderr）：{text}"
            );
        }
        let quota = "Quota exceeded for quota metric 'Generate content requests per minute'";
        let markers = pi_failure_markers(b"", Some(quota));
        assert!(
            !markers.contains(&FailureMarker::RateLimited),
            "配額耗盡誤判為 RateLimited：{quota}"
        );
    }

    /// HTTP 429 的狀態碼片語與標準原因句仍必須判成 RateLimited（審查 #9）。
    #[test]
    fn f_thr1_pi_http_429_phrases_are_rate_limited() {
        let markers = pi_failure_markers(b"request failed with status 429\n", None);
        assert!(markers.contains(&FailureMarker::RateLimited));
        let markers = pi_failure_markers(b"", Some("429 Too Many Requests"));
        assert!(markers.contains(&FailureMarker::RateLimited));
    }

    #[test]
    fn c5_pi_usage_sums_every_api_call_and_keeps_cache_tokens_separate() {
        let mut nested = serde_json::json!({
            "type": "message_end",
            "message": {"role": "toolResult", "toolCallId": "t", "toolName": "agent",
                        "content": [], "isError": false, "usage": usage(100, 10, 0, 0)}
        });
        let events = vec![
            serde_json::json!({"type": "message_end", "message": {"role": "user", "content": "hi"}}),
            assistant_end(Some("claude-haiku-5-5"), usage(1200, 300, 50, 25)),
            nested.clone(),
            assistant_end(Some("claude-haiku-5-5"), usage(800, 200, 1000, 0)),
            serde_json::json!({"type": "message_update", "usage": usage(9, 9, 9, 9)}),
        ];
        assert_eq!(
            sum_usage(&events),
            Some(PiUsage {
                input: 2100,
                output: 510,
                cache_read: 1050,
                cache_write: 25,
            })
        );

        // 任一筆 usage 不合法 → 整個 job 不可觀測（settle 全額預留）。
        nested["message"]["usage"]["totalTokens"] = 1.into();
        let mut invalid = events.clone();
        invalid[2] = nested;
        assert_eq!(sum_usage(&invalid), None);
        assert_eq!(sum_usage(&events[..1]), None);
    }

    #[test]
    fn c5_pi_missing_model_keeps_usage_but_identity_is_not_observable() {
        let event = assistant_end(None, usage(250_000, 0, 0, 0));
        let parsed = parse_usage_event(&event)
            .expect("valid usage must remain observable when model identity is absent");
        assert_eq!((parsed.input, parsed.output), (250_000, 0));

        let usage = UsageRecord {
            job: JobRef {
                job: JobId("pi-job".into()),
                attempt: 1,
            },
            agent_model: AgentModel {
                harness: "pi".into(),
                model: "claude-haiku-5-5".into(),
            },
            source: UsageSourceKind::ApiResponse,
            input_tokens: parsed.input,
            output_tokens: parsed.output,
            cache_read_tokens: parsed.cache_read,
            cache_write_tokens: parsed.cache_write,
            cost_micros: None,
        };
        let settlement = settlement_for(BudgetUnitKind::KiloTokens, Units(100), Some(&usage));
        assert_eq!(settlement.usage, Some(Units(250)));
        assert_eq!(settlement.settle, Units(100));
        assert_eq!(settlement.release, Units(0));
        assert_eq!(settlement.overrun, Units(150));
    }

    #[test]
    fn c5_pi_invalid_usage_settles_full_reservation_zero_usage_releases_it() {
        for usage_value in [
            serde_json::json!(null),
            serde_json::json!({}),
            serde_json::json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0}),
            serde_json::json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": "bad"}),
            serde_json::json!({"input": null, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 300}),
            serde_json::json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 1499}),
            serde_json::json!({"prompt_tokens": 1200, "completion_tokens": 300, "total_tokens": 1500}),
            usage(0, 0, 0, 0),
        ] {
            let event = assistant_end(Some("claude-haiku-5-5"), usage_value.clone());
            let tokens = sum_usage([&event]);
            let zero = usage_value == usage(0, 0, 0, 0);
            assert_eq!(tokens, zero.then(PiUsage::default), "{usage_value}");
            let record = tokens.map(|tokens| UsageRecord {
                job: JobRef {
                    job: JobId("pi-job".into()),
                    attempt: 1,
                },
                agent_model: AgentModel {
                    harness: "pi".into(),
                    model: "claude-haiku-5-5".into(),
                },
                source: UsageSourceKind::ApiResponse,
                input_tokens: tokens.input,
                output_tokens: tokens.output,
                cache_read_tokens: tokens.cache_read,
                cache_write_tokens: tokens.cache_write,
                cost_micros: None,
            });
            let settlement =
                settlement_for(BudgetUnitKind::KiloTokens, Units(100), record.as_ref());
            assert_eq!(settlement.usage, zero.then_some(Units(0)), "{usage_value}");
            assert_eq!(
                settlement.settle,
                Units(if zero { 0 } else { 100 }),
                "{usage_value}"
            );
            assert_eq!(
                settlement.release,
                Units(if zero { 100 } else { 0 }),
                "{usage_value}"
            );
            assert_eq!(settlement.overrun, Units(0), "{usage_value}");
        }
    }

    #[test]
    fn c5_pi_identity_requires_the_shipped_response_pointer() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("stdout"),
            jsonl(&[assistant_end(Some("claude-haiku-5-5"), usage(1, 1, 0, 0))]),
        )
        .unwrap();
        std::fs::write(
            runtime.join("launch.json"),
            br#"{"agent_model":{"harness":"pi","model":"claude-haiku-5-5"}}"#,
        )
        .unwrap();
        std::fs::write(directory.path().join("stderr"), b"").unwrap();
        std::fs::write(directory.path().join("payload.json"), br#"{}"#).unwrap();

        for pointer in ["assistant:/message/model", "openai_response:/model"] {
            let collected = collect(
                Some(pointer),
                &[],
                &[],
                runtime.join("stdout").to_str().unwrap(),
                directory.path().join("stderr").to_str().unwrap(),
                directory.path().join("payload.json").to_str().unwrap(),
            );

            assert_eq!(collected.observed_agent_model, None, "{pointer}");
            assert!(
                collected
                    .failure_markers
                    .contains(&FailureMarker::OutputUnparseable),
                "{pointer}"
            );
        }
    }
}
