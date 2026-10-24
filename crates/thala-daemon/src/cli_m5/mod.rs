//! M5 CLI 子命令預切檔（規格 §4.14）。各包只改自己的子檔；`cli.rs` 只保留分派行。
//!
//! WP0：所有子命令皆為 clap stub（`#[command(hide = true)]`），執行時回「尚未實作」並以退出碼 2 結束。
//! 各包實作時取消隱藏並在本模組新增子檔（`trial.rs`、`intervene.rs`、`report.rs`、`shadow.rs`、
//! `exit_gate.rs`、`ops.rs`、`m5_root.rs`）。

use std::collections::BTreeMap;

use crate::cli::CliError;
use crate::config::DaemonConfig;

mod trial;
mod trial_freeze;
mod trial_issue;
mod trial_lane;
mod trial_preflight;
mod trial_report_views;

/// WP4-10：試跑額度包絡觀測 tick（integration test 直接呼叫，故為 pub）。
pub mod trial_envelope;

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
    #[command(about = "試跑 preflight、freeze、lane、issue、envelope（尚未實作）")]
    Trial(trial::TrialArgs),
    #[command(about = "介入紀錄與 follow-up（尚未實作）", hide = true)]
    Intervene(StubArgs),
    #[command(about = "試跑報表與定稿（尚未實作）", hide = true)]
    Report(StubArgs),
    #[command(about = "shadow 匯出與稽核（尚未實作）", hide = true)]
    Shadow(StubArgs),
    #[command(about = "ops 收據（尚未實作）", hide = true)]
    Ops(StubArgs),
    #[command(about = "M5 root 專用檢查（尚未實作）", hide = true)]
    M5(StubArgs),
}

impl M5Command {
    /// 分派到各子檔的 `run`。WP0 全部回 `NOT_IMPLEMENTED`（退出碼 2）。
    pub(crate) fn run(
        &self,
        config: &DaemonConfig,
        environment: &BTreeMap<String, String>,
    ) -> Result<String, CliError> {
        match self {
            Self::Trial(args) => trial::run(args, config, environment),
            Self::Intervene(_) | Self::Report(_) | Self::Shadow(_) | Self::Ops(_) | Self::M5(_) => {
                let _ = (config, environment);
                Err(CliError::Input(NOT_IMPLEMENTED))
            }
        }
    }
}
