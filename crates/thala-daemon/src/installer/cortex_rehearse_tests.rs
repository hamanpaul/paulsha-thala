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
fn import_probe_failure_keeps_isolation_flags() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("python");
    let log = temp.path().join("arguments");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = SystemHostOpsPort::new("systemctl", temp.path(), vec![]);
    assert!(!host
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

#[test]
fn removal_observation_reads_identity_without_changing_file() {
    use super::cortex_removal::{RemovalActionRecord, RemovalStepRecord};
    use super::cortex_removal_exec::{observe_removal, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("item");
    std::fs::write(&path, b"example").unwrap();
    let entry = serde_json::from_value(serde_json::json!({
        "path": path.to_str().unwrap(), "kind": "file"
    }))
    .unwrap();
    let step = RemovalStepRecord {
        id: "item".into(),
        path: path.clone(),
        anchor: temp.path().to_path_buf(),
        entry,
        action: RemovalActionRecord::Remove,
    };
    let before = std::fs::metadata(&path).unwrap();
    let root = super::rooted::Root::open(temp.path()).unwrap();
    let facts = root.observe("item", true).unwrap();
    let observation = observe_removal(
        &step,
        facts,
        &GitTrackedFilesPort,
        temp.path().to_str().unwrap(),
    )
    .unwrap();
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(observation.inode, Some(before.ino()));
    assert_eq!(
        (before.ino(), before.len(), before.mtime()),
        (after.ino(), after.len(), after.mtime())
    );
}

#[test]
fn removal_observation_reports_replaced_file_identity() {
    use super::cortex_removal::{
        judge_removal, RemovalActionRecord, RemovalIdentityRecord, RemovalJudgmentRecord,
        RemovalStepRecord,
    };
    use super::cortex_removal_exec::{observe_removal, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("item");
    std::fs::write(&path, b"first").unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let expected = RemovalIdentityRecord {
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    let entry = serde_json::from_value(serde_json::json!({
        "path": path.to_str().unwrap(), "kind": "file"
    }))
    .unwrap();
    let step = RemovalStepRecord {
        id: "item".into(),
        path: path.clone(),
        anchor: temp.path().to_path_buf(),
        entry,
        action: RemovalActionRecord::Remove,
    };
    let replacement = temp.path().join("replacement");
    std::fs::write(&replacement, b"second").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    let root = super::rooted::Root::open(temp.path()).unwrap();
    let facts = root.observe("item", true).unwrap();
    let home = temp.path().to_str().unwrap();
    let observation = observe_removal(&step, facts, &GitTrackedFilesPort, home).unwrap();
    assert!(matches!(
        judge_removal(
            &step.entry,
            Some(&expected),
            &observation,
            false,
            false,
            false,
            home
        )
        .unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    assert_eq!(std::fs::read(path).unwrap(), b"second");
}
