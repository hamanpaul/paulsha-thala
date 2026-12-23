#![cfg(feature = "test-support")]

mod common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::discovery::{
    argv_log, fake_discovery_environment, harness_tables, paid_call_count, run_fake_discovery,
};
use common::poll_until;
use common::{launch_record, TestRuntime};
use serde_json::json;
use thala_daemon::agents::{
    adapter_for, harness_table_free_commands_valid, CommandOutcome, CommandRunPort,
};
use thala_domain::agent::{
    availability_inputs, effective_availability, merge_discovery, merge_quota_observation,
    quota_after_job, ApiEndpointKind, ApiProfileRecord, DiscoveryRecord, DiscoverySignalKind,
    FailureMarker, HarnessCommandKind, HarnessKind, LoginState, QuotaReading, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{BudgetUnitKind, Units};
use thala_domain::job::{FailureClass, JobOutcome};
use thala_domain::resource::{decide_availability, AvailabilityDecision, SubscriptionAvailability};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_store::facts::load_runtime_status;
use thala_store::write::insert_snapshot_if_changed;

#[test]
fn s11_12_shipped_harness_tables_free_commands_disjoint_from_launch() {
    let tables = harness_tables().unwrap();
    assert_eq!(tables.len(), 5);
    assert!(tables.iter().all(harness_table_free_commands_valid));

    let pi = tables
        .iter()
        .find(|table| table.harness == HarnessKind::Pi)
        .expect("pi command table is shipped");
    assert_eq!(pi.commands.len(), 1);
    assert_eq!(
        pi.commands.get(&HarnessCommandKind::Version),
        Some(&vec!["--version".into()])
    );
    assert!(!pi.dispatch_enabled);
    assert_eq!(
        pi.identity_pointer.as_deref(),
        Some("message_end:/message/model")
    );

    for (index, mut table) in tables.into_iter().enumerate() {
        let bad_login = match index {
            0 => vec!["exec".into(), "ping".into()],
            1 => vec!["-p".into(), "hi".into()],
            _ => vec!["--model".into(), "{prompt}".into()],
        };
        table
            .commands
            .insert(HarnessCommandKind::LoginStatus, bad_login);
        assert!(!harness_table_free_commands_valid(&table));
    }

    let mut free_text = harness_tables().unwrap().remove(0);
    free_text
        .commands
        .insert(HarnessCommandKind::LoginStatus, vec!["hello".into()]);
    assert!(!harness_table_free_commands_valid(&free_text));

    let mut dispatch_prompt = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.dispatch_enabled)
        .unwrap();
    dispatch_prompt.launch_argv.push("{prompt}".into());
    assert!(!harness_table_free_commands_valid(&dispatch_prompt));

    let mut claude = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Claude)
        .unwrap();
    for argv in [
        vec!["-cp".into(), "usage".into()],
        vec!["-pusage".into()],
        vec!["--print=usage".into()],
        vec!["--output-format=json".into()],
    ] {
        claude
            .commands
            .insert(HarnessCommandKind::LoginStatus, argv);
        assert!(
            !harness_table_free_commands_valid(&claude),
            "unsafe free command was accepted: {:?}",
            claude.commands.get(&HarnessCommandKind::LoginStatus)
        );
    }
}

/// The fake pi mirrors the real `pi --mode json` stream; returns its assistant `message_end`.
fn fake_pi_assistant_message(scenario: Option<&std::path::Path>) -> serde_json::Value {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"));
    command.env_clear().env("THALA_FAKE_AS", "pi").args([
        "--mode",
        "json",
        "--provider",
        "anthropic",
        "--model",
        "fake-gpt",
        "--no-session",
    ]);
    if let Some(scenario) = scenario {
        command.env("THALA_FAKE_SCENARIO", scenario);
    }
    let output = command.output().expect("run the test-support fake harness");
    assert!(output.status.success());
    let events = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events.first().unwrap()["type"], "session");
    let ends = events
        .iter()
        .filter(|event| event["type"] == "message_end")
        .collect::<Vec<_>>();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["message"]["role"], "assistant");
    assert_eq!(ends[0]["message"]["provider"], "anthropic");
    ends[0]["message"].clone()
}

#[test]
fn s11_12_fake_pi_emits_pi_json_event_stream() {
    let message = fake_pi_assistant_message(None);
    assert_eq!(message["model"], "fake-gpt");
    assert_eq!(
        message["usage"],
        json!({"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0})
    );
}

#[test]
fn s11_12_fake_pi_preserves_explicit_usage_and_can_omit_usage() {
    let directory = tempfile::tempdir().unwrap();
    let scenario_path = directory.path().join("scenario.json");
    for usage in [
        json!({}),
        json!(null),
        json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": "bad"}),
        json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0}),
        json!({"input": null, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 300}),
        json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 1499}),
        json!({"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0}),
        json!({"input": 1200, "output": 300, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 1500}),
    ] {
        fs::write(&scenario_path, json!({"pi_usage": usage}).to_string()).unwrap();
        let message = fake_pi_assistant_message(Some(&scenario_path));
        assert_eq!(message["model"], "fake-gpt");
        assert_eq!(message.get("usage"), Some(&usage));
    }

    fs::write(&scenario_path, br#"{"pi_omit_usage":true}"#).unwrap();
    let message = fake_pi_assistant_message(Some(&scenario_path));
    assert_eq!(message["model"], "fake-gpt");
    assert!(message.get("usage").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn s17_1_pi_key_never_in_launch_json_or_sqlite() {
    // F-PI7 adapter half only. Credential grants and wrapper delivery remain a required WP8 half.
    let secret = b"pi-adapter-fixture-secret-bytes";
    let fixture = start_formal_pi_discovery(Some(secret), "http://127.0.0.1:1/v1");
    assert_eq!(fixture.record.login, LoginState::LoggedIn);
    assert_eq!(fixture.record.available_models, vec!["fake-gpt"]);

    let invocations = common::discovery::argv_log(&fixture._runtime).unwrap();
    let pi_invocation = invocations
        .iter()
        .find(|entry| entry["harness"] == "pi")
        .expect("fake pi received its free version command");
    assert_eq!(pi_invocation["argv"], json!(["--version"]));
    // m4-wp6-wp5merge-rulings (b): HOME contains only the declared credential copies.
    let home = pi_invocation["env"]["HOME"].as_str().unwrap();
    assert_ne!(home, fixture.config.paths.credential_source_home);
    assert_ne!(home, fixture.config.paths.credential_source_dir);
    assert_eq!(pi_invocation["env"]["USERPROFILE"], home);
    assert_eq!(pi_invocation["home_is_directory"], true);
    assert_eq!(pi_invocation["home_is_empty"], false);
    assert_eq!(pi_invocation["home_mode"], 0o700);
    assert!(
        !std::path::Path::new(home).exists(),
        "discovery HOME was not removed"
    );
    assert_json_does_not_contain(&invocations, secret);
    assert_eq!(paid_call_count(&fixture._runtime).unwrap(), 0);

    let status = load_runtime_status(&fixture.connection, 0).unwrap();
    assert_json_does_not_contain(&status, secret);
    let database = fs::read(&fixture.config.paths.state_db).unwrap();
    assert!(!database
        .windows(secret.len())
        .any(|window| window == secret));
    assert_tree_does_not_contain(
        std::path::Path::new(&fixture.config.paths.runtime_root),
        secret,
    );
    assert_tree_does_not_contain(
        std::path::Path::new(&fixture.config.paths.state_dir),
        secret,
    );
    assert!(!common::daemon::stderr_text(&fixture._daemon)
        .as_bytes()
        .windows(secret.len())
        .any(|window| window == secret));
}

#[test]
fn s11_12_pi_discover_six_fields_no_network() {
    let endpoint = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    endpoint.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}/v1", endpoint.local_addr().unwrap());

    for (key, expected_login) in [
        (
            Some(b"pi-formal-discovery-key".as_slice()),
            LoginState::LoggedIn,
        ),
        (None, LoginState::LoggedOut),
    ] {
        let fixture = start_formal_pi_discovery(key, &base_url);
        assert_eq!(fixture.record.harness, HarnessKind::Pi);
        assert!(fixture.record.cli_present);
        assert_eq!(fixture.record.version.as_deref(), Some("pi fake 0.1.0"));
        assert_eq!(fixture.record.available_models, vec!["fake-gpt"]);
        assert_eq!(fixture.record.login, expected_login);
        assert!(!fixture.record.quota_readable);
        assert_eq!(fixture.record.skill_support, SkillSupport::Unknown);
        assert!(fixture
            .record
            .signals
            .contains(&DiscoverySignalKind::CliVersion));
        assert!(!fixture
            .record
            .signals
            .contains(&DiscoverySignalKind::LoginStatus));
    }

    assert!(matches!(
        endpoint.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
}

#[test]
fn s11_12_pi_discover_six_fields_no_network_from_disposable_cached_home() {
    // F-PI1 / F-PI7 adapter path without a monitor socket. Omitting the shipped key from
    // credential_files, passing the source directory, or dropping profile context makes it red.
    let _lock = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Pi);
    let source = std::path::Path::new(&config.paths.credential_source_dir);
    fs::create_dir_all(source.join("pi")).unwrap();
    let secret = b"pi-cached-discovery-fixture-secret";
    let key = source.join("pi/key");
    fs::write(&key, secret).unwrap();
    config.api_profiles = vec![ApiProfileRecord {
        profile: "fixture".into(),
        endpoint: ApiEndpointKind::LiteLlm,
        base_url: "http://127.0.0.1:1/v1".into(),
        models: vec!["fake-gpt".into()],
        key_file: "pi/key".into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(10),
        budget_version: 1,
        provider_env: Default::default(),
    }];
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "discovery_log_per_invocation": true,
            "discovery_log_dir": runtime.root.path().join("discovery-argv"),
        }))
        .unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("pi", &scenario).unwrap(),
    );
    thala_daemon::cred::sync_config(&config).unwrap();
    let discover = || {
        thala_daemon::discovery::try_queue_discovery_with_cache(
            config.harness_tables.clone(),
            config.harness_executables.clone(),
            config.inherited_env.clone(),
            config.paths.credential_cache_dir.clone(),
            config.paths.job_tmp_root.clone(),
            None,
            config.api_profiles.clone(),
            config.paths.state_dir.clone(),
            config.toolchain_executables.clone(),
            1,
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
    };
    // The fake writes one `pi-<pid>.json` per invocation and `argv_log` returns them sorted by
    // file name. Windows PIDs are recycled and not monotonic, so that order is not the pass
    // order; the zip with the expected HOME contents below needs each pass's own record, taken
    // right after that pass completes.
    let mut invocations = Vec::new();
    for expected in [
        LoginState::LoggedIn,
        LoginState::LoggedIn,
        LoginState::LoggedOut,
    ] {
        let record = discover();
        assert!(record.cli_present);
        assert_eq!(record.version.as_deref(), Some("pi fake 0.1.0"));
        assert_eq!(record.available_models, vec!["fake-gpt"]);
        assert_eq!(record.login, expected);
        assert!(!record.quota_readable);
        assert_eq!(record.skill_support, SkillSupport::Unknown);
        assert_eq!(fs::read_dir(&config.paths.job_tmp_root).unwrap().count(), 0);
        let new_records = argv_log(&runtime)
            .unwrap()
            .into_iter()
            .filter(|logged| !invocations.contains(logged))
            .collect::<Vec<_>>();
        assert_eq!(
            new_records.len(),
            1,
            "each discovery pass runs exactly one free command"
        );
        invocations.extend(new_records);
        if key.exists() {
            // A cache copy remains valid even when its host source disappears mid-pass.
            fs::remove_file(&key).unwrap();
        } else {
            thala_daemon::cred::sync_config(&config).unwrap();
        }
    }
    assert_eq!(argv_log(&runtime).unwrap().len(), 3);
    assert_eq!(invocations.len(), 3);
    let mut homes = BTreeSet::new();
    for (invocation, empty) in invocations.iter().zip([false, false, true]) {
        let home = invocation["env"]["HOME"].as_str().unwrap();
        assert!(homes.insert(home));
        assert_ne!(home, config.paths.credential_source_dir);
        assert_ne!(home, config.paths.credential_cache_dir);
        assert_eq!(invocation["env"]["USERPROFILE"], home);
        assert_eq!(invocation["argv"], json!(["--version"]));
        assert_eq!(invocation["home_is_directory"], true);
        assert_eq!(invocation["home_is_empty"], empty);
        #[cfg(unix)]
        assert_eq!(invocation["home_mode"], 0o700);
        assert!(!std::path::Path::new(home).exists());
    }
    assert!(!serde_json::to_vec(&invocations)
        .unwrap()
        .windows(secret.len())
        .any(|bytes| bytes == secret));
    assert_eq!(paid_call_count(&runtime).unwrap(), 0);
}

fn pi_discovery_profile(
    name: &str,
    endpoint: ApiEndpointKind,
    key_file: &str,
    model: &str,
    base_url: &str,
) -> ApiProfileRecord {
    ApiProfileRecord {
        profile: name.into(),
        endpoint,
        base_url: base_url.into(),
        models: vec![model.into()],
        key_file: key_file.into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(10),
        budget_version: 1,
        provider_env: Default::default(),
    }
}

#[test]
fn s11_12_pi_discovery_reports_each_profile() {
    // F-VTX6：兩 profile 都要進 available_models；只看 first() 時 vertex 永遠看不到。
    let _lock = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let endpoint = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    endpoint.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}/v1", endpoint.local_addr().unwrap());
    let runtime = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Pi);
    let cache = std::path::Path::new(&config.paths.credential_cache_dir);
    fs::create_dir_all(cache.join("pi")).unwrap();
    let anthropic_secret = b"anthropic-profile-fixture-secret";
    let vertex_secret = b"vertex-profile-fixture-secret";
    let anthropic_key = cache.join("pi/key");
    let vertex_key = cache.join("pi/vertex-key");
    config.api_profiles = vec![
        pi_discovery_profile(
            "anthropic",
            ApiEndpointKind::Anthropic,
            "pi/key",
            "claude-haiku-5-5",
            &base_url,
        ),
        pi_discovery_profile(
            "google-vertex",
            ApiEndpointKind::GoogleVertex,
            "pi/vertex-key",
            "gemini-4-argon",
            &base_url,
        ),
    ];
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "discovery_log_per_invocation": true,
            "discovery_log_dir": runtime.root.path().join("discovery-argv"),
        }))
        .unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("pi", &scenario).unwrap(),
    );
    let discover = || {
        thala_daemon::discovery::try_queue_discovery_with_cache(
            config.harness_tables.clone(),
            config.harness_executables.clone(),
            config.inherited_env.clone(),
            config.paths.credential_cache_dir.clone(),
            config.paths.job_tmp_root.clone(),
            None,
            config.api_profiles.clone(),
            config.paths.state_dir.clone(),
            config.toolchain_executables.clone(),
            1,
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
    };
    let mut seen_invocations = Vec::new();
    for (prepare, expected_models) in [
        (Presence::VertexOnly, vec!["gemini-4-argon".to_owned()]),
        (Presence::AnthropicOnly, vec!["claude-haiku-5-5".to_owned()]),
        (
            Presence::Both,
            vec!["claude-haiku-5-5".to_owned(), "gemini-4-argon".to_owned()],
        ),
    ] {
        match prepare {
            Presence::AnthropicOnly => {
                fs::write(&anthropic_key, anthropic_secret).unwrap();
                let _ = fs::remove_file(&vertex_key);
            }
            Presence::VertexOnly => {
                let _ = fs::remove_file(&anthropic_key);
                fs::write(&vertex_key, vertex_secret).unwrap();
            }
            Presence::Both => {
                fs::write(&anthropic_key, anthropic_secret).unwrap();
                fs::write(&vertex_key, vertex_secret).unwrap();
            }
        }
        let record = discover();
        assert!(record.cli_present);
        assert_eq!(record.version.as_deref(), Some("pi fake 0.1.0"));
        assert_eq!(record.available_models, expected_models);
        assert_eq!(record.login, LoginState::LoggedIn);
        assert!(!record.quota_readable);
        let new_records = argv_log(&runtime)
            .unwrap()
            .into_iter()
            .filter(|logged| !seen_invocations.contains(logged))
            .collect::<Vec<_>>();
        assert_eq!(
            new_records.len(),
            1,
            "each discovery pass runs exactly one free command"
        );
        assert!(new_records
            .iter()
            .all(|invocation| { invocation["argv"] == json!(["--version"]) }));
        seen_invocations.extend(new_records);
    }
    let logged = serde_json::to_vec(&seen_invocations).unwrap();
    for secret in [anthropic_secret.as_slice(), vertex_secret.as_slice()] {
        assert!(
            !logged.windows(secret.len()).any(|window| window == secret),
            "discovery argv log contains a profile key"
        );
    }
    assert_eq!(paid_call_count(&runtime).unwrap(), 0);
    assert!(matches!(
        endpoint.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
}

enum Presence {
    AnthropicOnly,
    VertexOnly,
    Both,
}

struct PiDiscoveryFixture {
    _daemon: common::daemon::DaemonProcess,
    #[cfg(target_os = "linux")]
    config: thala_daemon::config::DaemonConfig,
    #[cfg(target_os = "linux")]
    connection: thala_store::connection::StoreConnectionReceipt,
    record: DiscoveryRecord,
    _runtime: TestRuntime,
}

fn start_formal_pi_discovery(key: Option<&[u8]>, base_url: &str) -> PiDiscoveryFixture {
    let runtime = TestRuntime::new().unwrap();
    let credential_source = runtime.root.path().join("credential-source");
    fs::create_dir_all(&credential_source).unwrap();
    if let Some(key) = key {
        fs::create_dir_all(credential_source.join("pi")).unwrap();
        fs::write(credential_source.join("pi/key"), key).unwrap();
    }

    let profile = ApiProfileRecord {
        profile: "fixture".into(),
        endpoint: ApiEndpointKind::Anthropic,
        base_url: base_url.into(),
        models: vec!["fake-gpt".into()],
        key_file: "pi/key".into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(10),
        budget_version: 1,
        provider_env: Default::default(),
    };
    let mut config = common::daemon_config(&runtime).unwrap();
    config.tick_interval_ms = 10;
    config.paths.credential_source_dir = credential_source.to_string_lossy().into_owned();
    config.api_profiles = vec![profile];
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "discovery_log_per_invocation": true,
            "discovery_log_dir": runtime.root.path().join("discovery-argv"),
        }))
        .unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("pi", &scenario).unwrap(),
    );

    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    assert!(common::poll_until(Duration::from_secs(10), || {
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "daemon stopped during pi discovery: {}",
            common::daemon::stderr_text(&daemon)
        );
        thala_store::facts::load_runtime_agent_observations(&connection)
            .ok()
            .is_some_and(|(records, _)| {
                records.iter().any(|record| {
                    record.harness == HarnessKind::Pi
                        && record.version.as_deref() == Some("pi fake 0.1.0")
                })
            })
    }));
    let (records, _) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let record = records
        .into_iter()
        .find(|record| record.harness == HarnessKind::Pi)
        .unwrap();

    PiDiscoveryFixture {
        _daemon: daemon,
        #[cfg(target_os = "linux")]
        config,
        #[cfg(target_os = "linux")]
        connection,
        record,
        _runtime: runtime,
    }
}

#[cfg(target_os = "linux")]
fn assert_json_does_not_contain(value: &impl serde::Serialize, secret: &[u8]) {
    let serialized = serde_json::to_vec(value).unwrap();
    assert!(!serialized
        .windows(secret.len())
        .any(|window| window == secret));
}

#[cfg(target_os = "linux")]
fn assert_tree_does_not_contain(root: &std::path::Path, secret: &[u8]) {
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        for entry in fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap();
            let entry_type = entry.file_type().unwrap();
            if entry_type.is_dir() {
                pending.push(entry.path());
            } else if entry_type.is_file() {
                match fs::read(entry.path()) {
                    Ok(bytes) => assert!(
                        !bytes.windows(secret.len()).any(|window| window == secret),
                        "secret bytes found in runtime or state output"
                    ),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("failed to scan runtime or state output: {error}"),
                }
            }
        }
    }
}

#[test]
fn s11_12_free_command_allowlist_rejects_unlisted_commands() {
    let shipped = harness_tables().unwrap();
    let valid = [
        (
            HarnessKind::Codex,
            HarnessCommandKind::Version,
            &["--version"][..],
        ),
        (
            HarnessKind::Codex,
            HarnessCommandKind::LoginStatus,
            &["login", "status"][..],
        ),
        (
            HarnessKind::Claude,
            HarnessCommandKind::Version,
            &["--version"][..],
        ),
        (
            HarnessKind::Claude,
            HarnessCommandKind::LoginStatus,
            &["auth", "status"][..],
        ),
        (
            HarnessKind::Agy,
            HarnessCommandKind::Version,
            &["--version"][..],
        ),
        (
            HarnessKind::Pi,
            HarnessCommandKind::Version,
            &["--version"][..],
        ),
    ];
    let harnesses = [
        HarnessKind::Codex,
        HarnessKind::Claude,
        HarnessKind::Agy,
        HarnessKind::Pi,
    ];
    let kinds = [
        HarnessCommandKind::Version,
        HarnessCommandKind::LoginStatus,
        HarnessCommandKind::FreeQuota,
    ];

    for harness in harnesses {
        let original = shipped
            .iter()
            .find(|table| table.harness == harness)
            .unwrap();
        for kind in kinds {
            let expected = valid
                .iter()
                .find(|(expected_harness, expected_kind, _)| {
                    *expected_harness == harness && *expected_kind == kind
                })
                .map(|(_, _, argv)| argv);
            let mut table = original.clone();
            match expected {
                Some(argv) => {
                    table.commands.insert(
                        kind,
                        argv.iter().map(|argument| (*argument).to_owned()).collect(),
                    );
                }
                None => {
                    table.commands.remove(&kind);
                }
            }
            assert!(
                harness_table_free_commands_valid(&table),
                "the unique legal argv was rejected for {harness:?} {kind:?}"
            );
        }
    }

    let candidates: &[&[&str]] = &[
        &["--help"],
        &["-h"],
        &["models"],
        &["usage"],
        &["version"],
        &["login", "status"],
        &["auth", "status"],
        &["--version", "extra"],
        &["--Version"],
        &["LOGIN", "status"],
        &["login", "Status"],
    ];
    for harness in harnesses {
        let original = shipped
            .iter()
            .find(|table| table.harness == harness)
            .unwrap();
        for kind in kinds {
            let expected = valid
                .iter()
                .find(|(expected_harness, expected_kind, _)| {
                    *expected_harness == harness && *expected_kind == kind
                })
                .map(|(_, _, argv)| *argv);
            for argv in candidates {
                if expected == Some(*argv) {
                    continue;
                }
                let mut table = original.clone();
                table.commands.insert(
                    kind,
                    argv.iter().map(|argument| (*argument).to_owned()).collect(),
                );
                assert!(
                    !harness_table_free_commands_valid(&table),
                    "unsafe argv {argv:?} was accepted for {harness:?} {kind:?}"
                );
            }
        }
    }
}

#[test]
fn s11_12_agy_discover_reports_unknown_login_honestly() {
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Agy)
        .unwrap();
    let runner = OutcomeSequence(Mutex::new(VecDeque::from([CommandOutcome {
        exit_code: Some(0),
        stdout: b"agy fake 1.0".to_vec(),
        stderr: Vec::new(),
        not_found: false,
    }])));

    let record = adapter_for(HarnessKind::Agy, false, &table)
        .unwrap()
        .discover(&table, &runner, &[], std::path::Path::new(""));

    assert_eq!(record.login, LoginState::Unknown);
    // dogfood #77 起 agy 出貨表啟用派工並列出模型；discover 仍不從版本輸出猜登入狀態，
    // 可用模型就是出貨表登錄的模型。
    assert!(table.dispatch_enabled);
    assert!(!table.models.is_empty());
    assert_eq!(record.available_models, table.models);
}

struct OutcomeSequence(Mutex<VecDeque<CommandOutcome>>);

impl CommandRunPort for OutcomeSequence {
    fn run(
        &self,
        _program: &str,
        _argv: &[String],
        _env: &BTreeMap<String, String>,
        _timeout_secs: u64,
    ) -> CommandOutcome {
        self.0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(CommandOutcome {
                exit_code: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                not_found: false,
            })
    }
}

struct RecordedCommandRunner {
    outcomes: BTreeMap<Vec<String>, CommandOutcome>,
    calls: Mutex<Vec<(Vec<String>, u64)>>,
}

impl CommandRunPort for RecordedCommandRunner {
    fn run(
        &self,
        _program: &str,
        argv: &[String],
        _env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> CommandOutcome {
        self.calls
            .lock()
            .unwrap()
            .push((argv.to_vec(), timeout_secs));
        self.outcomes
            .get(argv)
            .cloned()
            .unwrap_or_else(|| command_outcome(None, "", ""))
    }
}

#[test]
fn s8_1_each_free_command_uses_ten_seconds_and_timeout_results_stay_unknown() {
    for table in harness_tables().unwrap() {
        let version_argv = table.commands.get(&HarnessCommandKind::Version).unwrap();
        let mut outcomes = BTreeMap::new();
        if table.harness == HarnessKind::Agy {
            outcomes.insert(version_argv.clone(), command_outcome(None, "", ""));
        } else {
            outcomes.insert(
                version_argv.clone(),
                command_outcome(Some(0), "fake-cli 1.0\n", ""),
            );
        }
        if let Some(login_argv) = table.commands.get(&HarnessCommandKind::LoginStatus) {
            outcomes.insert(login_argv.clone(), command_outcome(None, "", ""));
        }
        let runner = RecordedCommandRunner {
            outcomes,
            calls: Mutex::new(Vec::new()),
        };
        let record = adapter_for(table.harness, false, &table).unwrap().discover(
            &table,
            &runner,
            &[],
            std::path::Path::new(""),
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), table.commands.len());
        assert!(calls.iter().all(|(_, timeout)| *timeout == 10));
        assert_eq!(
            calls
                .iter()
                .map(|(argv, _)| argv.clone())
                .collect::<BTreeSet<_>>(),
            table.commands.values().cloned().collect::<BTreeSet<_>>()
        );
        match table.harness {
            HarnessKind::Copilot => {
                assert_eq!(record.version.as_deref(), Some("fake-cli 1.0"));
                assert_eq!(record.login, LoginState::Unknown);
                assert_eq!(calls.len(), 1);
                assert!(!record.signals.contains(&DiscoverySignalKind::LoginStatus));
            }
            HarnessKind::Pi => {
                assert_eq!(record.version.as_deref(), Some("fake-cli 1.0"));
                assert_eq!(record.login, LoginState::Unknown);
                assert_eq!(calls.len(), 1);
            }
            HarnessKind::Codex | HarnessKind::Claude => {
                assert_eq!(record.version.as_deref(), Some("fake-cli 1.0"));
                assert_eq!(record.login, LoginState::Unknown);
            }
            HarnessKind::Agy => {
                assert_eq!(record.version, None);
                assert!(!record.signals.contains(&DiscoverySignalKind::CliVersion));
            }
        }
    }
}

fn command_outcome(exit_code: Option<i32>, stdout: &str, stderr: &str) -> CommandOutcome {
    CommandOutcome {
        exit_code,
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        not_found: false,
    }
}

fn discover_with_login_outcome(harness: HarnessKind, login: CommandOutcome) -> DiscoveryRecord {
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == harness)
        .unwrap();
    let runner = OutcomeSequence(Mutex::new(VecDeque::from([
        command_outcome(Some(0), "cli test version", ""),
        login,
    ])));
    adapter_for(harness, false, &table).unwrap().discover(
        &table,
        &runner,
        &[],
        std::path::Path::new(""),
    )
}

fn protocol_stdout_over_four_mib(first_event: &str) -> Vec<u8> {
    const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
    let filler = serde_json::json!({
        "type": "progress",
        "message": "x".repeat(2048)
    })
    .to_string();
    let mut output = Vec::with_capacity(OUTPUT_LIMIT + 4096);
    output.extend_from_slice(first_event.as_bytes());
    output.push(b'\n');
    while output.len() <= OUTPUT_LIMIT {
        output.extend_from_slice(filler.as_bytes());
        output.push(b'\n');
    }
    output
}

fn write_collection_inputs(
    runtime_dir: &std::path::Path,
    job_home: &std::path::Path,
    stdout: &[u8],
) -> (String, String, String) {
    fs::create_dir_all(runtime_dir).unwrap();
    fs::create_dir_all(job_home).unwrap();
    let launch_path = runtime_dir.join("launch.json");
    if !launch_path.exists() {
        fs::write(launch_path, br#"{"env":{}}"#).unwrap();
    }
    fs::write(runtime_dir.join("stdout.log"), stdout).unwrap();
    fs::write(runtime_dir.join("stderr.log"), b"").unwrap();
    let payload_path = job_home.join("payload.json");
    fs::write(&payload_path, b"{}").unwrap();
    (
        runtime_dir
            .join("stdout.log")
            .to_string_lossy()
            .into_owned(),
        runtime_dir
            .join("stderr.log")
            .to_string_lossy()
            .into_owned(),
        payload_path.to_string_lossy().into_owned(),
    )
}

#[test]
fn s11_12_codex_login_status_requires_matching_exit_and_combined_output() {
    for (exit, stdout, stderr, expected) in [
        (Some(0), "", "Logged in using ChatGPT", LoginState::LoggedIn),
        (Some(1), "", "Not logged in", LoginState::LoggedOut),
        (Some(0), "", "Not logged in", LoginState::Unknown),
        (Some(1), "", "Logged in using ChatGPT", LoginState::Unknown),
        (Some(2), "Logged in", "", LoginState::Unknown),
    ] {
        let record =
            discover_with_login_outcome(HarnessKind::Codex, command_outcome(exit, stdout, stderr));
        assert_eq!(
            record.login, expected,
            "exit={exit:?} output={stdout:?}{stderr:?}"
        );
        assert_eq!(
            record.signals.contains(&DiscoverySignalKind::LoginStatus),
            expected != LoginState::Unknown
        );
    }
}

#[test]
fn s11_12_claude_login_status_reads_only_json_logged_in_boolean() {
    for (exit, output, expected) in [
        (
            Some(0),
            r#"{"loggedIn":true,"email":"redacted"}"#,
            LoginState::LoggedIn,
        ),
        (Some(0), r#"{"loggedIn":false}"#, LoginState::LoggedOut),
        (Some(0), "not json", LoginState::Unknown),
        (Some(1), r#"{"loggedIn":true}"#, LoginState::LoggedIn),
    ] {
        let record =
            discover_with_login_outcome(HarnessKind::Claude, command_outcome(exit, output, ""));
        assert_eq!(record.login, expected, "exit={exit:?} output={output:?}");
    }
}

#[test]
fn s11_12_claude_auth_status_exit_one_logged_out() {
    let record = discover_with_login_outcome(
        HarnessKind::Claude,
        command_outcome(Some(1), r#"{"loggedIn":false}"#, ""),
    );
    assert_eq!(record.login, LoginState::LoggedOut);
    assert!(record.signals.contains(&DiscoverySignalKind::LoginStatus));
}

#[test]
fn s17_2_claude_exit_one_logged_out_is_unavailable_doctor() {
    let record = discover_with_login_outcome(
        HarnessKind::Claude,
        command_outcome(Some(1), r#"{"loggedIn":false}"#, ""),
    );
    assert_eq!(
        decide_availability(&availability_inputs(
            &record,
            "claude",
            "claude-haiku-5-5",
            None
        )),
        AvailabilityDecision::UnavailableDoctor
    );
}

#[test]
fn s11_12_codex_collector_streams_stdout_over_four_mib() {
    let runtime = TestRuntime::new().unwrap();
    let runtime_dir = runtime.root.path().join("codex-runtime");
    let job_home = runtime.root.path().join("codex-home");
    let codex_home = job_home.join(".codex");
    let rollout_dir = codex_home.join("sessions/2026/10/12");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::create_dir_all(&rollout_dir).unwrap();
    fs::write(
        runtime_dir.join("launch.json"),
        serde_json::json!({
            "env": {"CODEX_HOME": codex_home.to_string_lossy()}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        rollout_dir.join("rollout-large-codex-thread.jsonl"),
        br#"{"type":"turn_context","payload":{"model":"gpt-6-luna"}}"#,
    )
    .unwrap();
    let stdout =
        protocol_stdout_over_four_mib(r#"{"type":"thread.started","thread_id":"codex-thread"}"#);
    let (_, stderr_path, payload_path) = write_collection_inputs(&runtime_dir, &job_home, &stdout);
    let stdout_path = runtime_dir
        .join("stdout.log")
        .to_string_lossy()
        .into_owned();
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let collected = adapter_for(HarnessKind::Codex, false, &table)
        .unwrap()
        .collect(&stdout_path, &stderr_path, &payload_path);
    assert_eq!(
        collected.observed_agent_model,
        Some(AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        })
    );
}

#[test]
fn s11_12_claude_collector_streams_stdout_over_four_mib() {
    let runtime = TestRuntime::new().unwrap();
    let runtime_dir = runtime.root.path().join("claude-runtime");
    let job_home = runtime.root.path().join("claude-home");
    let stdout = protocol_stdout_over_four_mib(
        r#"{"type":"assistant","parent_tool_use_id":null,"message":{"model":"claude-haiku-5-5"}}"#,
    );
    let (stdout_path, stderr_path, payload_path) =
        write_collection_inputs(&runtime_dir, &job_home, &stdout);
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Claude)
        .unwrap();
    let collected = adapter_for(HarnessKind::Claude, false, &table)
        .unwrap()
        .collect(&stdout_path, &stderr_path, &payload_path);
    assert_eq!(
        collected.observed_agent_model,
        Some(AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        })
    );
}

#[test]
fn s11_12_fake_codex_login_status_reads_stderr_and_login_exit_code() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    for (scenario, expected) in [
        (
            json!({
                "codex_login_status":"",
                "stderr":"Logged in using ChatGPT"
            }),
            LoginState::LoggedIn,
        ),
        (
            json!({
                "codex_login_status":"",
                "stderr":"Not logged in",
                "login_exit_code":1
            }),
            LoginState::LoggedOut,
        ),
    ] {
        let record = run_fake_discovery(&runtime, &scenario, 2)
            .unwrap()
            .into_iter()
            .find(|record| record.harness == HarnessKind::Codex)
            .unwrap();
        assert_eq!(record.login, expected);
    }
}

#[test]
fn c5_unknown_launch_placeholder_refused() {
    for table in harness_tables().unwrap() {
        let mut missing_model = table.clone();
        missing_model
            .launch_argv
            .retain(|argument| !argument.contains("{model}"));
        assert!(!harness_table_free_commands_valid(&missing_model));

        let mut unknown_placeholder = table;
        unknown_placeholder.launch_argv.push("{unknown}".into());
        assert!(!harness_table_free_commands_valid(&unknown_placeholder));
    }
}

#[test]
fn s8_2_dispatch_launch_argv_excludes_prompt_content_and_prompt_path() {
    let runtime = TestRuntime::new().unwrap();
    let prompt_path = runtime.root.path().join("prompt.md");
    let prompt = "Use only the supplied fixture.\n";
    let prompt_file = prompt_path.to_string_lossy().into_owned();
    fs::write(&prompt_path, prompt).unwrap();

    let tables = harness_tables().unwrap();
    let dispatch_tables = tables
        .iter()
        .filter(|table| table.dispatch_enabled)
        .collect::<Vec<_>>();
    // dogfood #77 起 agy 也可派工（codex、claude、agy）。
    assert_eq!(dispatch_tables.len(), 3);
    for table in dispatch_tables {
        let mut launch = launch_record(
            &runtime,
            thala_domain::job::LaunchKind::Harness,
            table.launch_argv.clone(),
            BTreeMap::new(),
            None,
        );
        launch.argv = table.launch_argv.clone();
        launch.agent_model = AgentModel {
            harness: harness_name(table.harness).into(),
            model: table
                .models
                .first()
                .cloned()
                .unwrap_or_else(|| "agy-model".into()),
        };

        let argv = adapter_for(table.harness, false, table)
            .unwrap()
            .launch_argv(&launch, &prompt_file)
            .unwrap();
        assert!(!argv.iter().any(|argument| argument == prompt));
        assert!(!argv.iter().any(|argument| argument == &prompt_file));
        let model = table.models.first().unwrap();
        let skill_mount = runtime
            .root
            .path()
            .join("skill-mounts/job-test")
            .to_string_lossy()
            .into_owned();
        let expected = match table.harness {
            HarnessKind::Copilot => {
                unreachable!("copilot 出貨表由 WP11 交付；M5 骨架尚無此 harness")
            }
            HarnessKind::Pi => vec!["--model", model, "--prompt-file", prompt_file.as_str()],
            HarnessKind::Codex => vec![
                "exec",
                "--json",
                "-m",
                model,
                "--skip-git-repo-check",
                "--sandbox",
                "workspace-write",
                "--add-dir",
                launch.job_home.as_str(),
                "-",
            ],
            HarnessKind::Claude => vec![
                "-p",
                "--model",
                model,
                "--output-format",
                "stream-json",
                "--verbose",
                "--permission-mode",
                "acceptEdits",
                "--add-dir",
                skill_mount.as_str(),
                "--disallowedTools",
                "ScheduleWakeup,CronCreate,CronDelete,CronList,Monitor",
            ],
            // 提示由 agy wrapper 從 stdin 讀入後接在 -p 之後，argv 不含提示內容或路徑。
            HarnessKind::Agy => vec!["--model", model, "--output-format", "stream-json", "-p"],
        };
        assert_eq!(
            argv,
            expected.into_iter().map(str::to_owned).collect::<Vec<_>>()
        );
    }
}

#[test]
fn s8_2_non_dispatch_prompt_placeholder_expands_to_path_without_reading_file() {
    let runtime = TestRuntime::new().unwrap();
    let prompt_path = runtime.root.path().join("prompt-does-not-exist.md");
    let prompt_file = prompt_path.to_string_lossy().into_owned();
    let mut table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Agy)
        .unwrap();
    // dogfood #77 起出貨表已沒有「停派且以 {prompt} 傳路徑」的 harness；以 agy 表的副本模擬停派表，
    // 保留原測試意圖：停派表的 {prompt} 只展開成路徑，不讀檔。
    table.dispatch_enabled = false;
    table.launch_argv = vec!["--model".into(), "{model}".into(), "{prompt}".into()];
    assert!(!table.dispatch_enabled);
    let mut launch = launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        table.launch_argv.clone(),
        BTreeMap::new(),
        None,
    );
    launch.argv = table.launch_argv.clone();

    let argv = adapter_for(table.harness, false, &table)
        .unwrap()
        .launch_argv(&launch, &prompt_file)
        .unwrap();

    assert!(!prompt_path.exists());
    assert_eq!(argv.last().map(String::as_str), Some(prompt_file.as_str()));
    assert!(std::path::Path::new(argv.last().unwrap()).is_absolute());
}

struct CountingRunner(AtomicUsize);

impl CommandRunPort for CountingRunner {
    fn run(
        &self,
        _program: &str,
        _argv: &[String],
        _env: &BTreeMap<String, String>,
        _timeout_secs: u64,
    ) -> CommandOutcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        CommandOutcome {
            exit_code: Some(0),
            stdout: b"unexpected spawn".to_vec(),
            stderr: Vec::new(),
            not_found: false,
        }
    }
}

#[test]
fn s11_12_table_outside_command_refused() {
    let mut table = harness_tables().unwrap().remove(0);
    table.commands.insert(
        HarnessCommandKind::LoginStatus,
        vec!["exec".into(), "ping".into()],
    );
    let runner = CountingRunner(AtomicUsize::new(0));
    let adapter = adapter_for(table.harness, false, &table);
    assert!(adapter.is_none());
    assert_eq!(runner.0.load(Ordering::SeqCst), 0);
}

#[test]
fn s11_12_zero_paid_calls_argv_subset_of_command_table() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let tables = harness_tables().unwrap();
    let discovery_log = runtime.root.path().join("discovery-argv");
    let scenario = json!({
        "login_status":"{\"loggedIn\":true}",
        "discovery_log_per_invocation":true,
        "discovery_log_dir":discovery_log.to_string_lossy()
    });
    let mut logs = Vec::new();
    for _ in 0..13 {
        logs = run_fake_discovery(&runtime, &scenario, 2).unwrap();
    }
    assert_eq!(logs.len(), 5);

    let tables_by_harness = tables
        .iter()
        .map(|table| (table.harness, table))
        .collect::<BTreeMap<_, _>>();
    let argv = argv_log(&runtime).unwrap();
    assert!(!argv.is_empty());
    for entry in &argv {
        let harness = match entry["harness"].as_str().unwrap() {
            "codex" => HarnessKind::Codex,
            "claude" => HarnessKind::Claude,
            "agy" => HarnessKind::Agy,
            "pi" => HarnessKind::Pi,
            "copilot" => HarnessKind::Copilot,
            other => panic!("unexpected harness {other}"),
        };
        let expected = tables_by_harness[&harness]
            .commands
            .values()
            .collect::<Vec<_>>();
        let actual = entry["argv"].as_array().unwrap();
        assert!(expected.iter().any(|candidate| {
            candidate.len() == actual.len()
                && candidate
                    .iter()
                    .zip(actual)
                    .all(|(expected, actual)| actual.as_str() == Some(expected))
        }));
    }
    assert_eq!(paid_call_count(&runtime).unwrap(), 0);
    // The status-does-not-discover half belongs to WP13; this test covers WP8 discovery calls.
}

#[test]
fn s11_12_discover_reports_six_fields_per_harness() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let records = run_fake_discovery(
        &runtime,
        &json!({
            "codex_login_status":"Logged in using ChatGPT",
            "claude_login_status":"{\"loggedIn\":true}"
        }),
        2,
    )
    .unwrap();
    let tables = harness_tables().unwrap();
    assert_eq!(records.len(), 5);
    for record in &records {
        let table = tables
            .iter()
            .find(|table| table.harness == record.harness)
            .unwrap();
        assert!(record.cli_present);
        assert!(record
            .version
            .as_deref()
            .is_some_and(|value| !value.is_empty()));
        assert_eq!(record.available_models, table.models);
        assert_eq!(record.skill_support, table.skill_support);
        assert!(!record.quota_readable);
        assert!(record.signals.contains(&DiscoverySignalKind::CliVersion));
        match record.harness {
            HarnessKind::Copilot => {
                assert_eq!(record.login, LoginState::Unknown);
                assert_eq!(record.version.as_deref(), Some("copilot fake 0.1.0"));
                assert_eq!(record.available_models, table.models);
                assert!(!record.quota_readable);
                assert!(!record.signals.contains(&DiscoverySignalKind::LoginStatus));
            }
            HarnessKind::Pi => {
                assert_eq!(record.login, LoginState::Unknown);
                assert!(record.available_models.is_empty());
                assert!(!record.quota_readable);
                assert!(!record.signals.contains(&DiscoverySignalKind::LoginStatus));
            }
            HarnessKind::Codex | HarnessKind::Claude => {
                assert_eq!(record.login, LoginState::LoggedIn);
                assert!(record.signals.contains(&DiscoverySignalKind::LoginStatus));
            }
            HarnessKind::Agy => assert_eq!(record.login, LoginState::Unknown),
        }
    }
}

#[test]
fn s11_12_discovery_pool_is_bounded_and_reuses_its_first_concurrency() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let gate = runtime.root.path().join("discovery-gate");
    let scenario = json!({
        "discovery_gate_dir": gate.to_string_lossy(),
        "discovery_gate_timeout_ms": 20_000
    });
    let tables = harness_tables().unwrap();
    let toolchain_executables = common::daemon_config(&runtime)
        .unwrap()
        .toolchain_executables;
    let environment = fake_discovery_environment(&runtime, &scenario).unwrap();
    let first = thala_daemon::discovery::queue_discovery(
        tables.clone(),
        runtime.harness_executables.clone(),
        environment.clone(),
        runtime.paths.credential_source_home.clone(),
        Vec::new(),
        runtime.paths.state_dir.clone(),
        toolchain_executables.clone(),
        2,
    );
    let second = thala_daemon::discovery::queue_discovery(
        vec![tables[0].clone()],
        runtime.harness_executables.clone(),
        environment,
        runtime.paths.credential_source_home.clone(),
        Vec::new(),
        runtime.paths.state_dir.clone(),
        toolchain_executables,
        1,
    );

    assert!(poll_until(Duration::from_secs(10), || {
        fs::read_dir(&gate)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".started"))
            .count()
            >= 2
    }));
    let started = fs::read_dir(&gate)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".started"))
        .collect::<Vec<_>>();
    assert_eq!(started.len(), 2, "only two discovery workers may run");
    assert_eq!(
        started
            .iter()
            .filter(|name| name.starts_with("codex-"))
            .count(),
        1,
        "overlapping requests must not run the same harness concurrently"
    );

    fs::write(gate.join("release"), b"release").unwrap();
    let collect = |receiver: std::sync::mpsc::Receiver<DiscoveryRecord>, expected| {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut records = Vec::new();
        while records.len() < expected {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            records.push(receiver.recv_timeout(remaining).unwrap());
        }
        records
    };
    assert_eq!(collect(first, 5).len(), 5);
    let second_records = collect(second, 1);
    assert_eq!(second_records[0].harness, HarnessKind::Codex);
    assert!(second_records[0].cli_present);
    assert!(second_records[0].version.is_some());
}

#[test]
fn c5_claude_identity_and_retry_after_come_from_native_stdout_only() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let stream = [
        json!({"type":"system","subtype":"init","model":"configured-model"}),
        json!({"type":"assistant","parent_tool_use_id":"toolu_subagent","message":{"model":"claude-sonnet-4-6"}}),
        json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":now - 1}}),
        json!({"type":"assistant","message":{"model":"claude-haiku-5-5"}}),
        json!({"type":"assistant","message":{"model":"claude-haiku-5-5"}}),
        json!({"type":"rate_limit_event","rate_limit_info":{"status":"blocked","resetsAt":now + 120}}),
    ]
    .iter()
    .map(serde_json::Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let collected = collect_protocol_fixture(HarnessKind::Claude, &stream, "{}");
    assert_eq!(
        collected.observed_agent_model,
        Some(AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        })
    );
    assert!(collected
        .failure_markers
        .contains(&FailureMarker::RateLimited));
    // The harness reports retry-after 120 s; the Core subtracts the seconds elapsed before it
    // collected the result, which on a loaded Windows runner can be several seconds.
    assert!(
        matches!(collected.rate_limit_retry_after_secs, Some(110..=120)),
        "retry_after should stay within the elapsed-time window: {:?}",
        collected.rate_limit_retry_after_secs
    );
}

#[test]
fn c5_claude_null_parent_tool_use_id_is_a_main_loop_event() {
    let stream = json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "message": {"model": "claude-haiku-5-5"}
    })
    .to_string();
    let collected = collect_protocol_fixture(HarnessKind::Claude, &stream, "{}");
    assert_eq!(
        collected.observed_agent_model,
        Some(AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        })
    );
}

#[test]
fn c5_fake_claude_harness_emits_null_parent_main_loop_identity() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = json!({
        "stdout": json!({
            "type":"assistant",
            "parent_tool_use_id":null,
            "message":{"model":"claude-haiku-5-5"}
        }).to_string(),
        "paid_call":false
    });
    let scenario_path = runtime.write_scenario(&scenario).unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"));
    command
        .args([
            "-p",
            "--model",
            "claude-haiku-5-5",
            "--output-format",
            "stream-json",
            "--verbose",
            "fixture prompt",
        ])
        .env_clear()
        .envs(runtime.fake_harness_env("claude", &scenario_path).unwrap());
    let output = command.output().unwrap();
    assert!(output.status.success());
    assert_eq!(paid_call_count(&runtime).unwrap(), 0);
    let collected = collect_protocol_fixture(
        HarnessKind::Claude,
        std::str::from_utf8(&output.stdout).unwrap(),
        "{}",
    );
    assert_eq!(
        collected.observed_agent_model,
        Some(AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        })
    );
}

#[test]
fn s7_6_known_failure_marker_examples_are_classified() {
    let runtime = TestRuntime::new().unwrap();
    let cases = [
        (
            HarnessKind::Codex,
            "sandbox panic",
            FailureMarker::SandboxDenied,
        ),
        (HarnessKind::Codex, "HTTP 400", FailureMarker::ConfigInvalid),
        (
            HarnessKind::Agy,
            "authentication required",
            FailureMarker::AuthRequired,
        ),
    ];
    let tables = harness_tables().unwrap();
    for (index, (harness, stderr, marker)) in cases.into_iter().enumerate() {
        let stdout_path = runtime.root.path().join(format!("marker-{index}.stdout"));
        let stderr_path = runtime.root.path().join(format!("marker-{index}.stderr"));
        let payload_path = runtime.root.path().join(format!("marker-{index}.payload"));
        fs::write(&stdout_path, b"").unwrap();
        fs::write(&stderr_path, stderr).unwrap();
        fs::write(&payload_path, b"{}").unwrap();

        let table = tables
            .iter()
            .find(|table| table.harness == harness)
            .unwrap();
        let collected = adapter_for(harness, false, table).unwrap().collect(
            &stdout_path.to_string_lossy(),
            &stderr_path.to_string_lossy(),
            &payload_path.to_string_lossy(),
        );
        assert!(collected.failure_markers.contains(&marker));
    }
}

#[test]
fn c5_codex_model_is_unobservable_when_native_stdout_has_no_model_field() {
    let runtime = TestRuntime::new().unwrap();
    let stdout_path = runtime.root.path().join("codex.stdout");
    let stderr_path = runtime.root.path().join("codex.stderr");
    let payload_path = runtime.root.path().join("codex.payload");
    fs::write(&stdout_path, "{\"type\":\"agent_model\",\"agent_model\":{\"harness\":\"codex\",\"model\":\"gpt-6-luna\"}}\n").unwrap();
    fs::write(&stderr_path, b"").unwrap();
    fs::write(
        &payload_path,
        "{\"observed_agent_model\":{\"harness\":\"codex\",\"model\":\"payload-spoof\"}}",
    )
    .unwrap();
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let collected = adapter_for(HarnessKind::Codex, false, &table)
        .unwrap()
        .collect(
            &stdout_path.to_string_lossy(),
            &stderr_path.to_string_lossy(),
            &payload_path.to_string_lossy(),
        );
    assert_eq!(collected.observed_agent_model, None);
}

#[test]
fn c5_claude_subagent_and_conflicting_main_models_are_unobservable() {
    let stream = [
        json!({"type":"assistant","parent_tool_use_id":"toolu_subagent","message":{"model":"claude-sonnet-4-6"}}),
        json!({"type":"assistant","message":{"model":"claude-haiku-5-5"}}),
        json!({"type":"assistant","message":{"model":"claude-sonnet-4-6"}}),
    ]
    .iter()
    .map(serde_json::Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");

    assert_eq!(
        collect_protocol_fixture(HarnessKind::Claude, &stream, "{}").observed_agent_model,
        None,
        "all main-loop assistant messages must agree"
    );
}

#[test]
fn s17_2_logged_out_discovery_expires_and_merges_safely() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let logged_out_records = run_fake_discovery(
        &runtime,
        &json!({
            "codex_login_status":"Not logged in",
            "login_exit_code":1
        }),
        2,
    )
    .unwrap();
    let logged_out = logged_out_records
        .into_iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .unwrap();
    assert_eq!(
        logged_out.login_failure_valid_until_unix,
        Some(logged_out.observed_unix + 3600)
    );

    let unknown_records = run_fake_discovery(
        &runtime,
        &json!({"login_status":"unparseable login output"}),
        2,
    )
    .unwrap();
    let unknown = unknown_records
        .into_iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .unwrap();
    let merged = merge_discovery(Some(&logged_out), unknown, logged_out.observed_unix + 1);
    assert_eq!(merged.login, LoginState::LoggedOut);
    assert!(thala_daemon::discovery::rediscovery_due(
        std::slice::from_ref(&merged),
        &[],
        logged_out.observed_unix + 3599,
    )
    .is_empty());
    assert_eq!(
        thala_daemon::discovery::rediscovery_due(
            std::slice::from_ref(&merged),
            &[],
            logged_out.observed_unix + 3600,
        ),
        vec![HarnessKind::Codex]
    );

    let logged_in_records =
        run_fake_discovery(&runtime, &json!({"login_status":"Logged in"}), 2).unwrap();
    let logged_in = logged_in_records
        .into_iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .unwrap();
    let merged = merge_discovery(Some(&merged), logged_in, merged.observed_unix + 2);
    assert_eq!(merged.login, LoginState::LoggedIn);
    assert_eq!(merged.login_failure_valid_until_unix, None);
}

#[test]
fn s11_12_discovery_repeated_requests_are_coalesced_and_all_waiters_complete() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let gate = runtime.root.path().join("coalesced-discovery-gate");
    let log_dir = runtime.root.path().join("coalesced-discovery-log");
    let scenario = json!({
        "discovery_gate_dir": gate.to_string_lossy(),
        "discovery_gate_timeout_ms": 20_000,
        "discovery_log_per_invocation": true,
        "discovery_log_dir": log_dir.to_string_lossy()
    });
    let environment = fake_discovery_environment(&runtime, &scenario).unwrap();
    let toolchain_executables = common::daemon_config(&runtime)
        .unwrap()
        .toolchain_executables;
    let codex = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .unwrap();
    let mut waiters = Vec::new();
    for _ in 0..40 {
        waiters.push(thala_daemon::discovery::queue_discovery(
            vec![codex.clone()],
            runtime.harness_executables.clone(),
            environment.clone(),
            runtime.paths.credential_source_home.clone(),
            Vec::new(),
            runtime.paths.state_dir.clone(),
            toolchain_executables.clone(),
            2,
        ));
    }
    assert!(poll_until(Duration::from_secs(10), || {
        fs::read_dir(&gate).ok().into_iter().flatten().any(|entry| {
            entry.is_ok_and(|entry| entry.file_name().to_string_lossy().ends_with(".started"))
        })
    }));
    fs::write(gate.join("release"), b"release").unwrap();

    for waiter in waiters {
        assert_eq!(
            waiter
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .harness,
            HarnessKind::Codex
        );
        assert!(
            waiter.try_recv().is_err(),
            "one request returned duplicate results"
        );
    }
    assert_eq!(argv_log(&runtime).unwrap().len(), 2);
}

fn collect_protocol_fixture(
    harness: HarnessKind,
    stdout: &str,
    payload: &str,
) -> thala_daemon::agents::CollectedFacts {
    let runtime = TestRuntime::new().unwrap();
    let stdout_path = runtime.root.path().join("protocol.stdout");
    let stderr_path = runtime.root.path().join("protocol.stderr");
    let payload_path = runtime.root.path().join("protocol.payload");
    fs::write(&stdout_path, stdout).unwrap();
    fs::write(&stderr_path, b"").unwrap();
    fs::write(&payload_path, payload).unwrap();
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|table| table.harness == harness)
        .unwrap();
    adapter_for(harness, false, &table).unwrap().collect(
        &stdout_path.to_string_lossy(),
        &stderr_path.to_string_lossy(),
        &payload_path.to_string_lossy(),
    )
}

#[test]
fn s9_1_discover_skill_support_gates_eligibility() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let runtime = TestRuntime::new().unwrap();
    let records = run_fake_discovery(&runtime, &json!({}), 2).unwrap();
    let tables = harness_tables().unwrap();
    for table in &tables {
        let record = records
            .iter()
            .find(|record| record.harness == table.harness)
            .unwrap();
        for (support, usage_reporting, expected_with_required_skills) in [
            (SkillSupport::MaterializedDirectory, true, true),
            (SkillSupport::MaterializedDirectory, false, false),
            (SkillSupport::Unsupported, true, false),
            (SkillSupport::Unknown, true, false),
        ] {
            let mut table = table.clone();
            table.skill_usage_reporting = usage_reporting;
            let mut record = record.clone();
            record.skill_support = support;
            assert_eq!(
                thala_daemon::discovery::agent_model_eligible(&table, &record, true, false),
                table.dispatch_enabled && expected_with_required_skills,
                "eligibility mismatch for {:?}, {support:?}, usage={usage_reporting}",
                table.harness
            );
        }
        assert_eq!(
            thala_daemon::discovery::agent_model_eligible(table, record, false, false),
            table.dispatch_enabled
        );
    }
}

#[test]
fn s11_12_argv_log_skips_per_invocation_records_still_being_written() {
    let runtime = TestRuntime::new().unwrap();
    let directory = runtime.root.path().join("argv-records");
    fs::create_dir_all(&directory).unwrap();
    runtime
        .write_scenario(&json!({
            "paid_call": false,
            "discovery_log_dir": directory,
            "discovery_log_per_invocation": true,
        }))
        .unwrap();
    fs::write(
        directory.join("codex-1.json"),
        r#"{"harness":"codex","argv":["--version"]}"#,
    )
    .unwrap();
    // A record file exists before its first byte lands, and it is a prefix while it is written.
    fs::write(directory.join("codex-2.json"), "").unwrap();
    fs::write(
        directory.join("codex-3.json"),
        r#"{"harness":"codex","argv":["login","sta"#,
    )
    .unwrap();
    assert_eq!(
        argv_log(&runtime).unwrap(),
        vec![json!({"harness": "codex", "argv": ["--version"]})]
    );
    // A complete document that does not parse is corruption, not an unfinished write.
    fs::write(directory.join("codex-3.json"), r#"{"harness" "codex"}"#).unwrap();
    assert!(argv_log(&runtime).is_err());
}

#[test]
fn s11_12_argv_log_skips_unterminated_last_line_but_not_terminated_garbage() {
    let runtime = TestRuntime::new().unwrap();
    let home = runtime.root.path().join("job-homes/job-test");
    fs::create_dir_all(&home).unwrap();
    let log = home.join("argv.log");
    fs::write(
        &log,
        "{\"harness\":\"codex\",\"argv\":[\"--version\"]}\n{\"harness\":\"codex\",\"argv\":[\"login\",\"sta",
    )
    .unwrap();
    assert_eq!(
        argv_log(&runtime).unwrap(),
        vec![json!({"harness": "codex", "argv": ["--version"]})]
    );
    // A newline-terminated line that does not parse is an error, even as the last line.
    fs::write(
        &log,
        "{\"harness\":\"codex\",\"argv\":[\"--version\"]}\n{\"harness\" \"codex\"}\n",
    )
    .unwrap();
    assert!(argv_log(&runtime).is_err());
    // An unterminated last line that is not truncated is corruption, not an unfinished write.
    fs::write(&log, "{\"harness\" \"codex\"}").unwrap();
    assert!(argv_log(&runtime).is_err());
}

#[test]
fn s11_12_status_agents_equal_availability_table() {
    let cases = [
        (
            "available",
            LoginState::LoggedIn,
            Some(42),
            false,
            None,
            AvailabilityDecision::Available,
        ),
        (
            "weekly-low",
            LoginState::LoggedIn,
            Some(9),
            false,
            None,
            AvailabilityDecision::SkipToNext,
        ),
        (
            "unknown",
            LoginState::LoggedIn,
            None,
            false,
            None,
            AvailabilityDecision::AvailableQuotaUnknown,
        ),
        (
            "five-hour",
            LoginState::LoggedIn,
            None,
            true,
            None,
            AvailabilityDecision::TemporarilyUnavailable,
        ),
        (
            "rate-limited",
            LoginState::LoggedIn,
            None,
            false,
            Some(30),
            AvailabilityDecision::WaitingOnly {
                retry_after_secs: Some(30),
            },
        ),
        (
            "logged-out",
            LoginState::LoggedOut,
            None,
            false,
            None,
            AvailabilityDecision::UnavailableDoctor,
        ),
        (
            "missing-cli",
            LoginState::Unknown,
            None,
            false,
            None,
            AvailabilityDecision::UnavailableDoctor,
        ),
    ];
    for (name, login, weekly, five_hour, retry, expected) in cases {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let discovered = [HarnessKind::Codex, HarnessKind::Claude, HarnessKind::Agy]
            .into_iter()
            .map(|harness| {
                discovery_record(
                    harness,
                    login,
                    name != "missing-cli" || harness != HarnessKind::Codex,
                    100,
                )
            })
            .collect::<Vec<_>>();
        let available = discovered
            .iter()
            .map(|record| model(record.harness))
            .collect::<Vec<_>>();
        insert_snapshot_if_changed(
            &connection,
            SnapshotKind::AgentCapability,
            SnapshotBody::AgentCapability {
                available,
                discovered: discovered.clone(),
            },
            100,
        )
        .unwrap();
        for record in &discovered {
            let mut value = quota(record.harness, 100, 200, retry);
            value.weekly_remaining_pct = weekly;
            value.five_hour_exhausted = five_hour;
            if name == "missing-cli" && record.harness == HarnessKind::Codex {
                value.cli_present = false;
                value.credential_ok = false;
            }
            insert_snapshot_if_changed(
                &connection,
                SnapshotKind::Quota,
                SnapshotBody::Quota(value),
                100,
            )
            .unwrap();
        }
        let status = load_runtime_status(&connection, 100).unwrap();
        assert_eq!(status.agents.len(), 3, "case {name}");
        for agent in status.agents {
            let expected = if name == "missing-cli" && agent.subscription == "codex" {
                AvailabilityDecision::UnavailableDoctor
            } else if name == "missing-cli" {
                AvailabilityDecision::AvailableQuotaUnknown
            } else {
                expected.clone()
            };
            assert_eq!(
                agent.decision, expected,
                "case {name}, {}",
                agent.subscription
            );
        }
    }
}

#[test]
fn s17_2_weekly_known_ge_10_available() {
    assert_case(
        LoginState::LoggedIn,
        true,
        Some(42),
        false,
        None,
        AvailabilityDecision::Available,
    );
}

#[test]
fn s17_2_weekly_lt_10_skips_to_next_subscription() {
    assert_case(
        LoginState::LoggedIn,
        true,
        Some(9),
        false,
        None,
        AvailabilityDecision::SkipToNext,
    );
}

#[test]
fn s17_2_unknown_quota_is_available_quota_unknown() {
    assert_case(
        LoginState::LoggedIn,
        true,
        None,
        false,
        None,
        AvailabilityDecision::AvailableQuotaUnknown,
    );
}

#[test]
fn s17_2_five_hour_exhausted_temporarily_unavailable() {
    assert_case(
        LoginState::LoggedIn,
        true,
        None,
        true,
        None,
        AvailabilityDecision::TemporarilyUnavailable,
    );
}

#[test]
fn s17_2_rpm_limit_only_waits() {
    assert_case(
        LoginState::LoggedIn,
        true,
        None,
        false,
        Some(30),
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(30),
        },
    );
}

#[test]
fn s17_2_logged_out_unavailable_doctor() {
    assert_case(
        LoginState::LoggedOut,
        true,
        None,
        false,
        None,
        AvailabilityDecision::UnavailableDoctor,
    );
}

#[test]
fn s17_2_unknown_login_resolved_by_real_job_result() {
    let previous = discovery_record(HarnessKind::Codex, LoginState::Unknown, true, 100);
    let unknown = availability_inputs(&previous, "codex", "gpt-6-luna", None);
    assert_eq!(
        decide_availability(&unknown),
        AvailabilityDecision::AvailableQuotaUnknown
    );

    let mut auth_failure = discovery_record(HarnessKind::Codex, LoginState::LoggedOut, true, 101);
    auth_failure.login_failure_valid_until_unix = Some(3_701);
    let merged = merge_discovery(Some(&previous), auth_failure, 101);
    assert_eq!(merged.login, LoginState::LoggedOut);
    assert_eq!(
        decide_availability(&availability_inputs(&merged, "codex", "gpt-6-luna", None)),
        AvailabilityDecision::UnavailableDoctor
    );

    let mut success = discovery_record(HarnessKind::Codex, LoginState::Unknown, true, 102);
    success.signals.insert(DiscoverySignalKind::RealJobResult);
    let success = merge_discovery(Some(&previous), success, 102);
    assert_eq!(success.login, LoginState::Unknown);
    assert!(success
        .signals
        .contains(&DiscoverySignalKind::RealJobResult));
    assert_eq!(
        decide_availability(&availability_inputs(&success, "codex", "gpt-6-luna", None)),
        AvailabilityDecision::AvailableQuotaUnknown
    );
}

#[test]
fn s17_2_missing_cli_unavailable_doctor_other_harness_continues() {
    let _guard = common::discovery::DISCOVERY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let missing = discovery_record(HarnessKind::Codex, LoginState::Unknown, false, 100);
    assert_eq!(
        decide_availability(&availability_inputs(&missing, "codex", "gpt-6-luna", None)),
        AvailabilityDecision::UnavailableDoctor
    );
    let other = discovery_record(HarnessKind::Claude, LoginState::LoggedIn, true, 100);
    assert_eq!(
        decide_availability(&availability_inputs(
            &other,
            "claude",
            "claude-haiku-5-5",
            None
        )),
        AvailabilityDecision::AvailableQuotaUnknown
    );

    let runtime = TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let mut executables = runtime.harness_executables.clone();
    executables.remove(&HarnessKind::Codex);
    let tables = harness_tables().unwrap();
    let expected_records = tables.len();
    let receiver = thala_daemon::discovery::queue_discovery(
        tables,
        executables,
        fake_discovery_environment(
            &runtime,
            &json!({
                "claude_login_status":"{\"loggedIn\":true}"
            }),
        )
        .unwrap(),
        runtime.paths.credential_source_home.clone(),
        config.api_profiles.clone(),
        runtime.paths.state_dir.clone(),
        config.toolchain_executables,
        2,
    );
    let records = (0..expected_records)
        .map(|_| receiver.recv_timeout(Duration::from_secs(30)).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(records.len(), expected_records);
    let codex = records
        .iter()
        .find(|record| record.harness == HarnessKind::Codex)
        .unwrap();
    assert!(!codex.cli_present);
    assert_eq!(codex.login, LoginState::Unknown);
    assert!(records.iter().any(|record| {
        record.harness == HarnessKind::Claude && record.cli_present && record.version.is_some()
    }));
}

#[test]
fn s17_2_empty_set_blocks_without_pi_in_m3() {
    for harness in [HarnessKind::Codex, HarnessKind::Claude, HarnessKind::Agy] {
        let record = discovery_record(harness, LoginState::LoggedOut, false, 100);
        assert_eq!(
            decide_availability(&availability_inputs(
                &record,
                harness_name(harness),
                "model",
                None
            )),
            AvailabilityDecision::UnavailableDoctor
        );
    }
}

#[test]
fn s17_2_unknown_quota_no_reset_recovers_after_one_hour() {
    let base = quota(HarnessKind::Codex, 100, 4_000, None);
    let quota_after_job = quota_after_job(
        &base,
        &JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted),
        &BTreeSet::from([FailureMarker::WeeklyQuotaExhausted]),
        100,
        None,
    )
    .unwrap();
    assert_eq!(quota_after_job.valid_until_unix, Some(3_700));
    assert_eq!(
        decide_availability(&effective_availability(&quota_after_job, 3_699)),
        AvailabilityDecision::SkipToNext
    );
    assert_eq!(
        decide_availability(&effective_availability(&quota_after_job, 3_701)),
        AvailabilityDecision::AvailableQuotaUnknown
    );
    assert!(thala_daemon::discovery::rediscovery_due(
        &[],
        std::slice::from_ref(&quota_after_job),
        3_699,
    )
    .is_empty());
    assert_eq!(
        thala_daemon::discovery::rediscovery_due(&[], &[quota_after_job], 3_700),
        vec![HarnessKind::Codex]
    );
    let limited = quota(HarnessKind::Codex, 100, 130, Some(30));
    assert!(
        thala_daemon::discovery::rediscovery_due(&[], std::slice::from_ref(&limited), 129)
            .is_empty()
    );
    assert_eq!(
        thala_daemon::discovery::rediscovery_due(&[], &[limited], 130),
        vec![HarnessKind::Codex]
    );
}

#[test]
fn s17_2_unknown_discovery_does_not_erase_valid_failure_observation() {
    let mut logged_out = discovery_record(HarnessKind::Codex, LoginState::LoggedOut, true, 100);
    logged_out.login_failure_valid_until_unix = Some(300);
    let unavailable = discovery_record(HarnessKind::Codex, LoginState::Unknown, true, 150);
    let merged = merge_discovery(Some(&logged_out), unavailable, 150);
    assert_eq!(merged.login, LoginState::LoggedOut);
    assert_eq!(merged.login_failure_valid_until_unix, Some(300));
    let recovered = merge_discovery(
        Some(&logged_out),
        discovery_record(HarnessKind::Codex, LoginState::Unknown, true, 301),
        301,
    );
    assert_eq!(recovered.login, LoginState::Unknown);
    let fresh_login = discovery_record(HarnessKind::Codex, LoginState::LoggedIn, true, 160);
    assert_eq!(
        merge_discovery(Some(&logged_out), fresh_login, 160).login,
        LoginState::LoggedIn
    );

    let previous_quota = quota(HarnessKind::Codex, 100, 300, Some(300));
    let fresh_quota = SubscriptionAvailability {
        rate_limited_retry_after_secs: None,
        valid_until_unix: None,
        ..previous_quota.clone()
    };
    let preserved =
        merge_quota_observation(Some(&previous_quota), Some(fresh_quota), &logged_out, 150)
            .unwrap();
    assert_eq!(preserved.rate_limited_retry_after_secs, Some(300));
    assert!(!preserved.credential_ok);
}

#[test]
fn s17_2_valid_rate_limit_survives_unreadable_quota_through_persisted_snapshot() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    let record = discovery_record(HarnessKind::Codex, LoginState::LoggedIn, true, 100);
    write_discovery_snapshot(&connection, record.clone(), 100);
    let previous = quota(HarnessKind::Codex, 100, 400, Some(300));
    insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        SnapshotBody::Quota(previous.clone()),
        100,
    )
    .unwrap();

    let merged = merge_quota_observation(Some(&previous), None, &record, 150).unwrap();
    insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        SnapshotBody::Quota(merged),
        150,
    )
    .unwrap();
    let status = load_runtime_status(&connection, 150).unwrap();
    assert_eq!(
        status.agents[0].decision,
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(300)
        }
    );
    assert_eq!(status.agents[0].observed_unix, Some(100));

    let expired_status = load_runtime_status(&connection, 401).unwrap();
    assert_eq!(
        expired_status.agents[0].decision,
        AvailabilityDecision::AvailableQuotaUnknown
    );
    assert_eq!(
        thala_daemon::discovery::rediscovery_due(&[record], &[previous], 400),
        vec![HarnessKind::Codex]
    );
}

#[test]
fn s17_2_valid_rate_limit_with_new_logged_out_or_missing_cli_is_unavailable_doctor() {
    for missing_cli in [false, true] {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let previous_discovery =
            discovery_record(HarnessKind::Codex, LoginState::LoggedIn, true, 100);
        write_discovery_snapshot(&connection, previous_discovery.clone(), 100);
        let previous_quota = quota(HarnessKind::Codex, 100, 400, Some(300));
        insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(previous_quota.clone()),
            100,
        )
        .unwrap();

        let fresh = discovery_record(
            HarnessKind::Codex,
            if missing_cli {
                LoginState::Unknown
            } else {
                LoginState::LoggedOut
            },
            !missing_cli,
            150,
        );
        let merged_discovery = merge_discovery(Some(&previous_discovery), fresh, 150);
        write_discovery_snapshot(&connection, merged_discovery.clone(), 150);
        let merged_quota =
            merge_quota_observation(Some(&previous_quota), None, &merged_discovery, 150).unwrap();
        insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(merged_quota.clone()),
            150,
        )
        .unwrap();

        assert!(!merged_quota.credential_ok);
        assert_eq!(merged_quota.cli_present, !missing_cli);
        assert_eq!(merged_quota.rate_limited_retry_after_secs, Some(300));
        let status = load_runtime_status(&connection, 150).unwrap();
        assert_eq!(
            status.agents[0].decision,
            AvailabilityDecision::UnavailableDoctor
        );
    }
}

#[test]
fn discovery_expiry_and_launch_reread_use_freshness_boundaries() {
    let record = DiscoveryRecord {
        login_failure_valid_until_unix: Some(200),
        ..discovery_record(HarnessKind::Codex, LoginState::LoggedOut, true, 100)
    };
    let quota = quota(HarnessKind::Claude, 100, 200, Some(30));
    assert!(thala_daemon::discovery::rediscovery_due(
        std::slice::from_ref(&record),
        std::slice::from_ref(&quota),
        199
    )
    .is_empty());
    assert_eq!(
        thala_daemon::discovery::rediscovery_due(
            std::slice::from_ref(&record),
            std::slice::from_ref(&quota),
            200
        ),
        vec![HarnessKind::Codex, HarnessKind::Claude]
    );
    assert!(!thala_daemon::discovery::launch_reread_required(
        Some(&quota),
        109,
        10
    ));
    assert!(thala_daemon::discovery::launch_reread_required(
        Some(&quota),
        110,
        10
    ));
    assert!(thala_daemon::discovery::launch_reread_required(
        None, 110, 10
    ));
}

fn assert_case(
    login: LoginState,
    cli_present: bool,
    weekly: Option<u8>,
    five_hour: bool,
    retry_after: Option<u64>,
    expected: AvailabilityDecision,
) {
    let record = discovery_record(HarnessKind::Codex, login, cli_present, 100);
    let mut value = SubscriptionAvailability {
        weekly_remaining_pct: weekly,
        five_hour_exhausted: five_hour,
        rate_limited_retry_after_secs: retry_after,
        ..quota(HarnessKind::Codex, 100, 200, retry_after)
    };
    value.cli_present = cli_present;
    value.credential_ok = cli_present && login != LoginState::LoggedOut;
    assert_eq!(decide_availability(&value), expected);
    let inputs = availability_inputs(
        &record,
        "codex",
        "gpt-6-luna",
        Some(&QuotaReading {
            weekly_remaining_pct: weekly,
            five_hour_exhausted: five_hour,
            rate_limited_retry_after_secs: retry_after,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
        }),
    );
    assert_eq!(decide_availability(&inputs), expected);
}

fn discovery_record(
    harness: HarnessKind,
    login: LoginState,
    cli_present: bool,
    observed_unix: u64,
) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        unavailable_reason: None,
        cli_present,
        version: Some("fixture version".into()),
        available_models: vec!["fixture-model".into()],
        login,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
        observed_unix,
        login_failure_valid_until_unix: None,
    }
}

fn model(harness: HarnessKind) -> AgentModel {
    AgentModel {
        harness: harness_name(harness).into(),
        model: "fixture-model".into(),
    }
}

fn quota(
    harness: HarnessKind,
    observed_unix: u64,
    valid_until_unix: u64,
    retry_after: Option<u64>,
) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: harness_name(harness).into(),
        agent_model: model(harness),
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: retry_after,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(observed_unix),
        valid_until_unix: Some(valid_until_unix),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

fn write_discovery_snapshot(
    connection: &rusqlite::Connection,
    discovery: DiscoveryRecord,
    now_unix: u64,
) {
    let available = discovery
        .available_models
        .iter()
        .map(|name| AgentModel {
            harness: harness_name(discovery.harness).into(),
            model: name.clone(),
        })
        .collect();
    insert_snapshot_if_changed(
        connection,
        SnapshotKind::AgentCapability,
        SnapshotBody::AgentCapability {
            available,
            discovered: vec![discovery],
        },
        now_unix,
    )
    .unwrap();
}

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Copilot => "copilot",
        HarnessKind::Pi => "pi",
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
    }
}

#[test]
fn e4_shipped_codex_and_claude_declare_materialized_skills_and_permission_flags() {
    for table in harness_tables().unwrap() {
        match table.harness {
            HarnessKind::Copilot => {
                assert_eq!(table.skill_support, SkillSupport::Unknown);
                assert!(!table.dispatch_enabled);
                assert!(!table.skill_usage_reporting);
                assert!(table.identity_pointer.is_none());
                assert_eq!(table.commands.len(), 1);
            }
            HarnessKind::Pi => {
                assert_eq!(table.skill_support, SkillSupport::Unknown);
                assert!(!table.dispatch_enabled);
                assert!(!table.skill_usage_reporting);
            }
            HarnessKind::Codex => {
                assert_eq!(table.skill_support, SkillSupport::MaterializedDirectory);
                assert!(table.skill_usage_reporting);
                assert!(table
                    .launch_argv
                    .windows(2)
                    .any(|pair| pair == ["--sandbox", "workspace-write"]));
            }
            HarnessKind::Claude => {
                assert_eq!(table.skill_support, SkillSupport::MaterializedDirectory);
                assert!(table.skill_usage_reporting);
                assert!(table
                    .launch_argv
                    .windows(2)
                    .any(|pair| pair == ["--permission-mode", "acceptEdits"]));
                assert!(table
                    .launch_argv
                    .windows(2)
                    .any(|pair| pair == ["--add-dir", "{skills}"]));
            }
            HarnessKind::Agy => {
                // dogfood #77：agy 可派工，身分取 stream-json 的 init 事件，只授予單一登入檔。
                assert!(table.dispatch_enabled);
                assert_eq!(table.identity_pointer.as_deref(), Some("/init/model"));
                assert_eq!(
                    table.credential_files,
                    vec![".gemini/antigravity-cli/antigravity-oauth-token".to_owned()]
                );
            }
        }
    }
}
