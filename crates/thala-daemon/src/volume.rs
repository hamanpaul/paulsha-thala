//! Persistent volume identity checks for the M4 container startup sequence.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use thala_domain::projection::VolumeKind;
use thala_domain::release::{VolumeSetKey, VolumeSetRecord, VolumeSetStateKind, VolumeSetVerdict};

const VOLUME_ROOTS: [(VolumeKind, &str); 4] = [
    (VolumeKind::State, "/state"),
    (VolumeKind::Git, "/git"),
    (VolumeKind::Claim, "/claim"),
    (VolumeKind::Releases, "/releases"),
];

/// Startup step 3 (§5.2): refuse mismatched volumes before layout or database work.
pub fn check_identity(config: &crate::config::DaemonConfig) -> io::Result<VolumeSetVerdict> {
    if config.deployment != crate::config::DeploymentKind::Container {
        return Ok(VolumeSetVerdict::Ready);
    }
    let roots = VOLUME_ROOTS
        .iter()
        .map(|(kind, root)| (*kind, PathBuf::from(root)))
        .collect::<Vec<_>>();
    check_identity_at(
        &roots,
        Path::new(&config.paths.state_db),
        unix_now()?,
        config.core_uid,
    )
}

fn check_identity_at(
    roots: &[(VolumeKind, PathBuf)],
    database: &Path,
    now_unix: u64,
    core_uid: Option<(u32, u32)>,
) -> io::Result<VolumeSetVerdict> {
    let mut files = Vec::with_capacity(roots.len());
    let mut nonempty = Vec::with_capacity(roots.len());
    for (kind, root) in roots {
        let record_path = root.join("volume-set.json");
        let record = read_record(&record_path)?;
        if record.is_some() {
            validate_marker_metadata(&record_path, *kind, core_uid)?;
        }
        files.push((*kind, record));
        nonempty.push((*kind, volume_has_data(root)?));
    }

    let (db_user_version, db_key) = read_database_identity(database)?;
    let verdict = thala_domain::release::volume_set_verdict(
        &files,
        &nonempty,
        db_user_version,
        db_key.as_ref(),
    );
    let verdict = match verdict {
        VolumeSetVerdict::Refuse { detail } => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                refusal_detail(&detail, &files, db_user_version, db_key.as_ref(), database),
            ));
        }
        verdict => verdict,
    };

    let (key, state, created_unix) = match &verdict {
        VolumeSetVerdict::FreshInit => (new_key()?, VolumeSetStateKind::Initializing, now_unix),
        VolumeSetVerdict::ResumeInit { key } => (
            key.clone(),
            VolumeSetStateKind::Initializing,
            files
                .iter()
                .filter_map(|(_, record)| record.as_ref())
                .map(|record| record.created_unix)
                .min()
                .unwrap_or(now_unix),
        ),
        VolumeSetVerdict::Ready => return Ok(verdict),
        VolumeSetVerdict::Refuse { .. } => unreachable!("refusal returned above"),
    };

    for ((kind, root), (_, existing)) in roots.iter().zip(&files) {
        if existing.is_some() {
            continue;
        }
        let marker = VolumeSetRecord {
            format_version: 1,
            key: key.clone(),
            state,
            created_unix,
        };
        let (owner, mode) = if *kind == VolumeKind::State {
            (core_uid, 0o600)
        } else {
            (None, 0o644)
        };
        write_record_atomic(&root.join("volume-set.json"), &marker, owner, mode)?;
    }

    Ok(verdict)
}

fn read_record(path: &Path) -> io::Result<Option<VolumeSetRecord>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file", path.display()),
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(64 * 1024).read_to_end(&mut bytes)?;
    let record = serde_json::from_slice::<VolumeSetRecord>(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid volume identity at {}: {error}", path.display()),
        )
    })?;
    if record.format_version != 1 || !valid_volume_key(&record.key.0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "unsupported or invalid volume identity at {}",
                path.display()
            ),
        ));
    }
    Ok(Some(record))
}

fn validate_marker_metadata(
    path: &Path,
    kind: VolumeKind,
    core_uid: Option<(u32, u32)>,
) -> io::Result<()> {
    let _metadata = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let expected_mode = if kind == VolumeKind::State {
            0o600
        } else {
            0o644
        };
        let actual_mode = _metadata.permissions().mode() & 0o7777;
        if actual_mode != expected_mode {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} mode is {actual_mode:04o}, expected {expected_mode:04o}",
                    path.display()
                ),
            ));
        }
        let expected_owner = if kind == VolumeKind::State {
            core_uid
        } else {
            running_as_root().then_some((0, 0))
        };
        if let Some((uid, gid)) = expected_owner {
            if _metadata.uid() != uid || _metadata.gid() != gid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "{} owner is {}:{}, expected {uid}:{gid}",
                        path.display(),
                        _metadata.uid(),
                        _metadata.gid()
                    ),
                ));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (kind, core_uid);
    Ok(())
}

#[cfg(unix)]
fn running_as_root() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata("/proc/self").is_ok_and(|metadata| metadata.uid() == 0)
    }
    #[cfg(not(target_os = "linux"))]
    false
}

fn valid_volume_key(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn read_state_key(state_dir: &str) -> io::Result<VolumeSetKey> {
    read_record(&Path::new(state_dir).join("volume-set.json"))?
        .map(|record| record.key)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "/state/volume-set.json is missing",
            )
        })
}

pub(crate) fn mark_complete(
    state_dir: &str,
    key: &VolumeSetKey,
    core_uid: Option<(u32, u32)>,
) -> io::Result<()> {
    let roots = VOLUME_ROOTS
        .iter()
        .map(|(kind, root)| {
            let root = if *kind == VolumeKind::State {
                PathBuf::from(state_dir)
            } else {
                PathBuf::from(root)
            };
            (*kind, root)
        })
        .collect::<Vec<_>>();
    for (kind, root) in roots {
        let path = root.join("volume-set.json");
        let Some(mut record) = read_record(&path)? else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} volume-set.json disappeared during initialization",
                    root.display()
                ),
            ));
        };
        if &record.key != key {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} volume-set key changed during initialization",
                    root.display()
                ),
            ));
        }
        record.state = VolumeSetStateKind::Complete;
        let (owner, mode) = if kind == VolumeKind::State {
            (core_uid, 0o600)
        } else {
            (None, 0o644)
        };
        write_record_atomic(&path, &record, owner, mode)?;
    }
    Ok(())
}

fn volume_has_data(root: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "lost+found" || name == "volume-set.json" {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

fn read_database_identity(database: &Path) -> io::Result<(Option<u32>, Option<VolumeSetKey>)> {
    match fs::symlink_metadata(database) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((None, None)),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} must be a regular file", database.display()),
            ));
        }
        Ok(_) => {}
    }

    let range = crate::cli::current_schema_range();
    match thala_store::connection::open_checked(database, &range, false) {
        Ok(connection) => {
            let version = connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .map_err(store_io)?;
            let identity = thala_store::facts::load_volume_identity(&connection)
                .map_err(store_io)?
                .map(|(key, _)| key);
            Ok((Some(version), identity))
        }
        Err(thala_store::connection::StoreError::SchemaNeedsMigration { db, .. }) => {
            Ok((Some(db), None))
        }
        Err(error) => Err(store_io(error)),
    }
}

fn refusal_detail(
    reason: &str,
    files: &[(VolumeKind, Option<VolumeSetRecord>)],
    db_user_version: Option<u32>,
    db_key: Option<&VolumeSetKey>,
    database: &Path,
) -> String {
    if files.iter().all(|(_, record)| record.is_some())
        && files.iter().any(|(_, record)| {
            record
                .as_ref()
                .is_some_and(|record| record.state == VolumeSetStateKind::Complete)
        })
        && matches!(db_user_version, None | Some(0))
    {
        return format!(
            "初始化已完成但 state.db 不存在或尚未初始化（{}）；請以 thala-ctl restore-backup 從 /state/backups 還原",
            database.display()
        );
    }

    let first_key = files
        .iter()
        .find_map(|(_, record)| record.as_ref().map(|record| &record.key));
    if let Some(first_key) = first_key {
        let mismatches = files
            .iter()
            .filter_map(|(kind, record)| {
                record
                    .as_ref()
                    .filter(|record| &record.key != first_key)
                    .map(|record| {
                        format!(
                            "{} key={}（預期 {}）",
                            volume_path(*kind),
                            record.key.0,
                            first_key.0
                        )
                    })
            })
            .collect::<Vec<_>>();
        if !mismatches.is_empty() {
            let authority = files
                .iter()
                .find_map(|(kind, record)| {
                    record
                        .as_ref()
                        .filter(|record| &record.key == first_key)
                        .map(|record| format!("{} key={}", volume_path(*kind), record.key.0))
                })
                .unwrap_or_else(|| format!("volume-set key={}", first_key.0));
            return format!(
                "volume 身分不符：{}；{}；請掛回正確 volume",
                authority,
                mismatches.join("；")
            );
        }
        let missing = files
            .iter()
            .filter(|(_, record)| record.is_none())
            .map(|(kind, _)| format!("{} 缺少 volume-set.json", volume_path(*kind)))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let existing = files
                .iter()
                .filter_map(|(kind, record)| {
                    record
                        .as_ref()
                        .map(|record| format!("{} key={}", volume_path(*kind), record.key.0))
                })
                .collect::<Vec<_>>();
            return format!(
                "volume 身分不符：{}；{}；請掛回正確 volume",
                missing.join("；"),
                existing.join("；")
            );
        }
        if let Some(db_key) = db_key.filter(|db_key| *db_key != first_key) {
            return format!(
                "volume 身分不符：{} volume_identity key={}（檔案 key={}）；請掛回正確 volume",
                database.display(),
                db_key.0,
                first_key.0
            );
        }
    }
    format!("volume 身分不符（{reason}）；請掛回正確 volume")
}

fn write_record_atomic(
    path: &Path,
    record: &VolumeSetRecord,
    owner: Option<(u32, u32)>,
    mode: u32,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let nonce = random_hex(8)?;
    let temporary = path.with_file_name(format!("volume-set.json.tmp-{nonce}"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(&bytes)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    set_mode(&temporary, mode)?;
    if let Some((uid, gid)) = owner {
        set_owner(&temporary, uid, gid)?;
    }
    fs::rename(&temporary, path)?;
    sync_directory(path.parent().unwrap_or_else(|| Path::new(".")))?;
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

fn set_owner(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("chown")
            .arg(format!("{uid}:{gid}"))
            .arg(path)
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "cannot set owner {uid}:{gid} on {}",
                path.display()
            )));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, uid, gid);
    }
    Ok(())
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn new_key() -> io::Result<VolumeSetKey> {
    Ok(VolumeSetKey(random_hex(16)?))
}

fn random_hex(length: usize) -> io::Result<String> {
    let mut bytes = vec![0; length];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(length * 2);
    for byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(encoded)
}

fn volume_path(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::State => "/state",
        VolumeKind::Git => "/git",
        VolumeKind::Claim => "/claim",
        VolumeKind::Releases => "/releases",
        VolumeKind::Skills => "/skills",
    }
}

fn unix_now() -> io::Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(io::Error::other)
}

fn store_io(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{check_identity_at, read_record, write_record_atomic};
    use std::fs;
    use std::path::{Path, PathBuf};
    use thala_domain::projection::VolumeKind;
    use thala_domain::release::{VolumeSetKey, VolumeSetRecord, VolumeSetStateKind};

    fn roots(directory: &Path) -> Vec<(VolumeKind, PathBuf)> {
        [
            (VolumeKind::State, "state"),
            (VolumeKind::Git, "git"),
            (VolumeKind::Claim, "claim"),
            (VolumeKind::Releases, "releases"),
        ]
        .into_iter()
        .map(|(kind, name)| {
            let root = directory.join(name);
            fs::create_dir(&root).unwrap();
            (kind, root)
        })
        .collect()
    }

    fn marker(key: &str, state: VolumeSetStateKind) -> VolumeSetRecord {
        VolumeSetRecord {
            format_version: 1,
            key: VolumeSetKey(key.to_owned()),
            state,
            created_unix: 10,
        }
    }

    #[test]
    fn s17c_4_volume_set_mismatch_refuses_start() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        write_record_atomic(
            &roots[0].1.join("volume-set.json"),
            &marker(
                "00000000000000000000000000000000",
                VolumeSetStateKind::Complete,
            ),
            None,
            0o600,
        )
        .unwrap();
        write_record_atomic(
            &roots[2].1.join("volume-set.json"),
            &marker(
                "11111111111111111111111111111111",
                VolumeSetStateKind::Complete,
            ),
            None,
            0o644,
        )
        .unwrap();

        let error =
            check_identity_at(&roots, &directory.path().join("state.db"), 20, None).unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains("/state"), "{detail}");
        assert!(detail.contains("/claim"), "{detail}");
        assert!(!directory.path().join("state.db").exists());
    }

    #[test]
    fn s17c_2_fresh_volume_set_is_marked_initializing_atomically() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        assert!(matches!(
            check_identity_at(&roots, &directory.path().join("state.db"), 20, None).unwrap(),
            thala_domain::release::VolumeSetVerdict::FreshInit
        ));
        let records = roots
            .iter()
            .map(|(_, root)| read_record(&root.join("volume-set.json")).unwrap().unwrap())
            .collect::<Vec<_>>();
        assert!(records
            .iter()
            .all(|record| record.state == VolumeSetStateKind::Initializing));
        assert!(records.iter().all(|record| record.key == records[0].key));
        assert_eq!(records[0].key.0.len(), 32);
    }

    #[test]
    fn s17c_4_db_missing_after_init_complete_refuses_start() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        for (kind, root) in &roots {
            let mode = if *kind == VolumeKind::State {
                0o600
            } else {
                0o644
            };
            write_record_atomic(
                &root.join("volume-set.json"),
                &marker(
                    "00112233445566778899aabbccddeeff",
                    VolumeSetStateKind::Complete,
                ),
                None,
                mode,
            )
            .unwrap();
        }
        let error =
            check_identity_at(&roots, &directory.path().join("state.db"), 20, None).unwrap_err();
        assert!(error.to_string().contains("restore-backup"));
        assert!(!directory.path().join("state.db").exists());
    }
}
