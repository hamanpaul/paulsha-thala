//! 資料庫開啟或初始化（規格 §5.2 第 5 步、§9.7）。

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
use std::process::Command;

use rusqlite::Transaction;
use thala_domain::ids::{BuildId, Seq};
use thala_domain::projection::{notification_event_id, MonitorCursor, NotificationKind};
use thala_domain::release::{ReleaseManifestRecord, VolumeSetKey, VolumeSetVerdict};
use thala_store::connection::{open_checked, StoreError};

use crate::config::{DaemonConfig, DeploymentKind};

/// Startup step 5 (§5.2): initialize only an initializing container volume set.
pub fn open_or_init(
    config: &DaemonConfig,
    config_path: &Path,
    verdict: &VolumeSetVerdict,
    _environment: &std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let database = Path::new(&config.paths.state_db);
    let key = match verdict {
        VolumeSetVerdict::FreshInit => crate::volume::read_state_key(&config.paths.state_dir)?,
        VolumeSetVerdict::ResumeInit { key } => key.clone(),
        VolumeSetVerdict::Ready => {
            let connection = open_checked(database, &crate::cli::current_schema_range(), true)
                .map_err(store_io)?;
            verify_identity(
                &connection,
                &crate::volume::read_state_key(&config.paths.state_dir)?,
            )?;
            return Ok(());
        }
        VolumeSetVerdict::Refuse { detail } => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                detail.clone(),
            ))
        }
    };

    let (manifest, image_build_id) = crate::release_seed::seed_builtin()?;
    match open_existing_if_ready(database, &key)? {
        Some(connection) => verify_identity(&connection, &key)?,
        None => run_core_init(config, config_path, &key, _environment)?,
    }

    let connection =
        open_checked(database, &crate::cli::current_schema_range(), true).map_err(store_io)?;
    verify_identity(&connection, &key)?;
    seed_release_records(&connection, &manifest, &image_build_id)?;
    crate::volume::mark_complete(&config.paths.state_dir, &key, config.core_uid)?;
    Ok(())
}

/// Core-only entry point for `thala-core --init --volume-set-key`.
pub fn initialize(config: &DaemonConfig, key: &VolumeSetKey) -> io::Result<()> {
    if config.deployment != DeploymentKind::Container {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--init is available only for container deployment",
        ));
    }
    let database = Path::new(&config.paths.state_db);
    prepare_database_file(database, config.core_uid)?;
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
            Err(StoreError::SchemaNeedsMigration { db: 0, .. }) => Ok(None),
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
        return Ok(());
    }
    thala_store::write::record_image_adoption(connection, image_build_id, &manifest.release, None)
        .map_err(store_io)?;
    Ok(())
}

fn run_core_init(
    config: &DaemonConfig,
    config_path: &Path,
    key: &VolumeSetKey,
    _environment: &std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    let executable = Path::new(&config.paths.release_root)
        .join("current")
        .join("thala-core");
    let mut command = Command::new(&executable);
    command.env_clear();
    command
        .arg("--config")
        .arg(config_path)
        .arg("--init")
        .arg("--volume-set-key")
        .arg(&key.0)
        .env("THALA_CONFIG", config_path);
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
        let (uid, gid) = config.core_uid.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "container Core UID is required")
        })?;
        command.uid(uid).gid(gid);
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
            file.sync_all()?;
            Ok(())
        }
        Err(error) => Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file", database.display()),
        )),
        Ok(_metadata) => {
            match open_checked(database, &crate::cli::current_schema_range(), false) {
                Err(StoreError::SchemaNeedsMigration { db: 0, .. }) => {}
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
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                if core_uid.is_some_and(|(uid, _)| _metadata.uid() != uid) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "state database owner does not match Core UID",
                    ));
                }
                fs::set_permissions(database, fs::Permissions::from_mode(0o600))?;
            }
            #[cfg(not(unix))]
            let _ = core_uid;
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
    use super::seed_init_transaction;
    use std::path::Path;

    use rusqlite::Transaction;
    use thala_domain::release::VolumeSetKey;
    use thala_store::connection::StoreError;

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
        assert_eq!(user_version, 5);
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
}
