//! 唯讀模型表現統計。
use super::scheduling::{open_read, render};
use crate::cli::CliError;
use crate::config::DaemonConfig;

pub(super) fn run(config: &DaemonConfig, text: bool) -> Result<String, CliError> {
    let conn = open_read(config)?;
    let summary = thala_store::facts::load_model_performance(&conn).map_err(|_| CliError::Store)?;
    let value = serde_json::to_value(summary).map_err(|_| CliError::Io)?;
    render(&value, text)
}
