use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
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

fn open_regular_file(path: &Path) -> io::Result<fs::File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "不是一般檔案"));
    }
    Ok(file)
}

fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = open_regular_file(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_utc_timestamp(value: &str) -> bool {
    let Some(core) = value
        .strip_suffix('Z')
        .or_else(|| value.strip_suffix('z'))
        .or_else(|| value.strip_suffix("+00:00"))
    else {
        return false;
    };
    let (date_time, fraction) = core.split_once('.').unwrap_or((core, "0"));
    let bytes = date_time.as_bytes();
    if bytes.len() != 19
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.is_empty()
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return false;
    }
    let number = |start, end| -> Option<u32> {
        let part = &bytes[start..end];
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let Some((year, month, day, hour, minute, second)) = (|| {
        Some((
            number(0, 4)?,
            number(5, 7)?,
            number(8, 10)?,
            number(11, 13)?,
            number(14, 16)?,
            number(17, 19)?,
        ))
    })() else {
        return false;
    };
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => return false,
    };
    day >= 1
        && day <= days
        && hour < 24
        && minute < 60
        && (second < 60
            || (second == 60
                && hour == 23
                && minute == 59
                && ((month == 6 && day == 30) || (month == 12 && day == 31))))
}

impl HandoffMarkerRecord {
    pub(in crate::installer) fn new(
        installer_run_label: String,
        db_identity: String,
        thala_version: String,
        image_digest: String,
        binary_digest: Option<String>,
        evidence_manifest_sha256: String,
    ) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Self {
            schema_version: 1,
            written_at: utc_rfc3339(now),
            installer_run_label,
            db_identity,
            thala_version,
            image_digest: Some(image_digest),
            binary_digest,
            evidence_manifest_sha256,
        }
    }

    /// 逐欄比對與本次預期值（不含 written_at）；回傳不符的欄位名稱。
    pub(in crate::installer) fn mismatched_fields(&self, expected: &Self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        if self.installer_run_label != expected.installer_run_label {
            fields.push("installer_run_label");
        }
        if self.db_identity != expected.db_identity {
            fields.push("db_identity");
        }
        if self.thala_version != expected.thala_version {
            fields.push("thala_version");
        }
        if self.image_digest != expected.image_digest {
            fields.push("image_digest");
        }
        if self.binary_digest != expected.binary_digest {
            fields.push("binary_digest");
        }
        if self.evidence_manifest_sha256 != expected.evidence_manifest_sha256 {
            fields.push("evidence_manifest_sha256");
        }
        fields
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || (self.image_digest.is_none() && self.binary_digest.is_none())
            || !valid_utc_timestamp(&self.written_at)
            || !valid_sha256(&self.evidence_manifest_sha256)
            || self
                .image_digest
                .as_deref()
                .is_some_and(|v| !valid_sha256(v))
            || self
                .binary_digest
                .as_deref()
                .is_some_and(|v| !valid_sha256(v))
        {
            return Err("marker 版本或 digest 無效".into());
        }
        Ok(())
    }
}

/// Unix 秒轉 UTC RFC3339（`YYYY-MM-DDTHH:MM:SSZ`）。
fn utc_rfc3339(unix: u64) -> String {
    let days = (unix / 86400) as i64;
    let rest = unix % 86400;
    // civil-from-days（Howard Hinnant 演算法）。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn marker_path(state_dir: &Path) -> std::path::PathBuf {
    state_dir.join("handoff-marker.json")
}

/// 以不可覆蓋的方式建立 marker：同目錄暫存檔（0600、create_new）→ 寫入並 fsync →
/// hard_link 成 handoff-marker.json（目標已存在即失敗）→ 刪暫存檔 → fsync 目錄。
/// 成功回傳 marker 檔原始位元組的 sha256。
pub(in crate::installer) fn write_marker(
    state_dir: &Path,
    marker: &HandoffMarkerRecord,
) -> Result<String, String> {
    marker.validate()?;
    let mut bytes = serde_json::to_vec_pretty(marker).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    let target = marker_path(state_dir);
    let temporary = state_dir.join(format!(".handoff-marker-{}.tmp", super::nonce()));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&temporary, &target)
    })();
    let _ = fs::remove_file(&temporary);
    result.map_err(|e| format!("marker 建立失敗：{e}"))?;
    fs::File::open(state_dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| format!("marker 目錄 fsync 失敗：{e}"))?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

/// marker 檔原始位元組的 sha256；不存在回 None，symlink 或非一般檔為錯誤。
pub(in crate::installer) fn marker_file_sha256(state_dir: &Path) -> Result<Option<String>, String> {
    let path = marker_path(state_dir);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err("marker 不可為 symlink".into()),
        Ok(_) => open_regular_file(&path)
            .and_then(crate::installer::file_sha256)
            .map(|(digest, _)| Some(digest))
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub(in crate::installer) fn read_marker(
    state_dir: &Path,
) -> Result<Option<HandoffMarkerRecord>, String> {
    let path = marker_path(state_dir);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err("marker 不可為 symlink".into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    let bytes = read_regular_file(&path).map_err(|e| e.to_string())?;
    let marker: HandoffMarkerRecord = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    marker.validate()?;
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
        fs::canonicalize(".")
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
    let bytes = read_regular_file(&manifest).map_err(|e| vec![fail("manifest", e.to_string())])?;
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
            match open_regular_file(&path).and_then(crate::installer::file_sha256) {
                Ok((digest, _)) if digest == entry.sha256 => (),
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
