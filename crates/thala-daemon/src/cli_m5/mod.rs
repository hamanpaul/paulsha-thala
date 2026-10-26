//! M5 CLI 子命令預切檔（規格 §4.14）。各包只改自己的子檔；`cli.rs` 只保留分派行。
//!
//! 未實作的子命令保留 clap stub（`#[command(hide = true)]`），回「尚未實作」並以退出碼 2 結束。
//! 各包實作時取消隱藏並在本模組新增子檔（`trial.rs`、`intervene.rs`、`report.rs`、`shadow.rs`、
//! `exit_gate.rs`、`ops.rs`、`m5_root.rs`）。

use std::collections::BTreeMap;

use crate::cli::CliError;
use crate::config::DaemonConfig;

mod egress;
mod m5_root;

/// stub 子命令的回覆文字（與 `cli_m4::NOT_IMPLEMENTED` 相同）。
pub(crate) const NOT_IMPLEMENTED: &str = "尚未實作";

/// stub 子命令接受任意尾隨參數，讓未實作的旗標也回「尚未實作」而非 clap 用法錯誤。
#[derive(Debug, clap::Args)]
pub(crate) struct StubArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    rest: Vec<String>,
}

/// M5 新增的頂層子命令（§4.14）。各變體在實作時改為包一個子檔的參數型別。
#[derive(Debug, clap::Subcommand)]
pub(crate) enum M5Command {
    #[command(about = "試跑：egress-verdict 從 stdin 讀取 host 證據並持久化判定")]
    Trial(StubArgs),
    #[command(about = "介入紀錄與 follow-up（尚未實作）", hide = true)]
    Intervene(StubArgs),
    #[command(about = "試跑報表與定稿（尚未實作）", hide = true)]
    Report(StubArgs),
    #[command(about = "shadow 匯出與稽核（尚未實作）", hide = true)]
    Shadow(StubArgs),
    #[command(about = "ops 收據（尚未實作）", hide = true)]
    Ops(StubArgs),
    #[command(about = "M5 root 專用檢查")]
    M5 {
        #[command(subcommand)]
        command: m5_root::Command,
    },
}

impl M5Command {
    /// 分派到各子檔的 `run`；其餘 stub 回 `NOT_IMPLEMENTED`（退出碼 2）。
    pub(crate) fn run(
        &self,
        config: &DaemonConfig,
        environment: &BTreeMap<String, String>,
    ) -> Result<String, CliError> {
        let _ = environment;
        match self {
            Self::Trial(args) => egress::run(&args.rest, config),
            Self::M5 { command } => command.run(config),
            _ => Err(CliError::Input(NOT_IMPLEMENTED)),
        }
    }
}
