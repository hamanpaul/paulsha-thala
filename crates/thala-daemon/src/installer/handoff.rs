use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Component, Path};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::installer) struct HandoffEvidenceRecord {
    schema_version: u32,
    entries: Vec<HandoffEvidenceEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffEvidenceEntry {
    condition: String,
    evidence_path: String,
    sha256: String,
    registrant: String,
    recorded_at: String,
    artifact_sha256: Option<String>,
}

#[derive(Debug)]
pub(in crate::installer) struct EvidenceVerification {
    pub evidence_manifest_sha256: String,
}

#[derive(Debug)]
pub(in crate::installer) struct EvidenceError {
    pub condition: String,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::installer) struct HandoffMarkerRecord {
    schema_version: u32,
    written_at: String,
    installer_run_label: String,
    db_identity: String,
    thala_version: String,
    image_digest: Option<String>,
    binary_digest: Option<String>,
    evidence_manifest_sha256: String,
}

pub(in crate::installer) fn read_marker(
    state_dir: &Path,
) -> Result<Option<HandoffMarkerRecord>, String> {
    let path = state_dir.join("handoff-marker.json");
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err("marker 不可為 symlink".into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let marker: HandoffMarkerRecord = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if marker.schema_version != 1
        || (marker.image_digest.is_none() && marker.binary_digest.is_none())
    {
        return Err("marker 版本或 digest 無效".into());
    }
    Ok(Some(marker))
}

pub(in crate::installer) fn verify_evidence(
    state_dir: &Path,
    expected_artifact_sha256: &str,
) -> Result<EvidenceVerification, Vec<EvidenceError>> {
    let fail = |condition: &str, reason: String| EvidenceError {
        condition: condition.into(),
        reason,
    };
    let absolute_state = if state_dir.is_absolute() {
        state_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| vec![fail("manifest", e.to_string())])?
            .join(state_dir)
    };
    for path in absolute_state.ancestors() {
        let metadata =
            fs::symlink_metadata(path).map_err(|e| vec![fail("manifest", e.to_string())])?;
        if metadata.file_type().is_symlink() {
            return Err(vec![fail("manifest", "state 路徑經過 symlink".into())]);
        }
    }
    let manifest = state_dir.join("handoff-evidence.json");
    let metadata =
        fs::symlink_metadata(&manifest).map_err(|e| vec![fail("manifest", e.to_string())])?;
    if metadata.file_type().is_symlink() {
        return Err(vec![fail("manifest", "證據清單不可為 symlink".into())]);
    }
    let bytes = fs::read(manifest).map_err(|e| vec![fail("manifest", e.to_string())])?;
    let record: HandoffEvidenceRecord =
        serde_json::from_slice(&bytes).map_err(|e| vec![fail("manifest", e.to_string())])?;
    let mut errors = Vec::new();
    if record.schema_version != 1 {
        errors.push(fail("manifest", "schema 版本無效".into()));
    }
    for condition in ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"] {
        if !record
            .entries
            .iter()
            .any(|entry| entry.condition == condition)
        {
            errors.push(fail(condition, "缺少證據".into()));
        }
    }
    for entry in &record.entries {
        let mut path = state_dir.to_path_buf();
        let mut invalid = false;
        for component in Path::new(&entry.evidence_path).components() {
            match component {
                Component::Normal(part) => {
                    path.push(part);
                    match fs::symlink_metadata(&path) {
                        Ok(metadata) if metadata.file_type().is_symlink() => {
                            invalid = true;
                            break;
                        }
                        Ok(_) => (),
                        Err(_) => {
                            invalid = true;
                            break;
                        }
                    }
                }
                _ => {
                    invalid = true;
                    break;
                }
            }
        }
        if entry.evidence_path.is_empty() {
            invalid = true;
        }
        if invalid {
            errors.push(fail(&entry.condition, "證據路徑無效或不存在".into()));
        } else {
            match fs::read(&path) {
                Ok(data) if format!("{:x}", Sha256::digest(&data)) == entry.sha256 => (),
                Ok(_) => errors.push(fail(&entry.condition, "證據 digest 不符".into())),
                Err(e) => errors.push(fail(&entry.condition, e.to_string())),
            }
        }
        if entry.condition == "X13"
            && entry.artifact_sha256.as_deref() != Some(expected_artifact_sha256)
        {
            errors.push(fail("X13", "產物 digest 不符或缺少".into()));
        }
        let _ = (&entry.registrant, &entry.recorded_at);
    }
    if errors.is_empty() {
        Ok(EvidenceVerification {
            evidence_manifest_sha256: format!("{:x}", Sha256::digest(&bytes)),
        })
    } else {
        Err(errors)
    }
}
