#![cfg(all(unix, feature = "test-support"))]
mod common;

use std::collections::BTreeMap;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

use thala_domain::agent::{DiscoverySignalKind, HarnessCommandKind, HarnessKind};
use thala_domain::resource::{QuotaSourceKind, QuotaWindowKind};

const LOGIN_FILE: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
const USAGE: &str = include_str!("fixtures/agy-usage.json");

struct Scenario {
    runtime: common::TestRuntime,
    table: thala_daemon::agents::HarnessCommandTable,
    tools: BTreeMap<String, String>,
    api_profiles: Vec<thala_domain::agent::ApiProfileRecord>,
}

fn scenario(declared: bool, login: bool, usage: &str, exit: i32, sleep: bool) -> Scenario {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let mut table = thala_daemon::agents::load_harness_command_table(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/agy.json"
    ))
    .unwrap();
    if declared {
        table.commands.insert(
            HarnessCommandKind::FreeQuota,
            vec![thala_daemon::agents::agy::AGY_USAGE_COMMAND.into()],
        );
    }
    let home = Path::new(&runtime.paths.credential_source_home);
    if login {
        fs::create_dir_all(home.join(LOGIN_FILE).parent().unwrap()).unwrap();
        fs::write(home.join(LOGIN_FILE), "synthetic-login").unwrap();
    }
    let root = runtime.root.path();
    fs::write(root.join("usage.json"), usage).unwrap();
    let body = if sleep {
        "exec sleep 30".to_owned()
    } else {
        format!("cat '{}'\nexit {exit}", root.join("usage.json").display())
    };
    let script = root.join("agy-fake");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nprintf '%s\\n' \"$HOME\" >> '{homes}'\n\
             if [ -f \"$HOME/{LOGIN_FILE}\" ]; then echo login >> '{logins}'; fi\n\
             if [ \"$1\" = --version ]; then echo 'agy 1.0'; exit 0; fi\n{body}\n",
            log = root.join("argv").display(),
            homes = root.join("homes").display(),
            logins = root.join("logins").display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let mut runtime = runtime;
    runtime
        .harness_executables
        .insert(HarnessKind::Agy, script.to_string_lossy().into_owned());
    Scenario {
        table,
        tools: config.toolchain_executables.clone(),
        api_profiles: config.api_profiles.clone(),
        runtime,
    }
}

fn run(s: &Scenario, job_tmp_root: &str) -> thala_domain::agent::DiscoveryRecord {
    let tmp = Path::new(&s.runtime.paths.state_dir).join(job_tmp_root);
    fs::create_dir_all(&tmp).unwrap();
    thala_daemon::discovery::try_queue_discovery(
        vec![s.table.clone()],
        s.runtime.harness_executables.clone(),
        BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
        s.runtime.paths.credential_source_home.clone(),
        s.api_profiles.clone(),
        tmp.to_string_lossy().into_owned(),
        s.tools.clone(),
        1,
    )
    .unwrap()
    .recv_timeout(Duration::from_secs(60))
    .unwrap()
}

fn calls(s: &Scenario) -> Vec<String> {
    fs::read_to_string(s.runtime.root.path().join("argv"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn free_quota_agy_query_reads_usage_and_caches_observation() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let s = scenario(true, true, USAGE, 0, false);
    let first = run(&s, "first");
    assert_eq!(calls(&s), ["--version", "-p /usage --output-format json"]);
    let homes = fs::read_to_string(s.runtime.root.path().join("homes")).unwrap();
    let home = homes.lines().next().unwrap();
    assert_ne!(home, s.runtime.paths.credential_source_home);
    assert!(homes.lines().all(|line| line == home));
    assert_eq!(
        fs::read_to_string(s.runtime.root.path().join("logins"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(!Path::new(home).exists());
    assert!(first.quota_readable);
    assert!(first.signals.contains(&DiscoverySignalKind::FreeQuota));
    let groups = thala_daemon::discovery::free_quota_windows(&first);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].0, s.table.models);
    let windows = &groups[0].1;
    assert_eq!(windows[0].window, QuotaWindowKind::Weekly);
    assert_eq!(windows[0].used_pct, Some(14));
    assert_eq!(windows[0].resets_at_unix, Some(1798193277));
    assert_eq!(windows[1].window, QuotaWindowKind::FiveHour);
    assert_eq!(
        (windows[1].used_pct, windows[1].resets_at_unix),
        (Some(0), None)
    );
    assert!(windows
        .iter()
        .all(|w| w.source == QuotaSourceKind::FreeCommand));
    let serialized = serde_json::to_string(&first).unwrap();
    assert!(!serialized.contains("synthetic-login"));
    assert!(!serialized.contains("remaining_fraction"));

    let second = run(&s, "first");
    assert_eq!(calls(&s).len(), 3);
    assert_eq!(calls(&s)[2], "--version");
    assert_eq!(thala_daemon::discovery::free_quota_windows(&second), groups);
}

#[test]
fn free_quota_agy_skips_query_without_declaration_or_login() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    for (declared, login) in [(false, true), (true, false)] {
        let s = scenario(declared, login, USAGE, 0, false);
        let record = run(&s, "skip");
        assert_eq!(calls(&s), ["--version"], "{declared} {login}");
        assert!(!record.quota_readable);
        assert!(thala_daemon::discovery::free_quota_windows(&record).is_empty());
    }
}

#[test]
fn free_quota_agy_failures_are_unknown_and_queried_once() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    for (name, usage, exit, sleep) in [
        ("exit1", USAGE, 1, false),
        ("html", "<html></html>", 0, false),
        ("object", "{}", 0, false),
        ("timeout", USAGE, 0, true),
    ] {
        let s = scenario(true, true, usage, exit, sleep);
        let first = run(&s, "failure");
        let second = run(&s, "failure");
        let usage_calls = calls(&s)
            .iter()
            .filter(|line| line.starts_with("-p"))
            .count();
        assert_eq!(usage_calls, 1, "{name}");
        for record in [&first, &second] {
            assert!(!record.quota_readable, "{name}");
            assert!(thala_daemon::discovery::free_quota_windows(record).is_empty());
            assert!(record.cli_present, "{name}");
            assert_eq!(record.version.as_deref(), Some("agy 1.0"), "{name}");
            assert_eq!(record.available_models, s.table.models, "{name}");
            assert!(
                thala_daemon::discovery::command_diagnostics(record).is_none(),
                "{name}"
            );
        }
    }
}

#[test]
fn free_quota_agy_query_passes_the_shipped_wrapper() {
    let _lock = common::discovery::DISCOVERY_TEST_LOCK.lock().unwrap();
    let mut s = scenario(true, true, USAGE, 0, false);
    let root = s.runtime.root.path().to_path_buf();
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::rename(root.join("agy-fake"), bin.join("agy-real")).unwrap();
    fs::write(
        bin.join("agy"),
        include_str!("../../../docker/harness/agy-wrapper.sh"),
    )
    .unwrap();
    fs::set_permissions(bin.join("agy"), fs::Permissions::from_mode(0o755)).unwrap();
    s.runtime.harness_executables.insert(
        HarnessKind::Agy,
        bin.join("agy").to_string_lossy().into_owned(),
    );
    let record = run(&s, "first");
    assert_eq!(calls(&s), ["--version", "-p /usage --output-format json"]);
    assert!(record.quota_readable);
    let groups = thala_daemon::discovery::free_quota_windows(&record);
    assert_eq!(groups[0].0, s.table.models);
    let bad: [&[&str]; 5] = [
        &["-p", "/usage"],
        &["-p", "/model", "--output-format", "json"],
        &["-p", "/usage", "--output-format", "stream-json"],
        &["--output-format", "json", "-p", "/usage"],
        &["-p", "/usage", "--output-format", "json", "extra"],
    ];
    for args in bad {
        let status = std::process::Command::new(bin.join("agy"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(78), "{args:?}");
        assert_eq!(calls(&s).len(), 2, "{args:?}");
    }
}
