//! M4 CLI 子命令 `volume`（規格 §13.3）。

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use rusqlite::Connection;
use thala_domain::release::SchemaRangeRecord;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala volume` arguments.
#[derive(Debug, clap::Args)]
pub(crate) struct VolumeArgs {
    #[command(subcommand)]
    command: VolumeCommand,
}

impl VolumeArgs {
    pub(crate) fn is_restore(&self) -> bool {
        matches!(self.command, VolumeCommand::Restore(_))
    }
}

#[derive(Debug, Subcommand)]
enum VolumeCommand {
    #[command(name = "restore-backup")]
    Restore(super::restore::RestoreArgs),
    Adopt {
        #[arg(long, value_name = "VOLUME", required = true)]
        discard: String,
    },
}

/// Execute the volume identity command.
pub(crate) fn run(
    args: &VolumeArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        VolumeCommand::Restore(args) => super::restore::run_volume(args, config, _environment),
        VolumeCommand::Adopt { discard } => {
            if !matches!(discard.as_str(), "state" | "git" | "claim" | "releases") {
                return Err(CliError::Input(
                    "--discard 必須是 state、git、claim 或 releases",
                ));
            }
            if config.deployment != crate::config::DeploymentKind::Container {
                return Err(CliError::Rejected(
                    "volume adopt 只適用於 container deployment",
                ));
            }
            let _lock = acquire_daemon_lock(Path::new(&config.paths.state_dir))?;
            let connection = thala_store::connection::open_checked(
                Path::new(&config.paths.state_db),
                &adopt_schema_range(),
                false,
            )
            .map_err(CliError::store_open)?;
            let roots = vec![
                (
                    thala_domain::projection::VolumeKind::State,
                    PathBuf::from(&config.paths.state_dir),
                ),
                (
                    thala_domain::projection::VolumeKind::Git,
                    PathBuf::from("/git"),
                ),
                (
                    thala_domain::projection::VolumeKind::Claim,
                    PathBuf::from("/claim"),
                ),
                (
                    thala_domain::projection::VolumeKind::Releases,
                    PathBuf::from(&config.paths.release_root),
                ),
            ];
            adopt_with_authority(&connection, &roots, discard, config.core_uid)?;
            Ok("volume 身分已重新採用".to_owned())
        }
    }
}

fn adopt_schema_range() -> SchemaRangeRecord {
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

fn acquire_daemon_lock(state_dir: &Path) -> Result<File, CliError> {
    let path = state_dir.join("daemon.lock");
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| CliError::Io)?;
    let metadata = file.metadata().map_err(|_| CliError::Io)?;
    if !metadata.file_type().is_file() {
        return Err(CliError::Rejected(
            "daemon.lock 不是一般檔案；拒絕 volume adopt",
        ));
    }
    #[allow(clippy::incompatible_msrv)]
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(CliError::Rejected(
            "daemon 正在執行；請先停止 daemon 再執行 volume adopt",
        )),
        Err(std::fs::TryLockError::Error(_)) => Err(CliError::Io),
    }
}

fn adopt_with_authority(
    connection: &Connection,
    roots: &[(thala_domain::projection::VolumeKind, PathBuf)],
    discard: &str,
    core_uid: Option<(u32, u32)>,
) -> Result<(), CliError> {
    refuse_uncollected_jobs(connection)?;
    crate::volume::adopt_volume_at(roots, connection, discard, core_uid, || Ok(())).map_err(
        |error| CliError::IoAt {
            stage: "volume adopt",
            detail: error.to_string(),
        },
    )
}

fn refuse_uncollected_jobs(connection: &Connection) -> Result<(), CliError> {
    let uncollected: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM jobs
               WHERE state = 'launched'
                  OR (state = 'terminal' AND terminal_collected = 0)
                  OR (state = 'ready' AND launch_pending_seq IS NOT NULL)
             )",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    if uncollected {
        return Err(CliError::Rejected(
            "被丟棄的 volume 有未收取 job；拒絕 volume adopt",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::adopt_with_authority;
    use crate::cli::CliError;
    use std::fs;
    use std::path::PathBuf;
    use thala_domain::projection::VolumeKind;
    use thala_domain::release::{VolumeSetKey, VolumeSetRecord, VolumeSetStateKind};

    #[test]
    fn schema_range_opens_v6_and_latest_database() {
        let directory = tempfile::tempdir().unwrap();
        for (name, migrations) in [
            ("v6", &thala_store::migrate::MIGRATIONS[..6]),
            ("latest", thala_store::migrate::MIGRATIONS),
        ] {
            let path = directory.path().join(name);
            let mut db = rusqlite::Connection::open(&path).unwrap();
            thala_store::migrate::migrate_with(&mut db, migrations, None).unwrap();
            drop(db);
            thala_store::connection::open_checked(&path, &super::adopt_schema_range(), false)
                .unwrap();
        }
    }

    #[test]
    fn adopt_schema_range_tracks_latest_migration() {
        let range = super::adopt_schema_range();
        let latest = thala_store::migrate::MIGRATIONS.last().unwrap().0;
        assert_eq!(
            (
                range.readable_min,
                range.readable_max,
                range.writable_min,
                range.writable_max,
                range.migrates_to
            ),
            (6, latest, 6, latest, None)
        );
    }

    #[test]
    fn s17c_4_volume_adopt_refuses_discard_with_uncollected_jobs() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE jobs(state TEXT, terminal_collected INTEGER, launch_pending_seq INTEGER);
                 INSERT INTO jobs(state, terminal_collected, launch_pending_seq)
                 VALUES ('launched', 0, 1);",
            )
            .unwrap();
        match adopt_with_authority(&connection, &[], "claim", None) {
            Err(CliError::Rejected(message)) => assert!(message.contains("未收取 job")),
            _ => panic!("discard with an uncollected job must be refused"),
        }
        let count: u32 = connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn s17c_4_volume_adopt_cli_succeeds_with_database_and_peer_authority() {
        let directory = tempfile::tempdir().unwrap();
        let key = VolumeSetKey("00112233445566778899aabbccddeeff".to_owned());
        let database = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&database).unwrap();
        connection
            .execute(
                "INSERT INTO volume_identity(singleton, volume_set_key, created_unix) VALUES (1, ?1, 10)",
                [&key.0],
            )
            .unwrap();
        let roots = [
            (VolumeKind::State, "state"),
            (VolumeKind::Git, "git"),
            (VolumeKind::Claim, "claim"),
            (VolumeKind::Releases, "releases"),
        ]
        .into_iter()
        .map(|(kind, name)| {
            let path = directory.path().join(name);
            fs::create_dir(&path).unwrap();
            (kind, path)
        })
        .collect::<Vec<_>>();
        for (kind, root) in &roots {
            if *kind == VolumeKind::Claim {
                fs::write(root.join("stale-claim-data"), b"discarded by operator").unwrap();
            }
            let marker = VolumeSetRecord {
                format_version: 1,
                key: key.clone(),
                state: VolumeSetStateKind::Complete,
                created_unix: 10,
            };
            let marker_path = root.join("volume-set.json");
            fs::write(&marker_path, serde_json::to_vec(&marker).unwrap()).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if *kind == VolumeKind::State {
                    0o600
                } else {
                    0o644
                };
                fs::set_permissions(&marker_path, fs::Permissions::from_mode(mode)).unwrap();
            }
        }

        adopt_with_authority(&connection, &roots, "claim", None).unwrap();

        let marker: VolumeSetRecord =
            serde_json::from_slice(&fs::read(roots[2].1.join("volume-set.json")).unwrap()).unwrap();
        assert_eq!(marker.key, key);
        assert_eq!(marker.state, VolumeSetStateKind::Complete);
        assert!(!roots[2].1.join("stale-claim-data").exists());
        let remaining = fs::read_dir(&roots[2].1)
            .unwrap()
            .map(|entry| PathBuf::from(entry.unwrap().file_name()))
            .collect::<Vec<PathBuf>>();
        assert_eq!(remaining, [PathBuf::from("volume-set.json")]);
    }
}
