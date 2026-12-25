#![cfg(all(unix, feature = "test-support"))]
mod common;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use thala_domain::agent::{DiscoverySignalKind, HarnessCommandKind};

#[test]
fn free_quota_query_uses_stdin_and_caches_observation() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let mut table = thala_daemon::agents::load_harness_command_table(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/copilot.json"
    ))
    .unwrap();
    table.commands.insert(
        HarnessCommandKind::FreeQuota,
        vec![thala_daemon::agents::copilot::COPILOT_QUOTA_URL.into()],
    );
    let home = Path::new(&runtime.paths.credential_source_home);
    fs::create_dir_all(home.join("copilot")).unwrap();
    fs::write(home.join("copilot/token"), "synthetic-token\n").unwrap();
    let root = runtime.root.path();
    let script = root.join("curl-fake");
    let fixture = root.join("response.json");
    fs::write(&fixture, include_bytes!("fixtures/copilot-quota-user.json")).unwrap();
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'
cat > '{}'
env > '{}'
cat '{}'
",
            root.join("argv").display(),
            root.join("stdin").display(),
            root.join("env").display(),
            fixture.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let mut tools = config.toolchain_executables.clone();
    tools.insert("curl".into(), script.to_string_lossy().into_owned());
    let env = common::discovery::fake_discovery_environment(
        &runtime,
        &serde_json::json!({"copilot_version":"copilot 1.0"}),
    )
    .unwrap();
    let run = || {
        thala_daemon::discovery::try_queue_discovery(
            vec![table.clone()],
            runtime.harness_executables.clone(),
            env.clone(),
            runtime.paths.credential_source_home.clone(),
            config.api_profiles.clone(),
            runtime.paths.state_dir.clone(),
            tools.clone(),
            1,
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
    };
    let first = run();
    let invocations = common::discovery::argv_log(&runtime).unwrap();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0]["harness"], "copilot");
    assert_eq!(invocations[0]["argv"], serde_json::json!(["--version"]));
    assert!(first.quota_readable);
    assert!(first.signals.contains(&DiscoverySignalKind::FreeQuota));
    let windows = thala_daemon::discovery::free_quota_windows(&first);
    assert_eq!(windows[0].1[0].used_pct, Some(100));
    let argv = fs::read_to_string(root.join("argv")).unwrap();
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        vec![
            "-q",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "8",
            "--max-filesize",
            "1048576",
            "--config",
            "-"
        ]
    );
    assert!(!argv.contains("synthetic-token"));
    assert!(!fs::read_to_string(root.join("env"))
        .unwrap()
        .contains("synthetic-token"));
    assert!(fs::read_to_string(root.join("stdin"))
        .unwrap()
        .contains(thala_daemon::agents::copilot::COPILOT_QUOTA_URL));
    assert!(!serde_json::to_string(&first)
        .unwrap()
        .contains("synthetic-login"));
    assert!(fs::read_to_string(root.join("stdin"))
        .unwrap()
        .contains("Authorization: token synthetic-token"));
    assert!(!serde_json::to_string(&first)
        .unwrap()
        .contains("synthetic-token"));
    fs::write(&script, "#!/bin/sh\nexit 22\n").unwrap();
    let second = run();
    assert_eq!(
        thala_daemon::discovery::free_quota_windows(&second),
        windows
    );
}

#[test]
fn free_quota_failures_and_invalid_credentials_are_unknown_and_cached() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    for (name, token, declared, scenario, response, exit, expected_calls) in [
        ("undeclared", Some("token"), false, false, "{}", 0, 0),
        ("disabled", Some("token"), true, true, "{}", 0, 0),
        ("missing", None, true, false, "{}", 0, 0),
        ("empty", Some(""), true, false, "{}", 0, 0),
        ("quote", Some("bad\"token"), true, false, "{}", 0, 0),
        ("newline", Some("bad\ntoken"), true, false, "{}", 0, 0),
        ("exit22", Some("token"), true, false, "{}", 22, 1),
        (
            "exit28",
            Some("token"),
            true,
            false,
            include_str!("fixtures/copilot-quota-user.json"),
            28,
            1,
        ),
        ("html", Some("token"), true, false, "<html></html>", 0, 1),
        ("object", Some("token"), true, false, "{}", 0, 1),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let mut table = thala_daemon::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/copilot.json"
        ))
        .unwrap();
        if declared {
            table.commands.insert(
                HarnessCommandKind::FreeQuota,
                vec![thala_daemon::agents::copilot::COPILOT_QUOTA_URL.into()],
            );
        }
        let home = Path::new(&runtime.paths.credential_source_home);
        fs::create_dir_all(home.join("copilot")).unwrap();
        if let Some(token) = token {
            fs::write(home.join("copilot/token"), token).unwrap();
        }
        let root = runtime.root.path();
        let script = root.join("curl-fake");
        fs::write(root.join("response"), response).unwrap();
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho call >> '{}'\ncat '{}'\nexit {}\n",
                root.join("calls").display(),
                root.join("response").display(),
                exit
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let mut tools = config.toolchain_executables.clone();
        tools.insert("curl".into(), script.to_string_lossy().into_owned());
        let scenario = if scenario {
            serde_json::json!({"copilot_version":"copilot is disabled by the owner for this month (blocked: non-interactive)", "copilot_version_exit_code":77, "exit_code":77})
        } else {
            serde_json::json!({"copilot_version":"copilot 1.0"})
        };
        let env = common::discovery::fake_discovery_environment(&runtime, &scenario).unwrap();
        let run = || {
            thala_daemon::discovery::try_queue_discovery(
                vec![table.clone()],
                runtime.harness_executables.clone(),
                env.clone(),
                runtime.paths.credential_source_home.clone(),
                config.api_profiles.clone(),
                runtime.paths.state_dir.clone(),
                tools.clone(),
                1,
            )
            .unwrap()
            .recv_timeout(Duration::from_secs(30))
            .unwrap()
        };
        let first = run();
        let second = run();
        assert!(
            thala_daemon::discovery::free_quota_windows(&first).is_empty(),
            "{name}"
        );
        assert!(
            thala_daemon::discovery::free_quota_windows(&second).is_empty(),
            "{name}"
        );
        assert!(first.cli_present, "{name}");
        if !scenario.as_object().unwrap().contains_key("exit_code") {
            assert_eq!(first.available_models, table.models, "{name}");
            assert!(
                thala_daemon::discovery::command_diagnostics(&first).is_none(),
                "{name}"
            );
        }
        let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
        assert_eq!(calls.lines().count(), expected_calls, "{name}");
    }
}
