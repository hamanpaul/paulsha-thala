//! M5 CLI 子命令 `intervene`（規格 §4.14、§6.2、§6.4、§6.5、§6.6）。
//! 本檔只定義 clap 參數樹；各 handler 由後續子任務實作，目前回「尚未實作」（退出碼 2）。
//!
//! `--kind`、`--action`、`--as` 以字串接收、由 handler 對凍結 taxonomy 判定：未知值依 §6.2 第 2 點
//! 必須為 `REFUSED`（退出碼 3），若在 clap 階段解析會變成用法錯誤（退出碼 2）。
//! `--classify` 的 `--reason` 必填、`--as`／`--signoff` 只能搭配 `--classify`，由 handler 檢查。

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala intervene` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct InterveneArgs {
    #[command(subcommand)]
    command: InterveneCommand,
}

#[derive(Debug, clap::Subcommand)]
enum InterveneCommand {
    /// 記錄一筆介入（主 agent 申報；帶 --answer 時同交易寫 manual_recovery decision）。
    Record(RecordArgs),
    /// 列出未分類的營運動作，或以 --classify 將其歸類。
    Unclassified(UnclassifiedArgs),
    /// break-glass 事後登記 bug issue（issue 須位於凍結的 source_repo）。
    FollowUp(FollowUpArgs),
    /// 重設 state witness 基線（本身是一列介入，需附註記）。
    ConfirmWitness(ConfirmWitnessArgs),
    /// 沖銷誤報的 witness 或 mutation 偵測介入列（需 owner 簽註）。
    Retract(RetractArgs),
}

#[derive(Debug, clap::Args)]
struct RecordArgs {
    /// claim id；只有 break_glass 可省略。
    #[arg(long, value_name = "CLAIM")]
    claim: Option<String>,
    /// InterventionKind 的 snake_case 名稱（例 manual_retry）。
    #[arg(long, value_name = "KIND")]
    kind: String,
    /// 介入說明。
    #[arg(long, value_name = "DETAIL")]
    detail: String,
    /// InterventionActionKind 的 snake_case 名稱，可重複。
    #[arg(long = "action", value_name = "ACTION")]
    actions: Vec<String>,
    /// 回答檔（AnswerRecord JSON）；需搭配 --question。
    #[arg(long, value_name = "PATH", requires = "question")]
    answer: Option<PathBuf>,
    /// status 顯示的問題索引，從 0 起；需搭配 --answer。
    #[arg(long, value_name = "INDEX", requires = "answer")]
    question: Option<usize>,
    /// 事件實際發生的 UNIX 時刻（break_glass 必填）。
    #[arg(long, value_name = "UNIX")]
    occurred: Option<u64>,
}

#[derive(Debug, clap::Args)]
struct UnclassifiedArgs {
    /// 要歸類的 op_id（ops.jsonl 的 op_id）；省略則列出未分類清單。
    #[arg(long, value_name = "OP")]
    classify: Option<String>,
    /// 指定 InterventionKind；只能取凍結映射表的候選，省略時取唯一候選。
    #[arg(long = "as", value_name = "KIND", requires = "classify")]
    as_kind: Option<String>,
    /// 四個不計入種類必填的 owner 簽註 id。
    #[arg(long, value_name = "SIGNOFF", requires = "classify")]
    signoff: Option<String>,
    /// 歸類原因（與 --classify 併用時必填）。
    #[arg(long, value_name = "TEXT", requires = "classify")]
    reason: Option<String>,
}

#[derive(Debug, clap::Args)]
struct FollowUpArgs {
    /// 要登記的 break-glass 介入 id。
    #[arg(long, value_name = "INTERVENTION")]
    intervention: String,
    /// GitHub issue 號（十進位正整數）。
    #[arg(long, value_name = "N")]
    issue: u64,
    /// 無凍結時必填的 repo；凍結期間取凍結的 source_repo（§4.14、F-INT13）。
    #[arg(long, value_name = "REPO")]
    repo: Option<String>,
}

#[derive(Debug, clap::Args)]
struct ConfirmWitnessArgs {
    /// 要確認的 witness 偵測介入 id。
    #[arg(long, value_name = "INTERVENTION")]
    intervention: String,
    /// 重設基線的說明。
    #[arg(long, value_name = "TEXT")]
    note: String,
}

#[derive(Debug, clap::Args)]
struct RetractArgs {
    /// 要沖銷的介入 id。
    #[arg(long, value_name = "INTERVENTION")]
    intervention: String,
    /// owner 簽註 id。
    #[arg(long, value_name = "SIGNOFF")]
    signoff: String,
    /// 沖銷原因。
    #[arg(long, value_name = "TEXT")]
    reason: String,
}

/// 執行 `thala intervene`。WP5 骨架：所有子命令回 `NOT_IMPLEMENTED`（退出碼 2）。
pub(crate) fn run(
    args: &InterveneArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let _ = (&args.command, config, environment);
    Err(CliError::Input(super::NOT_IMPLEMENTED))
}
