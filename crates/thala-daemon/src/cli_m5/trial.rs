//! M5 CLI 子命令 `trial`（規格 §4.14）：WP4 trial commands 加上 WP8 egress-verdict 與 isolation。
//!
//! WP4 已實作 trial 參數樹與 handler；首層幫助文字與 CLI 行為需與實際狀態一致。
//! `envelope status` 兼容 `--control-group`（§4.14 未列此旗標，見回報 spec_gap）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thala_store::connection::StoreConnectionReceipt;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala trial` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct TrialArgs {
    #[command(subcommand)]
    command: TrialCommand,
}

#[derive(Debug, clap::Subcommand)]
enum TrialCommand {
    #[command(about = "運行期 JEV 當期 answer 狀態（不執行安裝檢查）")]
    JudgmentStatus,
    #[command(about = "試跑就緒檢查")]
    Preflight {
        #[arg(long, value_parser = ["json"], help = "輸出格式（僅 json）")]
        format: Option<String>,
    },
    #[command(about = "凍結檔安裝、狀態與作廢")]
    Freeze(FreezeArgs),
    #[command(about = "lane 登記與關閉")]
    Lane(LaneArgs),
    #[command(about = "issue 略過與 RC 缺陷登記")]
    Issue(IssueArgs),
    #[command(about = "額度包絡狀態、暫停與恢復")]
    Envelope(EnvelopeArgs),
    #[command(about = "provider 限流狀態")]
    Throttle(ThrottleArgs),
    #[command(about = "並行時段認證")]
    ParallelWindow(ParallelWindowArgs),
    #[command(about = "預留對帳稽核")]
    Reservation(ReservationArgs),
    #[command(about = "判定 host 外連證據（由 stdin 傳入）")]
    EgressVerdict,
    #[command(about = "隔離事故裁決與列表")]
    Isolation(super::isolation::IsolationArgs),
}

#[derive(Debug, clap::Args)]
struct FreezeArgs {
    #[command(subcommand)]
    command: FreezeCommand,
}

#[derive(Debug, clap::Subcommand)]
enum FreezeCommand {
    #[command(about = "安裝凍結檔")]
    Install {
        #[arg(long, value_name = "F", help = "凍結檔路徑")]
        file: PathBuf,
    },
    #[command(about = "顯示凍結狀態")]
    Status,
    #[command(about = "作廢有效的凍結")]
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
    #[command(about = "登記 lane")]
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
    #[command(about = "關閉 lane")]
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
    #[command(about = "略過登記的 issue")]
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
    #[command(about = "追加 RC 缺陷 issue")]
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
    #[command(about = "額度包絡狀態")]
    Status {
        /// 對照臂樣本目錄。§4.14 只在 `thala report --cohort` 列此旗標；試跑 status 沿用同一目錄語意。
        #[arg(
            long,
            value_name = "DIR",
            help = "對照臂樣本目錄（與試跑臂共用同一包絡）"
        )]
        control_group: Option<PathBuf>,
        #[arg(
            long,
            conflicts_with = "control_group",
            help = "從 stdin 讀取對照臂樣本 JSON 陣列"
        )]
        control_group_stdin: bool,
    },
    #[command(about = "手動暫停試跑")]
    Suspend {
        #[arg(long, value_name = "R", help = "暫停原因")]
        reason: String,
    },
    #[command(about = "恢復試跑")]
    Resume {
        #[arg(long, value_name = "N", help = "恢復說明")]
        note: String,
        #[arg(long, value_name = "S", help = "owner 簽註")]
        signoff: Option<String>,
        #[arg(long, help = "從 stdin 讀取對照臂樣本 JSON 陣列（恢復時必須提供）")]
        control_group_stdin: bool,
    },
}

#[derive(Debug, clap::Args)]
struct ThrottleArgs {
    #[command(subcommand)]
    command: ThrottleCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ThrottleCommand {
    #[command(about = "provider 限流狀態")]
    Status,
}

#[derive(Debug, clap::Args)]
struct ParallelWindowArgs {
    #[command(subcommand)]
    command: ParallelWindowCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ParallelWindowCommand {
    #[command(about = "認證並行時段")]
    Certify,
}

#[derive(Debug, clap::Args)]
struct ReservationArgs {
    #[command(subcommand)]
    command: ReservationCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ReservationCommand {
    #[command(about = "預留對帳稽核")]
    Audit,
}

/// 執行 `thala trial`。
pub(crate) fn run(
    args: &TrialArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        TrialCommand::JudgmentStatus => {
            use thala_domain::judgment_provider::JudgmentCallOutcomeKind;
            let conn = open_write(config)?;
            let now = now_unix().saturating_mul(1000);
            let installed = thala_store::facts::load_active_measurement_freeze(&conn)
                .map_err(|_| CliError::Store)?
                .map_or(0, |(_, unix)| unix.saturating_mul(1000));
            let cutoff = installed.max(now.saturating_sub(86_400_000));
            let calls = thala_store::facts::load_judgment_provider_calls(&conn)
                .map_err(|_| CliError::Store)?;
            let proxies = thala_store::facts::load_judgment_proxy_events(&conn)
                .map_err(|_| CliError::Store)?;
            let answer = calls.iter().any(|call| {
                call.outcome == JudgmentCallOutcomeKind::Answer
                    && call.started_unix_ms >= cutoff
                    && call.proxy_event.as_ref().is_some_and(|id| {
                        proxies.iter().any(|p| {
                            &p.event_id == id
                                && p.refusal.is_none()
                                && p.upstream_remote_addr.is_some()
                        })
                    })
            });
            let refused = proxies
                .iter()
                .any(|p| p.opened_unix_ms >= cutoff && p.refusal.is_some());
            let bypass = thala_store::facts::load_egress_samples(&conn)
                .map_err(|_| CliError::Store)?
                .iter()
                .any(|sample| {
                    sample.uid == Some(23_013)
                        && sample.observed_unix_ms >= cutoff
                        && !(sample.remote_addr.starts_with("127.0.0.1:")
                            || sample.remote_addr.starts_with("[::1]:")
                            || sample.remote_addr.ends_with(":0"))
                });
            if !answer || refused || bypass {
                return Err(refuse("REFUSED：缺少當期 JEV answer／proxy 證據"));
            }
            Ok("{\"current_jev_answer\":true}".into())
        }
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
            } => super::trial_lane::open(config, kind, reason, signoff, scenario.as_deref()),
            LaneCommand::Close { lane } => super::trial_lane::close(config, lane),
        },
        TrialCommand::Issue(issue) => match &issue.command {
            IssueCommand::Skip {
                issue,
                reason_kind,
                evidence,
                signoff,
                reason,
            } => super::trial_issue::skip(config, issue, reason_kind, evidence, signoff, reason),
            IssueCommand::AddRcDefect { issue, reason } => {
                super::trial_issue::add_rc_defect(config, issue, reason)
            }
        },
        TrialCommand::Envelope(envelope) => match &envelope.command {
            EnvelopeCommand::Status {
                control_group,
                control_group_stdin,
            } => super::trial_envelope::status(
                config,
                control_group.as_deref(),
                *control_group_stdin,
            ),
            EnvelopeCommand::Suspend { reason } => super::trial_envelope::suspend(config, reason),
            EnvelopeCommand::Resume {
                note,
                signoff,
                control_group_stdin,
            } => super::trial_envelope::resume(
                config,
                note,
                signoff.as_deref(),
                *control_group_stdin,
            ),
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
        TrialCommand::EgressVerdict => super::egress::run(config),
        TrialCommand::Isolation(isolation) => super::isolation::run(isolation, config),
    }
}

fn preflight(config: &DaemonConfig, format: Option<&str>) -> Result<String, CliError> {
    super::trial_preflight::run(config, format)
}

fn freeze_install(
    config: &DaemonConfig,
    file: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    super::trial_freeze::install(config, file, environment)
}

fn freeze_status(config: &DaemonConfig) -> Result<String, CliError> {
    super::trial_report_views::freeze_status(config)
}

fn freeze_supersede(config: &DaemonConfig, reason: &str) -> Result<String, CliError> {
    super::trial_report_views::freeze_supersede(config, reason)
}

fn throttle_status(config: &DaemonConfig) -> Result<String, CliError> {
    super::trial_report_views::throttle_status(config)
}

fn parallel_window_certify(config: &DaemonConfig) -> Result<String, CliError> {
    super::trial_report_views::parallel_window_certify(config)
}

fn reservation_audit(config: &DaemonConfig) -> Result<String, CliError> {
    super::trial_report_views::reservation_audit(config)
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
