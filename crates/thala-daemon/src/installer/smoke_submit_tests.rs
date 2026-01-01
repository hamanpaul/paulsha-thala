use super::smoke_submit::{prepare_smoke_submit, verify_smoke_submit};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

#[test]
fn smoke_file_is_stable_and_verified() {
    let dir = tempfile::tempdir().unwrap();
    let prepared = prepare_smoke_submit(dir.path(), "repo", "claim-1", true).unwrap();
    let bytes = std::fs::read(&prepared.path).unwrap();
    assert_eq!(prepared.sha256, format!("{:x}", Sha256::digest(&bytes)));
    let before = std::fs::metadata(&prepared.path).unwrap();
    assert_eq!(before.mode() & 0o7777, 0o600);
    let again = prepare_smoke_submit(dir.path(), "repo", "claim-1", true).unwrap();
    let after = std::fs::metadata(&prepared.path).unwrap();
    assert_eq!(
        (prepared.path.clone(), prepared.sha256.clone()),
        (again.path, again.sha256)
    );
    assert_eq!(
        (before.ino(), before.mtime(), before.mtime_nsec()),
        (after.ino(), after.mtime(), after.mtime_nsec())
    );
    assert_eq!(
        verify_smoke_submit(dir.path(), &prepared.sha256).unwrap(),
        prepared.path
    );
    assert!(verify_smoke_submit(dir.path(), "wrong").is_err());
    assert!(prepare_smoke_submit(dir.path(), "repo", "claim-1", false).is_err());
    assert_eq!(std::fs::read(&prepared.path).unwrap(), bytes);
}

#[test]
fn existing_file_changes_are_rejected() {
    for field in ["claim", "repo", "same_uid_opt_in"] {
        let dir = tempfile::tempdir().unwrap();
        let p = prepare_smoke_submit(dir.path(), "repo", "claim-1", true)
            .unwrap()
            .path;
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        match field {
            "claim" => v["claim"] = "claim-2".into(),
            "repo" => v["repo"] = "other".into(),
            _ => v["authorization"][field] = false.into(),
        }
        let bytes = serde_json::to_vec_pretty(&v).unwrap();
        std::fs::write(&p, &bytes).unwrap();
        assert!(prepare_smoke_submit(dir.path(), "repo", "claim-1", true).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o7777, 0o600);
    }
    let dir = tempfile::tempdir().unwrap();
    let p = prepare_smoke_submit(dir.path(), "repo", "claim-1", true)
        .unwrap()
        .path;
    let bytes = std::fs::read(&p).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(prepare_smoke_submit(dir.path(), "repo", "claim-1", true).is_err());
    assert_eq!(std::fs::read(&p).unwrap(), bytes);
    assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o7777, 0o644);
    std::fs::remove_file(&p).unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, &bytes).unwrap();
    symlink(&target, &p).unwrap();
    assert!(prepare_smoke_submit(dir.path(), "repo", "claim-1", true).is_err());
    assert!(std::fs::symlink_metadata(&p)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read(target).unwrap(), bytes);
}
