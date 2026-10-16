//! M4 CLI 子命令 `volume`（規格 §13.3）。

use std::collections::BTreeMap;
use std::path::Path;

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

#[derive(Debug, Subcommand)]
enum VolumeCommand {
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
        VolumeCommand::Adopt { discard } => {
            if !matches!(discard.as_str(), "state" | "git" | "claim" | "releases") {
                return Err(CliError::Input(
                    "--discard 必須是 state、git、claim 或 releases",
                ));
            }
            let connection = thala_store::connection::open_checked(
                Path::new(&config.paths.state_db),
                &SchemaRangeRecord {
                    readable_min: 5,
                    readable_max: 5,
                    writable_min: 5,
                    writable_max: 5,
                    migrates_to: None,
                },
                false,
            )
            .map_err(|_| CliError::Store)?;
            refuse_uncollected_jobs(&connection)?;
            Err(CliError::Rejected(
                "volume adopt 找不到可安全沿用的 volume-set authority",
            ))
        }
    }
}

fn refuse_uncollected_jobs(connection: &Connection) -> Result<(), CliError> {
    let uncollected: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM jobs
               WHERE (state = 'launched' AND terminal_collected = 0)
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
    use super::refuse_uncollected_jobs;
    use crate::cli::CliError;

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
        match refuse_uncollected_jobs(&connection) {
            Err(CliError::Rejected(message)) => assert!(message.contains("未收取 job")),
            _ => panic!("discard with an uncollected job must be refused"),
        }
        let count: u32 = connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }
}
