//! 資料庫開啟或初始化（規格 §5.2 第 5 步、§9.7）。

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;

use rusqlite::Transaction;
use thala_domain::ids::{BuildId, Seq};
use thala_domain::projection::{notification_event_id, MonitorCursor, NotificationKind};
use thala_domain::release::{ReleaseManifestRecord, VolumeSetKey, VolumeSetVerdict};
use thala_store::connection::{open_checked, StoreError};

use crate::config::{DaemonConfig, DeploymentKind};

pub(crate) fn managed_missing_marker_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "缺少 volume-set.json；受管 Local UID 不沿用 M3 相容資料庫",
    )
}

fn verify_local_missing_marker(connection: &rusqlite::Connection, managed: bool) -> io::Result<()> {
    if managed {
        return Err(managed_missing_marker_error());
    }
    if thala_store::facts::load_volume_identity(connection)
        .map_err(store_io)?
        .is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local state.db has volume_identity but /state/volume-set.json is missing",
        ));
    }
    Ok(())
}

/// Startup step 5 (§5.2): initialize only an initializing volume set.
pub fn open_or_init(
    config: &DaemonConfig,
    config_path: &Path,
    verdict: &VolumeSetVerdict,
    local_core_executable: Option<&Path>,
    _environment: &std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    let database = Path::new(&config.paths.state_db);
    let key = match verdict {
        VolumeSetVerdict::FreshInit => crate::volume::read_state_key(&config.paths.state_dir)?,
        VolumeSetVerdict::ResumeInit { key } => key.clone(),
        VolumeSetVerdict::Ready => {
            verify_core_database_ownership(config, false)?;
            verify_ready_identity(config, managed_local_uid(config)?.is_some())?;
            return Ok(());
        }
        VolumeSetVerdict::Refuse { detail } => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                detail.clone(),
            ))
        }
    };

    verify_core_database_ownership(config, true)?;
    let seeded_release = if config.seeds_builtin_release() {
        Some(crate::release_seed::seed_builtin(config)?)
    } else {
        None
    };
    match open_existing_if_ready(database, &key)? {
        Some(connection) => verify_identity(&connection, &key)?,
        None => run_core_init(
            config,
            config_path,
            &key,
            local_core_executable,
            _environment,
        )?,
    }

    verify_core_database_ownership(config, false)?;
    let connection =
        open_checked(database, &crate::cli::current_schema_range(), true).map_err(store_io)?;
    verify_identity(&connection, &key)?;
    if let Some((manifest, image_build_id)) = seeded_release {
        seed_release_records(&connection, &manifest, &image_build_id)?;
        #[cfg(feature = "test-support")]
        pause_after_supplement(&config.inherited_env)?;
        if config.deployment == DeploymentKind::Container {
            crate::volume::mark_complete(&config.paths.state_dir, &key, config.core_uid)?;
        } else {
            // Local 沿用 state_dir marker，不走容器的 VOLUME_ROOTS。
            crate::volume::mark_local_complete(
                Path::new(&config.paths.state_dir),
                &key,
                initialization_owner(config)?,
            )?;
        }
    } else {
        crate::volume::mark_local_complete(
            Path::new(&config.paths.state_dir),
            &key,
            initialization_owner(config)?,
        )?;
    }
    Ok(())
}

fn verify_ready_identity(config: &DaemonConfig, managed: bool) -> io::Result<()> {
    let local_key = if config.deployment == DeploymentKind::Container {
        None
    } else {
        let key = crate::volume::read_local_state_key(
            Path::new(&config.paths.state_dir),
            initialization_owner(config)?,
        )?;
        if managed && key.is_none() {
            return Err(managed_missing_marker_error());
        }
        key
    };
    let connection = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(store_io)?;
    if config.deployment == DeploymentKind::Container {
        verify_identity(
            &connection,
            &crate::volume::read_state_key(&config.paths.state_dir)?,
        )
    } else if let Some(key) = local_key {
        verify_identity(&connection, &key)
    } else {
        verify_local_missing_marker(&connection, false)
    }
}

fn verify_core_database_ownership(config: &DaemonConfig, allow_missing: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        verify_core_database_ownership_with_owner(
            config,
            allow_missing,
            initialization_owner(config)?,
            managed_local_uid(config)?.is_some(),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = allow_missing;
        if config.deployment == DeploymentKind::Local {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "container Core UID ownership is unavailable on this platform",
        ))
    }
}

#[cfg(all(test, unix))]
fn verify_core_database_ownership_with_root(
    config: &DaemonConfig,
    allow_missing: bool,
    root: bool,
) -> io::Result<()> {
    verify_core_database_ownership_with_owner(
        config,
        allow_missing,
        core_init_owner(config, root)?,
        managed_local_uid_with_root(config, root)?.is_some(),
    )
}

#[cfg(unix)]
fn verify_core_database_ownership_with_owner(
    config: &DaemonConfig,
    allow_missing: bool,
    owner: Option<(u32, u32)>,
    managed: bool,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Some((uid, gid)) = owner else {
        return Ok(());
    };
    let state = Path::new(&config.paths.state_dir);
    let state_metadata = fs::symlink_metadata(state)?;
    if !state_metadata.file_type().is_dir()
        || (state_metadata.uid(), state_metadata.gid()) != (uid, gid)
        || state_metadata.permissions().mode() & 0o7777 != 0o700
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Core UID {uid}:{gid} requires state directory {} owned by Core with mode 0700",
                state.display()
            ),
        ));
    }
    if managed {
        verify_database_files_with_policy(
            Path::new(&config.paths.state_db),
            (uid, gid),
            allow_missing,
            config.deployment,
            true,
        )
    } else {
        verify_database_files(
            Path::new(&config.paths.state_db),
            (uid, gid),
            allow_missing,
            config.deployment,
        )
    }
}

#[cfg(unix)]
fn verify_database_files(
    database: &Path,
    (uid, gid): (u32, u32),
    allow_missing: bool,
    deployment: DeploymentKind,
) -> io::Result<()> {
    verify_database_files_with_policy(database, (uid, gid), allow_missing, deployment, false)
}

#[cfg(unix)]
fn verify_database_files_with_policy(
    database: &Path,
    (uid, gid): (u32, u32),
    allow_missing: bool,
    deployment: DeploymentKind,
    managed: bool,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let mut database_exists = false;
    let mut files = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut path = database.as_os_str().to_os_string();
        path.push(suffix);
        let path = PathBuf::from(path);
        let label = if suffix.is_empty() {
            "state database"
        } else {
            "state database sidecar"
        };
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if suffix.is_empty() && !allow_missing {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "state database must be initialized by Core before daemon startup",
                    ));
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{label} is not a regular file"),
            ));
        }
        if (metadata.uid(), metadata.gid()) != (uid, gid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{label} owner does not match Core UID"),
            ));
        }
        if suffix.is_empty() {
            database_exists = true;
            let mode = metadata.permissions().mode() & 0o7777;
            if mode != 0o600 && (managed || deployment == DeploymentKind::Container) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("state database mode is {mode:04o}, expected 0600"),
                ));
            }
        } else if !database_exists {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "state database sidecar exists without state database",
            ));
        }
        if deployment == DeploymentKind::Local && !managed {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)?;
            let opened = file.metadata()?;
            if !opened.file_type().is_file()
                || (opened.uid(), opened.gid()) != (uid, gid)
                || (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino())
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{label} changed while checking Core UID ownership"),
                ));
            }
            if opened.permissions().mode() & 0o7777 != 0o600 {
                files.push(file);
            }
        }
    }
    // M3 Local databases were created by SQLite under the inherited umask. Validate
    // the entire set before changing permissions, then chmod only verified handles
    // as Core. Keeping the inodes also preserves live SQLite connections and locks.
    if !files.is_empty() {
        let tighten = || {
            for file in files {
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            Ok(())
        };
        if crate::platform::unix::is_root()
            && crate::platform::unix::current_uid_gid() != (uid, gid)
        {
            crate::platform::unix::run_as_uid(uid, gid, tighten)?;
        } else {
            tighten()?;
        }
    }
    Ok(())
}

/// Core-only entry point for `thala-core --init --volume-set-key`.
pub fn initialize(config: &DaemonConfig, key: &VolumeSetKey) -> io::Result<()> {
    let database = Path::new(&config.paths.state_db);
    prepare_database_file(database, initialization_owner(config)?)?;
    let created_unix = unix_now()?;
    let seed =
        |transaction: &Transaction<'_>| seed_init_transaction(transaction, key, created_unix);
    let connection = thala_store::connection::open_for_migration(database, None, Some(&seed))
        .map_err(store_io)?;
    drop(connection);
    Ok(())
}

fn open_existing_if_ready(
    database: &Path,
    key: &VolumeSetKey,
) -> io::Result<Option<thala_store::connection::StoreConnectionReceipt>> {
    match fs::symlink_metadata(database) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file", database.display()),
        )),
        Ok(_) => match open_checked(database, &crate::cli::current_schema_range(), true) {
            Ok(connection) => {
                verify_identity(&connection, key)?;
                Ok(Some(connection))
            }
            Err(
                StoreError::SchemaNeedsMigration { db: 0, .. }
                | StoreError::SchemaNewerThanBinary { db: 0, .. },
            ) => Ok(None),
            Err(error) => Err(store_io(error)),
        },
    }
}

fn verify_identity(connection: &rusqlite::Connection, key: &VolumeSetKey) -> io::Result<()> {
    let identity = thala_store::facts::load_volume_identity(connection).map_err(store_io)?;
    if identity.as_ref().map(|(stored, _)| stored) != Some(key) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state.db volume_identity 與 volume-set.json 不符",
        ));
    }
    Ok(())
}

pub(crate) fn initialization_owner(config: &DaemonConfig) -> io::Result<Option<(u32, u32)>> {
    #[cfg(unix)]
    let root = crate::platform::unix::is_root();
    #[cfg(not(unix))]
    let root = false;
    core_init_owner(config, root)
}

pub(crate) fn managed_local_uid(config: &DaemonConfig) -> io::Result<Option<(u32, u32)>> {
    #[cfg(target_os = "linux")]
    let root = crate::platform::unix::is_root();
    #[cfg(not(target_os = "linux"))]
    let root = false;
    managed_local_uid_with_root(config, root)
}

pub(crate) fn managed_local_uid_with_root(
    config: &DaemonConfig,
    root: bool,
) -> io::Result<Option<(u32, u32)>> {
    if config.deployment != DeploymentKind::Local || !config.seeds_builtin_release() {
        return Ok(None);
    }
    core_init_owner(config, root)
}

fn core_init_owner(config: &DaemonConfig, root: bool) -> io::Result<Option<(u32, u32)>> {
    if config.deployment == DeploymentKind::Container {
        return config.core_uid.map(Some).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "container Core UID is required")
        });
    }
    Ok(if root && !config.persona_uids.is_empty() {
        config.core_uid
    } else {
        None
    })
}

#[cfg(feature = "test-support")]
fn pause_after_supplement(
    environment: &std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    let Some(directory) = environment.get("THALA_TEST_BOOTSTRAP_PAUSE_AFTER_SUPPLEMENT") else {
        return Ok(());
    };
    let directory = Path::new(directory);
    fs::write(directory.join("after-supplement.paused"), b"paused\n")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !directory.join("after-supplement.release").is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "bootstrap supplementary pause timed out",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

fn seed_release_records(
    connection: &rusqlite::Connection,
    manifest: &ReleaseManifestRecord,
    image_build_id: &BuildId,
) -> io::Result<()> {
    thala_store::write::record_release_manifest(connection, manifest).map_err(store_io)?;
    thala_store::write::record_image_builtin_release(connection, image_build_id, &manifest.release)
        .map_err(store_io)?;
    let adoptions = thala_store::facts::load_image_adoptions(connection).map_err(store_io)?;
    if let Some((_, adopted_image, adopted_release, _)) = adoptions.last() {
        if adopted_image == &image_build_id.0.to_string() && adopted_release == &manifest.release {
            return Ok(());
        }
        // A crash after supplementing but before marking the volumes complete may
        // be resumed by a different image. Its release has now actually been seeded.
    }
    thala_store::write::record_image_adoption(connection, image_build_id, &manifest.release, None)
        .map_err(store_io)?;
    Ok(())
}

fn run_core_init(
    config: &DaemonConfig,
    config_path: &Path,
    key: &VolumeSetKey,
    local_core_executable: Option<&Path>,
    _environment: &std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    let executable = if config.seeds_builtin_release() {
        Path::new(&config.paths.release_root)
            .join("current")
            .join("thala-core")
    } else {
        local_core_executable
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Local Core path is required")
            })?
            .to_path_buf()
    };
    let mut command = Command::new(&executable);
    command.env_clear();
    command
        .arg("--config")
        .arg(config_path)
        .arg("--init")
        .arg("--volume-set-key")
        .arg(&key.0)
        .env("THALA_CONFIG", config_path);
    crate::storage_fault::configure_core_run_dir(&mut command, config);
    #[cfg(feature = "test-support")]
    for name in [
        "THALA_CRASH_POINT",
        "THALA_TEST_CRASH_AT",
        "THALA_TEST_PAUSE_AT",
        "THALA_TEST_PAUSE_DIR",
    ] {
        if let Some(value) = _environment.get(name) {
            command.env(name, value);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Some((uid, gid)) = initialization_owner(config)? {
            command.uid(uid).gid(gid);
        }
    }
    let status = command.status().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            io::Error::new(
                error.kind(),
                format!("Core executable does not exist: {}", executable.display()),
            )
        } else {
            error
        }
    })?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "Core --init failed with status {status}"
        )));
    }
    Ok(())
}

fn prepare_database_file(database: &Path, core_uid: Option<(u32, u32)>) -> io::Result<()> {
    match fs::symlink_metadata(database) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(database)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            file.sync_all()?;
            Ok(())
        }
        Err(error) => Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file", database.display()),
        )),
        Ok(_metadata) => {
            // Secure a version-zero file and any crash-left sidecars before SQLite
            // opens them; otherwise new WAL/SHM files inherit the legacy DB mode.
            #[cfg(unix)]
            verify_database_files(
                database,
                core_uid.unwrap_or_else(crate::platform::unix::current_uid_gid),
                false,
                DeploymentKind::Local,
            )?;
            #[cfg(not(unix))]
            let _ = core_uid;
            match open_checked(database, &crate::cli::current_schema_range(), false) {
                Err(
                    StoreError::SchemaNeedsMigration { db: 0, .. }
                    | StoreError::SchemaNewerThanBinary { db: 0, .. },
                ) => {}
                Err(StoreError::SchemaNeedsMigration { db, .. }) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--init only accepts an uninitialized database; user_version={db}"),
                    ));
                }
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--init only accepts an uninitialized database; user_version is initialized",
                    ));
                }
                Err(error) => return Err(store_io(error)),
            }
            Ok(())
        }
    }
}

fn seed_init_transaction(
    transaction: &Transaction<'_>,
    key: &VolumeSetKey,
    created_unix: u64,
) -> Result<(), StoreError> {
    let opened_seq = thala_store::seq::next_seq(transaction)?;
    transaction.execute(
        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
         VALUES (?1, 'intake_closed', 'initialization', 'initial container initialization', ?2)",
        rusqlite::params![format!("intake_closed:{opened_seq}"), opened_seq],
    )?;
    let previous_cursor: i64 = transaction.query_row(
        "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'notifications'), 0)",
        [],
        |row| row.get(0),
    )?;
    let notification_id = notification_event_id(
        NotificationKind::DispatchGateChanged,
        None,
        Seq(u64::try_from(opened_seq).map_err(|_| {
            StoreError::InvalidData("initial gate sequence is negative".to_owned())
        })?),
        0,
        MonitorCursor(previous_cursor),
    );
    let created_unix = i64::try_from(created_unix).map_err(|_| {
        StoreError::InvalidData("volume identity time exceeds SQLite INTEGER".to_owned())
    })?;
    transaction.execute(
        "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
         VALUES (NULL, 'dispatch_gate_changed', ?1, ?2, ?3)",
        rusqlite::params![opened_seq, notification_id, created_unix],
    )?;
    transaction.execute(
        "INSERT INTO volume_identity(singleton, volume_set_key, created_unix)
         VALUES (1, ?1, ?2)",
        rusqlite::params![key.0, created_unix],
    )?;
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::CoreInitBeforeCommit);
    Ok(())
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
    use super::{initialize, run_core_init, seed_init_transaction, verify_identity};
    use crate::config::DaemonConfig;
    use std::path::Path;

    use rusqlite::Transaction;
    use thala_domain::release::VolumeSetKey;
    use thala_store::connection::StoreError;

    #[test]
    fn managed_local_ready_requires_marker() {
        let directory = tempfile::tempdir().unwrap();
        let connection =
            thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
        let error = super::verify_local_missing_marker(&connection, true).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("volume-set.json"));
        super::verify_local_missing_marker(&connection, false).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn managed_ready_missing_marker_rejects_zero_version_before_open() {
        let fixture = managed_fixture(Some(false), b"synthetic core binary");
        let config = &fixture.config;
        std::fs::remove_file(Path::new(&config.paths.state_dir).join("volume-set.json")).unwrap();
        let connection = rusqlite::Connection::open(&config.paths.state_db).unwrap();
        connection.pragma_update(None, "user_version", 0).unwrap();
        drop(connection);
        let error = super::verify_ready_identity(config, true).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("volume-set.json"));
    }

    #[cfg(unix)]
    #[test]
    fn s17c_2_r14_local_legacy_database_and_sidecars_tighten_without_replacing_data() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let key = VolumeSetKey("00112233445566778899aabbccddeeff".into());
        let seed = |transaction: &Transaction<'_>| seed_init_transaction(transaction, &key, 1);
        let connection =
            thala_store::connection::open_for_migration(&database, None, Some(&seed)).unwrap();
        let owner = crate::platform::unix::current_uid_gid();
        let files: Vec<_> = ["", "-wal", "-shm"]
            .into_iter()
            .map(|suffix| {
                let path = directory.path().join(format!("state.sqlite{suffix}"));
                // Reproduce SQLite's M3 creation mode independently of the test runner's umask.
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
                let inode = std::fs::metadata(&path).unwrap().ino();
                (path, inode)
            })
            .collect();

        super::verify_database_files(
            &database,
            owner,
            false,
            crate::config::DeploymentKind::Local,
        )
        .unwrap();
        for (path, inode) in &files {
            let metadata = std::fs::symlink_metadata(path).unwrap();
            assert_eq!(metadata.mode() & 0o7777, 0o600, "{}", path.display());
            assert_eq!((metadata.uid(), metadata.gid()), owner);
            assert_eq!(
                metadata.ino(),
                *inode,
                "startup must keep the existing file"
            );
        }
        verify_identity(&connection, &key).unwrap();
        assert_eq!(connection.query_row("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL", [], |row| row.get::<_, u32>(0)).unwrap(), 1);
        drop(connection);
        // WAL and SHM recreated on reopen must inherit the secured DB's mode.
        let reopened = thala_store::connection::open_checked(
            &database,
            &crate::cli::current_schema_range(),
            true,
        )
        .unwrap();
        verify_identity(&reopened, &key).unwrap();
        for (path, _) in files {
            assert_eq!(std::fs::metadata(path).unwrap().mode() & 0o7777, 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn s17c_2_r14_local_sidecars_tighten_even_when_database_is_already_private() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        std::fs::write(&database, b"database").unwrap();
        std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o600)).unwrap();
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = directory.path().join(format!("state.sqlite{suffix}"));
            std::fs::write(&sidecar, b"sidecar").unwrap();
            std::fs::set_permissions(sidecar, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        super::verify_database_files(
            &database,
            crate::platform::unix::current_uid_gid(),
            false,
            crate::config::DeploymentKind::Local,
        )
        .unwrap();
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = directory.path().join(format!("state.sqlite{suffix}"));
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o7777,
                0o600
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn s17c_2_r14_local_database_rejects_foreign_owner_symlink_and_non_file_before_chmod() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let target = directory.path().join("untouched");
        std::fs::write(&target, b"do not change").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let owner = crate::platform::unix::current_uid_gid();
        for suffix in ["", "-wal", "-shm", "-journal"] {
            for kind in ["uid", "gid", "symlink", "directory"] {
                std::fs::write(&database, b"database").unwrap();
                std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o644))
                    .unwrap();
                let path = directory.path().join(format!("state.sqlite{suffix}"));
                if path.exists() {
                    std::fs::remove_file(&path).unwrap();
                }
                let expected_owner = match kind {
                    "uid" | "gid" => {
                        std::fs::hard_link(&target, &path).unwrap();
                        if kind == "uid" {
                            (owner.0 + 1, owner.1)
                        } else {
                            (owner.0, owner.1 + 1)
                        }
                    }
                    "symlink" => {
                        symlink(&target, &path).unwrap();
                        owner
                    }
                    "directory" => {
                        std::fs::create_dir(&path).unwrap();
                        owner
                    }
                    _ => unreachable!(),
                };
                assert!(
                    super::verify_database_files(
                        &database,
                        expected_owner,
                        false,
                        crate::config::DeploymentKind::Local,
                    )
                    .is_err(),
                    "accepted {suffix} {kind}"
                );
                assert_eq!(
                    std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
                    0o644
                );
                assert_eq!(std::fs::read(&target).unwrap(), b"do not change");
                if kind == "directory" {
                    std::fs::remove_dir(&path).unwrap();
                } else {
                    std::fs::remove_file(&path).unwrap();
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn s17c_2_r14_core_init_database_and_recreated_sidecars_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        super::prepare_database_file(&database, None).unwrap();
        let connection =
            thala_store::connection::open_for_migration(&database, None, None).unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let path = directory.path().join(format!("state.sqlite{suffix}"));
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o7777,
                0o600
            );
        }
        drop(connection);
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_existing_version_zero() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        drop(rusqlite::Connection::open(&database).unwrap());
        let key = VolumeSetKey("00112233445566778899aabbccddeeff".into());
        assert!(super::open_existing_if_ready(&database, &key)
            .unwrap()
            .is_none());
        let db = rusqlite::Connection::open(&database).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            0
        );
        drop(db);
        super::prepare_database_file(&database, None).unwrap();
        let seed = |transaction: &Transaction<'_>| seed_init_transaction(transaction, &key, 1);
        let connection =
            thala_store::connection::open_for_migration(&database, None, Some(&seed)).unwrap();
        verify_identity(&connection, &key).unwrap();
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        assert_eq!(connection.query_row("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL", [], |row| row.get::<_, u32>(0)).unwrap(), 1);
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_core_reopens_version_zero() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        drop(rusqlite::Connection::open(&database).unwrap());
        super::prepare_database_file(&database, None).unwrap();
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_image_changes_after_supplement() {
        use thala_domain::digest::Digest;
        use thala_domain::ids::BuildId;
        use thala_domain::release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord};

        let directory = tempfile::tempdir().unwrap();
        let key = VolumeSetKey("00112233445566778899aabbccddeeff".into());
        let seed = |transaction: &Transaction<'_>| seed_init_transaction(transaction, &key, 1);
        let connection = thala_store::connection::open_for_migration(
            &directory.path().join("state.db"),
            None,
            Some(&seed),
        )
        .unwrap();
        for byte in [1, 2, 2] {
            let manifest = ReleaseManifestRecord {
                format_version: 1,
                release: ReleaseId(format!("{byte:016x}")),
                source_tree: Some(BuildId(Digest([byte; 32]))),
                binary_sha256: Digest([byte; 32]),
                schema_version: 5,
                daemon_protocol: 1,
                monitor_wire: 3,
                envelope_format: 1,
                terminal_contract: 1,
                stage_contract: 1,
                build_flavor: BuildFlavorKind::Release,
            };
            super::seed_release_records(&connection, &manifest, &BuildId(Digest([byte; 32])))
                .unwrap();
        }
        let adoptions = thala_store::facts::load_image_adoptions(&connection).unwrap();
        assert_eq!(adoptions.len(), 2);
        assert_eq!(
            adoptions.last().unwrap().2,
            ReleaseId("0000000000000002".into())
        );
        assert_eq!(adoptions.last().unwrap().1, "02".repeat(32));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_supplement_pause() {
        let directory = tempfile::tempdir().unwrap();
        let environment = std::collections::BTreeMap::from([(
            "THALA_TEST_BOOTSTRAP_PAUSE_AFTER_SUPPLEMENT".to_owned(),
            directory.path().to_string_lossy().into_owned(),
        )]);
        let thread = std::thread::spawn(move || super::pause_after_supplement(&environment));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !directory.path().join("after-supplement.paused").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "pause handshake was never published"
            );
            std::thread::yield_now();
        }
        assert!(
            !thread.is_finished(),
            "daemon must stay paused until explicitly released"
        );
        std::fs::write(
            directory.path().join("after-supplement.release"),
            b"release",
        )
        .unwrap();
        thread.join().unwrap().unwrap();
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let key = VolumeSetKey("00112233445566778899aabbccddeeff".to_owned());
        let seed = |transaction: &Transaction<'_>| seed_init_transaction(transaction, &key, 1);
        let receipt =
            thala_store::connection::open_for_migration(&database, None, Some(&seed)).unwrap();
        let user_version: u32 = receipt
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(
            user_version,
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        let gate_count: u32 = receipt
            .query_row(
                "SELECT count(*) FROM dispatch_gates WHERE reason = 'intake_closed' AND closed_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let identity: String = receipt
            .query_row(
                "SELECT volume_set_key FROM volume_identity WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(gate_count, 1);
        assert_eq!(identity, key.0);
        drop(receipt);

        let aborted_database = directory.path().join("aborted.db");
        let fail_after_seed = |transaction: &Transaction<'_>| -> Result<(), StoreError> {
            seed_init_transaction(transaction, &key, 1)?;
            Err(StoreError::InvalidData("expected rollback".to_owned()))
        };
        let error = thala_store::connection::open_for_migration(
            &aborted_database,
            None,
            Some(&fail_after_seed),
        );
        let error = match error {
            Ok(_) => panic!("expected seed failure"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("expected rollback"));
        let connection = rusqlite::Connection::open(Path::new(&aborted_database)).unwrap();
        let user_version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, 0);
    }

    #[cfg(unix)]
    #[test]
    fn s17c_2_local_fresh_state_configured_uid_uses_actual_initialization_owner() {
        use std::os::unix::fs::MetadataExt;
        let directory = tempfile::tempdir().unwrap();
        let state_dir = directory.path().join("state");
        std::fs::create_dir(&state_dir).unwrap();
        let state_dir_text = state_dir.to_string_lossy().into_owned();
        let database = state_dir.join("state.db");
        let config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": state_dir_text,
                "state_db": database.to_string_lossy(),
                "runtime_root": directory.path().join("runtime").to_string_lossy(),
                "worktree_root": directory.path().join("worktrees").to_string_lossy(),
                "isolation_root": directory.path().join("isolation").to_string_lossy(),
                "job_home_root": directory.path().join("homes").to_string_lossy(),
                "skill_mount_root": directory.path().join("skill-mounts").to_string_lossy(),
                "skills_root": directory.path().join("skills").to_string_lossy(),
                "skill_cache_root": directory.path().join("skill-cache").to_string_lossy(),
                "credential_source_home": directory.path().join("credentials").to_string_lossy(),
                "monitor_endpoint": directory.path().join("monitor").to_string_lossy()
            },
            "repo_dir": directory.path().join("repo").to_string_lossy(),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": [23004, 23004],
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "local"
        }))
        .unwrap();
        let owner = crate::platform::unix::current_uid_gid();
        assert_ne!(config.core_uid.unwrap(), owner);
        let verdict = crate::volume::check_identity(&config).unwrap();
        assert_eq!(verdict, thala_domain::release::VolumeSetVerdict::FreshInit);
        let marker = state_dir.join("volume-set.json");
        let metadata = std::fs::metadata(&marker).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), owner);
        let key = crate::volume::read_state_key(&config.paths.state_dir).unwrap();
        // Keep an existing version 0 file so Core's own ownership check is exercised too.
        drop(rusqlite::Connection::open(&database).unwrap());
        initialize(&config, &key).unwrap();
        super::open_or_init(
            &config,
            &directory.path().join("daemon.json"),
            &verdict,
            None,
            &std::collections::BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            crate::volume::check_identity(&config).unwrap(),
            thala_domain::release::VolumeSetVerdict::Ready
        );
        super::open_or_init(
            &config,
            &directory.path().join("daemon.json"),
            &thala_domain::release::VolumeSetVerdict::Ready,
            None,
            &std::collections::BTreeMap::new(),
        )
        .unwrap();
        let metadata = std::fs::metadata(marker).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), owner);
    }

    #[test]
    fn s17c_2_local_fresh_state_uses_core_init_and_completes_volume_identity() {
        let directory = tempfile::tempdir().unwrap();
        let state_dir = directory.path().join("state");
        std::fs::create_dir(&state_dir).unwrap();
        let state_dir_text = state_dir.to_string_lossy().into_owned();
        let database = state_dir.join("state.db");
        let config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": state_dir_text,
                "state_db": database.to_string_lossy(),
                "runtime_root": directory.path().join("runtime").to_string_lossy(),
                "worktree_root": directory.path().join("worktrees").to_string_lossy(),
                "isolation_root": directory.path().join("isolation").to_string_lossy(),
                "job_home_root": directory.path().join("homes").to_string_lossy(),
                "skill_mount_root": directory.path().join("skill-mounts").to_string_lossy(),
                "skills_root": directory.path().join("skills").to_string_lossy(),
                "skill_cache_root": directory.path().join("skill-cache").to_string_lossy(),
                "credential_source_home": directory.path().join("credentials").to_string_lossy(),
                "monitor_endpoint": directory.path().join("monitor").to_string_lossy()
            },
            "repo_dir": directory.path().join("repo").to_string_lossy(),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "local"
        }))
        .unwrap();
        #[cfg(unix)]
        {
            let mut separated = config.clone();
            separated.core_uid = Some((23003, 23003));
            separated
                .persona_uids
                .insert(thala_domain::persona::Persona::Builder, (24100, 24100));
            assert_eq!(
                super::core_init_owner(&separated, true).unwrap(),
                Some((23003, 23003))
            );
            assert_eq!(super::core_init_owner(&separated, false).unwrap(), None);
        }
        let verdict = crate::volume::check_identity(&config).unwrap();
        assert!(matches!(
            verdict,
            thala_domain::release::VolumeSetVerdict::FreshInit
        ));
        let key = crate::volume::read_state_key(&config.paths.state_dir).unwrap();
        let missing_core = directory.path().join("missing-thala-core");
        let missing_error = run_core_init(
            &config,
            &directory.path().join("daemon.json"),
            &key,
            Some(&missing_core),
            &std::collections::BTreeMap::new(),
        )
        .unwrap_err();
        assert_eq!(missing_error.kind(), std::io::ErrorKind::NotFound);
        assert!(missing_error
            .to_string()
            .contains(missing_core.to_string_lossy().as_ref()));

        initialize(&config, &key).unwrap();

        let connection = thala_store::connection::open_checked(
            &database,
            &crate::cli::current_schema_range(),
            true,
        )
        .unwrap();
        verify_identity(&connection, &key).unwrap();
        let gate_count: u32 = connection
            .query_row(
                "SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(gate_count, 1);
        crate::volume::mark_local_complete(&state_dir, &key, None).unwrap();
        assert!(matches!(
            crate::volume::check_identity(&config).unwrap(),
            thala_domain::release::VolumeSetVerdict::Ready
        ));
    }

    #[cfg(unix)]
    #[test]
    fn managed_database_preserves_files_and_rejects_invalid_entries() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let owner = crate::platform::unix::current_uid_gid();
        let paths: Vec<_> = ["", "-wal", "-shm"]
            .iter()
            .map(|s| dir.path().join(format!("state.db{s}")))
            .collect();
        for path in &paths {
            std::fs::write(path, b"synthetic").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let before: Vec<_> = paths
            .iter()
            .map(|p| std::fs::metadata(p).unwrap().ino())
            .collect();
        let check = || {
            super::verify_database_files_with_policy(
                &db,
                owner,
                false,
                crate::config::DeploymentKind::Local,
                true,
            )
        };
        let error = check().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("0644") && error.to_string().contains("0600"));
        for (path, inode) in paths.iter().zip(before) {
            let metadata = std::fs::metadata(path).unwrap();
            assert_eq!(
                (
                    metadata.mode() & 0o7777,
                    metadata.ino(),
                    metadata.uid(),
                    metadata.gid()
                ),
                (0o644, inode, owner.0, owner.1)
            );
            assert_eq!(std::fs::read(path).unwrap(), b"synthetic");
        }
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o600)).unwrap();
        check().unwrap();
        for path in &paths[1..] {
            assert_eq!(std::fs::metadata(path).unwrap().mode() & 0o7777, 0o644);
        }
        let before_owner_check: Vec<_> = paths
            .iter()
            .map(|path| {
                let metadata = std::fs::metadata(path).unwrap();
                (
                    metadata.mode(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.ino(),
                    std::fs::read(path).unwrap(),
                )
            })
            .collect();
        let error = super::verify_database_files_with_policy(
            &db,
            (owner.0.wrapping_add(1), owner.1),
            false,
            crate::config::DeploymentKind::Local,
            true,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        for (path, before) in paths.iter().zip(before_owner_check) {
            let metadata = std::fs::metadata(path).unwrap();
            assert_eq!(
                (
                    metadata.mode(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.ino(),
                    std::fs::read(path).unwrap()
                ),
                before
            );
        }
        let target = dir.path().join("target");
        std::fs::write(&target, b"target").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_file(&paths[1]).unwrap();
        symlink(&target, &paths[1]).unwrap();
        assert!(check().is_err());
        assert_eq!(std::fs::metadata(&target).unwrap().mode() & 0o7777, 0o644);
        assert_eq!(std::fs::read(&target).unwrap(), b"target");
        std::fs::remove_file(&paths[1]).unwrap();
        std::fs::create_dir(&paths[1]).unwrap();
        assert!(check().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn managed_database_owner_wiring() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let fixture = managed_fixture(Some(true), b"binary");
        let mut config = fixture.config;
        config.core_uid = Some(crate::platform::unix::current_uid_gid());
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (24100, 24100));
        std::fs::set_permissions(
            &config.paths.state_dir,
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let db = Path::new(&config.paths.state_db);
        std::fs::write(db, b"synthetic").unwrap();
        std::fs::set_permissions(db, std::fs::Permissions::from_mode(0o644)).unwrap();
        let inode = std::fs::metadata(db).unwrap().ino();
        assert!(super::verify_core_database_ownership_with_root(&config, false, true).is_err());
        assert_eq!(std::fs::metadata(db).unwrap().mode() & 0o7777, 0o644);
        super::verify_core_database_ownership_with_root(&config, false, false).unwrap();
        assert_eq!(std::fs::metadata(db).unwrap().mode() & 0o7777, 0o644);
        config.managed_release = false;
        super::verify_core_database_ownership_with_root(&config, false, true).unwrap();
        assert_eq!(
            (
                std::fs::metadata(db).unwrap().mode() & 0o7777,
                std::fs::metadata(db).unwrap().ino()
            ),
            (0o600, inode)
        );
        std::fs::set_permissions(db, std::fs::Permissions::from_mode(0o644)).unwrap();
        config.deployment = crate::config::DeploymentKind::Container;
        assert!(super::verify_core_database_ownership_with_root(&config, false, true).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_uid_matrix() {
        let mut config = managed_fixture(Some(true), b"binary").config;
        config.core_uid = Some((23003, 23003));
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (24100, 24100));
        assert_eq!(
            super::managed_local_uid_with_root(&config, true).unwrap(),
            config.core_uid
        );
        assert_eq!(
            super::managed_local_uid_with_root(&config, false).unwrap(),
            None
        );
        config.persona_uids.clear();
        assert_eq!(
            super::managed_local_uid_with_root(&config, true).unwrap(),
            None
        );
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (24100, 24100));
        config.managed_release = false;
        assert_eq!(
            super::managed_local_uid_with_root(&config, true).unwrap(),
            None
        );
        config.deployment = crate::config::DeploymentKind::Container;
        assert_eq!(
            super::managed_local_uid_with_root(&config, true).unwrap(),
            None
        );
    }

    #[cfg(unix)]
    struct ManagedFixture {
        directory: tempfile::TempDir,
        config: DaemonConfig,
        key: VolumeSetKey,
        verdict: thala_domain::release::VolumeSetVerdict,
    }

    /// 合成的 Local 設定（同 UID）與 builtin release 目錄；`managed` 對應 managed_release。
    #[cfg(unix)]
    fn managed_fixture(managed: Option<bool>, manifest_binary: &[u8]) -> ManagedFixture {
        use sha2::{Digest as _, Sha256};
        use std::os::unix::fs::PermissionsExt;
        use thala_domain::digest::Digest;
        use thala_domain::release::BuildFlavorKind;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let program = root.join("program");
        std::fs::create_dir_all(program.join("bin")).unwrap();
        std::fs::create_dir_all(program.join("builtin-release")).unwrap();
        std::fs::create_dir_all(root.join("releases")).unwrap();
        std::fs::create_dir_all(root.join("state")).unwrap();
        let core = b"synthetic core binary";
        std::fs::write(program.join("bin/thala-core"), core).unwrap();
        std::fs::set_permissions(
            program.join("bin/thala-core"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        let sha = Digest(Sha256::digest(manifest_binary).into());
        let manifest = thala_domain::release::ReleaseManifestRecord {
            format_version: 1,
            release: thala_domain::release::ReleaseId(sha.to_string()[..16].to_owned()),
            source_tree: Some(thala_domain::ids::BuildId(Digest([7; 32]))),
            binary_sha256: sha,
            schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
            daemon_protocol: 1,
            monitor_wire: 3,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        std::fs::write(
            program.join("builtin-release/manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            program.join("builtin-release/image-build-id"),
            Digest([7; 32]).to_string(),
        )
        .unwrap();
        let text = |name: &str| root.join(name).to_string_lossy().into_owned();
        let mut raw = serde_json::json!({
            "paths": {
                "state_dir": text("state"),
                "state_db": text("state/state.db"),
                "program_root": program.to_string_lossy(),
                "release_root": text("releases"),
                "runtime_root": text("runtime"),
                "worktree_root": text("worktrees"),
                "isolation_root": text("isolation"),
                "job_home_root": text("homes"),
                "skill_mount_root": text("skill-mounts"),
                "skills_root": text("skills"),
                "skill_cache_root": text("skill-cache"),
                "credential_source_home": text("credentials"),
                "monitor_endpoint": text("monitor")
            },
            "repo_dir": text("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "local"
        });
        if let Some(value) = managed {
            raw["managed_release"] = serde_json::json!(value);
        }
        let config: DaemonConfig = serde_json::from_value(raw).unwrap();
        let verdict = crate::volume::check_identity(&config).unwrap();
        assert!(matches!(
            verdict,
            thala_domain::release::VolumeSetVerdict::FreshInit
        ));
        let key = crate::volume::read_state_key(&config.paths.state_dir).unwrap();
        // 資料庫先以 Core 初始化流程的等價步驟建立，open_or_init 只做種入與完成標記。
        initialize(&config, &key).unwrap();
        ManagedFixture {
            directory,
            config,
            key,
            verdict,
        }
    }

    #[cfg(unix)]
    fn run_open_or_init(fixture: &ManagedFixture) -> std::io::Result<()> {
        super::open_or_init(
            &fixture.config,
            &fixture.directory.path().join("daemon.json"),
            &fixture.verdict,
            None,
            &std::collections::BTreeMap::new(),
        )
    }

    #[cfg(unix)]
    fn adoption_count(config: &DaemonConfig) -> usize {
        let connection = thala_store::connection::open_checked(
            Path::new(&config.paths.state_db),
            &crate::cli::current_schema_range(),
            true,
        )
        .unwrap();
        thala_store::facts::load_image_adoptions(&connection)
            .unwrap()
            .len()
    }

    #[cfg(unix)]
    #[test]
    fn managed_init_runs_current_core_and_rejects_missing_current() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = managed_fixture(Some(true), b"synthetic core binary");
        let current = Path::new(&fixture.config.paths.release_root).join("current");
        std::fs::create_dir_all(&current).unwrap();
        let marker = fixture.directory.path().join("executed");
        let core = current.join("thala-core");
        std::fs::write(
            &core,
            format!("#!/bin/sh\nprintf executed > '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&core, std::fs::Permissions::from_mode(0o755)).unwrap();
        let invoke = || {
            run_core_init(
                &fixture.config,
                &fixture.directory.path().join("config"),
                &fixture.key,
                Some(Path::new("missing-local-core")),
                &std::collections::BTreeMap::new(),
            )
        };
        invoke().unwrap();
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "executed");
        std::fs::remove_file(core).unwrap();
        let error = invoke().unwrap_err();
        assert!(error.to_string().contains("Core"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn managed_release_same_uid_local_seeds_builtin_read_only_with_state_marker() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let fixture = managed_fixture(Some(true), b"synthetic core binary");
        assert!(fixture.config.seeds_builtin_release());
        run_open_or_init(&fixture).unwrap();

        let releases = Path::new(&fixture.config.paths.release_root);
        let current = std::fs::read_link(releases.join("current")).unwrap();
        let build = releases.join(&current);
        let owner = crate::platform::unix::current_uid_gid();
        for (name, mode) in [("", 0o555), ("thala-core", 0o555), ("manifest.json", 0o444)] {
            let metadata = std::fs::metadata(build.join(name)).unwrap();
            assert_eq!((metadata.uid(), metadata.gid()), owner, "{name}");
            assert_eq!(metadata.permissions().mode() & 0o7777, mode, "{name}");
        }
        assert_eq!(adoption_count(&fixture.config), 1);
        // 完成標記是 state_dir 的 volume-set.json，且 Ready。
        assert!(Path::new(&fixture.config.paths.state_dir)
            .join("volume-set.json")
            .is_file());
        assert!(matches!(
            crate::volume::check_identity(&fixture.config).unwrap(),
            thala_domain::release::VolumeSetVerdict::Ready
        ));
        // 還原寫入權限以利暫存目錄清理。
        std::fs::set_permissions(&build, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fixture.key;
    }

    #[cfg(unix)]
    #[test]
    fn managed_release_manifest_mismatch_is_refused_without_completing() {
        let fixture = managed_fixture(Some(true), b"a different core binary");
        let error = run_open_or_init(&fixture).unwrap_err();
        assert!(
            error.to_string().contains("binary_sha256"),
            "unexpected error: {error}"
        );
        assert!(!matches!(
            crate::volume::check_identity(&fixture.config).unwrap(),
            thala_domain::release::VolumeSetVerdict::Ready
        ));
        assert_eq!(adoption_count(&fixture.config), 0);
    }

    #[cfg(unix)]
    #[test]
    fn managed_release_unreadable_manifest_is_refused_with_reason() {
        let fixture = managed_fixture(Some(true), b"synthetic core binary");
        std::fs::remove_file(
            Path::new(&fixture.config.paths.program_root).join("builtin-release/manifest.json"),
        )
        .unwrap();
        let error = run_open_or_init(&fixture).unwrap_err();
        assert!(
            error.to_string().contains("manifest.json refused"),
            "unexpected error: {error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_without_managed_release_does_not_seed() {
        for managed in [None, Some(false)] {
            let fixture = managed_fixture(managed, b"synthetic core binary");
            assert!(!fixture.config.seeds_builtin_release());
            run_open_or_init(&fixture).unwrap();
            let releases = Path::new(&fixture.config.paths.release_root);
            assert_eq!(std::fs::read_dir(releases).unwrap().count(), 0);
            assert_eq!(adoption_count(&fixture.config), 0);
            assert!(matches!(
                crate::volume::check_identity(&fixture.config).unwrap(),
                thala_domain::release::VolumeSetVerdict::Ready
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn builtin_owner_covers_container_isolated_missing_fields_and_non_root() {
        use crate::config::DeploymentKind::{Container, Local};
        use crate::release_seed::builtin_owner_for;
        let current = (24100, 24100);
        let config = |deployment, core: bool, personas: bool| {
            let mut config = managed_fixture(Some(true), b"synthetic core binary").config;
            config.deployment = deployment;
            config.core_uid = core.then_some((23004, 23004));
            config.persona_uids = if personas {
                [(thala_domain::persona::Persona::Builder, (23001, 23001))].into()
            } else {
                Default::default()
            };
            config
        };
        assert_eq!(
            builtin_owner_for(&config(Container, false, false), false, current),
            (0, 0)
        );
        assert_eq!(
            builtin_owner_for(&config(Local, true, true), true, current),
            (0, 0)
        );
        for (core, personas, root) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            assert_eq!(
                builtin_owner_for(&config(Local, core, personas), root, current),
                current
            );
        }
    }

    /// 需要 root：只在主機第 14 步與 CI 執行；非 root 時明確跳過。
    #[cfg(unix)]
    #[test]
    fn managed_release_uid_isolated_local_seeds_root_owned_with_state_marker() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if !crate::platform::unix::is_root() {
            eprintln!("skip: requires root (UID isolation owner (0, 0))");
            return;
        }
        let mut fixture = managed_fixture(Some(true), b"synthetic core binary");
        fixture.config.core_uid = Some((0, 0));
        fixture.config.persona_uids =
            [(thala_domain::persona::Persona::Builder, (23001, 23001))].into();
        std::fs::set_permissions(
            &fixture.config.paths.state_dir,
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        run_open_or_init(&fixture).unwrap();

        let releases = Path::new(&fixture.config.paths.release_root);
        let build = releases.join(std::fs::read_link(releases.join("current")).unwrap());
        for name in ["", "thala-core", "manifest.json"] {
            let metadata = std::fs::metadata(build.join(name)).unwrap();
            assert_eq!((metadata.uid(), metadata.gid()), (0, 0), "{name}");
        }
        assert_eq!(adoption_count(&fixture.config), 1);
        assert!(Path::new(&fixture.config.paths.state_dir)
            .join("volume-set.json")
            .is_file());
        std::fs::set_permissions(&build, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
