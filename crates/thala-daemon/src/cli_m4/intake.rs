//! Intake gate controls (spec §5.7).

use std::collections::BTreeMap;
use std::path::Path;

use crate::cli::CliError;
use crate::config::DaemonConfig;
use thala_domain::release::{DispatchGateReason, SchemaRangeRecord};

/// `thala intake` arguments.
#[derive(Debug, clap::Args)]
pub(crate) struct IntakeArgs {
    #[command(subcommand)]
    command: IntakeCommand,
}

#[derive(Debug, clap::Subcommand)]
enum IntakeCommand {
    Open,
}

/// Open intake by closing the durable `IntakeClosed` gate.
pub(crate) fn run(
    args: &IntakeArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match args.command {
        IntakeCommand::Open => {
            let range = SchemaRangeRecord {
                readable_min: 5,
                readable_max: 5,
                writable_min: 5,
                writable_max: 5,
                migrates_to: None,
            };
            let connection = thala_store::connection::open_checked(
                Path::new(&config.paths.state_db),
                &range,
                true,
            )
            .map_err(|_| CliError::Store)?;
            thala_store::write::set_dispatch_gate_checked(
                &connection,
                DispatchGateReason::IntakeClosed,
                "operator",
                "operator opened intake",
                false,
            )
            .map_err(|error| match error {
                thala_store::connection::StoreError::ReleaseSwitchInProgress => {
                    CliError::Rejected("維護中")
                }
                _ => CliError::Store,
            })?;
            Ok("intake 已開放".to_owned())
        }
    }
}
