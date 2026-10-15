//! M4 CLI 子命令 `retention`（規格 §13.3 預切檔）。WP0b：參數與執行函式皆為 stub。
//! 實作的包只改本檔；`mod.rs` 的 match 與 cli.rs 分派已寫定。

use std::collections::BTreeMap;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala retention` 的參數（WP0b：尚無欄位）。
#[derive(Debug, clap::Args)]
pub(crate) struct RetentionArgs {}

/// 執行 `thala retention`。WP0b：回 NOT_IMPLEMENTED。
pub(crate) fn run(
    args: &RetentionArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let _ = (args, config, environment);
    Err(CliError::Input(super::NOT_IMPLEMENTED))
}
