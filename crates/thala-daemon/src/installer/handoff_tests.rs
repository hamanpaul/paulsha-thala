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
