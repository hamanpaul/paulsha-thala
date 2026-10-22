//! WP14c r12: codex sandbox differs per deployment (m4-wp14c-codex-sandbox-rulings).
#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use thala_daemon::agents::HarnessCommandTable;
use thala_domain::agent::HarnessKind;

fn render_codex_argv(table: &HarnessCommandTable) -> (Vec<String>, String) {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        table.launch_argv.clone(),
        BTreeMap::new(),
        None,
    );
    let argv = thala_daemon::agents::adapter_for(HarnessKind::Codex, false, table)
        .unwrap()
        .launch_argv(&launch, "unused-prompt.md")
        .unwrap();
    (argv, launch.job_home.clone())
}

fn sandbox_value(argv: &[String]) -> Vec<&str> {
    argv.windows(2)
        .filter(|p| p[0] == "--sandbox")
        .map(|p| p[1].as_str())
        .collect()
}

#[test]
fn c5_local_codex_argv_keeps_workspace_write_and_add_dir() {
    let tables = common::discovery::harness_tables().unwrap();
    let table = tables
        .iter()
        .find(|t| t.harness == HarnessKind::Codex)
        .unwrap();
    let (argv, home) = render_codex_argv(table);
    assert_eq!(sandbox_value(&argv), ["workspace-write"], "{argv:?}");
    assert!(argv.windows(2).any(|p| p == ["--add-dir", home.as_str()]));
    assert!(!argv.iter().any(|a| a.contains("dangerously-bypass")));
}

/// Container-only acceptance: this loads the image-owned default config that
/// `docker/generate-default-config.py` bakes into the Linux runtime image (m4-spec §3.2: runtime
/// base Ubuntu 24.04, `/opt/thala/daemon.default.json` generated at build time; §3.3 container
/// paths). Its paths are POSIX absolute paths (`/opt/rust/cargo/bin/cargo`, `/state`, ...) that
/// only the Linux daemon inside the container ever loads; on a Windows host they are not absolute
/// and the config is rejected by design. The deployment split itself comes from
/// m4-wp14c-codex-sandbox-rulings (a)/(c); the local half, which also applies to Windows hosts,
/// stays common in `c5_local_codex_argv_keeps_workspace_write_and_add_dir`.
#[cfg(target_os = "linux")]
#[test]
fn c5_container_image_default_config_codex_argv_is_danger_full_access() {
    use std::process::Command;
    use thala_daemon::config::DeploymentKind;

    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let result = Command::new("python3")
        .arg(root.join("docker/generate-default-config.py"))
        .arg(root.join("crates/thala-daemon/harness"))
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).expect("default config loads");
    assert_eq!(config.deployment, DeploymentKind::Container);
    let table = config
        .harness_tables
        .iter()
        .find(|t| t.harness == HarnessKind::Codex)
        .unwrap();
    assert!(table.launch_argv.iter().any(|a| a == "danger-full-access"));
    assert!(!table.launch_argv.iter().any(|a| a == "workspace-write"));
    let (argv, _home) = render_codex_argv(table);
    assert_eq!(sandbox_value(&argv), ["danger-full-access"], "{argv:?}");
    assert!(!argv.iter().any(|a| a.contains("workspace-write")));
    assert!(!argv.iter().any(|a| a.contains("dangerously-bypass")));
    assert_eq!(argv.last().map(String::as_str), Some("-"));
    // Other harness tables are untouched by the container override.
    let shipped = common::discovery::harness_tables().unwrap();
    for other in config
        .harness_tables
        .iter()
        .filter(|t| t.harness != HarnessKind::Codex)
    {
        let original = shipped.iter().find(|t| t.harness == other.harness).unwrap();
        assert_eq!(other.launch_argv, original.launch_argv);
    }
}
