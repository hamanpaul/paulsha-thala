//! Stopped-volume restore. Automatic rollback is a separate guarded Core entry.
use crate::cli::CliError;
use crate::config::DaemonConfig;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, clap::Args)]
pub(crate) struct RestoreArgs {
    backup: PathBuf,
    #[arg(long)]
    accept_loss: bool,
}
pub(crate) fn run(
    _args: &RestoreArgs,
    _config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    Err(CliError::Input("請使用 thala volume restore-backup"))
}
pub(crate) fn run_volume(
    args: &RestoreArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let origin = environment
        .get("USER")
        .or_else(|| environment.get("USERNAME"))
        .map_or("operator", String::as_str);
    let digest = crate::release::restore_database(
        Path::new(&config.paths.state_db),
        &args.backup,
        None,
        args.accept_loss,
        origin,
        Duration::from_secs(30),
    )
    .map_err(|error| {
        eprintln!("{error}");
        CliError::Rejected("備份還原遭拒絕；請確認已停機並檢查 --accept-loss")
    })?;
    Ok(format!("備份已還原：{digest}"))
}
