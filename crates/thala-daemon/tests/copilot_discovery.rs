#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::json;
use thala_daemon::agents::load_harness_command_table;
use thala_domain::agent::{DiscoverySignalKind, HarnessKind, LoginState};

#[test]
fn s11_12_copilot_discovery_executes_only_declared_version_command_with_fake_executable() {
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
