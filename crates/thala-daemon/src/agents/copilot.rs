//! M5 copilot harness（規格 §9.5）：出貨表 `harness/copilot.json` 與 agent 介面的 copilot 實作。
//!
//! 包含出貨表已確認的免費版本命令 discovery、launch argv 展開（I-CP2 copilot 例外）與事實收取。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use thala_domain::agent::{
    c5_model_matches, DiscoveryRecord, DiscoverySignalKind, FailureMarker, HarnessCommandKind,
    HarnessKind, LoginState, UnavailableReasonKind,
};
use thala_domain::authorization::AgentModel as SelectedAgentModel;
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

/// Copilot 的免費額度查詢端點。
pub const COPILOT_QUOTA_URL: &str = "https://api.github.com/copilot_internal/user";

/// toolchain_executables 中 curl 項目的名稱；其他模組一律引用此常數。
pub(crate) const QUOTA_CURL_TOOL: &str = "curl";

/// 額度查詢使用的 curl 執行檔：toolchain 有 curl 項目就用它，否則用系統預設。
pub(crate) fn quota_curl(toolchain_executables: &BTreeMap<String, String>) -> &str {
    toolchain_executables
        .get(QUOTA_CURL_TOOL)
        .map(String::as_str)
        .unwrap_or("/usr/bin/curl")
}

/// 從免費查詢回應取得帳號的長視窗觀測。
pub fn parse_free_quota(
    response: &[u8],
    observed_unix: u64,
) -> Vec<thala_domain::resource::QuotaWindowRecord> {
    use thala_domain::resource::{QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord};
    let parsed = (|| {
        let value: serde_json::Value = serde_json::from_slice(response).ok()?;
        let premium = value.pointer("/quota_snapshots/premium_interactions")?;
        let remaining = premium.get("percent_remaining")?.as_f64()?;
        if remaining > 100.0 {
            return None;
        }
        let used_pct = if premium
            .get("unlimited")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            0
        } else {
            100 - remaining.max(0.0).floor() as u8
        };
        let resets_at_unix = value
            .get("quota_reset_date_utc")
            .and_then(serde_json::Value::as_str)
            .and_then(crate::harvest::utc_timestamp);
        Some(QuotaWindowRecord {
            window: QuotaWindowKind::Weekly,
            used_pct: Some(used_pct),
            resets_at_unix,
            source: QuotaSourceKind::FreeCommand,
            observed_unix,
        })
    })();
    parsed.into_iter().collect()
}

/// 出貨表 `identity_pointer` 預設為 null（不可觀測 → dispatch_enabled=false）。
/// 若在測試或未來啟用中覆寫為真 CLI 指標，預設以 `assistant.message` 的 `/data/model` 解析。
pub const COPILOT_IDENTITY_POINTER: &str = "assistant.message:/data/model";
pub const COPILOT_DISABLED_MARKERS: [&str; 2] =
    ["disabled by the owner", "blocked: non-interactive"];
const LAUNCH_RECORD_LIMIT: u64 = 1024 * 1024;

fn is_owner_disabled_output(stdout: &[u8], stderr: &[u8]) -> bool {
    let check = |bytes: &[u8]| -> bool {
        let text = String::from_utf8_lossy(bytes).to_lowercase();
        COPILOT_DISABLED_MARKERS
            .iter()
            .any(|marker| text.contains(marker))
    };
    check(stdout) || check(stderr)
}

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    if table.harness != HarnessKind::Copilot
        || !crate::agents::harness_table_free_commands_valid(table)
    {
        return crate::discovery::empty_discovery(HarnessKind::Copilot);
    }

    let Some(argv) = table.commands.get(&HarnessCommandKind::Version) else {
        return crate::discovery::empty_discovery(HarnessKind::Copilot);
    };

    let outcome = runner.run(&table.executable_env, argv, &BTreeMap::new(), 10);
    if outcome.not_found {
        return DiscoveryRecord {
            harness: HarnessKind::Copilot,
            unavailable_reason: None,
            cli_present: false,
            version: None,
            available_models: table.models.clone(),
            login: LoginState::Unknown,
            quota_readable: false,
            skill_support: table.skill_support,
            signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
            observed_unix: crate::discovery::now_unix(),
            login_failure_valid_until_unix: None,
        };
    }

    if is_owner_disabled_output(&outcome.stdout, &outcome.stderr) {
        return DiscoveryRecord {
            harness: HarnessKind::Copilot,
            unavailable_reason: Some(UnavailableReasonKind::OwnerDisabled),
            cli_present: true,
            version: None,
            available_models: Vec::new(),
            login: LoginState::Unknown,
            quota_readable: false,
            skill_support: table.skill_support,
            signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
            observed_unix: crate::discovery::now_unix(),
            login_failure_valid_until_unix: None,
        };
    }

    let mut signals = BTreeSet::new();
    let mut version = None;
    if outcome.exit_code == Some(0) {
        let parsed_version = String::from_utf8_lossy(&outcome.stdout).trim().to_owned();
        if !parsed_version.is_empty() {
            signals.insert(DiscoverySignalKind::CliVersion);
            version = Some(parsed_version);
        }
    }

    DiscoveryRecord {
        harness: HarnessKind::Copilot,
        unavailable_reason: None,
        cli_present: true,
        version,
        available_models: table.models.clone(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: table.skill_support,
        signals,
        observed_unix: crate::discovery::now_unix(),
        login_failure_valid_until_unix: None,
    }
}

pub(super) fn launch_argv(
    launch: &LaunchRecord,
    prompt_file: &str,
) -> Result<Vec<String>, AgentError> {
    // Keep the prompt path in the launch record; the wrapper reads it immediately before exec.
    crate::discovery::expand_launch_argv(launch, prompt_file)
}

/// 從 session.start 事件中提取宣告模型（/data/model 或 /data/selectedModel）。
pub(crate) fn session_model_from_event(
    event: &serde_json::Value,
    identity_pointer: Option<&str>,
) -> Option<String> {
    if event.get("type").and_then(serde_json::Value::as_str) != Some("session.start") {
        return None;
    }
    if let Some(pointer) = identity_pointer {
        let (event_type, json_ptr) = pointer
            .split_once(':')
            .map_or((None, pointer), |(event, ptr)| (Some(event), ptr));
        if event_type.is_none() || event_type == Some("session.start") {
            if let Some(val) = event.pointer(json_ptr).and_then(serde_json::Value::as_str) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    ["/data/model", "/data/selectedModel"]
        .into_iter()
        .find_map(|p| {
            event
                .pointer(p)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
        })
}

/// 從 assistant.message 事件中提取實際回答模型（未設指標時為 /data/model；設定指標時只採用指標）。
pub(crate) fn response_model_from_event(
    event: &serde_json::Value,
    identity_pointer: Option<&str>,
) -> Option<String> {
    if event.get("type").and_then(serde_json::Value::as_str) != Some("assistant.message") {
        return None;
    }
    let Some(pointer) = identity_pointer else {
        return event
            .pointer("/data/model")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
    };
    // 設定指標時只採用指標：指標不適用此事件或取不到值即回 None，不退回 /data/model（審查 #5）。
    let (event_type, json_ptr) = pointer
        .split_once(':')
        .map_or((None, pointer), |(event, ptr)| (Some(event), ptr));
    if event_type.is_some_and(|kind| kind != "assistant.message") {
        return None;
    }
    event
        .pointer(json_ptr)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
}

pub(crate) fn observed_model_from_event(
    event: &serde_json::Value,
    identity_pointer: Option<&str>,
) -> Option<String> {
    match event.get("type").and_then(serde_json::Value::as_str) {
        Some("session.start") => session_model_from_event(event, identity_pointer),
        Some("assistant.message") => response_model_from_event(event, identity_pointer),
        _ => {
            if let Some(pointer) = identity_pointer {
                let (event_type, json_ptr) = pointer
                    .split_once(':')
                    .map_or((None, pointer), |(event, ptr)| (Some(event), ptr));
                if event_type.is_none()
                    || event.get("type").and_then(serde_json::Value::as_str) == event_type
                {
                    if let Some(val) = event.pointer(json_ptr).and_then(serde_json::Value::as_str) {
                        let trimmed = val.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_owned());
                        }
                    }
                }
            }
            None
        }
    }
}

fn selected_model(stdout_path: &str) -> Option<SelectedAgentModel> {
    let runtime_dir = Path::new(stdout_path).parent()?;
    let launch_path = runtime_dir.join("launch.json");
    if fs::metadata(&launch_path).ok()?.len() > LAUNCH_RECORD_LIMIT {
        return None;
    }
    let bytes = fs::read(&launch_path).ok()?;
    let launch = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
    Some(SelectedAgentModel {
        harness: launch.pointer("/agent_model/harness")?.as_str()?.to_owned(),
        model: launch.pointer("/agent_model/model")?.as_str()?.to_owned(),
    })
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
        HarnessKind::Copilot,
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    );
    if identity_pointer.is_none() || collected.observed_agent_model.is_none() {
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
    // C5 fail-closed：所選模型讀不到（launch.json 缺、超過上限、JSON 壞）即判違約，不得放行。
    if selected_model(stdout_path).map_or(true, |selected| {
        !c5_model_matches(&selected, &observed, model_aliases)
    }) {
        collected
            .failure_markers
            .insert(FailureMarker::OptionIgnored);
    }
    collected
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Mutex;

    use thala_domain::agent::FailureMarker;
    use thala_domain::agent::{
        DiscoverySignalKind, HarnessCommandKind, HarnessKind, LoginState, SkillSupport,
        UnavailableReasonKind,
    };
    use thala_domain::authorization::AgentModel;
    #[cfg(unix)]
    use thala_domain::digest::Digest;
    #[cfg(unix)]
    use thala_domain::ids::{ClaimId, JobId, StageId};
    #[cfg(unix)]
    use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
    #[cfg(unix)]
    use thala_domain::persona::Persona;

    #[cfg(unix)]
    use crate::agents::AgentError;
    use crate::agents::{
        adapter_for, harness_table_free_commands_valid, load_harness_command_table,
        load_harness_command_tables, CommandOutcome, CommandRunPort, HarnessCommandTable,
    };

    use super::{observed_model_from_event, COPILOT_IDENTITY_POINTER};

    #[test]
    fn free_quota_parses_only_premium_remaining() {
        use thala_domain::resource::{QuotaSourceKind, QuotaWindowKind};
        let fixture = include_bytes!("../../tests/fixtures/copilot-quota-user.json");
        let mut value: serde_json::Value = serde_json::from_slice(fixture).unwrap();
        let check = |value: &serde_json::Value| {
            super::parse_free_quota(&serde_json::to_vec(value).unwrap(), 42)
        };
        let result = check(&value);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].used_pct, Some(100));
        assert_eq!(result[0].resets_at_unix, Some(1798761600));
        assert_eq!(result[0].window, QuotaWindowKind::Weekly);
        assert_eq!(result[0].source, QuotaSourceKind::FreeCommand);
        for (remaining, used) in [(47.5, 53), (9.9, 91), (10.0, 90), (100.0, 0), (-5.7, 100)] {
            value["quota_snapshots"]["premium_interactions"]["percent_remaining"] =
                remaining.into();
            assert_eq!(check(&value)[0].used_pct, Some(used));
        }
        value["quota_snapshots"]["premium_interactions"]["unlimited"] = true.into();
        assert_eq!(check(&value)[0].used_pct, Some(0));
        for invalid in [serde_json::Value::Null, "bad".into(), 100.5.into()] {
            value["quota_snapshots"]["premium_interactions"]["percent_remaining"] = invalid;
            assert!(check(&value).is_empty());
        }
        for text in ["", "<html>", "{}"] {
            assert!(super::parse_free_quota(text.as_bytes(), 42).is_empty());
        }
        value = serde_json::from_slice(fixture).unwrap();
        for invalid in [serde_json::Value::Null, "2027-01-01".into()] {
            value["quota_reset_date_utc"] = invalid;
            assert_eq!(check(&value)[0].resets_at_unix, None);
        }
    }

    struct VersionRunner {
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl CommandRunPort for VersionRunner {
        fn run(
            &self,
            program: &str,
            argv: &[String],
            env: &BTreeMap<String, String>,
            timeout_secs: u64,
        ) -> CommandOutcome {
            assert_eq!(program, "THALA_COPILOT_BIN");
            assert!(env.is_empty());
            assert_eq!(timeout_secs, 10);
            self.calls.lock().unwrap().push(argv.to_vec());
            CommandOutcome {
                exit_code: Some(0),
                stdout: b"copilot fake 1.0.59\n".to_vec(),
                stderr: Vec::new(),
                not_found: false,
            }
        }
    }

    #[test]
    fn s11_12_copilot_discovery_executes_only_declared_version_command() {
        let table = shipped_table();
        let directory = tempfile::tempdir().unwrap();
        let modes = if cfg!(feature = "test-support") {
            vec![false, true]
        } else {
            vec![false]
        };
        for fake_harness in modes {
            let runner = VersionRunner {
                calls: Mutex::new(Vec::new()),
            };
            let record = adapter_for(HarnessKind::Copilot, fake_harness, &table)
                .unwrap()
                .discover(&table, &runner, &[], directory.path());
            assert_eq!(
                *runner.calls.lock().unwrap(),
                vec![vec!["--version".to_owned()]]
            );
            assert_eq!(record.harness, HarnessKind::Copilot);
            assert!(record.cli_present);
            assert_eq!(record.version.as_deref(), Some("copilot fake 1.0.59"));
            assert_eq!(record.login, LoginState::Unknown);
            assert!(!record.quota_readable);
            assert_eq!(
                record.signals,
                BTreeSet::from([DiscoverySignalKind::CliVersion])
            );
            assert!(!table.dispatch_enabled);
        }
    }

    struct DisabledRunner {
        calls: Mutex<Vec<Vec<String>>>,
        exit_code: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }

    impl CommandRunPort for DisabledRunner {
        fn run(
            &self,
            program: &str,
            argv: &[String],
            env: &BTreeMap<String, String>,
            timeout_secs: u64,
        ) -> CommandOutcome {
            assert_eq!(program, "THALA_COPILOT_BIN");
            assert!(env.is_empty());
            assert_eq!(timeout_secs, 10);
            self.calls.lock().unwrap().push(argv.to_vec());
            CommandOutcome {
                exit_code: self.exit_code,
                stdout: self.stdout.clone(),
                stderr: self.stderr.clone(),
                not_found: false,
            }
        }
    }

    #[test]
    fn s11_12_copilot_owner_disabled_is_unavailable_not_failure() {
        let table = shipped_table();
        let directory = tempfile::tempdir().unwrap();
        let modes = if cfg!(feature = "test-support") {
            vec![false, true]
        } else {
            vec![false]
        };
        for fake_harness in modes {
            for (exit_code, stdout, stderr) in [
                (
                    Some(77),
                    b"copilot is disabled by the owner for this month (blocked: non-interactive)\n"
                        .to_vec(),
                    Vec::new(),
                ),
                (
                    Some(1),
                    Vec::new(),
                    b"copilot is disabled by the owner (blocked: probe)\n".to_vec(),
                ),
                (
                    Some(1),
                    Vec::new(),
                    b"Error: Copilot is Disabled By The Owner for this month\n".to_vec(),
                ),
                (
                    Some(1),
                    b"[x] Blocked: Non-Interactive\n".to_vec(),
                    Vec::new(),
                ),
            ] {
                let runner = DisabledRunner {
                    calls: Mutex::new(Vec::new()),
                    exit_code,
                    stdout,
                    stderr,
                };
                let record = adapter_for(HarnessKind::Copilot, fake_harness, &table)
                    .unwrap()
                    .discover(&table, &runner, &[], directory.path());
                assert_eq!(
                    *runner.calls.lock().unwrap(),
                    vec![vec!["--version".to_owned()]]
                );
                assert_eq!(record.harness, HarnessKind::Copilot);
                assert!(record.cli_present);
                assert_eq!(
                    record.unavailable_reason,
                    Some(UnavailableReasonKind::OwnerDisabled)
                );
                assert!(record.available_models.is_empty());
                assert_eq!(record.version, None);
                assert_eq!(record.login, LoginState::Unknown);
                assert!(!record.quota_readable);
                assert_eq!(
                    record.signals,
                    BTreeSet::from([DiscoverySignalKind::CliVersion])
                );
                assert!(
                    !crate::discovery::agent_model_eligible(&table, &record, false, false),
                    "owner_disabled harness must not be eligible"
                );
            }

            // 反例：非 owner_disabled 的一般失敗維持既有 Unknown 語意
            let generic_failure = DisabledRunner {
                calls: Mutex::new(Vec::new()),
                exit_code: Some(1),
                stdout: Vec::new(),
                stderr: b"unexpected error\n".to_vec(),
            };
            let failed_record = adapter_for(HarnessKind::Copilot, fake_harness, &table)
                .unwrap()
                .discover(&table, &generic_failure, &[], directory.path());
            assert_eq!(
                *generic_failure.calls.lock().unwrap(),
                vec![vec!["--version".to_owned()]]
            );
            assert!(failed_record.cli_present);
            assert_eq!(failed_record.unavailable_reason, None);
            assert_eq!(failed_record.version, None);
            assert_eq!(failed_record.login, LoginState::Unknown);
            assert_eq!(failed_record.available_models, table.models);
            assert!(failed_record.signals.is_empty());
        }
    }

    fn shipped_table() -> HarnessCommandTable {
        load_harness_command_table(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/copilot.json"),
        )
        .expect("the shipped copilot table must pass static checks")
    }

    fn assert_load_rejected(table: &HarnessCommandTable) {
        assert!(!harness_table_free_commands_valid(table));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copilot.json");
        std::fs::write(&path, serde_json::to_vec(table).unwrap()).unwrap();
        assert_eq!(
            load_harness_command_table(path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn s11_12_copilot_table_free_commands_disjoint_from_launch() {
        let table = shipped_table();
        assert_eq!(table.harness, HarnessKind::Copilot);
        assert_eq!(table.subscription, "copilot");
        assert_eq!(table.executable_env, "THALA_COPILOT_BIN");
        assert_eq!(table.models, ["mai-code-1.1-flash", "mai-code-2"]);
        assert_eq!(table.credential_files, ["copilot/token"]);
        assert_eq!(table.skill_support, SkillSupport::Unknown);
        assert!(!table.skill_usage_reporting);
        assert_eq!(table.env_passthrough, ["NO_COLOR", "CI"]);
        assert!(!table.dispatch_enabled);
        assert_eq!(table.commands.len(), 1);
        assert_eq!(table.commands[&HarnessCommandKind::Version], ["--version"]);

        let launch_tokens = table
            .launch_argv
            .iter()
            .filter(|token| !token.contains('{'))
            .collect::<BTreeSet<_>>();
        assert!(table
            .commands
            .values()
            .flatten()
            .all(|token| !launch_tokens.contains(token)));

        let directory = tempfile::tempdir().unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/copilot.json"),
            directory.path().join("copilot.json"),
        )
        .unwrap();
        assert_eq!(
            load_harness_command_tables(directory.path())
                .unwrap()
                .as_slice(),
            std::slice::from_ref(&table)
        );

        for (kind, argv) in [
            (HarnessCommandKind::Version, vec!["-p", "prompt"]),
            (HarnessCommandKind::Version, vec!["--help"]),
            (HarnessCommandKind::Version, vec!["--version", "extra"]),
            (HarnessCommandKind::LoginStatus, vec!["--version"]),
            (HarnessCommandKind::LoginStatus, vec!["-p", "prompt"]),
            (HarnessCommandKind::FreeQuota, vec!["--version"]),
        ] {
            let mut invalid = table.clone();
            invalid
                .commands
                .insert(kind, argv.into_iter().map(str::to_owned).collect());
            assert_load_rejected(&invalid);
        }
    }

    #[test]
    fn s5_copilot_identity_observable_or_dispatch_disabled() {
        let mut table = shipped_table();
        assert!(table.identity_pointer.is_none());
        assert!(harness_table_free_commands_valid(&table));
        table.dispatch_enabled = true;
        assert_load_rejected(&table);

        // A synthetic observable identity isolates this static guard from runtime evidence.
        table.identity_pointer = Some("/model".into());
        assert!(harness_table_free_commands_valid(&table));
        table.dispatch_enabled = false;
        assert!(harness_table_free_commands_valid(&table));
    }

    #[test]
    fn s11_12_copilot_prompt_never_in_argv_table_part() {
        let mut table = shipped_table();
        // r7b: only Copilot may dispatch with the prompt placeholder.
        assert_eq!(&table.launch_argv[..2], ["-p", "{prompt}"]);
        // Keep the identity check satisfied so it cannot mask a missing prompt guard.
        table.dispatch_enabled = true;
        table.identity_pointer = Some("/model".into());
        assert!(harness_table_free_commands_valid(&table));
        for harness in [
            HarnessKind::Codex,
            HarnessKind::Claude,
            HarnessKind::Agy,
            HarnessKind::Pi,
        ] {
            for prompt in ["{prompt}", "--prompt={prompt}", "-p{prompt}"] {
                let mut invalid = table.clone();
                invalid.harness = harness;
                invalid.launch_argv = vec!["--model".into(), "{model}".into(), prompt.into()];
                assert_load_rejected(&invalid);
                invalid.dispatch_enabled = false;
                assert!(harness_table_free_commands_valid(&invalid));
            }
        }
    }

    #[test]
    fn s11_12_copilot_prompt_exactly_once_standalone_after_dash_p() {
        let table = shipped_table();
        let mut valid = table.clone();
        valid.launch_argv = ["-p", "{prompt}", "--model", "{model}"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert!(harness_table_free_commands_valid(&valid));
        for argv in [
            vec!["--model", "{model}", "-p", "{prompt}"],
            vec!["--model", "{model}", "--foo={prompt}"],
            vec!["-p", "{prompt}", "--model", "{model}", "{prompt}"],
            vec!["-p", "{prompt}", "{prompt}", "--model", "{model}"],
            vec!["--model", "{model}", "{prompt}"],
            vec!["-p", "x{prompt}", "--model", "{model}"],
            vec!["{prompt}", "-p", "--model", "{model}"],
        ] {
            for dispatch_enabled in [false, true] {
                let mut invalid = table.clone();
                invalid.launch_argv = argv.iter().map(|part| (*part).to_owned()).collect();
                invalid.dispatch_enabled = dispatch_enabled;
                invalid.identity_pointer = Some("/model".into());
                assert!(!harness_table_free_commands_valid(&invalid), "{argv:?}");
            }
        }
    }

    #[cfg(unix)]
    fn dummy_copilot_launch(argv: Vec<String>, job_home: &Path) -> LaunchRecord {
        let job = JobRef {
            job: JobId::from("1"),
            attempt: 1,
        };
        LaunchRecord {
            format_version: 1,
            job,
            claim: ClaimId::from("1"),
            stage: StageId::from("stage-1"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            },
            shell: Shell::Bash,
            shell_program: "/bin/bash".into(),
            stage_contract_digest: Digest::of(&"contract"),
            input_manifest_digest: Digest::of(&"manifest"),
            skill_list_digest: Digest::of(&"skills"),
            materialized_skills: Vec::new(),
            skill_mount: job_home.join("skills").to_string_lossy().into_owned(),
            runtime_instance_id: "ri-1".into(),
            nonce: "nonce-1".into(),
            isolation: JobIsolation::SameUidOptIn,
            worktree_path: None,
            job_home: job_home.to_string_lossy().into_owned(),
            argv,
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 1,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        }
    }

    /// 以 `/bin/sh` 寫出可執行檔，測試行程自己不持有該檔的寫入描述元：
    /// 否則其他執行緒此刻 fork 的子行程會暫時繼承它，立刻執行時得到 ETXTBSY（#101）。
    #[cfg(unix)]
    fn write_executable_without_write_fd(path: &Path, content: &str) {
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
                "write-executable",
            ])
            .arg(path)
            .arg(content)
            .env_clear()
            .status()
            .expect("spawn executable writer");
        assert!(status.success(), "write executable: {status}");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod executable");
    }

    /// 並行 fork 壓力下反覆「寫出後立刻執行」，不得出現 ETXTBSY（#101）。
    #[test]
    #[cfg(unix)]
    fn write_then_exec_survives_concurrent_forks() {
        let temp = tempfile::tempdir().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let forkers: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = std::process::Command::new("/bin/true").status();
                    }
                })
            })
            .collect();
        for i in 0..300 {
            let script = temp.path().join(format!("stub{i}.sh"));
            write_executable_without_write_fd(&script, "#!/bin/sh\nexit 0\n");
            let status = std::process::Command::new(&script).status().unwrap();
            assert!(status.success());
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for f in forkers {
            f.join().unwrap();
        }
    }

    #[test]
    #[cfg(unix)]
    fn s11_12_copilot_prompt_never_in_argv() {
        let table = shipped_table();
        let temp = tempfile::tempdir().unwrap();
        let prompt_path = temp.path().join("prompt.md");
        let prompt_content = "Please write a function that calculates fibonacci numbers.";
        fs::write(&prompt_path, prompt_content).unwrap();
        let prompt_str = prompt_path.to_string_lossy().into_owned();

        // 1. adapter.launch_argv 正常展開出貨表模板
        let launch = dummy_copilot_launch(table.launch_argv.clone(), temp.path());
        let adapter = adapter_for(HarnessKind::Copilot, false, &table).unwrap();
        let argv = adapter.launch_argv(&launch, &prompt_str).unwrap();

        // The persisted launch keeps a path; the wrapper reads the body at exec.
        assert_eq!(&argv[..2], ["-p", &prompt_str]);
        assert!(argv.iter().all(|arg| !arg.contains(prompt_content)));

        // 2. 以 stub 腳本記錄真實傳入的 argv
        let record_file = temp.path().join("recorded_argv.txt");
        let stub_script = temp.path().join("stub_copilot.sh");
        let script_content = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do echo \"$arg\" >> \"{}\"; done\nexit 0\n",
            record_file.display()
        );
        write_executable_without_write_fd(&stub_script, &script_content);

        let status = std::process::Command::new(&stub_script)
            .args(&argv)
            .status()
            .unwrap();
        assert!(status.success());

        let recorded = fs::read_to_string(&record_file).unwrap();
        assert!(!recorded.is_empty(), "stub should have recorded arguments");
        assert!(recorded.starts_with(&format!("-p\n{prompt_str}\n")));
        assert!(!recorded.contains(prompt_content));

        let err = adapter
            .launch_argv(&launch, "relative-prompt.md")
            .unwrap_err();
        assert!(matches!(err, AgentError::UnsupportedOption(_)));
    }

    #[test]
    #[cfg(unix)]
    fn s17_1_copilot_429_marker_waits_not_hangs() {
        let table = shipped_table();
        let temp = tempfile::tempdir().unwrap();

        // 1. 建立一個 stub 腳本：輸出 429 訊息後 sleep 30 秒（模擬 copilot 遇到 429 卡住不退出）
        let stub_script = temp.path().join("stub_copilot_hang_429.sh");
        let script_content =
            "#!/bin/sh\necho \"HTTP 429: Too Many Requests (rate limit exceeded)\" >&2\nexec sleep 30\n";
        fs::write(&stub_script, script_content).unwrap();
        fs::set_permissions(&stub_script, fs::Permissions::from_mode(0o755)).unwrap();

        // 2. 使用既有 runner（CommandRunPort for ()）執行 stub，設定短超時 timeout_secs = 1
        let runner = ();
        let started = std::time::Instant::now();
        let outcome = runner.run(
            stub_script.to_str().unwrap(),
            &[],
            &BTreeMap::new(),
            1, // timeout_secs: 1 秒
        );
        let elapsed = started.elapsed();
        // 驗證不會無限卡住：超時收斂，耗時約 1 秒，遠小於 30 秒
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "execution must not hang indefinitely"
        );
        // exit_code 因超時被 kill，非 None 即被訊號殺死（非正常 exit 0）
        assert_ne!(
            outcome.exit_code,
            Some(0),
            "timed-out job must not report successful exit code 0"
        );

        // 3. 收集輸出事實：即使 stub 超時被 kill，已輸出的 429 仍被 collect 解析為 RateLimited marker
        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        fs::write(&stdout_path, &outcome.stdout).unwrap();
        fs::write(&stderr_path, &outcome.stderr).unwrap();

        let adapter = adapter_for(HarnessKind::Copilot, false, &table).unwrap();
        let facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );

        // 驗證 collect 得 RateLimited marker
        assert!(
            facts.failure_markers.contains(&FailureMarker::RateLimited),
            "markers must include RateLimited when 429 is encountered"
        );
        // 實際 model 不可觀測 → observed_agent_model = None，且有 OutputUnparseable marker（C5 拒收）
        assert_eq!(facts.observed_agent_model, None);
        assert!(facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        // 4. 反例：若 stub 正常退出且無 429 訊息，則不會有 RateLimited marker
        let normal_stub = temp.path().join("normal_stub.sh");
        fs::write(&normal_stub, "#!/bin/sh\necho 'hello world' >&2\nexit 0\n").unwrap();
        fs::set_permissions(&normal_stub, fs::Permissions::from_mode(0o755)).unwrap();
        let normal_outcome = runner.run(normal_stub.to_str().unwrap(), &[], &BTreeMap::new(), 2);
        assert_eq!(normal_outcome.exit_code, Some(0));
        fs::write(&stderr_path, &normal_outcome.stderr).unwrap();
        let normal_facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );
        assert!(!normal_facts
            .failure_markers
            .contains(&FailureMarker::RateLimited));
    }

    #[test]
    #[cfg(unix)]
    fn s17_1_copilot_stdout_429_hang_is_rate_limited() {
        let table = shipped_table();
        let temp = tempfile::tempdir().unwrap();
        let stub_script = temp.path().join("stub_copilot_stdout_429.sh");
        // fake 與實機會把 `429 rate limit` 寫到 stdout，然後不退出。既有 F-COP4 只寫 stderr。
        let script_content = "#!/bin/sh\necho \"429 rate limit\"\nexec sleep 30\n";
        fs::write(&stub_script, script_content).unwrap();
        fs::set_permissions(&stub_script, fs::Permissions::from_mode(0o755)).unwrap();

        let started = std::time::Instant::now();
        let outcome = ().run(stub_script.to_str().unwrap(), &[], &BTreeMap::new(), 5);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "stdout 429 must still be cut off by the job timeout"
        );
        assert_ne!(
            outcome.exit_code,
            Some(0),
            "timed-out job must not report successful exit code 0"
        );
        assert!(
            String::from_utf8_lossy(&outcome.stdout).contains("429 rate limit"),
            "the hang fixture must emit the 429 diagnostic on stdout"
        );

        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        fs::write(&stdout_path, &outcome.stdout).unwrap();
        fs::write(&stderr_path, &outcome.stderr).unwrap();
        let facts = adapter_for(HarnessKind::Copilot, false, &table)
            .unwrap()
            .collect(
                stdout_path.to_str().unwrap(),
                stderr_path.to_str().unwrap(),
                payload_path.to_str().unwrap(),
            );
        assert!(
            facts.failure_markers.contains(&FailureMarker::RateLimited),
            "stdout 429 followed by a hang must be RateLimited, not only a timeout"
        );
    }

    #[test]
    fn s17_1_copilot_error_event_429_is_rate_limited_answer_text_is_not() {
        let temp = tempfile::tempdir().unwrap();
        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        fs::write(&stderr_path, "").unwrap();

        let error_event = serde_json::json!({
            "type": "session.error",
            "data": {"message": "HTTP 429: rate limit exceeded"}
        });
        fs::write(&stdout_path, format!("{error_event}\n")).unwrap();
        let throttled = adapter_for(HarnessKind::Copilot, false, &shipped_table())
            .unwrap()
            .collect(
                stdout_path.to_str().unwrap(),
                stderr_path.to_str().unwrap(),
                payload_path.to_str().unwrap(),
            );
        assert!(
            throttled
                .failure_markers
                .contains(&FailureMarker::RateLimited),
            "a Copilot error event that reports 429 must be RateLimited"
        );

        let benign_error = serde_json::json!({
            "type": "session.error",
            "data": {"message": "disk full"}
        });
        fs::write(&stdout_path, format!("{benign_error}\n")).unwrap();
        let benign = adapter_for(HarnessKind::Copilot, false, &shipped_table())
            .unwrap()
            .collect(
                stdout_path.to_str().unwrap(),
                stderr_path.to_str().unwrap(),
                payload_path.to_str().unwrap(),
            );
        assert!(
            !benign.failure_markers.contains(&FailureMarker::RateLimited),
            "an error event that does not mention a rate limit must stay unmarked"
        );

        let mut table = shipped_table();
        table.identity_pointer = Some(COPILOT_IDENTITY_POINTER.into());
        let start_event = serde_json::json!({
            "type": "session.start",
            "data": {"model": "mai-code-1.1-flash", "selectedModel": "mai-code-1.1-flash"}
        });
        let answer = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "The client got HTTP 429 from a rate limit and should retry later.",
                "model": "mai-code-1.1-flash"
            }
        });
        let summary = serde_json::json!({
            "type": "session.task_complete",
            "data": {"summary": "mentioned 429 rate limit in the summary only"}
        });
        fs::write(
            &stdout_path,
            format!("{start_event}\n{answer}\n{summary}\n"),
        )
        .unwrap();
        fs::write(
            temp.path().join("launch.json"),
            serde_json::json!({
                "agent_model": {"harness": "copilot", "model": "mai-code-1.1-flash"}
            })
            .to_string(),
        )
        .unwrap();
        let answered = adapter_for(HarnessKind::Copilot, false, &table)
            .unwrap()
            .collect(
                stdout_path.to_str().unwrap(),
                stderr_path.to_str().unwrap(),
                payload_path.to_str().unwrap(),
            );
        assert_eq!(
            answered.observed_agent_model,
            Some(AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            }),
            "a normal answer must still be observable"
        );
        assert!(
            !answered
                .failure_markers
                .contains(&FailureMarker::RateLimited),
            "429 inside an answer or a task summary must not be classified as rate limited"
        );
    }

    /// 審查 #5：設定 identity_pointer 時只採用該指標，不得退回 /data/model。
    #[test]
    fn test_copilot_answer_model_pointer_has_no_data_model_fallback() {
        let msg_event = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "done",
                "model": "mai-code-1.1-flash"
            }
        });
        // 指標指向的欄位不存在 → None，即使 /data/model 有值。
        assert_eq!(
            observed_model_from_event(&msg_event, Some("assistant.message:/data/observedModel")),
            None
        );
        // 指標指向其他事件型別 → 對此回答事件不適用，回 None。
        assert_eq!(
            observed_model_from_event(&msg_event, Some("session.start:/data/model")),
            None
        );

        let observed_event = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "done",
                "model": "mai-code-1.1-flash",
                "observedModel": "mai-code-1.1-pro"
            }
        });
        // 指標有值 → 採用指標值（而非 /data/model）。
        assert_eq!(
            observed_model_from_event(
                &observed_event,
                Some("assistant.message:/data/observedModel")
            ),
            Some("mai-code-1.1-pro".into())
        );
        // 未設定指標 → 維持既有行為，退回 /data/model。
        assert_eq!(
            observed_model_from_event(&msg_event, None),
            Some("mai-code-1.1-flash".into())
        );
    }

    #[test]
    fn test_copilot_model_parsing_and_matching() {
        let temp = tempfile::tempdir().unwrap();
        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        let launch_path = temp.path().join("launch.json");

        // 1. 測試 observed_model_from_event 解析
        let start_event = serde_json::json!({
            "type": "session.start",
            "data": {
                "version": "1.0.59",
                "selectedModel": "mai-code-1.1-flash",
                "model": "mai-code-1.1-flash"
            }
        });
        assert_eq!(
            observed_model_from_event(&start_event, None),
            Some("mai-code-1.1-flash".into())
        );
        let msg_event = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "done",
                "model": "mai-code-1.1-flash"
            }
        });
        assert_eq!(
            observed_model_from_event(&msg_event, None),
            Some("mai-code-1.1-flash".into())
        );

        // 2. 測試 collect 在 identity_pointer 有效且模型匹配時（需包含回答事件）
        fs::write(
            &stdout_path,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&start_event).unwrap(),
                serde_json::to_string(&msg_event).unwrap()
            ),
        )
        .unwrap();
        fs::write(&stderr_path, "").unwrap();
        let launch_json = serde_json::json!({
            "agent_model": {
                "harness": "copilot",
                "model": "mai-code-1.1-flash"
            }
        });
        fs::write(&launch_path, serde_json::to_string(&launch_json).unwrap()).unwrap();

        let mut table = shipped_table();
        table.identity_pointer = Some(COPILOT_IDENTITY_POINTER.into());
        let adapter = adapter_for(HarnessKind::Copilot, false, &table).unwrap();
        let facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );
        assert_eq!(
            facts.observed_agent_model,
            Some(AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            })
        );
        assert!(!facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
        assert!(!facts
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));

        // 3. 模型不匹配時 → OptionIgnored
        let mismatched_launch = serde_json::json!({
            "agent_model": {
                "harness": "copilot",
                "model": "gpt-4o"
            }
        });
        fs::write(
            &launch_path,
            serde_json::to_string(&mismatched_launch).unwrap(),
        )
        .unwrap();
        let mismatched_facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );
        assert_eq!(
            mismatched_facts.observed_agent_model,
            Some(AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            })
        );
        assert!(mismatched_facts
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));

        // 4. identity_pointer 為 None 時 → OutputUnparseable, observed_agent_model 為 None
        let shipped = shipped_table();
        let shipped_adapter = adapter_for(HarnessKind::Copilot, false, &shipped).unwrap();
        let shipped_facts = shipped_adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );
        assert_eq!(shipped_facts.observed_agent_model, None);
        assert!(shipped_facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
    }

    #[test]
    fn test_copilot_identity_rejects_only_session_without_response() {
        // 反例 1：只有 session 宣告、無回答 identity → 拒收（OutputUnparseable）
        let temp = tempfile::tempdir().unwrap();
        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        let launch_path = temp.path().join("launch.json");

        let start_event = serde_json::json!({
            "type": "session.start",
            "data": {
                "version": "1.0.92",
                "selectedModel": "mai-code-1.1-flash",
                "model": "mai-code-1.1-flash"
            }
        });
        fs::write(
            &stdout_path,
            serde_json::to_string(&start_event).unwrap() + "\n",
        )
        .unwrap();
        fs::write(&stderr_path, "").unwrap();
        let launch_json = serde_json::json!({
            "agent_model": {
                "harness": "copilot",
                "model": "mai-code-1.1-flash"
            }
        });
        fs::write(&launch_path, serde_json::to_string(&launch_json).unwrap()).unwrap();

        let mut table = shipped_table();
        table.identity_pointer = Some(COPILOT_IDENTITY_POINTER.into());
        let adapter = adapter_for(HarnessKind::Copilot, false, &table).unwrap();
        let facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );

        assert_eq!(
            facts.observed_agent_model, None,
            "session declaration alone must not provide observed identity"
        );
        assert!(facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
        assert!(!facts
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));
    }

    #[test]
    fn test_copilot_identity_conflict_or_option_ignored_on_mismatch() {
        // 反例 2a：先符合後衝突（兩則回答訊息模型不一致）→ 拒收（OutputUnparseable）
        let temp = tempfile::tempdir().unwrap();
        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        let launch_path = temp.path().join("launch.json");

        let start_event = serde_json::json!({
            "type": "session.start",
            "data": {
                "version": "1.0.92",
                "selectedModel": "mai-code-1.1-flash",
                "model": "mai-code-1.1-flash"
            }
        });
        let msg_event1 = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "turn 1",
                "model": "mai-code-1.1-flash"
            }
        });
        let msg_event2 = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "turn 2",
                "model": "gpt-4o"
            }
        });
        fs::write(
            &stdout_path,
            format!(
                "{}\n{}\n{}\n",
                serde_json::to_string(&start_event).unwrap(),
                serde_json::to_string(&msg_event1).unwrap(),
                serde_json::to_string(&msg_event2).unwrap()
            ),
        )
        .unwrap();
        fs::write(&stderr_path, "").unwrap();
        let launch_json = serde_json::json!({
            "agent_model": {
                "harness": "copilot",
                "model": "mai-code-1.1-flash"
            }
        });
        fs::write(&launch_path, serde_json::to_string(&launch_json).unwrap()).unwrap();

        let mut table = shipped_table();
        table.identity_pointer = Some(COPILOT_IDENTITY_POINTER.into());
        let adapter = adapter_for(HarnessKind::Copilot, false, &table).unwrap();
        let facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );

        assert_eq!(
            facts.observed_agent_model, None,
            "conflicting response models must reject identity"
        );
        assert!(facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        // 反例 2b：session.start 宣告符合所選模型，但實際回答 assistant.message 為另一模型 → OptionIgnored
        let mismatched_msg = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "actual answer from different model",
                "model": "gpt-4o"
            }
        });
        fs::write(
            &stdout_path,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&start_event).unwrap(),
                serde_json::to_string(&mismatched_msg).unwrap()
            ),
        )
        .unwrap();

        let option_ignored_facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );

        assert_eq!(
            option_ignored_facts.observed_agent_model,
            Some(AgentModel {
                harness: "copilot".into(),
                model: "gpt-4o".into(),
            }),
            "actual response model must be observed even if session declaration differed"
        );
        assert!(option_ignored_facts
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));
        assert!(!option_ignored_facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));

        // 反例 2c：回答事件缺實際模型 → 拒收（OutputUnparseable）
        let missing_model_msg = serde_json::json!({
            "type": "assistant.message",
            "data": {
                "content": "missing model property"
            }
        });
        fs::write(
            &stdout_path,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&start_event).unwrap(),
                serde_json::to_string(&missing_model_msg).unwrap()
            ),
        )
        .unwrap();

        let missing_facts = adapter.collect(
            stdout_path.to_str().unwrap(),
            stderr_path.to_str().unwrap(),
            payload_path.to_str().unwrap(),
        );

        assert_eq!(
            missing_facts.observed_agent_model, None,
            "response missing actual model must reject identity"
        );
        assert!(missing_facts
            .failure_markers
            .contains(&FailureMarker::OutputUnparseable));
    }

    #[test]
    fn c5_unreadable_launch_record_fails_closed() {
        // 審查 #4：所選模型讀不到（launch.json 缺、JSON 壞、超過 1 MiB）時必須 fail-closed，
        // 不得因為比對無從進行就接受回報的模型（與 pi.rs 的 map_or(true, …) 一致）。
        let temp = tempfile::tempdir().unwrap();
        let stdout_path = temp.path().join("stdout.log");
        let stderr_path = temp.path().join("stderr.log");
        let payload_path = temp.path().join("payload.json");
        let launch_path = temp.path().join("launch.json");
        let start_event = serde_json::json!({
            "type": "session.start",
            "data": {
                "version": "1.0.59",
                "selectedModel": "mai-code-1.1-flash",
                "model": "mai-code-1.1-flash"
            }
        });
        let msg_event = serde_json::json!({
            "type": "assistant.message",
            "data": {"content": "done", "model": "mai-code-1.1-flash"}
        });
        fs::write(
            &stdout_path,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&start_event).unwrap(),
                serde_json::to_string(&msg_event).unwrap()
            ),
        )
        .unwrap();
        fs::write(&stderr_path, "").unwrap();

        let mut table = shipped_table();
        table.identity_pointer = Some(COPILOT_IDENTITY_POINTER.into());
        let adapter = adapter_for(HarnessKind::Copilot, false, &table).unwrap();
        let collect = || {
            adapter.collect(
                stdout_path.to_str().unwrap(),
                stderr_path.to_str().unwrap(),
                payload_path.to_str().unwrap(),
            )
        };
        let expected_model = Some(AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        });

        // 反例 1：launch.json 缺 → OptionIgnored（回報模型仍被觀測到，但不得判為符合）
        let missing = collect();
        assert_eq!(missing.observed_agent_model, expected_model);
        assert!(
            missing
                .failure_markers
                .contains(&FailureMarker::OptionIgnored),
            "missing launch.json must fail closed"
        );

        // 反例 2：launch.json JSON 壞 → OptionIgnored
        fs::write(&launch_path, "{not json").unwrap();
        let broken = collect();
        assert!(
            broken
                .failure_markers
                .contains(&FailureMarker::OptionIgnored),
            "unparseable launch.json must fail closed"
        );

        // 反例 3：launch.json 超過 1 MiB → OptionIgnored
        let oversized = serde_json::json!({
            "agent_model": {"harness": "copilot", "model": "mai-code-1.1-flash"},
            "pad": "x".repeat(1024 * 1024)
        });
        fs::write(&launch_path, oversized.to_string()).unwrap();
        let too_big = collect();
        assert!(
            too_big
                .failure_markers
                .contains(&FailureMarker::OptionIgnored),
            "oversized launch.json must fail closed"
        );

        // 正向對照：launch.json 可讀且模型相符 → 不得加 OptionIgnored
        fs::write(
            &launch_path,
            serde_json::json!({
                "agent_model": {"harness": "copilot", "model": "mai-code-1.1-flash"}
            })
            .to_string(),
        )
        .unwrap();
        let matched = collect();
        assert_eq!(matched.observed_agent_model, expected_model);
        assert!(!matched
            .failure_markers
            .contains(&FailureMarker::OptionIgnored));
    }
}
