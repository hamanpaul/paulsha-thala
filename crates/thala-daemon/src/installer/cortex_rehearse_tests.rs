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
