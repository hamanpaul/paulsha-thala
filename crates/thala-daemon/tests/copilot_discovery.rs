#![cfg(feature = "test-support")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::json;
use thala_daemon::agents::load_harness_command_table;
use thala_domain::agent::{DiscoverySignalKind, HarnessKind, LoginState, UnavailableReasonKind};

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

#[test]
fn s11_12_copilot_discovery_executes_only_declared_version_command_with_fake_executable() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/copilot.json"))
            .unwrap();
    let mut environment = common::discovery::fake_discovery_environment(
        &runtime,
        &json!({
            "copilot_version": "copilot fake 1.0.59",
            "codex_version": "codex fake 0.1.0",
        }),
    )
    .unwrap();
    // Exercise identification by the copied executable name, without the runner's env override.
    environment.remove("THALA_FAKE_AS");
    let receiver = thala_daemon::discovery::try_queue_discovery(
        vec![table],
        runtime.harness_executables.clone(),
        environment,
        runtime.paths.credential_source_home.clone(),
        config.api_profiles,
        runtime.paths.state_dir.clone(),
        config.toolchain_executables,
        1,
    )
    .unwrap();
    let record = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(record.harness, HarnessKind::Copilot);
    assert!(record.cli_present);
    assert_eq!(record.version.as_deref(), Some("copilot fake 1.0.59"));
    assert_eq!(record.login, LoginState::Unknown);
    assert!(!record.quota_readable);
    assert_eq!(
        record.signals,
        BTreeSet::from([DiscoverySignalKind::CliVersion])
    );

    let invocations = common::discovery::argv_log(&runtime).unwrap();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0]["harness"], "copilot");
    assert_eq!(invocations[0]["argv"], json!(["--version"]));
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);
}

#[test]
fn s11_12_copilot_owner_disabled_is_unavailable_not_failure() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/copilot.json"))
            .unwrap();
    let mut environment = common::discovery::fake_discovery_environment(
        &runtime,
        &json!({
            "copilot_version": "copilot is disabled by the owner for this month (blocked: non-interactive)",
            "copilot_version_exit_code": 77,
            "exit_code": 77,
        }),
    )
    .unwrap();
    environment.remove("THALA_FAKE_AS");
    let receiver = thala_daemon::discovery::try_queue_discovery(
        vec![table.clone()],
        runtime.harness_executables.clone(),
        environment,
        runtime.paths.credential_source_home.clone(),
        config.api_profiles,
        runtime.paths.state_dir.clone(),
        config.toolchain_executables,
        1,
    )
    .unwrap();
    let record = receiver.recv_timeout(Duration::from_secs(30)).unwrap();

    assert_eq!(record.harness, HarnessKind::Copilot);
    assert!(record.cli_present);
    assert_eq!(
        record.unavailable_reason,
        Some(UnavailableReasonKind::OwnerDisabled)
    );
    assert!(
        record.available_models.is_empty(),
        "owner_disabled must not produce available models, got: {:?}",
        record.available_models
    );
    assert_eq!(record.version, None);
    assert_eq!(record.login, LoginState::Unknown);
    assert!(!record.quota_readable);
    assert_eq!(
        record.signals,
        BTreeSet::from([DiscoverySignalKind::CliVersion]),
        "must not record signals other than CliVersion"
    );

    let diagnostics = thala_daemon::discovery::command_diagnostics(&record);
    assert_eq!(
        diagnostics, None,
        "owner_disabled must not be recorded as a command failure diagnostic"
    );

    let invocations = common::discovery::argv_log(&runtime).unwrap();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0]["harness"], "copilot");
    assert_eq!(invocations[0]["argv"], json!(["--version"]));
    assert_eq!(common::discovery::paid_call_count(&runtime).unwrap(), 0);

    assert!(
        !thala_daemon::discovery::agent_model_eligible(&table, &record, false, false),
        "owner_disabled harness must not be eligible for job dispatch"
    );
    assert!(
        !thala_daemon::discovery::agent_model_eligible(&table, &record, false, true),
        "owner_disabled harness must not be eligible even for gate jobs"
    );

    // 驗證該 harness 不出現在可選 model／fallback 中
    let claude_model = thala_domain::authorization::AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    let copilot_model = thala_domain::authorization::AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    let claude_discovery = thala_domain::agent::DiscoveryRecord {
        harness: HarnessKind::Claude,
        unavailable_reason: None,
        cli_present: true,
        version: Some("claude 1.0".into()),
        available_models: vec![claude_model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: true,
        skill_support: thala_domain::agent::SkillSupport::MaterializedDirectory,
        signals: BTreeSet::from([
            DiscoverySignalKind::CliVersion,
            DiscoverySignalKind::LoginStatus,
        ]),
        observed_unix: record.observed_unix,
        login_failure_valid_until_unix: None,
    };
    let exhausted_claude_quota = thala_domain::resource::SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: claude_model.clone(),
        weekly_remaining_pct: Some(0),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(record.observed_unix + 3600),
        five_hour_reset_unix: None,
        observed_unix: Some(record.observed_unix),
        valid_until_unix: Some(record.observed_unix + 3600),
        weekly_observed_unix: Some(record.observed_unix),
        five_hour_observed_unix: None,
    };

    let connection = thala_store::connection::open_in_memory().unwrap();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = vec![claude_model.clone(), copilot_model.clone()];
    facts.resources.subscriptions = vec![exhausted_claude_quota.clone()];
    facts.budgets.push(
        thala_domain::budget::Budget::new(
            thala_domain::ids::BudgetId::from("budget-owner-disabled"),
            thala_domain::budget::BudgetScope::Claim,
            thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            thala_domain::budget::Units(10),
        )
        .unwrap(),
    );
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();

    let discovered = vec![claude_discovery.clone(), record.clone()];
    let available: Vec<thala_domain::authorization::AgentModel> = discovered
        .iter()
        .filter(|d| d.cli_present && d.login != LoginState::LoggedOut)
        .flat_map(|d| {
            d.available_models
                .iter()
                .map(|m| thala_domain::authorization::AgentModel {
                    harness: harness_name(d.harness).to_owned(),
                    model: m.clone(),
                })
        })
        .collect();
    assert!(
        !available.contains(&copilot_model),
        "owner_disabled copilot must not appear in selectable available models"
    );
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available,
            discovered,
        },
        Some(&exhausted_claude_quota),
        record.observed_unix,
    )
    .unwrap();

    let loaded_facts = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &facts.claim.id,
        "runtime-1",
        record.observed_unix,
    )
    .unwrap();
    assert!(
        !loaded_facts
            .resources
            .subscriptions
            .iter()
            .any(|sub| sub.agent_model == copilot_model),
        "owner_disabled copilot must not produce SubscriptionAvailability fallback entry"
    );
    let git = thala_testkit::builders::facts_git_for_test(&loaded_facts);
    let thala_domain::next_step::Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(
            &loaded_facts,
            &git,
            &thala_domain::ports::DeterministicFallback,
        )
    else {
        panic!("expected Continue derivation");
    };
    assert!(
        !step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::ReadyJob(ready) if ready.agent_model == copilot_model
        )),
        "owner_disabled copilot must not be chosen as fallback model: {:?}",
        step.actions()
    );

    // 反例 1：若 copilot 未停用（有 available_models），主模型耗盡時會進入 fallback 選中 copilot
    let enabled_copilot = thala_domain::agent::DiscoveryRecord {
        unavailable_reason: None,
        available_models: vec![copilot_model.model.clone()],
        version: Some("copilot 1.0.59".into()),
        ..record.clone()
    };
    let enabled_discovered = vec![claude_discovery, enabled_copilot];
    let enabled_available: Vec<thala_domain::authorization::AgentModel> = enabled_discovered
        .iter()
        .filter(|d| d.cli_present && d.login != LoginState::LoggedOut)
        .flat_map(|d| {
            d.available_models
                .iter()
                .map(|m| thala_domain::authorization::AgentModel {
                    harness: harness_name(d.harness).to_owned(),
                    model: m.clone(),
                })
        })
        .collect();
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: enabled_available,
            discovered: enabled_discovered,
        },
        None,
        record.observed_unix + 1,
    )
    .unwrap();
    let counterexample_facts = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &facts.claim.id,
        "runtime-1",
        record.observed_unix + 1,
    )
    .unwrap();
    let counterexample_git = thala_testkit::builders::facts_git_for_test(&counterexample_facts);
    let thala_domain::next_step::Derivation::Continue(counterexample_step) =
        thala_domain::next_step::derive_next_step(
            &counterexample_facts,
            &counterexample_git,
            &thala_domain::ports::DeterministicFallback,
        )
    else {
        panic!("expected Continue derivation for counterexample");
    };
    assert!(
        counterexample_step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::ReadyJob(ready) if ready.agent_model == copilot_model
        )),
        "counterexample: enabled copilot should be selected as fallback: {:?}",
        counterexample_step.actions()
    );

    // 反例 2：若 --version 為非 owner_disabled 的一般失敗，會留下失敗診斷且 unavailable_reason 為 None
    let mut failure_env = common::discovery::fake_discovery_environment(
        &runtime,
        &json!({
            "copilot_version": "unexpected error",
            "copilot_version_exit_code": 1,
            "stderr": "unexpected error",
            "exit_code": 1,
        }),
    )
    .unwrap();
    failure_env.remove("THALA_FAKE_AS");
    let failure_rx = thala_daemon::discovery::try_queue_discovery(
        vec![table],
        runtime.harness_executables.clone(),
        failure_env,
        runtime.paths.credential_source_home.clone(),
        Vec::new(),
        runtime.paths.state_dir.clone(),
        BTreeMap::new(),
        2,
    )
    .unwrap();
    let failure_record = failure_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(failure_record.unavailable_reason, None);
    assert!(
        thala_daemon::discovery::command_diagnostics(&failure_record).is_some(),
        "counterexample: generic non-zero version exit must record command diagnostics"
    );
}

#[test]
fn s11_12_copilot_owner_disabled_blocks_eligibility_with_dispatch_enabled() {
    // 出貨表 copilot.json 目前 dispatch_enabled=false，上方 eligible 斷言會先被 dispatch 閘擋下，
    // 無法證明 OwnerDisabled 分支本身有效；此處啟用 dispatch 並給定 identity_pointer，隔離 OwnerDisabled 條件。
    let mut table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/copilot.json"))
            .unwrap();
    table.dispatch_enabled = true;
    table.identity_pointer = Some("assistant.message:/data/model".to_owned());

    let disabled = thala_domain::agent::DiscoveryRecord {
        harness: HarnessKind::Copilot,
        unavailable_reason: Some(UnavailableReasonKind::OwnerDisabled),
        cli_present: true,
        version: None,
        available_models: Vec::new(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: table.skill_support,
        signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
        observed_unix: 1_000,
        login_failure_valid_until_unix: None,
    };
    let enabled = thala_domain::agent::DiscoveryRecord {
        unavailable_reason: None,
        available_models: table.models.clone(),
        version: Some("copilot 1.0.59".to_owned()),
        ..disabled.clone()
    };

    assert!(
        !thala_daemon::discovery::agent_model_eligible(&table, &disabled, false, false),
        "owner_disabled copilot with dispatch enabled must not be eligible for normal jobs"
    );
    assert!(
        !thala_daemon::discovery::agent_model_eligible(&table, &disabled, false, true),
        "owner_disabled copilot with dispatch enabled must not be eligible for gate jobs"
    );
    assert!(
        thala_daemon::discovery::agent_model_eligible(&table, &enabled, false, false),
        "counterexample: enabled copilot with dispatch enabled must be eligible for normal jobs"
    );
    assert!(
        thala_daemon::discovery::agent_model_eligible(&table, &enabled, false, true),
        "counterexample: enabled copilot with dispatch enabled must be eligible for gate jobs"
    );
}

#[test]
fn discovery_records_each_actual_copilot_version() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    for version in ["copilot fixture 3.4.5", "copilot fixture 9.8.7"] {
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let table = load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/copilot.json"
        ))
        .unwrap();
        let mut environment = common::discovery::fake_discovery_environment(
            &runtime,
            &json!({"copilot_version": version}),
        )
        .unwrap();
        environment.remove("THALA_FAKE_AS");
        let receiver = thala_daemon::discovery::try_queue_discovery(
            vec![table],
            runtime.harness_executables.clone(),
            environment,
            runtime.paths.credential_source_home.clone(),
            config.api_profiles,
            runtime.paths.state_dir.clone(),
            config.toolchain_executables,
            1,
        )
        .unwrap();
        let record = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(record.version.as_deref(), Some(version));
    }
}

#[test]
fn copilot_login_required_markers_distinguish_owner_disabled() {
    use std::fs;
    use thala_daemon::agents::adapter_for;
    use thala_domain::agent::{classify_failure, HarnessFailureFacts};
    use thala_domain::job::{FailureClass, Recovery};
    let table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/copilot.json"))
            .unwrap();
    let root = tempfile::tempdir().unwrap();
    for message in [
        "copilot is disabled by the owner for this month (blocked: non-interactive)",
        "disabled by the owner",
        "blocked: non-interactive",
        "not authenticated",
    ] {
        for stdout in [false, true] {
            let out = root.path().join("out");
            let err = root.path().join("err");
            let payload = root.path().join("payload");
            fs::write(&out, if stdout { message } else { "" }).unwrap();
            fs::write(&err, if stdout { "" } else { message }).unwrap();
            fs::write(&payload, "{}").unwrap();
            let result = adapter_for(HarnessKind::Copilot, false, &table)
                .unwrap()
                .collect(
                    out.to_str().unwrap(),
                    err.to_str().unwrap(),
                    payload.to_str().unwrap(),
                );
            let class = classify_failure(&HarnessFailureFacts {
                exit_code: Some(77),
                timed_out: false,
                killed_without_terminal: false,
                markers: result.failure_markers,
            })
            .unwrap();
            assert_eq!(
                class,
                if message == "not authenticated" {
                    FailureClass::Auth
                } else {
                    FailureClass::ExecutorConfig
                }
            );
            assert_eq!(class.recovery(), Recovery::Blocked);
        }
    }
}
