//! M5 CLI 子命令預切檔（規格 §4.14）。各包只改自己的子檔；`cli.rs` 只保留分派行。
//!
//! 未實作的子命令保留 clap stub（`#[command(hide = true)]`），回「尚未實作」並以退出碼 2 結束。
//! WP5：`intervene`、`ops`；WP4：`trial` 正式參數樹；WP8：`m5` root 子命令。
//! WP8 的 `trial egress-verdict` 與 `trial isolation` 由 WP4 trial 參數樹分派。
//! 各包實作時取消隱藏並在本模組新增子檔（`trial.rs`、`intervene.rs`、`report.rs`、`shadow.rs`、
//! `exit_gate.rs`、`ops.rs`、`m5_root.rs`）。

use std::collections::BTreeMap;

use thala_domain::agent::HarnessKind;

use crate::cli::{CliError, Deferred};
use crate::config::DaemonConfig;

mod trial;
mod trial_freeze;
mod trial_issue;
mod trial_lane;
pub(crate) mod trial_preflight;
mod trial_report_views;

/// WP5-12：mutation audit 壓縮（doctor compact-audit；整合測試需從 crate 外呼叫）。
pub mod doctor_compact;
mod egress;
pub(crate) mod exit_gate;
mod gc_readback;
mod intervene;
/// ISO-6：隔離事故的 owner 裁決與唯讀列表（`trial isolation resolve|list`）。
mod isolation;
mod m5_root;
/// WP5-7：ops 稽核入口（報表與 `intervene unclassified` 共用；整合測試需從 crate 外呼叫）。
pub mod ops;
pub mod report;
/// WP14-25：`thala shadow audit`／`export --since SEQ`。
mod shadow;
/// WP12：tier 選模判定的 `inspect`/`status` 顯示（規格 §10.2 第 3 點、F-TIER5）。
pub(crate) mod tier;
/// WP4-10：試跑額度包絡觀測 tick（integration test 直接呼叫，故為 pub）。
pub mod trial_envelope;
/// WP5-3：witness 掃描（daemon 60 秒、report、doctor 共用；整合測試需從 crate 外呼叫）。
pub mod witness;

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

/// stub 子命令接受任意尾隨參數，讓未實作的旗標也回「尚未實作」而非 clap 用法錯誤。
#[derive(Debug, clap::Args)]
pub(crate) struct StubArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    rest: Vec<String>,
}

/// M5 新增的頂層子命令（§4.14）。各變體在實作時改為包一個子檔的參數型別。
#[derive(Debug, clap::Subcommand)]
pub(crate) enum M5Command {
    #[command(
        about = "試跑 preflight、freeze、lane、issue、envelope、throttle、parallel-window、reservation、egress-verdict、isolation"
    )]
    Trial(Deferred<trial::TrialArgs>),
    #[command(about = "介入紀錄、follow-up、witness 確認與沖銷")]
    Intervene(Deferred<intervene::InterveneArgs>),
    #[command(about = "試跑 cohort 報表、成本對照與定稿")]
    Report(report::ReportArgs),
    #[command(about = "shadow 匯出與稽核")]
    Shadow(Deferred<shadow::ShadowArgs>),
    #[command(about = "ops 鏈簽收（由 thala-ctl hook 呼叫，不給人工使用）")]
    Ops(Deferred<ops::OpsArgs>),
    #[command(about = "M5 root 專用檢查")]
    M5 {
        #[command(subcommand)]
        command: m5_root::Command,
    },
}

impl M5Command {
    /// `ops receipt --capabilities` 的握手 token。有值時必須在讀設定與開 store 之前成功結束。
    pub(crate) fn ops_receipt_capability_token(&self) -> Option<&'static str> {
        match self {
            Self::Ops(args) => args.capability_token(),
            _ => None,
        }
    }

    /// 分派到各子檔的 `run`；其餘 stub 回 `NOT_IMPLEMENTED`（退出碼 2）。
    pub(crate) fn run(
        &self,
        config: &DaemonConfig,
        environment: &BTreeMap<String, String>,
    ) -> Result<String, CliError> {
        match self {
            Self::Trial(args) => trial::run(args, config, environment),
            Self::M5 { command } => command.run(config),
            Self::Intervene(args) => intervene::run(args, config, environment),
            Self::Ops(args) => ops::run(args, config, environment),
            Self::Report(args) => report::run(args, config, environment),
            Self::Shadow(args) => shadow::run(args, config, environment),
        }
    }
}
