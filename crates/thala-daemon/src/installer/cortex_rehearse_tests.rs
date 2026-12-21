use super::cortex_disable_exec::{HostOpsPort, SystemHostOpsPort};
use std::os::unix::fs::PermissionsExt;

#[test]
fn import_probe_disables_bytecode_cache() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("python");
    let log = temp.path().join("arguments");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = SystemHostOpsPort::new("systemctl", temp.path(), vec![]);
    assert!(host
        .import_succeeds(script.to_str().unwrap(), "example_probe")
        .unwrap());
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args.starts_with("-I\n-B\n-c\n"), "{args}");
}

#[test]
fn disable_observation_rejects_invalid_inventory_before_host_access() {
    let temp = tempfile::tempdir().unwrap();
    let inventory = super::cortex_disable::DisableInventoryRecord {
        schema_version: 0,
        entries: vec![],
        protected_paths: vec![],
        content_checks: vec![],
        legacy_command_fragments: vec![],
        migrated_since_unix: 0,
        cortex_command_marker: "0123456789abcdef0123456789abcdef".into(),
    };
    let mut host = SystemHostOpsPort::new(temp.path().join("systemctl"), temp.path(), vec![]);
    assert!(super::cortex_disable_exec::observe_disabled(
        &inventory,
        &mut host,
        &Default::default(),
    )
    .is_err());
}
