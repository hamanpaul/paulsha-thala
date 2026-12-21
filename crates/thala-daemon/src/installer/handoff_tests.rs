use super::handoff::{read_marker, verify_evidence};
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn evidence_and_marker_contract() {
    let dir = tempfile::tempdir().unwrap();
    let digest = format!("{:x}", Sha256::digest(b"evidence"));
    fs::write(dir.path().join("evidence"), b"evidence").unwrap();
    let entries: Vec<_> = ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"]
        .iter().map(|condition| serde_json::json!({"condition":condition,"evidence_path":"evidence","sha256":digest,"registrant":"agent","recorded_at":"2026-01-01T00:00:00Z","artifact_sha256":"artifact"})).collect();
    let bytes =
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap();
    fs::write(dir.path().join("handoff-evidence.json"), &bytes).unwrap();
    assert_eq!(
        verify_evidence(dir.path(), "artifact")
            .unwrap()
            .evidence_manifest_sha256,
        format!("{:x}", Sha256::digest(&bytes))
    );
    assert!(verify_evidence(dir.path(), "wrong")
        .unwrap_err()
        .iter()
        .any(|e| e.condition == "X13"));
    assert!(read_marker(dir.path()).unwrap().is_none());
    fs::write(dir.path().join("handoff-marker.json"), b"broken").unwrap();
    assert!(read_marker(dir.path()).is_err());
}

#[test]
fn evidence_reports_all_invalid_entries() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("ok"), b"ok").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("file"), b"ok").unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let digest = format!("{:x}", Sha256::digest(b"ok"));
    let entries = [
        ("X2", "missing", digest.as_str(), None::<&str>),
        ("X4", "/absolute", digest.as_str(), None),
        ("X5", "ok/../ok", digest.as_str(), None),
        ("X6", "link/file", digest.as_str(), None),
        ("X7", "ok", "wrong", None),
        ("X12", "ok", digest.as_str(), None),
        ("X13", "ok", digest.as_str(), None),
    ].into_iter().map(|(condition, path, hash, artifact)| serde_json::json!({"condition":condition,"evidence_path":path,"sha256":hash,"registrant":"agent","recorded_at":"time","artifact_sha256":artifact})).collect::<Vec<_>>();
    fs::write(
        dir.path().join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap(),
    )
    .unwrap();
    let errors = verify_evidence(dir.path(), "expected").unwrap_err();
    for condition in ["MVP", "X2", "X4", "X5", "X6", "X7", "X13"] {
        assert!(
            errors
                .iter()
                .any(|error| error.condition == condition && !error.reason.is_empty()),
            "{condition}: {errors:?}"
        );
    }
    assert!(!errors.iter().any(|error| error.condition == "X12"));
}

#[test]
fn marker_validates_schema_and_digest_presence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("handoff-marker.json");
    let mut marker = serde_json::json!({"schema_version":1,"written_at":"2026-01-01T00:00:00Z","installer_run_label":"run","db_identity":"db","thala_version":"1","image_digest":null,"binary_digest":"digest","evidence_manifest_sha256":"digest"});
    fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
    assert!(read_marker(dir.path()).unwrap().is_some());
    marker["binary_digest"] = serde_json::Value::Null;
    fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
    assert!(read_marker(dir.path()).is_err());
    marker["unexpected"] = true.into();
    assert!(serde_json::from_value::<super::handoff::HandoffMarkerRecord>(marker).is_err());
}
