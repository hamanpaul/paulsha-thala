//! M5 CLI 子命令 `trial`（規格 §4.14）：preflight、freeze、lane、issue、envelope、throttle、
//! parallel-window、reservation。
//!
//! WP4-1（骨架）：參數樹與共用 helper 已定義；各 handler 目前回「尚未實作」（退出碼 2）。
//! 後續子任務只替換 handler 本體，不改 clap 參數樹。helper 尚未被 handler 呼叫前以模組級
//! `dead_code` 允許收斂；handler 全部接上後須移除該允許。

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thala_store::connection::StoreConnectionReceipt;

use crate::cli::CliError;
use crate::cli_m5::NOT_IMPLEMENTED;
use crate::config::DaemonConfig;

/// `thala trial` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct TrialArgs {
    #[command(subcommand)]
    command: TrialCommand,
}

#[derive(Debug, clap::Subcommand)]
enum TrialCommand {
    #[command(about = "試跑就緒檢查（尚未實作）")]
    Preflight {
        #[arg(long, value_parser = ["json"], help = "輸出格式（僅 json）")]
        format: Option<String>,
    },
    #[command(about = "凍結檔安裝、狀態與作廢（尚未實作）")]
    Freeze(FreezeArgs),
    #[command(about = "lane 登記與關閉（尚未實作）")]
    Lane(LaneArgs),
    #[command(about = "issue 略過與 RC 缺陷登記（尚未實作）")]
    Issue(IssueArgs),
    #[command(about = "額度包絡狀態、暫停與恢復（尚未實作）")]
    Envelope(EnvelopeArgs),
    #[command(about = "provider 限流狀態（尚未實作）")]
    Throttle(ThrottleArgs),
    #[command(about = "並行時段認證（尚未實作）")]
    ParallelWindow(ParallelWindowArgs),
    #[command(about = "預留對帳稽核（尚未實作）")]
    Reservation(ReservationArgs),
}

#[derive(Debug, clap::Args)]
struct FreezeArgs {
    #[command(subcommand)]
    command: FreezeCommand,
}

#[derive(Debug, clap::Subcommand)]
enum FreezeCommand {
    #[command(about = "安裝凍結檔（尚未實作）")]
    Install {
        #[arg(long, value_name = "F", help = "凍結檔路徑")]
        file: PathBuf,
    },
    #[command(about = "顯示凍結狀態（尚未實作）")]
    Status,
    #[command(about = "作廢有效的凍結（尚未實作）")]
    Supersede {
        #[arg(long, value_name = "R", help = "作廢原因")]
        reason: String,
    },
}

#[derive(Debug, clap::Args)]
struct LaneArgs {
    #[command(subcommand)]
    command: LaneCommand,
}

#[derive(Debug, clap::Subcommand)]
enum LaneCommand {
    #[command(about = "登記 lane（尚未實作）")]
    Open {
        #[arg(long, value_parser = ["coverage", "fault_injection"], help = "lane 種類")]
        kind: String,
        #[arg(long, value_name = "R", help = "登記原因")]
        reason: String,
        #[arg(long, value_name = "S", help = "owner 簽註")]
        signoff: String,
        #[arg(long, value_name = "INJ-nn", help = "fault_injection 的情境編號")]
        scenario: Option<String>,
    },
    #[command(about = "關閉 lane（尚未實作）")]
    Close {
        #[arg(long, value_name = "L", help = "lane_id")]
        lane: String,
    },
}

#[derive(Debug, clap::Args)]
struct IssueArgs {
    #[command(subcommand)]
    command: IssueCommand,
}

#[derive(Debug, clap::Subcommand)]
enum IssueCommand {
    #[command(about = "略過登記的 issue（尚未實作）")]
    Skip {
        #[arg(long, value_name = "N", help = "issue 編號")]
        issue: String,
        #[arg(
            long,
            value_parser = ["upstream_closed", "duplicate", "not_reproducible_at_base"],
            help = "略過原因類別"
        )]
        reason_kind: String,
        #[arg(long, value_name = "E", help = "證據")]
        evidence: String,
        #[arg(long, value_name = "S", help = "owner 簽註")]
        signoff: String,
        #[arg(long, value_name = "R", help = "略過原因說明")]
        reason: String,
    },
    #[command(about = "追加 RC 缺陷 issue（尚未實作）")]
    AddRcDefect {
        #[arg(long, value_name = "N", help = "issue 編號")]
        issue: String,
        #[arg(long, value_name = "R", help = "原因")]
        reason: String,
    },
}

#[derive(Debug, clap::Args)]
struct EnvelopeArgs {
    #[command(subcommand)]
    command: EnvelopeCommand,
}

#[derive(Debug, clap::Subcommand)]
enum EnvelopeCommand {
    #[command(about = "額度包絡狀態（尚未實作）")]
    Status,
    #[command(about = "手動暫停試跑（尚未實作）")]
    Suspend {
        #[arg(long, value_name = "R", help = "暫停原因")]
        reason: String,
    },
    #[command(about = "恢復試跑（尚未實作）")]
    Resume {
        #[arg(long, value_name = "N", help = "恢復說明")]
        note: String,
        #[arg(long, value_name = "S", help = "owner 簽註")]
        signoff: Option<String>,
    },
}

#[derive(Debug, clap::Args)]
struct ThrottleArgs {
    #[command(subcommand)]
    command: ThrottleCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ThrottleCommand {
    #[command(about = "provider 限流狀態（尚未實作）")]
    Status,
}

#[derive(Debug, clap::Args)]
struct ParallelWindowArgs {
    #[command(subcommand)]
    command: ParallelWindowCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ParallelWindowCommand {
    #[command(about = "認證並行時段（尚未實作）")]
    Certify,
}

#[derive(Debug, clap::Args)]
struct ReservationArgs {
    #[command(subcommand)]
    command: ReservationCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ReservationCommand {
    #[command(about = "預留對帳稽核（尚未實作）")]
    Audit,
}

/// 執行 `thala trial`。
pub(crate) fn run(
    args: &TrialArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        TrialCommand::Preflight { format } => preflight(config, format.as_deref()),
        TrialCommand::Freeze(freeze) => match &freeze.command {
            FreezeCommand::Install { file } => freeze_install(config, file, environment),
            FreezeCommand::Status => freeze_status(config),
            FreezeCommand::Supersede { reason } => freeze_supersede(config, reason),
        },
        TrialCommand::Lane(lane) => match &lane.command {
            LaneCommand::Open {
                kind,
                reason,
                signoff,
                scenario,
            } => lane_open(config, kind, reason, signoff, scenario.as_deref()),
            LaneCommand::Close { lane } => lane_close(config, lane),
        },
        TrialCommand::Issue(issue) => match &issue.command {
            IssueCommand::Skip {
                issue,
                reason_kind,
                evidence,
                signoff,
                reason,
            } => issue_skip(config, issue, reason_kind, evidence, signoff, reason),
            IssueCommand::AddRcDefect { issue, reason } => {
                issue_add_rc_defect(config, issue, reason)
            }
        },
        TrialCommand::Envelope(envelope) => match &envelope.command {
            EnvelopeCommand::Status => envelope_status(config),
            EnvelopeCommand::Suspend { reason } => envelope_suspend(config, reason),
            EnvelopeCommand::Resume { note, signoff } => {
                envelope_resume(config, note, signoff.as_deref())
            }
        },
        TrialCommand::Throttle(throttle) => match &throttle.command {
            ThrottleCommand::Status => throttle_status(config),
        },
        TrialCommand::ParallelWindow(window) => match &window.command {
            ParallelWindowCommand::Certify => parallel_window_certify(config),
        },
        TrialCommand::Reservation(reservation) => match &reservation.command {
            ReservationCommand::Audit => reservation_audit(config),
        },
    }
}

fn preflight(_config: &DaemonConfig, _format: Option<&str>) -> Result<String, CliError> {
    Err(not_implemented())
}

fn freeze_install(
    config: &DaemonConfig,
    file: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    super::trial_freeze::install(config, file, environment)
}

fn freeze_status(_config: &DaemonConfig) -> Result<String, CliError> {
    Err(not_implemented())
}

fn freeze_supersede(_config: &DaemonConfig, _reason: &str) -> Result<String, CliError> {
    Err(not_implemented())
}

fn lane_open(
    _config: &DaemonConfig,
    _kind: &str,
    _reason: &str,
    _signoff: &str,
    _scenario: Option<&str>,
) -> Result<String, CliError> {
    Err(not_implemented())
}

fn lane_close(_config: &DaemonConfig, _lane: &str) -> Result<String, CliError> {
    Err(not_implemented())
}

fn issue_skip(
    _config: &DaemonConfig,
    _issue: &str,
    _reason_kind: &str,
    _evidence: &str,
    _signoff: &str,
    _reason: &str,
) -> Result<String, CliError> {
    Err(not_implemented())
}

fn issue_add_rc_defect(
    _config: &DaemonConfig,
    _issue: &str,
    _reason: &str,
) -> Result<String, CliError> {
    Err(not_implemented())
}

fn envelope_status(_config: &DaemonConfig) -> Result<String, CliError> {
    Err(not_implemented())
}

fn envelope_suspend(_config: &DaemonConfig, _reason: &str) -> Result<String, CliError> {
    Err(not_implemented())
}

fn envelope_resume(
    _config: &DaemonConfig,
    _note: &str,
    _signoff: Option<&str>,
) -> Result<String, CliError> {
    Err(not_implemented())
}

fn throttle_status(_config: &DaemonConfig) -> Result<String, CliError> {
    Err(not_implemented())
}

fn parallel_window_certify(_config: &DaemonConfig) -> Result<String, CliError> {
    Err(not_implemented())
}

fn reservation_audit(_config: &DaemonConfig) -> Result<String, CliError> {
    Err(not_implemented())
}

fn not_implemented() -> CliError {
    CliError::Input(NOT_IMPLEMENTED)
}

/// 寫入用連線（開檔方式同 `cli_m4::budget`）。
pub(crate) fn open_write(config: &DaemonConfig) -> Result<StoreConnectionReceipt, CliError> {
    thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)
}

/// 唯讀連線。
pub(crate) fn open_read(config: &DaemonConfig) -> Result<StoreConnectionReceipt, CliError> {
    thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)
}

/// 目前時間（Unix 秒）。
pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// 拒絕操作：細節先印到 stderr，再回傳退出碼 3 的 `REFUSED`。
pub(crate) fn refuse(detail: &str) -> CliError {
    eprintln!("{detail}");
    CliError::Rejected("REFUSED")
}
