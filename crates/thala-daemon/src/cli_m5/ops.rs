//! M5 CLI 子命令 `ops`（規格 §4.14、§6.4）。
//! 本檔只定義 clap 參數樹；handler 由後續子任務實作，目前回「尚未實作」（退出碼 2）。

use std::collections::BTreeMap;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala ops` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct OpsArgs {
    #[command(subcommand)]
    command: OpsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum OpsCommand {
    /// 容器內簽收 host ops 鏈的一行（由 thala-ctl hook 呼叫，不給人工使用）。
    Receipt(ReceiptArgs),
}

#[derive(Debug, clap::Args)]
struct ReceiptArgs {
    /// 要簽收的 op_id（`THALA_OP_ID`）。
    #[arg(long, value_name = "OP")]
    op: String,
    /// 該行的 hash（ops.jsonl 的行 hash）。
    #[arg(long, value_name = "HEAD")]
    head: String,
}

/// 執行 `thala ops`。WP5 骨架：所有子命令回 `NOT_IMPLEMENTED`（退出碼 2）。
pub(crate) fn run(
    args: &OpsArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let _ = (&args.command, config, environment);
    Err(CliError::Input(super::NOT_IMPLEMENTED))
}
