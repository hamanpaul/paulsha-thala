//! Persistent volume identity checks for the M4 container startup sequence.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use thala_domain::projection::VolumeKind;
use thala_domain::release::{
    SchemaRangeRecord, VolumeSetKey, VolumeSetRecord, VolumeSetStateKind, VolumeSetVerdict,
};

const VOLUME_ROOTS: [(VolumeKind, &str); 4] = [
    (VolumeKind::State, "/state"),
    (VolumeKind::Git, "/git"),
    (VolumeKind::Claim, "/claim"),
    (VolumeKind::Releases, "/releases"),
];

/// Startup step 3 (§5.2): refuse mismatched volumes before layout or database work.
pub fn check_identity(config: &crate::config::DaemonConfig) -> io::Result<VolumeSetVerdict> {
    if config.deployment != crate::config::DeploymentKind::Container {
        return check_local_identity_with_managed(
            Path::new(&config.paths.state_dir),
            Path::new(&config.paths.state_db),
            unix_now()?,
            crate::db::initialization_owner(config)?,
            crate::db::managed_local_uid(config)?.is_some(),
        );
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

/// Hold kernel locks on the mounted volume directories before inspecting or writing identity
/// markers. Directory locks leave a fresh volume empty while serializing competing bootstraps.
pub fn acquire_identity_locks(config: &crate::config::DaemonConfig) -> io::Result<Vec<File>> {
    #[cfg(unix)]
    {
        let roots = if config.deployment == crate::config::DeploymentKind::Container {
            VOLUME_ROOTS
                .iter()
                .map(|(kind, root)| {
                    if *kind == VolumeKind::State {
                        PathBuf::from(&config.paths.state_dir)
                    } else {
                        PathBuf::from(root)
                    }
                })
                .collect::<Vec<_>>()
        } else {
            let state = PathBuf::from(&config.paths.state_dir);
            fs::create_dir_all(&state)?;
            vec![state]
        };
        let mut locks = Vec::with_capacity(roots.len());
        for root in roots {
            let metadata = fs::symlink_metadata(&root)?;
            if !metadata.file_type().is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("volume root {} is not a real directory", root.display()),
                ));
            }
            let file = File::open(&root)?;
            // File locking on directories is supported by Unix flock and does not create a
            // directory entry in the volume being classified.
            #[allow(clippy::incompatible_msrv)]
            file.lock()?;
            locks.push(file);
        }
        Ok(locks)
    }
    #[cfg(not(unix))]
    {
        let _ = config;
        Ok(Vec::new())
    }
}

#[cfg(test)]
fn check_local_identity(
    state_dir: &Path,
    database: &Path,
    now_unix: u64,
    core_uid: Option<(u32, u32)>,
) -> io::Result<VolumeSetVerdict> {
    check_local_identity_with_managed(state_dir, database, now_unix, core_uid, false)
}

fn check_local_identity_with_managed(
    state_dir: &Path,
    database: &Path,
    now_unix: u64,
    core_uid: Option<(u32, u32)>,
    managed: bool,
) -> io::Result<VolumeSetVerdict> {
    let marker_path = state_dir.join("volume-set.json");
    let record = read_record(&marker_path)?;
    if record.is_some() {
        validate_marker_metadata(&marker_path, VolumeKind::State, core_uid)?;
    }
    if record.is_none() && managed {
        match fs::symlink_metadata(database) {
            Ok(_) => return Err(crate::db::managed_missing_marker_error()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let (db_user_version, db_key) = read_database_identity(database)?;
    let Some(record) = record else {
        if db_key.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Local state.db is initialized but /state/volume-set.json is missing; refusing reinitialization",
            ));
        }
        if db_user_version.is_some_and(|version| version >= 1) {
            // Preserve existing M3 Local databases that predate volume identity. A new Local
            // database still takes the Core --init path below and receives a marker.
            return Ok(VolumeSetVerdict::Ready);
        }
        let key = new_key()?;
        write_record_atomic(
            &marker_path,
            &VolumeSetRecord {
                format_version: 1,
                key: key.clone(),
                state: VolumeSetStateKind::Initializing,
                created_unix: now_unix,
            },
            core_uid,
            0o600,
        )?;
        return Ok(VolumeSetVerdict::FreshInit);
    };

    if db_key.as_ref().is_some_and(|key| key != &record.key) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local state.db volume_identity 與 /state/volume-set.json 不符",
        ));
    }
    if db_user_version.is_some_and(|version| version >= 1) && db_key.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local state.db 沒有 volume_identity；拒絕重新初始化",
        ));
    }
    match (record.state, db_user_version, db_key.as_ref()) {
        (VolumeSetStateKind::Complete, Some(version), Some(key))
            if version >= 1 && key == &record.key =>
        {
            Ok(VolumeSetVerdict::Ready)
        }
        (VolumeSetStateKind::Complete, _, _) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local 初始化已完成但 state.db 不存在或尚未初始化；拒絕重新初始化",
        )),
        (VolumeSetStateKind::Initializing, None | Some(0), None) => {
            Ok(VolumeSetVerdict::ResumeInit { key: record.key })
        }
        (VolumeSetStateKind::Initializing, Some(version), Some(key))
            if version >= 1 && key == &record.key =>
        {
            Ok(VolumeSetVerdict::ResumeInit { key: record.key })
        }
        (VolumeSetStateKind::Initializing, _, _) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local volume identity state does not match state.db; refusing startup",
        )),
    }
}

pub(crate) fn read_local_state_key(
    state_dir: &Path,
    core_uid: Option<(u32, u32)>,
) -> io::Result<Option<VolumeSetKey>> {
    let path = state_dir.join("volume-set.json");
    let record = read_record(&path)?;
    if let Some(record) = record {
        validate_marker_metadata(&path, VolumeKind::State, core_uid)?;
        Ok(Some(record.key))
    } else {
        Ok(None)
    }
}

pub(crate) fn mark_local_complete(
    state_dir: &Path,
    key: &VolumeSetKey,
    core_uid: Option<(u32, u32)>,
) -> io::Result<()> {
    let path = state_dir.join("volume-set.json");
    let Some(mut record) = read_record(&path)? else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Local volume-set.json disappeared during initialization",
        ));
    };
    if &record.key != key {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local volume-set key changed during initialization",
        ));
    }
    record.state = VolumeSetStateKind::Complete;
    write_record_atomic(&path, &record, core_uid, 0o600)
}

/// Re-adopt one explicitly discarded non-state volume using the database and the other three
/// complete markers as authority. `after_discard` models interruption before the atomic marker
/// rename and keeps retry behaviour testable without a test-only external interface.
pub(crate) fn adopt_volume_at(
    roots: &[(VolumeKind, PathBuf)],
    connection: &rusqlite::Connection,
    discard: &str,
    core_uid: Option<(u32, u32)>,
    after_discard: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let discarded_kind = match discard {
        "git" => VolumeKind::Git,
        "claim" => VolumeKind::Claim,
        "releases" => VolumeKind::Releases,
        "state" => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "volume adopt cannot discard state because it holds the identity database",
            ));
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--discard must be git, claim, or releases",
            ));
        }
    };
    let identity = thala_store::facts::load_volume_identity(connection)
        .map_err(store_io)?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state.db has no volume_identity authority",
            )
        })?;
    let (key, created_unix) = identity;
    let peers = roots
        .iter()
        .filter(|(kind, _)| *kind != discarded_kind)
        .collect::<Vec<_>>();
    if peers.len() != 3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "volume adopt requires all four volume roots",
        ));
    }
    for (kind, root) in peers {
        let marker_path = root.join("volume-set.json");
        let Some(record) = read_record(&marker_path)? else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} has no volume-set.json authority", volume_path(*kind)),
            ));
        };
        validate_marker_metadata(&marker_path, *kind, core_uid)?;
        if record.key != key || record.state != VolumeSetStateKind::Complete {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} does not match the complete state.db volume authority",
                    volume_path(*kind)
                ),
            ));
        }
    }
    let target_root = roots
        .iter()
        .find(|(kind, _)| *kind == discarded_kind)
        .map(|(_, root)| root)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "discard volume root is missing",
            )
        })?;
    let metadata = fs::symlink_metadata(target_root)?;
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a real volume directory", target_root.display()),
        ));
    }
    verify_discard_authority(target_root, connection, &key)?;
    discard_volume_contents(target_root)?;
    after_discard()?;
    let marker = VolumeSetRecord {
        format_version: 1,
        key,
        // Replacing releases removes the Core executable too. Let startup seed the
        // image release and supplement its records before completing this member;
        // the existing state.db remains authoritative and is never reinitialized.
        state: if discarded_kind == VolumeKind::Releases {
            VolumeSetStateKind::Initializing
        } else {
            VolumeSetStateKind::Complete
        },
        created_unix,
    };
    let (owner, mode) = if discarded_kind == VolumeKind::State {
        (core_uid, 0o600)
    } else {
        (None, 0o644)
    };
    write_record_atomic(&target_root.join("volume-set.json"), &marker, owner, mode)
}

pub(crate) fn adopt_schema_range() -> SchemaRangeRecord {
    let latest = thala_store::migrate::MIGRATIONS
        .last()
        .expect("migration 必須存在")
        .0;
    SchemaRangeRecord {
        readable_min: 6,
        readable_max: latest,
        writable_min: 6,
        writable_max: latest,
        migrates_to: None,
    }
}

fn verify_discard_authority(
    root: &Path,
    current: &rusqlite::Connection,
    current_key: &VolumeSetKey,
) -> io::Result<()> {
    let target = read_record(&root.join("volume-set.json"))?;
    if target
        .as_ref()
        .is_some_and(|record| &record.key == current_key)
    {
        return verify_no_uncollected_jobs(current);
    }
    // An empty target is also the retry state after an interrupted explicit discard.
    if target.is_none() && !volume_has_data(VolumeKind::Claim, root, &[])? {
        return Ok(());
    }
    // Never infer a foreign volume's safety from the currently mounted state volume.
    // Only an existing, readable M4 state.db with that volume's own identity can prove it.
    let database = root.join("state.db");
    let metadata = fs::symlink_metadata(&database)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "foreign volume state.db is not a regular file",
        ));
    }
    let range = adopt_schema_range();
    let foreign =
        thala_store::connection::open_checked(&database, &range, false).map_err(store_io)?;
    let version: u32 = foreign
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(store_io)?;
    // 可向前相容讀取的未知版本也不能據以丟棄 volume。
    if !(range.readable_min..=range.readable_max).contains(&version) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "foreign volume database schema is not recognized",
        ));
    }
    let identity = thala_store::facts::load_volume_identity(&foreign).map_err(store_io)?;
    if target.as_ref().map(|record| &record.key) != identity.as_ref().map(|(key, _)| key)
        || target.is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "foreign volume database identity is unproven; refusing volume adopt",
        ));
    }
    verify_no_uncollected_jobs(&foreign)
}

fn verify_no_uncollected_jobs(connection: &rusqlite::Connection) -> io::Result<()> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE state = 'launched'
         OR (state = 'terminal' AND terminal_collected = 0)
         OR (state = 'ready' AND launch_pending_seq IS NOT NULL))",
            [],
            |row| row.get(0),
        )
        .map_err(store_io)?;
    if exists {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "被丟棄的 volume 有未收取 job；拒絕 volume adopt",
        ));
    }
    Ok(())
}

fn discard_volume_contents(root: &Path) -> io::Result<()> {
    let root_metadata = fs::symlink_metadata(root)?;
    #[cfg(unix)]
    let root_device = {
        use std::os::unix::fs::MetadataExt;
        Some(root_metadata.dev())
    };
    #[cfg(not(unix))]
    let root_device = {
        let _ = root_metadata;
        None
    };
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name() == "lost+found" {
            continue;
        }
        remove_discard_entry(&entry.path(), root_device)?;
    }
    sync_directory(root)
}

fn remove_discard_entry(path: &Path, root_device: Option<u64>) -> io::Result<()> {
    #[cfg(not(unix))]
    let _ = root_device;
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if root_device.is_some_and(|device| metadata.dev() != device) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to discard nested filesystem at {}",
                    path.display()
                ),
            ));
        }
    }
    if metadata.file_type().is_dir() {
        for entry in fs::read_dir(path)? {
            remove_discard_entry(&entry?.path(), root_device)?;
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

fn check_identity_at(
    roots: &[(VolumeKind, PathBuf)],
    database: &Path,
    now_unix: u64,
    core_uid: Option<(u32, u32)>,
) -> io::Result<VolumeSetVerdict> {
    let mut files = Vec::with_capacity(roots.len());
    let mut pending = Vec::new();
    let mut nonempty = Vec::with_capacity(roots.len());
    for (kind, root) in roots {
        let (record, temporary) = read_marker_with_pending(root, *kind, core_uid)?;
        let has_data = volume_has_data(*kind, root, &temporary)?;
        if !temporary.is_empty()
            && read_record(&root.join("volume-set.json"))?.is_none()
            && has_data
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} has content without a committed volume marker; refusing temporary recovery",
                    root.display()
                ),
            ));
        }
        files.push((*kind, record));
        nonempty.push((*kind, has_data));
        pending.extend(temporary);
    }

    let (db_user_version, db_key) = read_database_identity(database)?;
    // §14.6 m4-wp4a2-r7 (b): once any member is complete, a missing member
    // marker is an explicit adopt operation, even when that volume is empty.
    if files.iter().any(|(_, record)| {
        record
            .as_ref()
            .is_some_and(|record| record.state == VolumeSetStateKind::Complete)
    }) && files
        .iter()
        .any(|(kind, record)| *kind != VolumeKind::State && record.is_none())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{}；空成員 volume 必須由操作者明確執行 thala volume adopt",
                refusal_detail(
                    "missing_member_marker",
                    &files,
                    db_user_version,
                    db_key.as_ref(),
                    database
                )
            ),
        ));
    }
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
        VolumeSetVerdict::Ready => (
            files[0]
                .1
                .as_ref()
                .expect("Ready requires all markers")
                .key
                .clone(),
            VolumeSetStateKind::Complete,
            files[0]
                .1
                .as_ref()
                .expect("Ready requires all markers")
                .created_unix,
        ),
        VolumeSetVerdict::Refuse { .. } => unreachable!("refusal returned above"),
    };

    for (kind, root) in roots {
        if read_record(&root.join("volume-set.json"))?.is_some() {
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

    for path in pending {
        fs::remove_file(&path)?;
        sync_directory(path.parent().expect("marker temporary has a parent"))?;
    }

    Ok(verdict)
}

// Classify only our bounded atomic-write temporaries. Complete JSON retains its identity;
// an empty or interrupted JSON write has no authority. No files are changed until the whole
// volume set passes the usual mismatch/DB/nonempty decision table.
fn read_marker_with_pending(
    root: &Path,
    kind: VolumeKind,
    core_uid: Option<(u32, u32)>,
) -> io::Result<(Option<VolumeSetRecord>, Vec<PathBuf>)> {
    let marker_path = root.join("volume-set.json");
    let mut record = read_record(&marker_path)?;
    if record.is_some() {
        validate_marker_metadata(&marker_path, kind, core_uid)?;
    }
    let mut pending = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(suffix) = name
            .to_str()
            .and_then(|name| name.strip_prefix("volume-set.json.tmp-"))
        else {
            continue;
        };
        if suffix.len() != 16
            || !suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_file() || metadata.len() > 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid volume marker temporary",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = metadata.permissions().mode() & 0o7777;
            let owner = (metadata.uid(), metadata.gid());
            let expected = if kind == VolumeKind::State {
                core_uid
            } else {
                running_as_root().then_some((0, 0))
            };
            // A crash may precede final chmod/chown; root-created state temporaries are valid too.
            if metadata.nlink() != 1
                || mode
                    & !(if kind == VolumeKind::State {
                        0o600
                    } else {
                        0o644
                    })
                    != 0
                || expected.is_some_and(|expected| {
                    owner != expected && !(running_as_root() && owner == (0, 0))
                })
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "untrusted volume marker temporary",
                ));
            }
        }
        let bytes = fs::read(&path)?;
        match serde_json::from_slice::<VolumeSetRecord>(&bytes) {
            Ok(candidate) => {
                if candidate.format_version != 1
                    || !valid_volume_key(&candidate.key.0)
                    || record
                        .as_ref()
                        .is_some_and(|record| record.key != candidate.key)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "volume marker temporary identity mismatch",
                    ));
                }
                if record.is_none() || candidate.state == VolumeSetStateKind::Complete {
                    record = Some(candidate);
                }
            }
            Err(error) if error.is_eof() => {}
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        }
        pending.push(path);
    }
    Ok((record, pending))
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

fn volume_has_data(kind: VolumeKind, root: &Path, pending: &[PathBuf]) -> io::Result<bool> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "lost+found" || name == "volume-set.json" {
            continue;
        }
        if pending.contains(&entry.path()) {
            continue;
        }
        if kind == VolumeKind::State
            && matches!(
                name.to_str(),
                Some("daemon.lock" | "core.lock" | "daemon-doctor.json" | "daemon-ready.json")
            )
            && entry.file_type()?.is_file()
        {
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
        Err(thala_store::connection::StoreError::SchemaNewerThanBinary { db: 0, .. }) => {
            Ok((Some(0), None))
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
    use super::{
        acquire_identity_locks, adopt_volume_at, check_identity_at, mark_local_complete,
        read_record, write_record_atomic,
    };
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use thala_domain::projection::VolumeKind;
    use thala_domain::release::{
        VolumeSetKey, VolumeSetRecord, VolumeSetStateKind, VolumeSetVerdict,
    };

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

    fn authority() -> rusqlite::Connection {
        let connection = thala_store::connection::open_in_memory().unwrap();
        connection
            .execute(
                "INSERT INTO volume_identity(singleton, volume_set_key, created_unix)
                 VALUES (1, ?1, 10)",
                ["00112233445566778899aabbccddeeff"],
            )
            .unwrap();
        connection
    }

    fn write_marker(root: &Path, kind: VolumeKind, key: &str) {
        write_record_atomic(
            &root.join("volume-set.json"),
            &marker(key, VolumeSetStateKind::Complete),
            None,
            if kind == VolumeKind::State {
                0o600
            } else {
                0o644
            },
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_missing_marker_rejects_existing_database() {
        use std::os::unix::fs::MetadataExt;
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        drop(thala_store::connection::open_path(&database).unwrap());
        let inode = std::fs::metadata(&database).unwrap().ino();
        let version = rusqlite::Connection::open(&database)
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap();
        let error =
            super::check_local_identity_with_managed(directory.path(), &database, 20, None, true)
                .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("volume-set.json"));
        assert_eq!(std::fs::metadata(&database).unwrap().ino(), inode);
        assert_eq!(
            rusqlite::Connection::open(&database)
                .unwrap()
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            version
        );
        assert!(std::fs::read_dir(directory.path())
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("volume-set.json")));
        assert_eq!(
            super::check_local_identity_with_managed(directory.path(), &database, 20, None, false)
                .unwrap(),
            thala_domain::release::VolumeSetVerdict::Ready
        );
        let empty = tempfile::tempdir().unwrap();
        let empty_db = empty.path().join("state.db");
        drop(rusqlite::Connection::open(&empty_db).unwrap());
        assert_eq!(
            super::check_local_identity_with_managed(empty.path(), &empty_db, 20, None, true)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        let fresh = tempfile::tempdir().unwrap();
        assert_eq!(
            super::check_local_identity_with_managed(
                fresh.path(),
                &fresh.path().join("state.db"),
                20,
                None,
                true
            )
            .unwrap(),
            thala_domain::release::VolumeSetVerdict::FreshInit
        );
        assert!(fresh.path().join("volume-set.json").exists());
    }

    #[test]
    fn managed_local_missing_marker_rejects_newer_schema_before_open() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection.pragma_update(None, "user_version", 999).unwrap();
        drop(connection);
        let error =
            super::check_local_identity_with_managed(directory.path(), &database, 20, None, true)
                .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("volume-set.json"));
        assert!(!directory.path().join("volume-set.json").exists());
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
    fn s17c_2_runtime_files_do_not_make_fresh_volume_nonempty() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        for name in [
            "daemon.lock",
            "core.lock",
            "daemon-doctor.json",
            "daemon-ready.json",
        ] {
            fs::write(roots[0].1.join(name), b"runtime state").unwrap();
        }

        let verdict =
            check_identity_at(&roots, &directory.path().join("state.db"), 20, None).unwrap();
        assert_eq!(verdict, VolumeSetVerdict::FreshInit);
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
    fn s17c_2_init_crash_points_converge_with_intake_closed_first_marker_temporary() {
        let key = "00112233445566778899aabbccddeeff";
        let complete_bytes =
            serde_json::to_vec(&marker(key, VolumeSetStateKind::Initializing)).unwrap();
        for bytes in [b"".as_slice(), b"{\"format_version\":1,", &complete_bytes] {
            let directory = tempfile::tempdir().unwrap();
            let roots = roots(directory.path());
            let temporary = roots[0].1.join("volume-set.json.tmp-0123456789abcdef");
            fs::write(&temporary, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).unwrap();
            }
            let verdict = check_identity_at(&roots, &roots[0].1.join("state.db"), 20, None)
                .expect("a crash before the first marker rename must be recoverable");
            assert!(matches!(
                verdict,
                VolumeSetVerdict::FreshInit | VolumeSetVerdict::ResumeInit { .. }
            ));
            let first = read_record(&roots[0].1.join("volume-set.json"))
                .unwrap()
                .unwrap();
            if !bytes.is_empty() && bytes == complete_bytes {
                assert_eq!(first.key.0, key);
            }
            for (_, root) in &roots {
                let record = read_record(&root.join("volume-set.json")).unwrap().unwrap();
                assert_eq!(record.key, first.key);
                assert_eq!(record.state, VolumeSetStateKind::Initializing);
            }
            assert!(!temporary.exists());
        }
    }

    #[test]
    fn s17c_4_volume_set_mismatch_with_pending_marker_preserves_files() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        let path = roots[0].1.join("volume-set.json.tmp-0123456789abcdef");
        write_record_atomic(
            &roots[1].1.join("volume-set.json"),
            &marker(
                "ffffffffffffffffffffffffffffffff",
                VolumeSetStateKind::Initializing,
            ),
            None,
            0o644,
        )
        .unwrap();
        fs::write(
            &path,
            serde_json::to_vec(&marker(
                "00112233445566778899aabbccddeeff",
                VolumeSetStateKind::Initializing,
            ))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(check_identity_at(&roots, &roots[0].1.join("state.db"), 20, None).is_err());
        assert!(path.exists());
        assert!(!roots[0].1.join("volume-set.json").exists());
        fs::remove_file(roots[1].1.join("volume-set.json")).unwrap();
        fs::write(roots[0].1.join("foreign-content"), b"preserve").unwrap();
        assert!(
            check_identity_at(&roots, &roots[0].1.join("state.db"), 20, None).is_err(),
            "a full pending marker must not bless foreign content without a committed marker"
        );
        assert!(path.exists());
        assert!(!roots[0].1.join("volume-set.json").exists());
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"").unwrap();
        fs::write(roots[0].1.join("foreign-content"), b"preserve").unwrap();
        assert!(check_identity_at(&roots, &roots[0].1.join("state.db"), 20, None).is_err());
        assert!(path.exists());
    }

    #[test]
    fn s17c_4_volume_adopt_refuses_discard_with_uncollected_jobs_foreign_authority() {
        for state in ["absent", "unknown_schema", "launched", "terminal", "ready"] {
            let directory = tempfile::tempdir().unwrap();
            let roots = roots(directory.path());
            for (kind, root) in &roots {
                write_marker(
                    root,
                    *kind,
                    if *kind == VolumeKind::Claim {
                        "ffffffffffffffffffffffffffffffff"
                    } else {
                        "00112233445566778899aabbccddeeff"
                    },
                );
            }
            let target = &roots[2].1;
            fs::write(target.join("foreign-runtime"), b"uncollected B runtime").unwrap();
            if state == "unknown_schema" {
                let db = rusqlite::Connection::open(target.join("state.db")).unwrap();
                db.pragma_update(None, "user_version", 99).unwrap();
            } else if state != "absent" {
                foreign_database(target, Some(state));
            }
            let before = fs::read(target.join("foreign-runtime")).unwrap();
            let result = adopt_volume_at(&roots, &authority(), "claim", None, || Ok(()));
            assert!(
                result.is_err(),
                "A has no jobs, but B ({state}) must not be discarded"
            );
            assert_eq!(fs::read(target.join("foreign-runtime")).unwrap(), before);
            assert_eq!(
                read_record(&target.join("volume-set.json"))
                    .unwrap()
                    .unwrap()
                    .key
                    .0,
                "ffffffffffffffffffffffffffffffff"
            );
        }
    }

    fn foreign_database(root: &Path, job_state: Option<&str>) {
        let db = thala_store::connection::open_path(&root.join("state.db")).unwrap();
        db.execute(
            "INSERT INTO volume_identity VALUES (1, 'ffffffffffffffffffffffffffffffff', 10)",
            [],
        )
        .unwrap();
        if let Some(state) = job_state {
            // Only the job lifecycle columns are relevant; all reads still use the real M4 schema.
            db.pragma_update(None, "foreign_keys", false).unwrap();
            db.execute("INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq,launch_pending_seq) VALUES ('foreign-job',1,'foreign-claim','build','builder','codex','test','bash','digest','digest','{}','digest','reservation',?1,1,1)", [state]).unwrap();
        }
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_version_zero_identity() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        let database = roots[0].1.join("state.db");
        assert_eq!(
            check_identity_at(&roots, &database, 10, None).unwrap(),
            VolumeSetVerdict::FreshInit
        );
        drop(rusqlite::Connection::open(&database).unwrap());
        let key = read_record(&roots[0].1.join("volume-set.json"))
            .unwrap()
            .unwrap()
            .key;
        assert_eq!(
            check_identity_at(&roots, &database, 20, None).unwrap(),
            VolumeSetVerdict::ResumeInit { key }
        );
        let db = rusqlite::Connection::open(&database).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn s17c_4_volume_set_mismatch_refuses_empty_replacement_until_adopted() {
        for discarded in 1..4 {
            let directory = tempfile::tempdir().unwrap();
            let roots = roots(directory.path());
            let database = roots[0].1.join("state.db");
            let connection = thala_store::connection::open_path(&database).unwrap();
            connection.execute("INSERT INTO volume_identity VALUES (1, '00112233445566778899aabbccddeeff', 10)", []).unwrap();
            drop(connection);
            for (index, (kind, root)) in roots.iter().enumerate() {
                if index != discarded {
                    write_marker(root, *kind, "00112233445566778899aabbccddeeff");
                }
            }
            let error = check_identity_at(&roots, &database, 20, None).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(super::volume_path(roots[discarded].0)),
                "{error}"
            );
            assert!(error.to_string().contains("volume adopt"), "{error}");
            assert_eq!(fs::read_dir(&roots[discarded].1).unwrap().count(), 0);
            let connection = thala_store::connection::open_checked(
                &database,
                &crate::cli::current_schema_range(),
                true,
            )
            .unwrap();
            let name = match discarded {
                1 => "git",
                2 => "claim",
                _ => "releases",
            };
            adopt_volume_at(&roots, &connection, name, None, || Ok(())).unwrap();
            let expected = if discarded == 3 {
                // No Core exists on the replacement releases volume yet. Keep bootstrap
                // resumable so open_or_init seeds it without reinitializing the database.
                VolumeSetVerdict::ResumeInit {
                    key: VolumeSetKey("00112233445566778899aabbccddeeff".into()),
                }
            } else {
                VolumeSetVerdict::Ready
            };
            assert_eq!(
                check_identity_at(&roots, &database, 20, None).unwrap(),
                expected
            );
            if discarded == 3 {
                assert!(!roots[3].1.join("current").exists());
                // Repeated startup classification must retain the recovery state and DB.
                assert_eq!(
                    check_identity_at(&roots, &database, 30, None).unwrap(),
                    expected
                );
                assert_eq!(
                    connection
                        .query_row(
                            "SELECT volume_set_key, created_unix FROM volume_identity",
                            [],
                            |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
                        )
                        .unwrap(),
                    ("00112233445566778899aabbccddeeff".into(), 10)
                );
            }
        }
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

    #[test]
    fn s17c_2_volume_identity_lock_leaves_fresh_local_state_empty() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": directory.path(),
                "state_db": database,
                "runtime_root": directory.path(),
                "worktree_root": directory.path(),
                "isolation_root": directory.path(),
                "job_home_root": directory.path(),
                "skill_mount_root": directory.path(),
                "skills_root": directory.path(),
                "skill_cache_root": directory.path(),
                "credential_source_home": directory.path(),
                "monitor_endpoint": directory.path()
            },
            "repo_dir": directory.path(),
            "harness_tables": [], "persona_uids": {}, "core_uid": null,
            "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 1, "job_timeout_secs": {},
            "gate_timeout_secs": 1, "straggler_grace_secs": 1, "kill_grace_secs": 1,
            "retention_secs": 1, "tick_interval_ms": 1, "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {}
        }))
        .unwrap();
        let identity_locks = acquire_identity_locks(&config).unwrap();
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
        let verdict = super::check_identity(&config).unwrap();
        assert_eq!(verdict, VolumeSetVerdict::FreshInit);
        assert!(directory.path().join("volume-set.json").is_file());
        drop(identity_locks);
    }

    #[test]
    fn s17c_2_local_volume_identity_completes_only_with_matching_database_key() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let key = "00112233445566778899aabbccddeeff";
        let record_path = directory.path().join("volume-set.json");
        write_record_atomic(
            &record_path,
            &marker(key, VolumeSetStateKind::Initializing),
            None,
            0o600,
        )
        .unwrap();
        assert!(matches!(
            super::check_local_identity(directory.path(), &database, 20, None).unwrap(),
            VolumeSetVerdict::ResumeInit { .. }
        ));
        let connection = authority();
        let stored: String = connection
            .query_row("SELECT volume_set_key FROM volume_identity", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(stored, key);
        mark_local_complete(directory.path(), &VolumeSetKey(key.to_owned()), None).unwrap();
        let record = read_record(&record_path).unwrap().unwrap();
        assert_eq!(record.state, VolumeSetStateKind::Complete);
    }

    #[test]
    fn volume_adopt_only_trusts_shipped_schemas_from_six_even_when_newer_is_readable() {
        use thala_store::migrate::{migrate_with, MIGRATIONS};
        let latest = MIGRATIONS.last().unwrap().0;
        let current = authority();
        let key = VolumeSetKey("00112233445566778899aabbccddeeff".into());
        for version in 5..=latest + 1 {
            let root = tempfile::tempdir().unwrap();
            write_marker(
                root.path(),
                VolumeKind::Claim,
                "ffffffffffffffffffffffffffffffff",
            );
            let mut db = rusqlite::Connection::open(root.path().join("state.db")).unwrap();
            let end = MIGRATIONS.partition_point(|(n, _)| *n <= version);
            migrate_with(&mut db, &MIGRATIONS[..end], None).unwrap();
            db.execute(
                "INSERT INTO volume_identity VALUES (1, 'ffffffffffffffffffffffffffffffff', 10)",
                [],
            )
            .unwrap();
            if version > latest {
                db.execute(
                    "INSERT INTO schema_compat(version,min_reader,min_writer) VALUES (?1,6,6)",
                    [version],
                )
                .unwrap();
                db.pragma_update(None, "user_version", version).unwrap();
            }
            drop(db);
            let result = super::verify_discard_authority(root.path(), &current, &key);
            assert_eq!(
                result.is_ok(),
                (6..=latest).contains(&version),
                "schema {version}: {result:?}"
            );
        }
    }

    #[test]
    fn s17c_4_volume_adopt_discards_only_selected_volume_and_reuses_database_authority() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        for (kind, root) in &roots {
            let key = if *kind == VolumeKind::Claim {
                "ffffffffffffffffffffffffffffffff"
            } else {
                "00112233445566778899aabbccddeeff"
            };
            write_marker(root, *kind, key);
        }
        let claim_root = &roots[2].1;
        fs::write(claim_root.join("old-runtime.json"), b"discard me").unwrap();
        foreign_database(claim_root, None);
        let connection = authority();

        adopt_volume_at(&roots, &connection, "claim", None, || Ok(())).unwrap();

        assert!(!claim_root.join("old-runtime.json").exists());
        let adopted = read_record(&claim_root.join("volume-set.json"))
            .unwrap()
            .unwrap();
        assert_eq!(adopted.key.0, "00112233445566778899aabbccddeeff");
        assert_eq!(adopted.state, VolumeSetStateKind::Complete);
    }

    #[test]
    fn s17c_4_volume_adopt_refuses_unconfirmed_authority_without_discarding_data() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        for (kind, root) in &roots {
            let key = if *kind == VolumeKind::Git {
                "ffffffffffffffffffffffffffffffff"
            } else {
                "00112233445566778899aabbccddeeff"
            };
            write_marker(root, *kind, key);
        }
        let claim_root = &roots[2].1;
        fs::write(
            claim_root.join("preserve-until-authority-confirmed"),
            b"data",
        )
        .unwrap();
        let connection = authority();

        assert!(adopt_volume_at(&roots, &connection, "claim", None, || Ok(())).is_err());
        assert!(claim_root
            .join("preserve-until-authority-confirmed")
            .exists());
    }

    #[test]
    fn s17c_4_volume_adopt_retry_converges_after_interruption_before_marker_rename() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        for (kind, root) in &roots {
            let key = if *kind == VolumeKind::Claim {
                "ffffffffffffffffffffffffffffffff"
            } else {
                "00112233445566778899aabbccddeeff"
            };
            write_marker(root, *kind, key);
        }
        let claim_root = &roots[2].1;
        fs::write(claim_root.join("old-runtime.json"), b"discard me").unwrap();
        foreign_database(claim_root, None);
        let connection = authority();
        let interrupted = adopt_volume_at(&roots, &connection, "claim", None, || {
            Err(io::Error::other("simulated interruption after discard"))
        });
        assert!(interrupted.is_err());
        assert!(!claim_root.join("volume-set.json").exists());
        assert_eq!(fs::read_dir(claim_root).unwrap().count(), 0);

        adopt_volume_at(&roots, &connection, "claim", None, || Ok(())).unwrap();
        let adopted = read_record(&claim_root.join("volume-set.json"))
            .unwrap()
            .unwrap();
        assert_eq!(adopted.key.0, "00112233445566778899aabbccddeeff");
    }
}
