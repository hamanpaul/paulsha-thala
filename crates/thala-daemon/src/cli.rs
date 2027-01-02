use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::cli_m5::ops::{audit_ops_receipts_scoped, load_ops_actions};
use crate::config::{load_runtime_config, DaemonConfig};
use clap::{Args, Parser, Subcommand};
use rusqlite::OptionalExtension;
use thala_domain::authorization::{ApiFallback, Authorization, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::decision::{
    decision_for_answer, AnswerError, AnswerRecord, AnswerRequest, DecisionOrigin,
};
use thala_domain::ids::{AcceptanceCriterionId, BudgetId, ClaimId, JobId, RepoId, Seq, SpecId};
use thala_domain::intervention::{
    InterventionKind, InterventionSourceKind, OperatorActionRecord, WitnessVerdict,
};
use thala_domain::job::{
    InspectOutcome, JobIsolation, JobRef, JobState, LaunchRecord, ProcessTreeRef, RuntimeEnvelope,
    RuntimeRecord,
};
use thala_domain::measurement::RegisteredIssueRecord;
use thala_domain::projection::{
    DoctorEntry, DoctorKind, DoctorView, MonitorError, MonitorProtocolVersion, MonitorQuery,
    MonitorReply, MonitorRequest, StatusView, SubmitPlacementRecord, SubmitRecord,
};
use thala_domain::skill::SkillListSnapshot;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_domain::spec::{AcceptanceCriterion, JevTypedFields, Spec, VerificationKind};
use thala_domain::workflow::{Workflow, WorkflowKind};
use thala_store::connection::{Connection, StoreConnectionReceipt, StoreError};
use thala_store::facts::{
    load_intervention_follow_ups, load_intervention_retractions, visit_interventions, witness_check,
};

mod pause;
mod repo;
#[cfg(target_os = "linux")]
mod submit_template;
mod submit_workflow;
mod sync_target;
mod workflow;

const WORKFLOW_FIXTURES: [(&str, &str); 8] = [
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/classify_children.json"),
        "efc60c4f54b6b6f9da066eaf5719f35c0796de58b543039b90958ff928b8a760",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"),
        "9b03b60e1a42e37921acbbf8ee0f811164a77211c93d60f8e0aea54b4361cc0c",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/cross_validation.json"),
        "d12354a2c95d8f2110b01c6a9b52804cc1bfaa64136231d75848cf607da88847",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/generate_select.json"),
        "dfca37d7f0abcfa0ad9faea4815fe1b2d09f90b70dd03cc3e05d88fdcb5834fb",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/compare_tournament.json"),
        "aa423d7cd1cb97758e710476b8b34f81519148195a48e2393ae9de7734bb4419",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"),
        "7e1db61018c74c95892c213e62816edf6f2329c973b5a987e9c6d797bd1130e6",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/nested.json"),
        "5da3bce93cdd5b0e7470d5a36e0b2ad8641e351f3ee9391cd8b3d5c44324db5f",
    ),
    (
        include_str!("../../thala-domain/tests/fixtures/workflow/chained.json"),
        "2bc8ee02c50de224ca5552c3e5239cefcf8894294e11e65027e876fdd5f25c5b",
    ),
];

/// 多層子命令只在 clap 選中該分支後才展開。保留外層列出的說明，
/// 讓頂層的 help 與各層子命令的 help 讀到相同文字。
#[derive(Debug)]
pub(crate) struct Deferred<T>(T);

impl<T: Args> Args for Deferred<T> {
    fn group_id() -> Option<clap::Id> {
        T::group_id()
    }

    fn augment_args(cmd: clap::Command) -> clap::Command {
        cmd.defer(|cmd| {
            let about = cmd.get_about().cloned();
            T::augment_args(cmd).about(clap::builder::Resettable::from(about))
        })
    }

    fn augment_args_for_update(cmd: clap::Command) -> clap::Command {
        cmd.defer(|cmd| {
            let about = cmd.get_about().cloned();
            T::augment_args_for_update(cmd).about(clap::builder::Resettable::from(about))
        })
    }
}

impl<T: clap::FromArgMatches> clap::FromArgMatches for Deferred<T> {
    fn from_arg_matches(matches: &clap::ArgMatches) -> Result<Self, clap::Error> {
        T::from_arg_matches(matches).map(Self)
    }

    fn from_arg_matches_mut(matches: &mut clap::ArgMatches) -> Result<Self, clap::Error> {
        T::from_arg_matches_mut(matches).map(Self)
    }

    fn update_from_arg_matches(&mut self, matches: &clap::ArgMatches) -> Result<(), clap::Error> {
        self.0.update_from_arg_matches(matches)
    }

    fn update_from_arg_matches_mut(
        &mut self,
        matches: &mut clap::ArgMatches,
    ) -> Result<(), clap::Error> {
        self.0.update_from_arg_matches_mut(matches)
    }
}

impl<T> std::ops::Deref for Deferred<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

#[derive(Debug, Parser)]
#[command(name = "thala", about = "Thala 工作管理介面")]
struct Cli {
    #[arg(long, global = true, value_name = "PATH", help = "設定檔路徑")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(about = "排入 claim 或 repo 的暫停請求，執行中的步驟照常完成")]
    Pause(pause::PauseArgs),
    #[command(about = "排入指定 claim 或 repo 的恢復請求")]
    Resume(pause::ResumeArgs),
    #[command(subcommand, about = "直接部署線上管理 repo 登記")]
    Repo(repo::RepoCommand),
    #[command(subcommand, about = "工作流程的使用統計")]
    Workflow(workflow::WorkflowCommand),
    #[command(about = "直接部署的受管 repo 只按上游同名分支快轉")]
    SyncTarget(sync_target::SyncTargetArgs),
    #[command(about = "提交 claim 或修訂 spec／授權")]
    Submit {
        #[arg(long, value_name = "PATH", help = "SubmitRecord JSON 檔案")]
        file: Option<PathBuf>,
        #[arg(long, requires = "file", conflicts_with_all = ["smoke", "revise_spec", "revise_authorization"], help = "使用已登記 repo 的授權範本展開簡式送件")]
        from_template: bool,
        #[arg(long, requires = "file", conflicts_with_all = ["text", "smoke", "revise_spec", "revise_authorization"], help = "只輸出完整 SubmitRecord JSON，不寫入資料庫")]
        dry_run: bool,
        #[arg(long, value_name = "CLAIM", help = "修訂指定 claim 的 spec")]
        revise_spec: Option<String>,
        #[arg(long, value_name = "CLAIM", help = "修訂指定 claim 的授權")]
        revise_authorization: Option<String>,
        #[arg(long, conflicts_with_all = ["revise_spec", "revise_authorization"], help = "installer 專用的冪等 smoke claim")]
        smoke: bool,
        #[arg(
            long,
            value_name = "CLAIM",
            requires = "smoke",
            conflicts_with = "file",
            conflicts_with_all = ["revise_spec", "revise_authorization"],
            help = "內建固定 smoke 的 claim id；只在 --smoke 且沒有 --file 時使用"
        )]
        claim_id: Option<String>,
        #[arg(
            long,
            value_name = "L",
            conflicts_with_all = ["smoke", "revise_spec", "revise_authorization"],
            help = "M5：在提交交易內掛上已開啟的 lane（lane_id）"
        )]
        lane: Option<String>,
        #[arg(
            long,
            value_name = "B",
            conflicts_with_all = ["smoke", "revise_spec", "revise_authorization"],
            help = "M5：spec 輸入，已 done 的非 development claim；可重複"
        )]
        spec_input: Vec<String>,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(
        about = "讀取 status；未指定 claim 時列出全部未結案及最近 50 件已結案，較早的請指定 claim 查詢"
    )]
    Status {
        #[arg(
            long,
            value_name = "CLAIM",
            conflicts_with = "runtime",
            help = "只讀取指定 claim"
        )]
        claim: Option<String>,
        #[arg(long, help = "讀取 runtime instance、Core 程序、release 與派工閘門")]
        runtime: bool,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(
        about = "讀取待判斷問題佇列",
        long_about = "預設輸出 JSON 陣列。舊版設定每項為 [claim, question]，使用 repos 清單時每項含 repo、claim 與 question。可用 --text 顯示問題。\n\nHost：thala-ctl exec decision-queue"
    )]
    DecisionQueue {
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(
        about = "以 JSON 讀取指定 claim 的下一步 view",
        long_about = "以 JSON 讀取 monitor 下一步 view：claim、facts_seq、rendered、questions、progress、closed、derived_unix。\n\nHost：thala-ctl exec next-step --claim <CLAIM>"
    )]
    NextStep {
        #[arg(long, value_name = "CLAIM", help = "claim id")]
        claim: String,
    },
    #[command(about = "讀取 job 的用量與派工選模紀錄")]
    Inspect {
        #[arg(long, value_name = "CLAIM")]
        claim: String,
        #[arg(value_name = "JOB@ATTEMPT")]
        job: String,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(about = "回答目前開放的問題")]
    Decide {
        #[arg(long, value_name = "CLAIM", help = "claim id")]
        claim: String,
        #[arg(long, value_name = "INDEX", help = "status 顯示的問題索引，從 0 起")]
        question: usize,
        #[arg(long, value_name = "PATH", help = "AnswerRecord JSON 檔案")]
        answer: PathBuf,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(about = "結案並要求 daemon 取消執行中的 job")]
    Cancel {
        #[arg(value_name = "CLAIM")]
        claim: String,
        #[arg(long, value_name = "TEXT", help = "結案原因")]
        reason: String,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(about = "檢查持久狀態與本機資源")]
    Doctor {
        #[command(subcommand)]
        subcommand: Option<DoctorSubcommand>,
        #[arg(long, help = "出關 cleanup 判定（唯讀）")]
        exit_gate: bool,
        #[arg(long, value_name = "JOB@ATTEMPT", help = "只重查程序樹，不寫入資料")]
        confirm_absent: Option<String>,
        #[arg(long, value_name = "TEXT", help = "重查原因")]
        reason: Option<String>,
        #[arg(long, help = "任一 doctor 明細以 error: 開頭即拒絕")]
        strict: bool,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(about = "立即更新 agent 或 skill 清單")]
    Refresh {
        #[arg(long, help = "更新 agent 觀測")]
        agents: bool,
        #[arg(long, help = "更新 skill 清單")]
        skills: bool,
        #[arg(long, help = "建立 GitHub forge 手動刷新請求")]
        forge: bool,
        #[command(flatten)]
        output: OutputOptions,
    },
    #[command(flatten)]
    M4(crate::cli_m4::M4Command),
    #[command(flatten)]
    M5(crate::cli_m5::M5Command),
    #[command(flatten)]
    M6(crate::cli_m6::M6Command),
}

impl Commands {
    // 需要單一 checkout 的安裝、試跑與驗收命令不可使用清單的空 repo_dir。
    fn supports_multi_repo(&self) -> bool {
        use crate::cli_m4::M4Command;
        use crate::cli_m5::M5Command;
        match self {
            Self::M4(M4Command::Volume(args)) => args.is_restore(),
            Self::M5(M5Command::Trial(args)) => args.supports_multi_repo(),
            Self::Submit { .. }
            | Self::Pause(_)
            | Self::Resume(_)
            | Self::Repo(_)
            | Self::Workflow(_)
            | Self::SyncTarget(_)
            | Self::M4(
                M4Command::Admin(_)
                | M4Command::Drain(_)
                | M4Command::Intake(_)
                | M4Command::Budget(_)
                | M4Command::Retention(_)
                | M4Command::Forge(_)
                | M4Command::Health(_)
                | M4Command::Release(_),
            )
            | Self::M5(M5Command::Ops(_) | M5Command::Intervene(_) | M5Command::Shadow(_))
            | Self::M6(_)
            | Self::Inspect { .. }
            | Self::Decide { .. }
            | Self::Cancel { .. }
            | Self::Refresh { .. }
            | Self::Status { .. }
            | Self::DecisionQueue { .. }
            | Self::NextStep { .. }
            | Self::Doctor {
                exit_gate: false, ..
            } => true,
            _ => false,
        }
    }
}

#[derive(Debug, Subcommand)]
enum DoctorSubcommand {
    #[command(about = "壓縮已彙總的 mutation audit 明細")]
    CompactAudit(crate::cli_m5::doctor_compact::CompactAuditArgs),
}

#[derive(Debug, Default, Args)]
struct OutputOptions {
    #[arg(long, conflicts_with = "text", help = "輸出 JSON（預設）")]
    json: bool,
    #[arg(long, conflicts_with = "json", help = "輸出固定文字")]
    text: bool,
}

#[derive(Debug)]
pub(crate) enum CliError {
    Input(&'static str),
    /// 輸入檔的內容不符，訊息指出是哪個欄位。
    InputDetail(String),
    Rejected(&'static str),
    ConfigRejected(String),
    PauseTimeout(String),
    DrainTimeout {
        active_jobs: Vec<String>,
        pending_git_operations: Vec<String>,
    },
    Store,
    StoreOpen(String),
    Io,
    /// A local read or Git query failed; `stage` names the step and `detail` is its error text,
    /// printed on stderr so a failing run can be diagnosed from its output alone.
    IoAt {
        stage: &'static str,
        detail: String,
    },
    /// The discovery environment or worker pool could not be built, so no harness was observed.
    /// `detail` is printed on stderr; the refusal is also recorded as a doctor entry.
    DiscoveryUnavailable {
        detail: String,
    },
    /// `thala health` 的 unhealthy（1）或 degraded（2）。`detail` 印到 stderr。
    Health {
        code: u8,
        detail: &'static str,
    },
}

impl CliError {
    pub(crate) fn invalid_answer(error: &serde_json::Error) -> Self {
        Self::InputDetail(format!("AnswerRecord 格式錯誤：{error}"))
    }

    pub(crate) fn store_open(error: StoreError) -> Self {
        let reason = match error {
            StoreError::MaintenanceInProgress => "資料庫維護中，請稍後重試".to_owned(),
            StoreError::SchemaNewerThanBinary { db, max_known } if db > max_known => format!(
                "資料庫 schema 較新（db={db}, binary_max={max_known}），請改用相符版本的 binary"
            ),
            // CLI 不執行 migration。低於可讀下限且未宣告 migrates_to 時，store 也回傳 TooNew。
            StoreError::SchemaNewerThanBinary { .. } | StoreError::SchemaNeedsMigration { .. } => {
                "資料庫需要 migration，請由 Core 升級".to_owned()
            }
            _ => return Self::Store,
        };
        Self::StoreOpen(reason)
    }

    fn exit_code(&self) -> u8 {
        match self {
            Self::Input(_) | Self::InputDetail(_) => 2,
            Self::Rejected(_) | Self::ConfigRejected(_) => 3,
            Self::DrainTimeout { .. } | Self::PauseTimeout(_) => 5,
            Self::Store
            | Self::StoreOpen(_)
            | Self::Io
            | Self::IoAt { .. }
            | Self::DiscoveryUnavailable { .. } => 4,
            Self::Health { code, .. } => *code,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Input(message) | Self::Rejected(message) => message,
            Self::ConfigRejected(message)
            | Self::InputDetail(message)
            | Self::StoreOpen(message)
            | Self::PauseTimeout(message) => message,
            Self::Health { detail, .. } => detail,
            Self::DrainTimeout { .. } => "排空逾時",
            Self::Store => "資料庫操作失敗",
            Self::Io | Self::IoAt { .. } => "本機資料讀寫失敗",
            Self::DiscoveryUnavailable { .. } => "盤點環境不可用",
        }
    }
}

/// Run the CLI with arguments and process environment supplied by the bin main.
pub fn run(
    arguments: impl IntoIterator<Item = OsString>,
    config_from_environment: Option<OsString>,
    environment: BTreeMap<String, String>,
) -> u8 {
    let stdout = io::stdout();
    let stderr = io::stderr();
    run_with_output(
        arguments,
        config_from_environment,
        environment,
        &mut stdout.lock(),
        &mut stderr.lock(),
    )
}

pub(crate) fn run_with_output(
    arguments: impl IntoIterator<Item = OsString>,
    config_from_environment: Option<OsString>,
    environment: BTreeMap<String, String>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> u8 {
    let mut parse_arguments = vec![OsString::from("thala")];
    parse_arguments.extend(arguments);
    let cli = match Cli::try_parse_from(parse_arguments) {
        Ok(cli) => cli,
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            let _ = error.print();
            return 0;
        }
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayVersion => {
            let _ = error.print();
            return 0;
        }
        Err(_) => {
            let _ = writeln!(stderr, "參數格式錯誤");
            return 2;
        }
    };
    // 能力握手只證明這個 binary 會簽收。讀設定或開 store 會把壞掉的設定誤判成舊版。
    if let Commands::M5(command) = &cli.command {
        if let Some(token) = command.ops_receipt_capability_token() {
            let _ = writeln!(stdout, "{token}");
            return 0;
        }
    }
    let config_path = cli
        .config
        .or_else(|| config_from_environment.map(PathBuf::from));
    let Some(config_path) = config_path else {
        let _ = writeln!(stderr, "缺少 --config 或 THALA_CONFIG");
        return 2;
    };
    let config = match load_runtime_config(&config_path) {
        Ok(config) => config,
        Err(error) => {
            let _ = writeln!(stderr, "設定檔無法讀取或內容無效");
            let _ = writeln!(stderr, "診斷：{}", config_diagnostic(&error));
            return 4;
        }
    };
    if !config.repos.is_empty() && !cli.command.supports_multi_repo() {
        let _ = writeln!(stderr, "這個命令尚未支援多 repo");
        return 3;
    }
    match handle_command(&config, &config_path, cli.command, &environment, stderr) {
        Ok(output) => {
            let _ = writeln!(stdout, "{output}");
            0
        }
        Err(error) => {
            let _ = writeln!(stderr, "{}", error.message());
            if let CliError::IoAt { stage, detail } = &error {
                let _ = writeln!(stderr, "診斷：{stage}：{detail}");
            }
            if let CliError::DiscoveryUnavailable { detail } = &error {
                let _ = writeln!(stderr, "診斷：盤點環境：{detail}");
            }
            if let CliError::DrainTimeout {
                active_jobs,
                pending_git_operations,
            } = &error
            {
                let _ = writeln!(stderr, "仍在執行 jobs：{}", active_jobs.join(","));
                let _ = writeln!(
                    stderr,
                    "待處理 git 操作：{}",
                    pending_git_operations.join(",")
                );
            }
            error.exit_code()
        }
    }
}

// serde 的錯誤文字可能包含輸入值或未知鍵。只取錯誤類別與位置。
fn json_diagnostic(error: &serde_json::Error) -> String {
    if let Some(kind) = error.io_error_kind() {
        return format!("無法讀取（{kind:?}）");
    }
    let reason = if error.is_data() {
        "JSON 欄位或型別錯誤"
    } else {
        "JSON 格式錯誤"
    };
    if error.line() == 0 {
        return reason.into();
    }
    format!(
        "{reason}（line {} column {}）",
        error.line(),
        error.column()
    )
}

fn config_diagnostic(error: &io::Error) -> String {
    if let Some(inner) = error.get_ref() {
        if let Some(json) = inner.downcast_ref::<serde_json::Error>() {
            return json_diagnostic(json);
        }
        if let Some(setting) = inner.downcast_ref::<crate::config::InvalidSetting>() {
            return format!("內容無效：{}", setting.field);
        }
    }
    if error.kind() == io::ErrorKind::InvalidData {
        format!("內容無效：{error}")
    } else {
        format!("無法開啟（{:?}）", error.kind())
    }
}

#[cfg(target_os = "linux")]
fn config_at(stage: &'static str) -> impl FnOnce(io::Error) -> CliError {
    move |error| CliError::IoAt {
        stage,
        detail: config_diagnostic(&error),
    }
}

/// Turn a failed local read or Git query into [`CliError::IoAt`] for the named stage.
fn io_at<E: std::fmt::Display>(stage: &'static str) -> impl FnOnce(E) -> CliError {
    move |error| CliError::IoAt {
        stage,
        detail: error.to_string(),
    }
}

/// Return the identity digests of the eight M1 workflow fixtures embedded in the CLI.
pub fn built_in_workflow_identities() -> Vec<String> {
    WORKFLOW_FIXTURES
        .iter()
        .map(|(source, _)| {
            let workflow: Workflow =
                serde_json::from_str(source).expect("embedded workflow fixture remains valid JSON");
            serde_json::to_value(workflow.identity())
                .expect("workflow identity serializes")
                .as_str()
                .expect("workflow identity serializes as text")
                .to_owned()
        })
        .collect()
}

fn handle_command(
    config: &DaemonConfig,
    config_path: &Path,
    command: Commands,
    environment: &BTreeMap<String, String>,
    stderr: &mut impl Write,
) -> Result<String, CliError> {
    // 正式送件及暫停操作在設定目錄共享鎖內重讀，持有至 SQLite 提交。
    #[cfg(target_os = "linux")]
    let (guard, current) = if matches!(
        command,
        Commands::Submit { dry_run: false, .. } | Commands::Pause(_) | Commands::Resume(_)
    ) && crate::gates::supports_sync(config)
        && !config_path.as_os_str().is_empty()
    {
        let guard = repo::config_lock(config_path, true)?;
        (
            Some(guard),
            Some(load_runtime_config(config_path).map_err(config_at("重讀 repo 登記"))?),
        )
    } else {
        (None, None)
    };
    #[cfg(target_os = "linux")]
    let config = current.as_ref().unwrap_or(config);
    match command {
        Commands::Pause(args) => {
            let (scope, receipt) = pause::start(config, &args)?;
            #[cfg(target_os = "linux")]
            drop(guard);
            pause::report(config, args, scope, receipt)
        }
        Commands::Resume(args) => pause::resume(config, args),
        Commands::Repo(args) => repo::run(config, config_path, args),
        Commands::Workflow(command) => workflow::run(config, &command),
        Commands::SyncTarget(args) => sync_target::run(config, config_path, &args),
        Commands::Submit {
            file,
            from_template,
            dry_run,
            revise_spec,
            revise_authorization,
            smoke,
            claim_id,
            lane,
            spec_input,
            output,
        } => submit(
            config,
            file,
            from_template.then_some(config_path),
            dry_run,
            revise_spec,
            revise_authorization,
            smoke,
            claim_id,
            submit_placement(lane, spec_input)?,
            output.text,
            environment,
        ),
        Commands::Status {
            claim,
            runtime,
            output,
        } => {
            if let Some(claim) = claim.as_deref() {
                validate_claim_id(claim)?;
            }
            let claim = claim.map(ClaimId::from);
            let mut status = status_view(config, claim.as_ref())?;
            if config.forge_not_applicable(status.runtime.isolation) {
                status.runtime.refresh.retain(|record| {
                    record.kind != thala_domain::release::RefreshKind::ForgeRefresh
                });
            }
            if status.degraded {
                report_offline(config, false, stderr)?;
            }
            let show_repo = !config.repos.is_empty();
            if show_repo {
                if status.claims.iter().any(|claim| claim.repo.is_none()) {
                    let connection = read_only_store(config)?;
                    for claim in status
                        .claims
                        .iter_mut()
                        .filter(|claim| claim.repo.is_none())
                    {
                        claim.repo = claim_repo(&connection, &claim.claim)?;
                    }
                }
                for repo in &config.repos {
                    status
                        .runtime
                        .active_claims_per_repo
                        .entry(repo.repo_id.clone())
                        .or_default();
                    status
                        .runtime
                        .active_jobs_per_repo
                        .entry(repo.repo_id.clone())
                        .or_default();
                }
            }
            if runtime {
                let core_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
                let core = crate::envelope_io::read_limited_nofollow(
                    &core_path,
                    crate::envelope_io::MAX_ENVELOPE_BYTES,
                )
                .ok()
                .and_then(|bytes| serde_json::from_slice::<CoreRuntimeDocument>(&bytes).ok());
                if output.text {
                    return Ok(format!(
                        "{}\nCore：{}\ngates：{}\nrelease：{}",
                        render_status_text(&status, show_repo),
                        core.as_ref().map_or_else(
                            || "未知".to_owned(),
                            |v| serde_json::to_string(v).unwrap_or_else(|_| "未知".to_owned())
                        ),
                        json_output(&status.runtime.gates)?,
                        json_output(&status.runtime.release)?
                    ));
                }
                let mut view =
                    serde_json::to_value(&status.runtime).map_err(|_| CliError::Store)?;
                view["core"] = core
                    .as_ref()
                    .and_then(|c| serde_json::to_value(c).ok())
                    .unwrap_or(serde_json::Value::Null);
                return json_output(&view);
            }
            if output.text {
                Ok(render_status_text(&status, show_repo))
            } else {
                json_output(&status)
            }
        }
        Commands::DecisionQueue { output } => {
            monitor_projection(config, MonitorQuery::DecisionQueue, output.text)
        }
        Commands::NextStep { claim } => {
            validate_claim_id(&claim)?;
            monitor_projection(
                config,
                MonitorQuery::NextStepWithPauses {
                    claim: ClaimId::from(claim),
                },
                false,
            )
        }
        Commands::Inspect { claim, job, output } => inspect_job(config, &claim, &job, output.text),
        Commands::Decide {
            claim,
            question,
            answer,
            output,
        } => decide(config, &claim, question, &answer, output.text),
        Commands::Cancel {
            claim,
            reason,
            output,
        } => cancel(config, &claim, &reason, output.text),
        Commands::Doctor {
            subcommand,
            exit_gate,
            confirm_absent,
            reason,
            strict,
            output,
        } => {
            if exit_gate {
                if subcommand.is_some() || confirm_absent.is_some() || reason.is_some() || strict {
                    return Err(CliError::Input(
                        "--exit-gate 不可搭配 doctor 子命令、--confirm-absent、--reason 或 --strict",
                    ));
                }
                return crate::cli_m5::exit_gate::run(config, output.text);
            }
            if let Some(DoctorSubcommand::CompactAudit(args)) = subcommand {
                return crate::cli_m5::doctor_compact::run(&args, config, environment);
            }
            if strict && (confirm_absent.is_some() || reason.is_some()) {
                return Err(CliError::Input("--strict 不可搭配 --confirm-absent"));
            }
            if let Some(job) = confirm_absent {
                let reason = reason.ok_or(CliError::Input("confirm-absent 需要 --reason"))?;
                confirm_absent_job(config, &job, &reason, output.text, environment)
            } else {
                if reason.is_some() {
                    return Err(CliError::Input("--reason 只能搭配 --confirm-absent"));
                }
                if strict {
                    reject_strict_doctor_file(config)?;
                }
                let (mut doctor, offline) = doctor_view(config)?;
                if strict {
                    reject_doctor_errors(config, &doctor.entries)?;
                }
                if offline {
                    report_offline(config, strict, stderr)?;
                }
                let repos = add_live_doctor_counts(config, environment, &mut doctor)?;
                if strict {
                    if let Some(error) = strict_worktree_scan_error(&doctor.entries) {
                        return Err(error);
                    }
                }
                if !repos.rows.is_empty() {
                    return repos.render(&doctor, output.text);
                }
                if output.text {
                    Ok(render_doctor_text(&doctor))
                } else {
                    json_output(&doctor)
                }
            }
        }
        Commands::M4(command) => command.run(config, environment),
        Commands::M5(command) => command.run(config, environment),
        Commands::M6(command) => command.run(config, environment),
        Commands::Refresh {
            agents,
            skills,
            forge,
            output,
        } => {
            let refresh_agents = agents || (!skills && !forge);
            let refresh_skills = skills || (!agents && !forge);
            let mut connection = open_checked_state(config)?;
            let agent_count = if refresh_agents {
                refresh_agent_snapshots(config, &mut connection, environment)?
            } else {
                0
            };
            let skill_count = if refresh_skills {
                refresh_skill_snapshot(config, &connection)?
            } else {
                0
            };
            let forge_count = if forge {
                crate::github::request_manual_refresh(&connection, config)
                    .map_err(map_business_write_error)?
            } else {
                0
            };
            if output.text {
                Ok(format!(
                    "已完成刷新：agent 觀測 {agent_count} 筆，skill 清單 {skill_count} 項，forge 請求 {forge_count} 筆"
                ))
            } else {
                json_output(&serde_json::json!({
                    "訊息": "已完成刷新",
                    "agent數量": agent_count,
                    "skill數量": skill_count,
                    "forge請求數": forge_count,
                }))
            }
        }
    }
}

fn submit_builtin_smoke(
    config: &DaemonConfig,
    claim: &str,
    text: bool,
) -> Result<String, CliError> {
    let record = builtin_smoke_record(config, claim)?;
    validate_submit_record(&record)?;
    let workflow = built_in_workflow(&record.workflow)?;
    let connection = open_checked_state(config)?;
    thala_store::write::submit_smoke_claim(&connection, &record, &workflow)
        .map_err(map_submit_write_error)?;
    if text {
        Ok(format!("已提交 claim：{}", record.claim))
    } else {
        json_output(&serde_json::json!({
            "claim": record.claim,
            "訊息": "已提交",
        }))
    }
}

pub(crate) fn validate_submit_record(record: &SubmitRecord) -> Result<(), CliError> {
    if thala_domain::projection::validate_submit(record).is_err()
        || record.spec.validate().is_err()
        || record.authorization.validate().is_err()
        || record.budget.scope != BudgetScope::Claim
        || !matches!(&record.budget.owner, BudgetOwner::Claim(owner) if owner == &record.claim)
    {
        return Err(CliError::Input(
            "提交資料不符合 claim、spec、授權或 budget 規則",
        ));
    }
    Ok(())
}

fn builtin_smoke_record(config: &DaemonConfig, claim: &str) -> Result<SubmitRecord, CliError> {
    match config.repos.as_slice() {
        [] => smoke_submit_record(&config.repo_id, claim, false),
        [repo] => {
            let mut record = smoke_submit_record(&repo.repo_id, claim, false)?;
            if let Some(branch) = &repo.target_branch {
                record.target_branch.clone_from(branch);
            }
            Ok(record)
        }
        _ => Err(CliError::Input("多 repo 的 smoke 需要 --file 指定 repo")),
    }
}

pub(crate) fn smoke_submit_record(
    repo_id: &str,
    claim: &str,
    same_uid_opt_in: bool,
) -> Result<SubmitRecord, CliError> {
    validate_claim_id(claim)?;
    let claim_id = ClaimId::from(claim);
    let repo = if repo_id.is_empty() {
        "installer-smoke".to_owned()
    } else {
        repo_id.to_owned()
    };
    let budget = Budget::new(
        BudgetId::from("installer-smoke"),
        BudgetScope::Claim,
        BudgetOwner::Claim(claim_id.clone()),
        Units(16),
    )
    .map_err(|_| CliError::Input("內建 smoke budget 無效"))?;
    // 前兩個為 tier1；其後依序加入較高 tier 的模型，使 reviewer_above_builder 規則下
    // 至少有一個 builder 候選存在更高 tier 且不同模型的 reviewer。
    let models: Vec<_> = [
        ("codex", "gpt-6-luna"),
        ("claude", "claude-haiku-5-5"),
        ("codex", "gpt-6.1-terra"),
        ("claude", "claude-sonnet-5-5"),
        ("codex", "gpt-6.1-sol"),
        ("claude", "claude-opus-5-5"),
    ]
    .into_iter()
    .map(|(harness, model)| thala_domain::authorization::AgentModel {
        harness: harness.into(),
        model: model.into(),
    })
    .collect();
    Ok(SubmitRecord {
        claim: claim_id,
        issue: None,
        repo,
        target_branch: "main".to_owned(),
        spec: Spec {
            id: SpecId::from("installer-smoke"),
            version: 1,
            goal: "installer smoke".to_owned(),
            scope: "installer".to_owned(),
            non_goals: Vec::new(),
            constraints: vec![
                "verify-only: fixture repo 的工作樹內容不得變更；只允許空 commit、驗證及本機 merge"
                    .into(),
            ],
            acceptance_criteria: vec![
                AcceptanceCriterion {
                    id: AcceptanceCriterionId::from("AC-1"),
                    statement: "fixture unit gate 驗證原始內容且不修改工作樹".into(),
                    verification: VerificationKind::MachineGate {
                        gate: thala_domain::ids::GateId::from("unit"),
                    },
                    gherkin: Vec::new(),
                },
                AcceptanceCriterion {
                    id: AcceptanceCriterionId::from("AC-2"),
                    statement: "review 確認 verify-only smoke 無內容變更".to_owned(),
                    verification: VerificationKind::Review {
                        independence: IndependenceRequirement::DifferentAgentModel,
                    },
                    gherkin: Vec::new(),
                },
            ],
            derived_from: None,
            jev_fields: JevTypedFields {
                task_class: Some(thala_domain::workflow::TaskClass::NormalDevelopment),
                sizing_inputs: Some(thala_domain::spec::SizingInputs {
                    criteria_count: 2,
                    touched_areas: vec!["installer fixture".into()],
                }),
                uncertainty: Some("low".into()),
                candidate_context: Some("verify-only fixture repo".into()),
                agent_model_context: models.clone(),
            },
        },
        authorization: Authorization {
            version: 1,
            allowed_agent_models: models,
            retry_limit: 2,
            adversarial_review_limit: 8,
            allowed_git_operations: BTreeSet::from([
                thala_domain::git_operation::GitOperationKind::FormShipCandidate,
                thala_domain::git_operation::GitOperationKind::Merge,
                thala_domain::git_operation::GitOperationKind::CreateCandidateRef,
                thala_domain::git_operation::GitOperationKind::RecycleCandidateRef,
                thala_domain::git_operation::GitOperationKind::DeleteBranch,
            ]),
            api_fallback: ApiFallback::Forbidden,
            auto_adopt_judgment: BTreeMap::new(),
            independence: IndependenceRequirement::DifferentAgentModel,
            max_concurrent_jobs_global: 1,
            max_concurrent_jobs_per_subscription: 1,
            cancel_running_on_tighten: false,
            require_plan_review_on_risk: false,
            blocked_ask_after_secs: None,
            same_uid_opt_in,
            measurement_freeze: None,
            child_claim_allowance: None,
            expiry: None,
        },
        budget,
        workflow: WorkflowKind::SatisfyUntilDone,
    })
}

#[allow(clippy::too_many_arguments)] // clap 的 Submit 旗標逐一傳入；placement 只在新提交使用（clap 互斥）。
fn submit(
    config: &DaemonConfig,
    file: Option<PathBuf>,
    template_config: Option<&Path>,
    dry_run: bool,
    revise_spec_claim: Option<String>,
    revise_authorization_claim: Option<String>,
    smoke: bool,
    claim_id: Option<String>,
    placement: SubmitPlacementRecord,
    text: bool,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    if smoke && file.is_none() {
        let Some(claim_id) = claim_id else {
            return Err(CliError::Input("submit --smoke 需要 --file 或 --claim-id"));
        };
        return submit_builtin_smoke(config, &claim_id, text);
    }
    let file = file.ok_or(CliError::Input("submit 需要 --file"))?;
    match (revise_spec_claim, revise_authorization_claim) {
        (Some(claim), None) => return revise_spec(config, &claim, file, text),
        (None, Some(claim)) => return revise_authorization(config, &claim, file, text),
        (Some(_), Some(_)) => {
            return Err(CliError::Input(
                "--revise-spec 與 --revise-authorization 不可同時使用",
            ))
        }
        (None, None) => {}
    }
    let mut input = read_json_file(&file)?;
    let generated = template_config.is_some() && input.get("claim").is_none();
    let (mut record, extras, template) = match template_config {
        #[cfg(target_os = "linux")]
        Some(path) => {
            let (record, extras, source) = submit_template::expand(config, path, input)?;
            (record, extras, Some(source))
        }
        #[cfg(not(target_os = "linux"))]
        Some(_) => return Err(CliError::Rejected("授權範本只支援 Linux 同 UID 直接部署")),
        None => {
            let extras = submit_workflow::take(&mut input)?;
            let record: SubmitRecord = serde_json::from_value(input)
                .map_err(|_| CliError::Input("SubmitRecord 格式錯誤"))?;
            (record, extras, None::<PathBuf>)
        }
    };
    if !config.accepts_target(&record.repo, &record.target_branch) {
        if let Some(path) = &template {
            return Err(CliError::ConfigRejected(format!(
                "套用 {} 後，repo {} 的 target_branch 與登記不符",
                path.display(),
                record.repo
            )));
        }
        if !config.repos.is_empty() {
            return Err(CliError::Input("claim 的 repo 或目標分支未登記"));
        }
        return Err(CliError::Input("claim 的 repo 與 daemon 的 repo id 不符"));
    }
    validate_claim_id(record.claim.as_ref())?;
    if record.spec.acceptance_criteria.is_empty() {
        return Err(CliError::Input("spec 必須至少包含一項驗收標準"));
    }
    let workflow = submit_workflow::workflow(&mut record, &extras.children)?;
    validate_submit_record(&record)?;
    if template.is_some() || dry_run {
        if record.authorization.version == 0 {
            return Err(CliError::Input("authorization.version 必須從 1 開始"));
        }
        for id in workflow
            .bindings
            .iter()
            .flat_map(|binding| &binding.satisfies)
        {
            if !record
                .spec
                .acceptance_criteria
                .iter()
                .any(|ac| ac.id == *id)
            {
                return Err(CliError::ConfigRejected(format!(
                    "workflow 需要驗收標準 {id}"
                )));
            }
        }
    }
    if dry_run {
        let mut value = serde_json::json!(record);
        value["authorization"]["same_uid_opt_in"] = record.authorization.same_uid_opt_in.into();
        submit_workflow::restore(&mut value, &record, &workflow, &extras);
        return json_output(&value);
    }
    let connection = open_checked_state(config)?;
    if !extras.children.is_empty() {
        thala_store::write::insert_workflow(&connection, &thala_domain::workflow::child_workflow())
            .map_err(map_submit_write_error)?;
    }
    let submitted = if smoke {
        thala_store::write::submit_smoke_claim(&connection, &record, &workflow)
    } else {
        // §4.13 同步清單 6：placement 與登記清單在同一提交交易內套用 validate_submit_m5。無凍結、無 lane、
        // 無 spec input 時與 M4 相同（`submit_claim` 即以預設 placement 與空清單委派此入口）。
        let registry = submit_issue_registry(environment, &connection, &record, &placement)?;
        thala_store::write::submit_selected_claim(
            &connection,
            &record,
            &workflow,
            &placement,
            &registry,
            unix_now(),
            extras.selection.detail(),
        )
    };
    if let Err(error) = submitted {
        // 重送可能先撞上同一份 spec。等交易失敗再查 claim，也涵蓋並行送出與已結案的情形。
        if generated
            && matches!(&error, StoreError::Sqlite(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation))
            && claim_repo(&connection, &record.claim)?.is_some()
        {
            return Err(CliError::ConfigRejected(format!(
                "claim {} 已存在，內容相同，若要重做請在送件檔寫明 `claim`",
                record.claim
            )));
        }
        return Err(map_submit_write_error(error));
    }
    if let Some(path) = template {
        let auth = &record.authorization;
        let models = auth
            .allowed_agent_models
            .iter()
            .map(|m| format!("{}/{}", m.harness, m.model))
            .collect::<Vec<_>>()
            .join("、");
        if text {
            return Ok(format!(
                "已提交 claim：{}\n範本檔：{}\n目標分支：{}\n允許的模型：{}\nsame_uid_opt_in：{}\nbudget：{}",
                record.claim, path.display(), record.target_branch, models, auth.same_uid_opt_in,
                record.budget.limit.0
            ));
        }
        return json_output(&serde_json::json!({
            "claim":record.claim, "訊息":"已提交", "template_file":path.display().to_string(),
            "target_branch":record.target_branch, "allowed_agent_models":models,
            "same_uid_opt_in":auth.same_uid_opt_in, "budget":record.budget.limit,
        }));
    }
    if text {
        Ok(format!("已提交 claim：{}", record.claim))
    } else {
        json_output(&serde_json::json!({
            "claim": record.claim,
            "訊息": "已提交",
        }))
    }
}

/// M5 提交位置（命令表 `thala submit --file C [--lane L] [--spec-input B]…`）：spec input 的 claim id
/// 格式錯或重複為用法錯；lane 是否存在、開啟、未超 cap 由提交交易判定（REFUSED）。
fn submit_placement(
    lane: Option<String>,
    spec_inputs: Vec<String>,
) -> Result<SubmitPlacementRecord, CliError> {
    let mut seen = BTreeSet::new();
    for input in &spec_inputs {
        validate_claim_id(input)?;
        if !seen.insert(input.as_str()) {
            return Err(CliError::Input("--spec-input 不可重複"));
        }
    }
    Ok(SubmitPlacementRecord {
        lane,
        spec_inputs: spec_inputs.into_iter().map(ClaimId::from).collect(),
    })
}

/// J14 凍結包在容器內的位置：`$THALA_HOST_ROOT/config` 的唯讀 bind（§1.6 J14；實作期修訂，WP4 review7 #4）。
const FREEZE_BUNDLE_DIR: &str = "/etc/thala/m5-exit";
const FREEZE_ISSUE_REGISTRY_FILE: &str = "issues.json";

/// 登記順序判定用的登記清單（§5.3 第 2 點）：只在凍結有效、提交不帶 lane 且授權綁該凍結時讀取。
/// 來源是 J14 凍結包的 `/etc/thala/m5-exit/issues.json`（與 freeze install 同一載體；實作期修訂，WP4 review7 #4），
/// 內容必須等於凍結的 `issue_registry_digest`；讀不到或不符時回空清單——store 只接受已有 `rc_defect_added`
/// 事件的 issue（fail-closed）。
fn submit_issue_registry(
    environment: &BTreeMap<String, String>,
    connection: &Connection,
    record: &SubmitRecord,
    placement: &SubmitPlacementRecord,
) -> Result<Vec<RegisteredIssueRecord>, CliError> {
    if placement.lane.is_some() {
        return Ok(Vec::new());
    }
    let Some((freeze, _)) = thala_store::facts::load_active_measurement_freeze(connection)
        .map_err(|_| CliError::Store)?
    else {
        return Ok(Vec::new());
    };
    if record.authorization.measurement_freeze != Some(freeze.freeze_digest) {
        return Ok(Vec::new());
    }
    let path = freeze_bundle_dir(environment).join(FREEZE_ISSUE_REGISTRY_FILE);
    Ok(fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<RegisteredIssueRecord>>(&bytes).ok())
        .filter(|registry| {
            thala_domain::digest::Digest::of(registry) == freeze.issue_registry_digest
        })
        .unwrap_or_else(|| {
            eprintln!(
                "凍結包登記清單 {} 讀不到或與 issue_registry_digest 不符；只接受 RC 缺陷 issue",
                path.display()
            );
            Vec::new()
        }))
}

/// 凍結包目錄；test-support 可以 `THALA_TEST_M5_EXIT_DIR` 換成暫存目錄，測試不讀真實的 `/etc/thala`。
fn freeze_bundle_dir(environment: &BTreeMap<String, String>) -> PathBuf {
    #[cfg(feature = "test-support")]
    if let Some(dir) = environment
        .get("THALA_TEST_M5_EXIT_DIR")
        .filter(|dir| !dir.trim().is_empty())
    {
        return PathBuf::from(dir);
    }
    #[cfg(not(feature = "test-support"))]
    let _ = environment;
    PathBuf::from(FREEZE_BUNDLE_DIR)
}

/// 提交的 store 錯誤：M5 提交規則（凍結、lane、登記順序、spec input、smoke）的拒絕為 `REFUSED`（退出 3），
/// 細節先印到 stderr；其餘沿用 [`map_business_write_error`]。
fn map_submit_write_error(error: StoreError) -> CliError {
    match error {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => {
            eprintln!("{message}");
            CliError::Rejected("REFUSED")
        }
        error => map_business_write_error(error),
    }
}

fn revision_connection(
    config: &DaemonConfig,
    claim: &str,
) -> Result<StoreConnectionReceipt, CliError> {
    let connection = open_checked_state(config)?;
    if !config.repos.is_empty() {
        let repo: Option<String> = connection
            .query_row(
                "SELECT repo FROM claims WHERE claim_id = ?1",
                [claim],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| CliError::Store)?;
        if repo.is_some_and(|id| !config.repos.iter().any(|r| r.repo_id == id)) {
            return Err(CliError::Rejected(
                "claim 的 repo 未登記，請先重新加入 repo",
            ));
        }
    }
    Ok(connection)
}

const SPEC_REVISION_EFFECT: &str =
    "Core 會依新版重新規劃，採納新 plan 後生效並重新建置，舊 candidate、審查與裁定說明不沿用";

fn revise_spec(
    config: &DaemonConfig,
    claim: &str,
    file: PathBuf,
    text: bool,
) -> Result<String, CliError> {
    validate_claim_id(claim)?;
    let input = read_json_file(&file)?;
    let spec: thala_domain::spec::Spec =
        serde_json::from_value(input).map_err(|_| CliError::Input("spec 格式錯誤"))?;
    if spec.validate().is_err() {
        return Err(CliError::Input("spec 必須至少包含一項有效的驗收標準"));
    }
    let connection = revision_connection(config, claim)?;
    let spec_id: Option<String> = connection
        .query_row(
            "SELECT spec_id FROM claims WHERE claim_id = ?1 AND closure_kind IS NULL",
            [claim],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CliError::Store)?;
    let Some(spec_id) = spec_id else {
        return Err(CliError::Rejected("找不到可修訂的 claim"));
    };
    let accepted = spec.id.as_ref() == spec_id
        && thala_store::write::insert_spec_revision(&connection, &spec)
            .map_err(map_business_write_error)?;
    if !accepted {
        return Err(CliError::Input("修訂 spec 必須沿用 spec id 並提高版本"));
    }
    if text {
        Ok(format!(
            "已提交 claim {claim} 的 spec 修訂。{SPEC_REVISION_EFFECT}"
        ))
    } else {
        json_output(&serde_json::json!({
            "claim": claim,
            "spec_version": spec.version,
            "訊息": format!("已提交 spec 修訂。{SPEC_REVISION_EFFECT}"),
        }))
    }
}

fn revise_authorization(
    config: &DaemonConfig,
    claim: &str,
    file: PathBuf,
    text: bool,
) -> Result<String, CliError> {
    validate_claim_id(claim)?;
    let input = read_json_file(&file)?;
    let authorization: Authorization =
        serde_json::from_value(input).map_err(|_| CliError::Input("授權格式錯誤"))?;
    authorization
        .validate()
        .map_err(|_| CliError::Input("授權內容不合法：agent model 重複，或到期條件無效"))?;
    let connection = revision_connection(config, claim)?;
    let current_version: Option<u32> = connection
        .query_row(
            "SELECT max(version) FROM authorization WHERE claim_id = ?1",
            [claim],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CliError::Store)?
        .flatten();
    let Some(current_version) = current_version else {
        return Err(CliError::Rejected("找不到可修訂的 claim"));
    };
    if authorization.version <= current_version {
        return Err(CliError::Input("修訂授權必須提高版本"));
    }
    thala_store::write::insert_authorization_version(
        &connection,
        &ClaimId::from(claim),
        authorization.version,
        &authorization,
    )
    .map_err(map_submit_write_error)?;
    if text {
        Ok(format!("已提交 claim {claim} 的授權修訂"))
    } else {
        json_output(&serde_json::json!({
            "claim": claim,
            "authorization_version": authorization.version,
            "訊息": "已提交授權修訂",
        }))
    }
}

pub(crate) fn built_in_workflow(kind: &WorkflowKind) -> Result<Workflow, CliError> {
    let workflows = embedded_workflows()?;
    workflows
        .into_iter()
        .find(|workflow| &workflow.kind == kind)
        .ok_or(CliError::Input("找不到對應的內建 workflow"))
}

fn embedded_workflows() -> Result<Vec<Workflow>, CliError> {
    WORKFLOW_FIXTURES
        .iter()
        .map(|(source, expected)| {
            let workflow: Workflow = serde_json::from_str(source).map_err(|_| CliError::Store)?;
            if workflow.validate().is_err() {
                return Err(CliError::Store);
            }
            let identity =
                serde_json::to_value(workflow.identity()).map_err(|_| CliError::Store)?;
            if identity.as_str() != Some(*expected) {
                return Err(CliError::Store);
            }
            Ok(workflow)
        })
        .collect()
}

fn decide(
    config: &DaemonConfig,
    claim: &str,
    question_index: usize,
    answer_path: &Path,
    text: bool,
) -> Result<String, CliError> {
    validate_claim_id(claim)?;
    let input = read_json_file(answer_path)?;
    let answer: AnswerRecord =
        serde_json::from_value(input).map_err(|error| CliError::invalid_answer(&error))?;
    let connection = open_checked_state(config)?;
    let claim = ClaimId::from(claim);
    let view = thala_store::facts::load_derived_view(&connection, &claim)
        .map_err(|_| CliError::Store)?
        .ok_or(CliError::Rejected("目前沒有可回答的問題"))?;
    let question = view
        .questions
        .get(question_index)
        .cloned()
        .ok_or(CliError::Rejected("問題索引不存在或已失效"))?;
    let facts =
        thala_store::facts::load_claim_facts(&connection, &claim).map_err(|_| CliError::Store)?;
    decision_for_answer(&question, &answer, &facts).map_err(|error| match error {
        AnswerError::RetryCountOutOfRange | AnswerError::ModelNotAllowed => {
            CliError::ConfigRejected(error.to_string())
        }
        _ => CliError::Rejected("目前狀態不接受此回答"),
    })?;
    let request_id = thala_store::write::request_answer(
        &connection,
        &AnswerRequest {
            claim: claim.clone(),
            question,
            answer,
            origin: DecisionOrigin::MainAgentCli,
        },
    )
    .map_err(map_business_write_error)?;
    if text {
        Ok(format!("回答要求 {request_id} 已送出，待 Core 處理"))
    } else {
        json_output(&serde_json::json!({
            "request_id": request_id,
            "訊息": "待處理",
        }))
    }
}

fn cancel(
    config: &DaemonConfig,
    claim: &str,
    reason: &str,
    text: bool,
) -> Result<String, CliError> {
    validate_claim_id(claim)?;
    if reason.trim().is_empty() {
        return Err(CliError::Input("cancel 需要非空的結案原因"));
    }
    let connection = open_checked_state(config)?;
    let is_open: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1 AND closure_kind IS NULL)",
            [claim],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    if !is_open {
        return Err(CliError::Rejected("找不到尚未結案的 claim"));
    }
    let now = i64::try_from(unix_now()).map_err(|_| CliError::Store)?;
    let retention = i64::try_from(config.retention_secs).map_err(|_| CliError::Store)?;
    thala_store::write::cancel_claim(&connection, &ClaimId::from(claim), reason, now, retention)
        .map_err(map_business_write_error)?;
    if text {
        Ok(format!("已結案 claim：{claim}；daemon 將處理取消要求"))
    } else {
        json_output(&serde_json::json!({
            "claim": claim,
            "訊息": "已結案，取消要求已寫入",
        }))
    }
}

pub(crate) fn read_only_store(config: &DaemonConfig) -> Result<StoreConnectionReceipt, CliError> {
    checked_store(config, false)
}

// monitor v3 保留原有格式。只有清單模式的 CLI 才從 claim 補回舊投影未記錄的 repo。
fn claim_repo(connection: &Connection, claim: &ClaimId) -> Result<Option<RepoId>, CliError> {
    connection
        .prepare_cached("SELECT repo FROM claims WHERE claim_id = ?1")
        .and_then(|mut statement| {
            statement.query_row([claim.as_ref()], |row| row.get::<_, String>(0))
        })
        .optional()
        .map(|repo| repo.map(RepoId::from))
        .map_err(|_| CliError::Store)
}

fn repo_prefix(show_repo: bool, repo: Option<&RepoId>) -> String {
    if show_repo {
        format!("repo {}，", repo.map_or("未知", AsRef::as_ref))
    } else {
        String::new()
    }
}

/// 等主 agent 挑選方案時，附上可以比較的內容。
fn next_step_output(
    config: &DaemonConfig,
    mut value: serde_json::Value,
) -> Result<String, CliError> {
    let considered = value["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|question| question.get("select_candidate")?.get("considered").cloned());
    if let Some(considered) = considered {
        let considered = serde_json::from_value(considered).map_err(|_| CliError::Store)?;
        let claim = value["claim"].as_str().unwrap_or_default().into();
        let connection = read_only_store(config)?;
        value["choices"] = workflow::choices(&connection, &claim, &considered)?;
    }
    json_output(&value)
}

pub(crate) fn monitor_projection(
    config: &DaemonConfig,
    query: MonitorQuery,
    text: bool,
) -> Result<String, CliError> {
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: query.clone(),
    };
    let reply = match crate::monitor::client::request(&config.paths.monitor_endpoint, &request) {
        Ok(reply) => reply,
        Err(_) => {
            let connection = read_only_store(config)?;
            crate::monitor::server::query(
                &connection,
                &query,
                Path::new(&config.paths.state_dir),
                Path::new(&config.paths.runtime_root),
            )
        }
    };
    match reply {
        MonitorReply::DecisionQueue(view) => {
            let show_repo = !config.repos.is_empty();
            if !show_repo && !text {
                return json_output(&view);
            }
            let connection = show_repo.then(|| read_only_store(config)).transpose()?;
            let mut lines = Vec::new();
            let mut rows = Vec::new();
            for (claim, question) in view {
                let repo = match &connection {
                    Some(connection) => claim_repo(connection, &claim)?,
                    None => None,
                };
                if text {
                    let prefix = repo_prefix(show_repo, repo.as_ref());
                    let label = thala_domain::projection::question_label(&question);
                    lines.push(format!("{prefix}claim {claim}：{label}"));
                } else {
                    rows.push(
                        serde_json::json!({"repo": repo, "claim": claim, "question": question}),
                    );
                }
            }
            if text {
                Ok(lines.join("\n"))
            } else {
                json_output(&rows)
            }
        }
        MonitorReply::NextStep(mut view) => {
            if !config.repos.is_empty() && view.repo.is_none() {
                let connection = read_only_store(config)?;
                view.repo = claim_repo(&connection, &view.claim)?;
            }
            next_step_output(
                config,
                serde_json::to_value(view).map_err(|_| CliError::Store)?,
            )
        }
        MonitorReply::PausedNextStep {
            claim,
            repo,
            view,
            view_stale,
            pauses,
        } => {
            let mut value = match view {
                Some(v) => serde_json::to_value(v).map_err(|_| CliError::Store)?,
                None => serde_json::json!({"claim":claim}),
            };
            value["repo"] = serde_json::json!(repo);
            value["pauses"] = serde_json::json!(pauses);
            value["view_stale"] = view_stale.into();
            next_step_output(config, value)
        }
        MonitorReply::Error(MonitorError::NotFound) => {
            Err(CliError::Rejected("找不到指定 claim 或下一步"))
        }
        _ => Err(CliError::Store),
    }
}

pub(crate) fn inspect_job(
    config: &DaemonConfig,
    claim: &str,
    job: &str,
    text: bool,
) -> Result<String, CliError> {
    validate_claim_id(claim)?;
    let (id, attempt) = job
        .rsplit_once('@')
        .ok_or(CliError::Input("job 格式應為 JOB@ATTEMPT"))?;
    validate_claim_id(id)?;
    let attempt: u32 = attempt
        .parse()
        .ok()
        .filter(|attempt| *attempt > 0)
        .ok_or(CliError::Input("attempt 必須為正整數"))?;
    let query = MonitorQuery::Inspect {
        claim: ClaimId::from(claim),
        target: thala_domain::projection::InspectTarget::Job(JobRef {
            job: JobId::from(id),
            attempt,
        }),
    };
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: query.clone(),
    };
    let reply = match crate::monitor::client::request(&config.paths.monitor_endpoint, &request) {
        Ok(reply) => reply,
        Err(_) => {
            let connection = read_only_store(config)?;
            crate::monitor::server::query(
                &connection,
                &query,
                Path::new(&config.paths.state_dir),
                Path::new(&config.paths.runtime_root),
            )
        }
    };
    match reply {
        MonitorReply::Inspect(view) => inspect_output(config, &view, text),
        MonitorReply::Error(MonitorError::NotFound) => Err(CliError::Rejected("找不到指定 job")),
        _ => Err(CliError::Store),
    }
}

/// 附上這個 job 收到的同案經驗，以及 agent 回報的使用情形。
fn inspect_output(
    config: &DaemonConfig,
    view: &thala_domain::projection::InspectView,
    text: bool,
) -> Result<String, CliError> {
    let mut experience = Vec::new();
    if let thala_domain::projection::InspectView::Job { job, .. } = view {
        if let Some(bundle) = &job.input.memory_bundle {
            let connection = read_only_store(config)?;
            let records = thala_store::facts::load_memory_bundle(&connection, bundle)
                .map_err(|_| CliError::Store)?
                .unwrap_or_default();
            let mut usage = thala_store::facts::load_memory_usage(&connection, &job.r#ref)
                .map_err(|_| CliError::Store)?;
            experience = (1..)
                .zip(records)
                .map(|(item, record)| (record, usage.remove(&item)))
                .collect();
        }
    }
    if text {
        let mut out = render_inspect_text(view);
        for (index, (record, usage)) in experience.iter().enumerate() {
            out.push_str(&format!(
                "\n同案經驗 {}（{}，claim {}，來源 {}）：{}",
                index + 1,
                usage.map_or("未回報", workflow::usage_name),
                record.claim,
                record.source,
                record.text
            ));
        }
        return Ok(out);
    }
    if experience.is_empty() {
        return json_output(view);
    }
    let mut value = serde_json::to_value(view).map_err(|_| CliError::Store)?;
    value["experience"] = experience
        .iter()
        .map(|(record, usage)| serde_json::json!({"record": record, "usage": usage}))
        .collect();
    json_output(&value)
}

fn render_inspect_text(view: &thala_domain::projection::InspectView) -> String {
    let thala_domain::projection::InspectView::Job {
        job, usage, trace, ..
    } = view
    else {
        return String::new();
    };
    let mut lines = vec![format!("job {}@{}", job.r#ref.job, job.r#ref.attempt)];
    if let Some(usage) = usage {
        lines.push(format!(
            "用量：input {}，output {}，cache read {}，cache write {}，來源 {:?}",
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens,
            usage.source
        ));
    }
    if let Some(cost) = usage.as_ref().and_then(|usage| usage.cost_micros) {
        lines.push(format!("成本 microUSD {cost}"));
    }
    lines.extend(status_budget_lines(None, trace.as_ref()));
    lines.join("\n")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreRuntimeDocument {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build: Option<thala_domain::ids::BuildId>,
    pid: u32,
    process_start_time: u64,
    nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_group_id: Option<u64>,
}

fn status_view(config: &DaemonConfig, claim: Option<&ClaimId>) -> Result<StatusView, CliError> {
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::StatusWithPauses {
            claim: claim.cloned(),
        },
    };
    match crate::monitor::client::request(&config.paths.monitor_endpoint, &request) {
        Ok(MonitorReply::Status(view)) => Ok(view),
        Ok(MonitorReply::Error(MonitorError::NotFound)) => {
            Err(CliError::Rejected("找不到指定 claim 或 status"))
        }
        Ok(MonitorReply::Error(_)) | Err(_) => status_fallback(config, claim),
        Ok(_) => status_fallback(config, claim),
    }
}

fn status_fallback(
    config: &DaemonConfig,
    requested_claim: Option<&ClaimId>,
) -> Result<StatusView, CliError> {
    crate::monitor::m4::api_budget::configure(config);
    crate::monitor::m4::forge::configure(config);
    let connection = read_only_store(config)?;
    let request = MonitorQuery::StatusWithPauses {
        claim: requested_claim.cloned(),
    };
    match crate::monitor::server::query(
        &connection,
        &request,
        Path::new(&config.paths.state_dir),
        Path::new(&config.paths.runtime_root),
    ) {
        MonitorReply::Status(mut status) => {
            status.degraded = true;
            Ok(status)
        }
        MonitorReply::Error(MonitorError::NotFound) => {
            Err(CliError::Rejected("找不到指定 claim 的 status"))
        }
        _ => Err(CliError::Store),
    }
}

fn reject_doctor_errors(config: &DaemonConfig, entries: &[DoctorEntry]) -> Result<(), CliError> {
    let mut errors = entries
        .iter()
        .filter(|entry| entry.detail.starts_with("error:"))
        .peekable();
    if errors.peek().is_none() {
        return Ok(());
    }
    const MESSAGE: &str = "doctor --strict 發現 error 項目";
    if !config.repos.is_empty() {
        let connection = read_only_store(config)?;
        for claim in errors.filter_map(|entry| entry.claim.as_ref()) {
            if let Some(repo) = claim_repo(&connection, claim)? {
                return Err(CliError::ConfigRejected(format!(
                    "{MESSAGE}（repo {repo}，claim {claim}）"
                )));
            }
        }
    }
    Err(CliError::Rejected(MESSAGE))
}

fn strict_worktree_scan_error(entries: &[DoctorEntry]) -> Option<CliError> {
    let details: Vec<&str> = entries
        .iter()
        .map(|entry| entry.detail.as_str())
        .filter(|detail| detail.starts_with("error: worktree scan:"))
        .collect();
    if details.is_empty() {
        None
    } else {
        Some(CliError::ConfigRejected(format!(
            "doctor --strict 無法完成 worktree 檢查：{}",
            details.join("；")
        )))
    }
}

fn reject_strict_doctor_file(config: &DaemonConfig) -> Result<(), CliError> {
    let path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    if !path.is_file() {
        return Ok(());
    }
    let bytes = fs::read(&path).map_err(io_at("讀取 daemon-doctor.json"))?;
    let entries: Vec<DoctorEntry> = serde_json::from_slice(&bytes)
        .map_err(|_| CliError::Rejected("doctor --strict 無法讀取 daemon-doctor.json"))?;
    reject_doctor_errors(config, &entries)
}

fn report_offline(
    config: &DaemonConfig,
    strict: bool,
    stderr: &mut impl Write,
) -> Result<(), CliError> {
    if let Some(message) = repo::offline_message(config) {
        if strict {
            return Err(CliError::Rejected(message));
        }
        let _ = writeln!(stderr, "{message}");
    }
    Ok(())
}

fn doctor_view(config: &DaemonConfig) -> Result<(DoctorView, bool), CliError> {
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Doctor,
    };
    match crate::monitor::client::request(&config.paths.monitor_endpoint, &request) {
        Ok(MonitorReply::Doctor(view)) => Ok((view, false)),
        _ => {
            crate::monitor::m4::api_budget::configure(config);
            crate::monitor::m4::forge::configure(config);
            let connection = read_only_store(config)?;
            match crate::monitor::server::query(
                &connection,
                &MonitorQuery::Doctor,
                Path::new(&config.paths.state_dir),
                Path::new(&config.paths.runtime_root),
            ) {
                MonitorReply::Doctor(view) => Ok((view, true)),
                _ => Err(CliError::Store),
            }
        }
    }
}

/// 由 store facts 推導 witness／稽核的 doctor 項目（§6.6 第 4 點、§6.5、§4.13）。只讀，不寫列。
///
/// `witness_check` 在同一 read transaction 內比對；break-glass 的 follow-up 缺漏以 `intervention_follow_ups`
/// 判定，已由 owner 沖銷的 witness 自動列除外（與 `violates_direct_rescue` 同口徑）。
/// 每個項目雖以 `error:` 開頭，但本函式由 `add_live_doctor_counts` 在 `doctor --strict` 拒絕判斷之後
/// 才追加（strict 拒絕只查 `reject_strict_doctor_file` 的 M4 `daemon-doctor.json`，維持 upgrade-image /
/// rollback-image 閘門行為）；這些 witness／break-glass 項目的定稿阻擋改由 `report`／`doctor --exit-gate`
/// 負責，不納入 `doctor --strict` 的拒絕條件。
///
/// `ops_actions` 為 `None` 時不做 ops 簽收比對（無可讀的 ops.jsonl）。
pub fn store_doctor_entries(
    connection: &Connection,
    ops_actions: Option<&[OperatorActionRecord]>,
) -> Result<Vec<DoctorEntry>, StoreError> {
    let mut entries = Vec::new();
    for verdict in witness_check(connection)? {
        let (kind, detail) = match verdict {
            // ops 簽收比對另由下方 `ops_actions` 分支產生（需要 ops.jsonl 內容）。
            WitnessVerdict::Consistent
            | WitnessVerdict::WorktreeChanged { .. }
            | WitnessVerdict::OpsReceiptMismatch { .. } => continue,
            WitnessVerdict::Mismatch { table, .. } => (
                DoctorKind::StateWitnessMismatch,
                format!("error: state witness 不符：{table}"),
            ),
            WitnessVerdict::UnattestedMutation { table, row_id, .. } => (
                DoctorKind::MutationUnattested,
                format!("error: 未經 store 的可變表變更：{table} row_id={row_id}"),
            ),
            WitnessVerdict::TriggerSetDrift {
                missing,
                unexpected,
            } => (
                DoctorKind::TriggerSetDrift,
                format!(
                    "error: 稽核觸發器集合不符：missing={}, unexpected={}",
                    missing.join(","),
                    unexpected.join(",")
                ),
            ),
        };
        entries.push(DoctorEntry {
            kind,
            claim: None,
            job: None,
            detail,
        });
    }
    if let Some(actions) = ops_actions {
        // R60：與 report 同一稽核窗（生效凍結安裝時刻起）；窗外簽收不判 mismatch，無生效凍結時不分窗。
        for verdict in audit_ops_receipts_scoped(actions, connection)?.mismatches {
            if let WitnessVerdict::OpsReceiptMismatch { op_id } = verdict {
                entries.push(DoctorEntry {
                    kind: DoctorKind::OpsReceiptMismatch,
                    claim: None,
                    job: None,
                    detail: format!("error: 已簽收的 ops 紀錄被改寫：op_id={op_id}"),
                });
            }
        }
    }
    for (key, claim) in thala_store::merge_queue::load_closed_claims(connection)? {
        entries.push(DoctorEntry {
            kind: DoctorKind::MergeQueueClosedClaim,
            claim: Some(claim),
            job: None,
            detail: format!(
                "merge queue 內有已結案 claim；Core 對帳會自動清除（repo {}、目標分支 {}）",
                key.repo, key.branch
            ),
        });
    }
    let followed: BTreeSet<String> = load_intervention_follow_ups(connection)?
        .into_iter()
        .map(|follow_up| follow_up.intervention)
        .collect();
    let retracted: BTreeSet<String> = load_intervention_retractions(connection)?
        .into_iter()
        .map(|retraction| retraction.intervention)
        .collect();
    visit_interventions(connection, &mut |record| {
        if record.kind != InterventionKind::BreakGlass
            || followed.contains(&record.id)
            || (record.source == InterventionSourceKind::DetectedByWitness
                && retracted.contains(&record.id))
        {
            return;
        }
        entries.push(DoctorEntry {
            kind: DoctorKind::BreakGlassRecorded,
            claim: record.claim,
            job: None,
            detail: format!("error: break-glass {} 尚未登記 follow-up issue", record.id),
        });
    })?;
    Ok(entries)
}

/// 明示 `THALA_OPS_LOG` 時才載入 ops.jsonl 供簽收比對（host 經 stdin 交付者無檔案可比，不猜測路徑）。
/// 讀取失敗視為空鏈：每筆已簽收 receipt 都判為不符（fail-closed）。
fn doctor_ops_actions(environment: &BTreeMap<String, String>) -> Option<Vec<OperatorActionRecord>> {
    let path = environment
        .get("THALA_OPS_LOG")
        .filter(|value| !value.trim().is_empty())?;
    Some(load_ops_actions(Path::new(path)).unwrap_or_default())
}

#[derive(Serialize)]
struct RepoDoctor {
    repo: RepoId,
    orphan_worktrees: u32,
    residual_local_branches: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

// 額外資訊只用於 CLI，保留舊版 DoctorView 與 daemon-doctor.json 的結構。
#[derive(Default)]
pub(crate) struct DoctorRepos {
    rows: Vec<RepoDoctor>,
    entries: Vec<Option<RepoId>>,
}

impl DoctorRepos {
    fn render(&self, doctor: &DoctorView, text: bool) -> Result<String, CliError> {
        if text {
            return Ok(render_doctor_text_with_repos(doctor, self));
        }
        let mut view = serde_json::to_value(doctor).map_err(|_| CliError::Store)?;
        view["repos"] = serde_json::to_value(&self.rows).map_err(|_| CliError::Store)?;
        for (index, repo) in self.entries.iter().enumerate() {
            if let Some(repo) = repo {
                view["entries"][index]["repo"] = serde_json::json!(repo);
            }
        }
        json_output(&view)
    }
}

pub(crate) fn add_live_doctor_counts(
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
    doctor: &mut DoctorView,
) -> Result<DoctorRepos, CliError> {
    let connection = read_only_store(config)?;
    let ops_actions = doctor_ops_actions(environment);
    doctor.entries.extend(
        store_doctor_entries(&connection, ops_actions.as_deref()).map_err(|_| CliError::Store)?,
    );
    let mut report = DoctorRepos::default();
    if config.repos.is_empty() {
        scan_checkout(&connection, config, None, doctor)?;
        return Ok(report);
    }
    for entry in &doctor.entries {
        report.entries.push(match &entry.claim {
            Some(claim) => claim_repo(&connection, claim)?,
            None => None,
        });
    }
    doctor.orphan_worktrees = 0;
    doctor.residual_local_branches = 0;
    for repo in &config.repos {
        let id = repo.repo_id.as_str();
        let mut local = DoctorView::default();
        let scan = config
            .for_repo(id)
            .map_err(io_at("檢查 repo 路徑"))
            .and_then(|scoped| scan_checkout(&connection, &scoped, Some(id), &mut local));
        // 只有個別 checkout 的錯誤可以隔離。共用資料庫發生錯誤時維持失敗。
        match scan {
            Ok(()) => {}
            Err(CliError::IoAt { stage, detail }) => local.entries.push(DoctorEntry {
                kind: DoctorKind::WorktreeIsolated,
                claim: None,
                job: None,
                detail: format!("error: worktree scan: {stage}: {detail}"),
            }),
            Err(error) => return Err(error),
        }
        let mut error = None;
        for entry in &mut local.entries {
            if let Some(detail) = entry.detail.strip_prefix("error: worktree scan: ") {
                error = Some(detail.to_owned());
                entry.detail = format!("error: worktree scan: repo {id}：{detail}");
            }
        }
        doctor.orphan_worktrees = doctor
            .orphan_worktrees
            .saturating_add(local.orphan_worktrees);
        doctor.residual_local_branches = doctor
            .residual_local_branches
            .saturating_add(local.residual_local_branches);
        doctor.entries.extend(local.entries);
        report.entries.resize(doctor.entries.len(), Some(id.into()));
        report.rows.push(RepoDoctor {
            repo: id.into(),
            orphan_worktrees: local.orphan_worktrees,
            residual_local_branches: local.residual_local_branches,
            error,
        });
    }
    Ok(report)
}

fn scan_checkout(
    connection: &Connection,
    config: &DaemonConfig,
    repo: Option<&str>,
    doctor: &mut DoctorView,
) -> Result<(), CliError> {
    let mut registered_paths = BTreeSet::new();
    let mut registered_branches = BTreeSet::new();
    {
        let mut statement = connection
            .prepare(
                "SELECT w.path, w.branch FROM worktrees w
                      LEFT JOIN claims c ON c.claim_id = w.claim_id
                      WHERE w.deleted_seq IS NULL AND (?1 IS NULL OR c.repo = ?1)",
            )
            .map_err(|_| CliError::Store)?;
        let rows = statement
            .query_map([repo], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .map_err(|_| CliError::Store)?;
        for row in rows {
            let (path, branch) = row.map_err(|_| CliError::Store)?;
            registered_paths.insert(path_key(&canonical_or_original(Path::new(&path))));
            if let Some(branch) = branch {
                registered_branches.insert(branch);
            }
        }
    }
    let git = thala_git::cli::GitCli::open(&config.repo_dir).map_err(io_at("打開 Git 倉庫"))?;
    let root = Path::new(&config.paths.worktree_root);
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let main_checkout = Path::new(&config.repo_dir)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&config.repo_dir));
    let main_git_metadata = canonical_or_original(&main_checkout.join(".git"));
    let mut live_worktrees = BTreeSet::new();
    for record in git.worktree_list().map_err(io_at("列出 worktree"))? {
        let path = PathBuf::from(record.path);
        let canonical = canonical_or_original(&path);
        if canonical != main_checkout
            && !path_is_within(&main_checkout, &canonical)
            && !path_is_within(&canonical, &main_git_metadata)
            && canonical.is_dir()
            && path_is_within(&canonical, &canonical_root)
        {
            live_worktrees.insert(path_key(&canonical));
        }
    }
    scan_worktree_diagnostics(
        root,
        &canonical_root,
        &main_checkout,
        &main_git_metadata,
        &mut live_worktrees,
        doctor,
    );
    let orphan_worktrees = live_worktrees
        .iter()
        .filter(|path| !registered_paths.contains(*path))
        .count();
    let local_branches = git
        .local_branches("thala/")
        .map_err(io_at("列出 thala 本地分支"))?;
    let residual_branches = local_branches
        .iter()
        .filter(|branch| !registered_branches.contains(branch.as_ref()))
        .count();
    doctor.orphan_worktrees = u32::try_from(orphan_worktrees).unwrap_or(u32::MAX);
    doctor.residual_local_branches = u32::try_from(residual_branches).unwrap_or(u32::MAX);
    if doctor.orphan_worktrees > 0
        && !doctor
            .entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeIsolated)
    {
        doctor.entries.push(DoctorEntry {
            kind: DoctorKind::WorktreeIsolated,
            claim: None,
            job: None,
            detail: "worktree_root 下有未登記目錄".into(),
        });
    }
    if doctor.residual_local_branches > 0
        && !doctor
            .entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::LocalBranchResidual)
    {
        doctor.entries.push(DoctorEntry {
            kind: DoctorKind::LocalBranchResidual,
            claim: None,
            job: None,
            detail: "存在未登記的 thala 本地分支".into(),
        });
    }
    Ok(())
}

fn scan_worktree_diagnostics(
    root: &Path,
    canonical_root: &Path,
    main_checkout: &Path,
    main_git_metadata: &Path,
    live_worktrees: &mut BTreeSet<String>,
    doctor: &mut DoctorView,
) {
    if let Err(error) = scan_worktree_directories(
        root,
        canonical_root,
        main_checkout,
        main_git_metadata,
        live_worktrees,
    ) {
        doctor.entries.push(DoctorEntry {
            kind: DoctorKind::WorktreeIsolated,
            claim: None,
            job: None,
            detail: match error {
                CliError::IoAt { stage, detail } => {
                    format!("error: worktree scan: {stage}: {detail}")
                }
                _ => "error: worktree scan: 無法完成檢查".into(),
            },
        });
    }
}

fn scan_worktree_directories(
    root: &Path,
    canonical_root: &Path,
    main_checkout: &Path,
    main_git_metadata: &Path,
    live_worktrees: &mut BTreeSet<String>,
) -> Result<(), CliError> {
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(CliError::Rejected("worktree_root 不是目錄")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_at("讀取 worktree_root")(error)),
    }
    if path_is_within(canonical_root, main_git_metadata) {
        return Ok(());
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let canonical_directory = canonical_or_original(&directory);
        if !path_is_within(&canonical_directory, canonical_root)
            || canonical_directory == main_checkout
            || path_is_within(&canonical_directory, main_git_metadata)
        {
            continue;
        }
        let entries = fs::read_dir(&directory).map_err(io_at("讀取 worktree_root"))?;
        for entry in entries {
            let entry = entry.map_err(io_at("讀取 worktree_root 項目"))?;
            let kind = entry.file_type().map_err(io_at("讀取項目類型"))?;
            if kind.is_symlink() || !kind.is_dir() {
                continue;
            }
            let path = entry.path();
            let canonical = canonical_or_original(&path);
            if !path_is_within(&canonical, canonical_root)
                || canonical == main_checkout
                || path_is_within(&canonical, main_git_metadata)
            {
                continue;
            }
            if path.join(".git").exists() && !path_is_within(main_checkout, &canonical) {
                live_worktrees.insert(path_key(&canonical));
                continue;
            }
            pending.push(path);
        }
    }
    Ok(())
}

fn canonical_or_original(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn path_key(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        value.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        value
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = path_key(path);
    let root = path_key(root);
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn confirm_absent_job(
    config: &DaemonConfig,
    value: &str,
    reason: &str,
    text: bool,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    #[cfg(not(feature = "test-support"))]
    let _ = environment;
    if reason.trim().is_empty() {
        return Err(CliError::Input("confirm-absent 需要非空的 --reason"));
    }
    let (job, attempt) = value
        .rsplit_once('@')
        .ok_or(CliError::Input("job ref 格式必須是 job@attempt"))?;
    validate_claim_id(job)?;
    let attempt = attempt
        .parse::<u32>()
        .map_err(|_| CliError::Input("job attempt 格式錯誤"))?;
    let reference = JobRef {
        job: JobId::from(job),
        attempt,
    };
    let connection = read_only_store(config)?;
    let claim: Option<String> = connection
        .query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![reference.job.as_ref(), reference.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CliError::Store)?;
    let Some(claim) = claim else {
        return Err(CliError::Rejected("找不到指定 job"));
    };
    let stored_job = thala_store::facts::load_jobs(&connection, &ClaimId::from(claim))
        .map_err(|_| CliError::Store)?
        .into_iter()
        .find(|stored| stored.r#ref == reference)
        .ok_or(CliError::Rejected("找不到指定 job"))?;
    let runtime_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", reference.job, reference.attempt))
        .join("runtime.json");
    let launch_path = runtime_path
        .parent()
        .ok_or(CliError::Rejected("runtime 路徑無效"))?
        .join("launch.json");
    let launch = fs::read(&launch_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<LaunchRecord>(&bytes).ok())
        .filter(|launch| launch.job == reference);
    let runtime = match fs::read(&runtime_path) {
        Ok(bytes) => {
            let runtime: RuntimeRecord = serde_json::from_slice(&bytes)
                .map_err(|_| CliError::Rejected("runtime 無法判定"))?;
            if runtime.job != reference {
                return Err(CliError::Rejected("runtime 身分不符"));
            }
            Some(runtime)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(CliError::Rejected("runtime 無法讀取")),
    };
    let runtime = if let Some(runtime) = runtime {
        runtime
    } else {
        if matches!(stored_job.state, JobState::Ready) {
            let launch = launch.ok_or(CliError::Rejected("找不到可重查的 launch"))?;
            #[cfg(feature = "test-support")]
            let nonce_scan = if environment
                .get("THALA_TEST_CONFIRM_ABSENT_SCAN")
                .map(String::as_str)
                == Some("unreadable")
            {
                None
            } else {
                crate::platform::ProcessTreePort::nonce_process_exists(
                    &process_tree_port(config),
                    &launch.nonce,
                    &launch,
                )
            };
            #[cfg(not(feature = "test-support"))]
            let nonce_scan = crate::platform::ProcessTreePort::nonce_process_exists(
                &process_tree_port(config),
                &launch.nonce,
                &launch,
            );
            return match nonce_scan {
                Some(false) => confirm_absent_message(&reference, reason, text),
                Some(true) | None => Err(CliError::Rejected("程序仍存活或無法判定")),
            };
        }
        let Some(envelope) = stored_job.last_runtime_envelope.clone() else {
            return Err(CliError::Rejected("找不到可重查的 runtime"));
        };
        runtime_record_from_envelope(
            &stored_job.agent_model,
            &reference,
            envelope,
            launch.as_ref(),
        )
    };
    #[cfg(feature = "test-support")]
    let facts = if environment
        .get("THALA_TEST_CONFIRM_ABSENT_SCAN")
        .map(String::as_str)
        == Some("unreadable")
    {
        thala_domain::job::ProcessFacts {
            readable: false,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: None,
        }
    } else {
        crate::platform::ProcessTreePort::probe(&process_tree_port(config), &runtime)
    };
    #[cfg(not(feature = "test-support"))]
    let facts = crate::platform::ProcessTreePort::probe(&process_tree_port(config), &runtime);
    if thala_domain::job::inspect_outcome(&facts) != InspectOutcome::Exited {
        return Err(CliError::Rejected("程序樹仍存活或無法判定"));
    }
    confirm_absent_message(&reference, reason, text)
}

fn runtime_record_from_envelope(
    agent_model: &thala_domain::authorization::AgentModel,
    job: &JobRef,
    envelope: RuntimeEnvelope,
    launch: Option<&LaunchRecord>,
) -> RuntimeRecord {
    #[cfg(unix)]
    let process_tree = ProcessTreeRef::ProcessGroup {
        pgid: envelope.process_group_id,
    };
    #[cfg(windows)]
    let process_tree = ProcessTreeRef::JobObject {
        name: windows_job_name(job, &envelope),
    };
    let isolation = launch.map_or(JobIsolation::UidSeparated, |launch| launch.isolation);
    RuntimeRecord {
        format_version: 1,
        job: job.clone(),
        envelope,
        resolved_agent_model: agent_model.clone(),
        process_tree,
        isolation,
        launched_unix: 0,
    }
}

#[cfg(windows)]
fn windows_job_name(job: &JobRef, envelope: &RuntimeEnvelope) -> String {
    let safe = |value: &str| {
        value
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                    character
                } else {
                    '-'
                }
            })
            .collect::<String>()
    };
    format!(
        r"Local\thala-{}-{}-{}",
        safe(&envelope.runtime_instance_id),
        safe(&format!("{}@{}", job.job, job.attempt)),
        safe(&envelope.nonce)
    )
}

fn confirm_absent_message(job: &JobRef, reason: &str, text: bool) -> Result<String, CliError> {
    if text {
        Ok(format!(
            "已確認程序樹退出：{}@{}（原因：{reason}；daemon 將於下一輪處理）",
            job.job, job.attempt
        ))
    } else {
        json_output(&serde_json::json!({
            "job": format!("{}@{}", job.job, job.attempt),
            "reason": reason,
            "訊息": "已確認程序樹退出，daemon 將於下一輪處理",
        }))
    }
}

#[cfg(unix)]
fn process_tree_port(config: &DaemonConfig) -> impl crate::platform::ProcessTreePort {
    crate::platform::unix::process_tree_port(config.inherited_env.clone())
}

#[cfg(windows)]
fn process_tree_port(config: &DaemonConfig) -> impl crate::platform::ProcessTreePort {
    crate::platform::windows::process_tree_port(config.inherited_env.clone())
}

fn refresh_agent_snapshots(
    config: &DaemonConfig,
    connection: &mut Connection,
    environment: &BTreeMap<String, String>,
) -> Result<usize, CliError> {
    use std::time::{Duration, Instant};
    use thala_domain::release::RefreshKind;

    if config.harness_tables.is_empty() {
        return Err(CliError::Input("設定檔沒有 agent command table"));
    }
    if config.deployment == crate::config::DeploymentKind::Local && !config.seeds_builtin_release()
    {
        return refresh_local_agent_snapshots(config, connection, environment);
    }
    let requested_unix = unix_now();
    thala_store::write::record_refresh_freshness(
        connection,
        RefreshKind::AgentDiscovery,
        requested_unix,
        Some("manual agent refresh requested"),
    )
    .map_err(|_| CliError::Store)?;
    let fail = |detail: String| {
        let _ = record_discovery_unavailable(config, &detail);
        CliError::DiscoveryUnavailable { detail }
    };
    if !Path::new(&config.paths.state_dir)
        .join("daemon-ready.json")
        .is_file()
    {
        return Err(fail("daemon 未就緒，無法執行 agent 刷新".into()));
    }
    let commands = config
        .harness_tables
        .iter()
        .map(|table| table.commands.len() as u64)
        .sum::<u64>();
    let deadline =
        Instant::now() + Duration::from_secs(commands.saturating_mul(10).saturating_add(5));
    loop {
        let freshness =
            thala_store::facts::load_refresh_freshness(connection).map_err(|_| CliError::Store)?;
        if let Some(record) = freshness
            .iter()
            .find(|record| record.kind == RefreshKind::AgentDiscovery)
        {
            match record.last_error.as_deref() {
                None if record
                    .last_ok_unix
                    .is_some_and(|last_ok| last_ok >= requested_unix) =>
                {
                    return Ok(config
                        .harness_tables
                        .iter()
                        .map(|table| table.harness)
                        .collect::<BTreeSet<_>>()
                        .len())
                }
                Some("manual agent refresh requested" | "agent discovery running") => {}
                Some(error) => return Err(fail(error.to_owned())),
                None => {}
            }
        }
        if Instant::now() >= deadline {
            return Err(fail("等待 daemon 刷新 agent 逾時".into()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 非受管 Local 保留 M3 CLI 刷新路徑；受管部署由 daemon 處理認證。
fn refresh_local_agent_snapshots(
    config: &DaemonConfig,
    connection: &Connection,
    environment: &BTreeMap<String, String>,
) -> Result<usize, CliError> {
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState};
    use thala_domain::authorization::AgentModel;

    let harness_name = |harness| match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    };

    let tables = config.harness_tables.clone();
    let executables = if tables
        .iter()
        .all(|table| config.harness_executables.contains_key(&table.harness))
    {
        config.harness_executables.clone()
    } else {
        let mut resolved = crate::config::resolve_harness_executables(&tables, environment)
            .map_err(|_| CliError::Io)?;
        resolved.extend(config.harness_executables.clone());
        resolved
    };
    let receiver = crate::discovery::try_queue_discovery(
        tables.clone(),
        executables,
        config.inherited_env.clone(),
        config.paths.credential_source_home.clone(),
        config.api_profiles.clone(),
        config.paths.state_dir.clone(),
        config.toolchain_executables.clone(),
        config.discovery_concurrency,
    )
    .map_err(|detail| {
        let _ = record_discovery_unavailable(config, &detail);
        CliError::DiscoveryUnavailable { detail }
    })?;
    let expected = tables
        .iter()
        .map(|table| table.harness)
        .collect::<BTreeSet<_>>()
        .len();
    let mut fresh = BTreeMap::<HarnessKind, DiscoveryRecord>::new();
    while fresh.len() < expected {
        let record = receiver.recv().map_err(|_| CliError::Io)?;
        fresh.insert(record.harness, record);
    }
    let now = unix_now();
    let (previous, quotas) = thala_store::facts::load_runtime_agent_observations(connection)
        .map_err(|_| CliError::Store)?;
    let merged = fresh
        .into_iter()
        .map(|(harness, record)| {
            let previous = previous.iter().find(|record| record.harness == harness);
            (harness, merge_local_discovery(previous, record, now))
        })
        .collect::<BTreeMap<_, _>>();
    let available = merged
        .values()
        .filter(|record| record.cli_present && record.login != LoginState::LoggedOut)
        .flat_map(|record| {
            record.available_models.iter().map(|model| AgentModel {
                harness: harness_name(record.harness).to_owned(),
                model: model.clone(),
            })
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let body = SnapshotBody::AgentCapability {
        available,
        discovered: merged.values().cloned().collect(),
    };
    thala_store::write::persist_discovery_batch(connection, &body, None, now)
        .map_err(|_| CliError::Store)?;
    for quota in quotas {
        let Some(discovery) = merged
            .values()
            .find(|record| harness_name(record.harness) == quota.agent_model.harness)
        else {
            continue;
        };
        if let Some(updated) = thala_domain::agent::merge_quota_observation(
            Some(&quota),
            Some(quota.clone()),
            discovery,
            now,
        ) {
            thala_store::write::persist_discovery_batch(connection, &body, Some(&updated), now)
                .map_err(|_| CliError::Store)?;
        }
    }
    Ok(expected)
}

/// Append a doctor entry for a refused discovery pass to `daemon-doctor.json`, keeping entries that
/// are already there. A missing or unreadable file starts from an empty list.
fn record_discovery_unavailable(config: &DaemonConfig, detail: &str) -> Result<(), CliError> {
    let path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let mut entries = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
        .unwrap_or_default();
    let entry = DoctorEntry {
        kind: DoctorKind::AgentUnavailable,
        claim: None,
        job: None,
        detail: format!("盤點環境不可用：{detail}"),
    };
    if !entries.contains(&entry) {
        entries.push(entry);
    }
    crate::envelope_io::write_doctor_entries(Path::new(&config.paths.state_dir), &entries)
        .map_err(io_at("寫入 daemon-doctor.json"))
}

fn refresh_skill_snapshot(
    config: &DaemonConfig,
    connection: &Connection,
) -> Result<usize, CliError> {
    let next: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let next = u64::try_from(next).map_err(|_| CliError::Store)?;
    let snapshot: SkillListSnapshot = crate::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        Seq(next),
    )
    .map_err(|_| CliError::Io)?;
    let count = snapshot.entries.len();
    thala_store::write::insert_snapshot_if_changed(
        connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(snapshot),
        unix_now(),
    )
    .map_err(|_| CliError::Store)?;
    Ok(count)
}

fn status_budget_lines(
    cost: Option<&thala_domain::budget::CostView>,
    fallback: Option<&thala_domain::resource::FallbackTrace>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(cost) = cost {
        lines.push(format!(
            "成本：claim token {}，root token {}，不可觀測 job {}",
            cost.claim_tokens, cost.root_tokens, cost.unobserved_jobs
        ));
    }
    let Some(fallback) = fallback else {
        return lines;
    };
    for (model, reason) in &fallback.excluded {
        lines.push(format!("排除 {}/{}：{reason}", model.harness, model.model));
    }
    for skip in &fallback.skipped {
        let weekly = skip
            .effective_weekly_remaining_pct
            .map_or_else(|| "未知".to_owned(), |pct| pct.to_string());
        let reset = skip
            .reset_unix
            .map_or_else(|| "無".to_owned(), |reset| reset.to_string());
        lines.push(format!(
            "跳過 {}/{}（{}，{weekly}，{reset}）",
            skip.agent_model.harness,
            skip.agent_model.model,
            availability_label(&skip.decision)
        ));
    }
    if let Some(selected) = &fallback.selected {
        lines.push(format!("選中 {}/{}", selected.harness, selected.model));
    }
    if let Some(remaining) = fallback.api_budget_remaining {
        lines.push(format!("API 剩餘 {}", remaining.0));
    }
    lines.extend(crate::cli_m5::tier::tier_trace_lines(
        fallback.tier.as_ref(),
    ));
    if let Some(refusal) = &fallback.refusal {
        lines.push(format!("拒絕：{refusal}"));
    }
    lines
}

fn availability_label(decision: &thala_domain::resource::AvailabilityDecision) -> String {
    use thala_domain::resource::AvailabilityDecision;
    match decision {
        AvailabilityDecision::Available => "可用".to_owned(),
        AvailabilityDecision::AvailableQuotaUnknown => "額度未知".to_owned(),
        AvailabilityDecision::SkipToNext => "改選下一個".to_owned(),
        AvailabilityDecision::TemporarilyUnavailable => "暫時不可用".to_owned(),
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(secs),
        } => format!("等待 {secs} 秒"),
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: None,
        } => "等待".to_owned(),
        AvailabilityDecision::UnavailableDoctor => "不可用".to_owned(),
    }
}

fn render_status_text(status: &StatusView, show_repo: bool) -> String {
    let mut lines = vec!["工作狀態".to_owned()];
    if status.degraded {
        lines.push("monitor 暫不可用，已降級讀取唯讀快照".to_owned());
    }
    for record in &status.repo_pauses {
        if !status
            .claims
            .iter()
            .any(|c| c.pauses.iter().any(|p| p.opened_seq == record.opened_seq))
        {
            lines.push(pause::detail(record));
        }
    }
    for claim in &status.claims {
        let prefix = repo_prefix(show_repo, claim.repo.as_ref());
        lines.push(format!(
            "{prefix}claim {}：{}，{}",
            claim.claim,
            if claim.closed {
                "已結案"
            } else if let Some(record) = claim.pauses.last() {
                pause::state(record)
            } else {
                "進行中"
            },
            if claim.view_stale {
                "投影可能較舊"
            } else {
                "投影已更新"
            },
        ));
        if let Some(lane) = &claim.lane {
            lines.push(format!("  lane：{lane}"));
        }
        lines.extend(
            claim
                .pauses
                .iter()
                .map(|p| format!("  {}", pause::detail(p))),
        );
        if claim.rendered.actions.is_empty() && claim.pauses.is_empty() {
            lines.push("  下一步：尚無".to_owned());
        } else {
            for action in &claim.rendered.actions {
                lines.push(format!("  下一步：{action}"));
            }
        }
        lines.push(format!("  執行中的 job：{}", claim.running_jobs.len()));
        lines.push(format!("  等待啟動的 job：{}", claim.pending_launch.len()));
        lines.push(format!("  待處理回答：{}", claim.pending_answers));
        for outcome in &claim.recent_answer_outcomes {
            lines.push(format!("  最近回答：{}", answer_outcome_label(outcome)));
        }
        for (job, refusals) in &claim.launch_refusals {
            let reasons = refusals
                .iter()
                .map(|refusal| launch_refusal_label(*refusal))
                .collect::<Vec<_>>()
                .join("、");
            lines.push(format!(
                "  job {}@{} 拒絕啟動：{reasons}",
                job.job, job.attempt
            ));
        }
        for line in status_budget_lines(claim.cost.as_ref(), claim.fallback.as_ref()) {
            lines.push(format!("  {line}"));
        }
    }
    for (repo, claims) in &status.runtime.active_claims_per_repo {
        let jobs = status
            .runtime
            .active_jobs_per_repo
            .get(repo)
            .copied()
            .unwrap_or(0);
        lines.push(format!(
            "repo {repo}：並行 claim {claims} 個，job {jobs} 個"
        ));
    }
    for agent in &status.runtime.agents {
        let freshness = agent
            .observed_unix
            .map_or_else(|| "尚未觀測".to_owned(), age_label);
        lines.push(format!(
            "agent {}/{}：{}，{}，{}",
            agent.agent_model.harness,
            agent.agent_model.model,
            agent.label,
            if agent.verified {
                "已驗證"
            } else {
                "未驗證"
            },
            freshness,
        ));
    }
    lines.extend(subscription_quota_lines(
        &status.runtime.subscription_quotas,
        unix_now(),
    ));
    match &status.runtime.skills {
        Some(skills) => {
            let freshness = skills
                .scanned_unix
                .map_or_else(|| "尚未盤點".to_owned(), age_label);
            lines.push(format!(
                "skill 清單：有效 {} 項、無效 {} 項，{}；清單摘要：{}",
                skills.valid.len(),
                skills.invalid.len(),
                freshness,
                skills.list_digest,
            ));
            for (name, digest) in &skills.valid {
                lines.push(format!("  有效 skill：{name}，內容摘要：{digest}"));
            }
            for (name, reason) in &skills.invalid {
                lines.push(format!("  無效 skill：{name}，原因：{reason}"));
            }
        }
        None => lines.push("skill 清單：尚未盤點".to_owned()),
    }
    lines.push(format!(
        "信任等級：{}",
        match status.runtime.isolation {
            Some(JobIsolation::UidSeparated) => "UID 分離",
            Some(JobIsolation::SameUidOptIn) => "同 UID（已明確授權）",
            None => "未知",
        }
    ));
    if let Some(instance) = &status.runtime.runtime_instance_id {
        lines.push(format!("執行個體：{instance}"));
    }
    if let Some(tick) = &status.runtime.tick {
        lines.push(format!(
            "Core 循環：最近 {} 毫秒，開啟 claim {} 個，執行中 job {} 個",
            tick.last_tick_ms, tick.open_claims, tick.live_jobs
        ));
    }
    lines.join("\n")
}

fn render_doctor_text(doctor: &DoctorView) -> String {
    render_doctor_text_with_repos(doctor, &DoctorRepos::default())
}

fn render_doctor_text_with_repos(doctor: &DoctorView, repos: &DoctorRepos) -> String {
    let mut lines = vec![
        "系統診斷".to_owned(),
        format!("孤兒 worktree：{}", doctor.orphan_worktrees),
        format!("殘留本地分支：{}", doctor.residual_local_branches),
        format!("暫存 ref：{}", doctor.temporary_refs),
        format!("candidate ref：{}", doctor.candidate_refs),
    ];
    for repo in &repos.rows {
        if repo.error.is_none() {
            lines.push(format!(
                "repo {}：孤兒 worktree：{}，殘留本地分支：{}",
                repo.repo, repo.orphan_worktrees, repo.residual_local_branches
            ));
        }
    }
    for (index, entry) in doctor.entries.iter().enumerate() {
        let mut line = format!("- {}", doctor_kind_label(entry.kind));
        if let Some(Some(repo)) = repos.entries.get(index) {
            line.push_str(&format!("，repo {repo}"));
        }
        if let Some(claim) = &entry.claim {
            line.push_str(&format!("，claim {claim}"));
        }
        if let Some(job) = &entry.job {
            line.push_str(&format!("，job {}@{}", job.job, job.attempt));
        }
        line.push_str(&format!("，說明：{}", doctor_detail_text(&entry.detail)));
        lines.push(line);
    }
    lines.join("\n")
}

fn launch_refusal_label(refusal: thala_domain::job::LaunchRefusal) -> &'static str {
    match refusal {
        thala_domain::job::LaunchRefusal::JobNotCurrent => "job 已非目前版本",
        thala_domain::job::LaunchRefusal::AuthorizationDoesNotApply => "授權不適用",
        thala_domain::job::LaunchRefusal::AgentModelIneligible => "agent 或模型不符合條件",
        thala_domain::job::LaunchRefusal::ReservationInvalid => "預留額度無效",
        thala_domain::job::LaunchRefusal::PinnedSnapshotMissing => "缺少綁定的 snapshot",
    }
}

fn doctor_detail_text(detail: &str) -> String {
    if let Some(rest) = detail.strip_prefix("accepted:") {
        return format!("owner 已接受：{rest}");
    }
    match detail {
        "Launched job process tree cannot be determined safely" => {
            "無法安全判定已啟動 job 的程序樹狀態".to_owned()
        }
        "Core exceeded the restart limit" => "Core 重新啟動次數已達上限".to_owned(),
        "terminal appeared without a matching runtime record after timeout" => {
            "等待逾時後出現 terminal，但找不到相符的 runtime 紀錄".to_owned()
        }
        "Ready launch preparation has no safely adoptable runtime" => {
            "Ready job 的啟動準備沒有可安全接管的 runtime".to_owned()
        }
        "Ready launch preparation produced an inconsistent rediscovery state" => {
            "Ready job 的啟動準備產生不一致的重新盤點狀態".to_owned()
        }
        "gitlink baseline unavailable" => "無法建立含 gitlink 的基準".to_owned(),
        _ => detail.to_owned(),
    }
}

fn doctor_kind_label(kind: DoctorKind) -> &'static str {
    match kind {
        DoctorKind::SkillInvalid => "skill 無效",
        DoctorKind::GateInvalid => "gate 無效",
        DoctorKind::AgentUnavailable => "agent 不可用",
        DoctorKind::WorktreeKept => "worktree 保留",
        DoctorKind::WorktreeIsolated => "worktree 已隔離",
        DoctorKind::WorktreeCleanupFailed => "worktree 清理失敗",
        DoctorKind::WorktreeAddFailed => "worktree 建立失敗",
        DoctorKind::LocalBranchResidual => "殘留本地分支",
        DoctorKind::TemporaryRefResidual => "殘留暫存 ref",
        DoctorKind::CandidateRefCount => "candidate ref 數量",
        DoctorKind::UidSeparationUnavailable => "多 UID 分離未啟用",
        DoctorKind::CredentialNotCopied => "憑證未複製",
        DoctorKind::SharedArtifactDir => "共用產物目錄",
        DoctorKind::JobUndetermined => "job 狀態無法判定",
        DoctorKind::CoreRestartsExhausted => "Core 重啟次數耗盡",
        DoctorKind::TickSlow => "Core 循環耗時過久",
        DoctorKind::SnapshotIsolated => "snapshot 已隔離",
        DoctorKind::DiskWarn => "磁碟空間偏低",
        DoctorKind::DiskCritical => "磁碟空間嚴重不足",
        DoctorKind::UidPoolExhausted => "UID 池已耗盡",
        DoctorKind::UidLeaseHeld => "UID 租約尚未釋放",
        DoctorKind::CredentialSourceMissing => "憑證來源不存在",
        DoctorKind::CredentialRevokeFailed => "憑證撤銷失敗",
        DoctorKind::ReleaseIncompatible => "release 不相容",
        DoctorKind::ReleaseRolledBack => "release 已回退",
        DoctorKind::ForgeBudgetExhausted => "forge API 額度耗盡",
        DoctorKind::ForgeDegraded => "forge 服務降級",
        DoctorKind::ForgeNotApplicable => "forge 查詢不適用",
        DoctorKind::RetentionFailed => "保留清理失敗",
        DoctorKind::ThalaRefResidual => "Thala ref 殘留",
        DoctorKind::SkillGenerationIncomplete => "skill 世代未完成",
        DoctorKind::CredentialRefreshedInAttempt => "job 執行期間憑證遭更新",
        DoctorKind::DockerApiReachable => "Docker API 可連線",
        DoctorKind::ApiBudgetExhausted => "API 預算耗盡",
        DoctorKind::StorageFault => "儲存故障",
        DoctorKind::ObjectImportRejected => "Git object 匯入遭拒",
        DoctorKind::ShadowWriteFailed => "shadow 輸入寫入失敗",
        DoctorKind::TierSetRejected => "tier 表遭拒",
        DoctorKind::TierUnresolved => "tier 未定",
        DoctorKind::HarnessConfigWriteFailed => "harness 設定檔寫入失敗",
        DoctorKind::BreakGlassRecorded => "break-glass 尚未登記 follow-up issue",
        DoctorKind::StateWitnessMismatch => "state witness 不符",
        DoctorKind::TrialSuspended => "試跑包絡暫停中",
        DoctorKind::IsolationLeak => "隔離探針發現洩漏或殘留",
        DoctorKind::UnexpectedEgress => "白名單外連線",
        DoctorKind::ProbeResultRejected => "探針輸出不合 schema",
        DoctorKind::MutationUnattested => "可變表有未經 store API 的寫入",
        DoctorKind::TriggerSetDrift => "觸發器集合不符",
        DoctorKind::WorktreeChangedBeforeHarvest => "harvest 前 worktree 被改",
        DoctorKind::OpsReceiptMismatch => "已簽收的 ops 紀錄被改寫",
        DoctorKind::FollowUpIssueUnverified => "follow-up issue 未通過讀回",
        DoctorKind::ChildClaimRefused => "子 claim 無法建立或未完成",
        DoctorKind::JudgmentProviderDegraded => "判斷提供者降級",
        DoctorKind::ChildHoldPending => "子 claim hold 尚未結算",
        DoctorKind::JudgmentProxyRefused => "判斷提供者代理拒絕連線",
        DoctorKind::ShadowPayloadRefused => "shadow 外送內容遭拒",
        DoctorKind::MergeQueueClosedClaim => "merge queue 含已結案 claim",
    }
}

fn answer_outcome_label(value: &str) -> &'static str {
    match value {
        "applied" => "已套用",
        "question_not_open" => "問題已不開放",
        "answer_not_applicable" => "回答不適用",
        "unsupported" => "目前不支援此回答",
        "claim_closed" => "claim 已結案",
        _ => "待 Core 處理",
    }
}

fn subscription_quota_lines(
    quotas: &[thala_domain::projection::SubscriptionQuotaView],
    now: u64,
) -> Vec<String> {
    if quotas.is_empty() {
        return vec!["週額度：monitor 未提供（舊版）".to_owned()];
    }
    quotas
        .iter()
        .map(|quota| {
            let name = quota.agent_model.as_ref().map_or_else(
                || quota.subscription.clone(),
                |model| format!("{}/{}", quota.subscription, model.model),
            );
            if quota.weekly_remaining_pct.is_none() && quota.weekly_observed_unix.is_none() {
                return format!("週額度 {name}：未知（尚未觀測）");
            }
            let remaining = quota.weekly_remaining_pct.map_or_else(
                || "未知（觀測已過期）".to_owned(),
                |pct| format!("剩餘 {pct}%"),
            );
            let reset = quota.weekly_reset_unix.map_or_else(
                || "重置時間未知".to_owned(),
                |at| {
                    let seconds = at.saturating_sub(now);
                    let duration = if seconds >= 86_400 {
                        format!("{} 天 {} 小時", seconds / 86_400, seconds % 86_400 / 3600)
                    } else if seconds >= 3600 {
                        format!("{} 小時 {} 分", seconds / 3600, seconds % 3600 / 60)
                    } else {
                        format!("{seconds} 秒")
                    };
                    format!("{duration}後重置")
                },
            );
            let observed = quota.weekly_observed_unix.map_or_else(
                || "觀測時間未知".to_owned(),
                |at| format!("{} 秒前觀測", now.saturating_sub(at)),
            );
            let source = match quota.source {
                Some(thala_domain::resource::QuotaSourceKind::RealJobEvent) => "來源：真實 job",
                Some(thala_domain::resource::QuotaSourceKind::FreeCommand) => "來源：免費查詢",
                None => "來源未知",
            };
            format!("週額度 {name}：{remaining}，{reset}，{observed}，{source}")
        })
        .collect()
}

fn age_label(observed_unix: u64) -> String {
    format!("{} 秒前觀測", unix_now().saturating_sub(observed_unix))
}

pub(crate) fn validate_claim_id(claim: &str) -> Result<(), CliError> {
    let valid_component = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    };
    let valid_root = claim.len() <= 128 && !claim.starts_with('.') && valid_component(claim);
    if !valid_root && !thala_domain::child_claim::is_child_claim_id(claim) {
        return Err(CliError::Input("claim id 格式不安全"));
    }
    Ok(())
}

#[test]
fn nested_help_preserves_the_top_level_description_and_global_config() {
    use clap::CommandFactory;

    let root = Cli::command();
    for name in [
        "release",
        "admin",
        "trial",
        "intervene",
        "ops",
        "shadow",
        "scheduling",
    ] {
        let command = root.find_subcommand(name).unwrap();
        let about = command.get_about().unwrap().to_string();
        let help = Cli::try_parse_from(["thala", name, "--help"]).unwrap_err();
        let nested = Cli::try_parse_from(["thala", "help", name]).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        assert_eq!(help.to_string(), nested.to_string());
        assert!(help.to_string().contains(&about));
    }

    for args in [
        [
            "thala",
            "--config",
            "cfg",
            "ops",
            "receipt",
            "--capabilities",
        ],
        [
            "thala",
            "ops",
            "receipt",
            "--capabilities",
            "--config",
            "cfg",
        ],
    ] {
        let parsed = Cli::try_parse_from(args).unwrap();
        assert_eq!(parsed.config.as_deref(), Some(Path::new("cfg")));
        assert!(
            matches!(parsed.command, Commands::M5(cmd) if cmd.ops_receipt_capability_token().is_some())
        );
    }
}

#[cfg(test)]
#[path = "../tests/m7_cli_logs/cli.rs"]
mod m7_cli_tests;

#[cfg(test)]
mod cc1d_claim_id_tests {
    use super::*;

    pub(super) fn empty_state_config(root: &Path) -> DaemonConfig {
        let paths = crate::config::runtime_paths_from(root, root);
        serde_json::from_value(serde_json::json!({
            "paths": paths,
            "repo_dir": root,
            "harness_tables": [],
            "deployment": "container",
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 2,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 3600,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .expect("test daemon config")
    }

    #[test]
    fn smoke_record_matches_builtin_and_only_changes_uid_authorization() {
        let root = tempfile::tempdir().unwrap();
        let mut config = empty_state_config(root.path());
        for repo in ["", "example"] {
            config.repo_id = repo.into();
            let builtin =
                serde_json::to_value(builtin_smoke_record(&config, "claim-1").unwrap()).unwrap();
            let mut opted_in =
                serde_json::to_value(smoke_submit_record(repo, "claim-1", true).unwrap()).unwrap();
            let ordinary =
                serde_json::to_value(smoke_submit_record(repo, "claim-1", false).unwrap()).unwrap();
            assert_eq!(builtin, ordinary);
            assert_eq!(opted_in["authorization"]["same_uid_opt_in"], true);
            opted_in["authorization"]
                .as_object_mut()
                .unwrap()
                .remove("same_uid_opt_in");
            assert_eq!(opted_in, ordinary);
        }
    }

    fn smoke_models() -> Vec<thala_domain::authorization::AgentModel> {
        smoke_submit_record("repo", "claim-1", false)
            .unwrap()
            .authorization
            .allowed_agent_models
    }

    #[test]
    fn smoke_models_have_fixed_order_and_match_context() {
        let record = smoke_submit_record("repo", "claim-1", false).unwrap();
        let names: Vec<(String, String)> = record
            .authorization
            .allowed_agent_models
            .iter()
            .map(|m| (m.harness.to_string(), m.model.to_string()))
            .collect();
        let expected = [
            ("codex", "gpt-6-luna"),
            ("claude", "claude-haiku-5-5"),
            ("codex", "gpt-6.1-terra"),
            ("claude", "claude-sonnet-5-5"),
            ("codex", "gpt-6.1-sol"),
            ("claude", "claude-opus-5-5"),
        ];
        assert_eq!(names, expected.map(|(h, m)| (h.to_owned(), m.to_owned())));
        assert_eq!(
            record.spec.jev_fields.agent_model_context,
            record.authorization.allowed_agent_models
        );
    }

    #[test]
    fn smoke_models_keep_reviewer_headroom_under_tier_rule() {
        use thala_domain::capability::{
            builder_keeps_reviewer_headroom, CapabilityTierSetRecord, ReviewerTierRuleKind,
        };
        let policy: serde_json::Value =
            serde_json::from_str(include_str!("../../../config/scheduling.json")).unwrap();
        let entries: Vec<serde_json::Value> = policy["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                serde_json::json!({
                    "agent_model": m["agent_model"],
                    "tier": m["tier"],
                    "evidence_source": m["evidence_source"],
                    "evidence_revision": m["evidence_revision"],
                })
            })
            .collect();
        let set: CapabilityTierSetRecord =
            serde_json::from_value(serde_json::json!({"revision": "t", "entries": entries}))
                .unwrap();
        let rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        let models = smoke_models();
        assert!(models.iter().any(|builder| {
            builder_keeps_reviewer_headroom(rule, Some(&set), builder, &models)
        }));
        let tier1 = &models[..2];
        assert!(!tier1
            .iter()
            .any(|builder| { builder_keeps_reviewer_headroom(rule, Some(&set), builder, tier1) }));
    }

    #[cfg(all(unix, feature = "test-support"))]
    #[test]
    fn prepared_smoke_record_is_idempotent_in_store() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = crate::installer::smoke_submit::prepare_smoke_submit(
            dir.path(),
            "repo",
            "claim-1",
            true,
        )
        .unwrap();
        let record: SubmitRecord =
            serde_json::from_slice(&std::fs::read(prepared.path).unwrap()).unwrap();
        let workflow = built_in_workflow(&record.workflow).unwrap();
        let connection = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
        thala_store::write::set_dispatch_gate(
            &connection,
            thala_domain::release::DispatchGateReason::IntakeClosed,
            "installer",
            "test",
            true,
        )
        .unwrap();
        thala_store::write::submit_smoke_claim(&connection, &record, &workflow).unwrap();
        thala_store::write::submit_smoke_claim(&connection, &record, &workflow).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM claims", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(record.authorization.same_uid_opt_in);
        let mut changed = record.clone();
        changed.authorization.same_uid_opt_in = false;
        assert!(thala_store::write::submit_smoke_claim(&connection, &changed, &workflow).is_err());
    }

    #[test]
    fn authorization_expiry_submit_and_revise() {
        use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
        let root = tempfile::tempdir().unwrap();
        let config = empty_state_config(root.path());
        std::fs::create_dir_all(&config.paths.state_dir).unwrap();
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let file = root.path().join("submit.json");
        let mut record = builtin_smoke_record(&config, "expiry-test").unwrap();
        let run = |revise: bool| {
            let mut args = vec!["thala", "submit"];
            if revise {
                args.extend(["--revise-authorization", "expiry-test"]);
            }
            args.extend(["--file", file.to_str().unwrap()]);
            handle_command(
                &config,
                Path::new(""),
                Cli::try_parse_from(args).unwrap().command,
                &BTreeMap::new(),
                &mut io::sink(),
            )
        };
        for (time, code) in [(4_000_000_000, 3), (0, 2)] {
            record.authorization.expiry = Some(AuthorizationExpiryRecord {
                expires_at_unix: time,
                restore: AuthorizationRestoreKind::WithParent,
            });
            std::fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
            assert_eq!(run(false).unwrap_err().exit_code(), code);
            let count: i64 = connection
                .query_row("SELECT count(*) FROM claims", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0);
        }
        record.authorization.expiry = None;
        std::fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
        run(false).unwrap();
        record.authorization.version = 2;
        for (time, restore, code) in [
            (100, AuthorizationRestoreKind::Version(1), 3),
            (4_000_000_000, AuthorizationRestoreKind::WithParent, 3),
            (0, AuthorizationRestoreKind::Version(1), 2),
        ] {
            record.authorization.expiry = Some(AuthorizationExpiryRecord {
                expires_at_unix: time,
                restore,
            });
            std::fs::write(&file, serde_json::to_vec(&record.authorization).unwrap()).unwrap();
            assert_eq!(run(true).unwrap_err().exit_code(), code);
            let count: i64 = connection
                .query_row("SELECT count(*) FROM authorization", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }
        record.authorization.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 4_000_000_000,
            restore: AuthorizationRestoreKind::Version(1),
        });
        std::fs::write(&file, serde_json::to_vec(&record.authorization).unwrap()).unwrap();
        run(true).unwrap();
    }

    fn status_result(root: &Path, claim: &str) -> Result<String, CliError> {
        let parsed = Cli::try_parse_from(["thala", "status", "--claim", claim])
            .expect("status CLI arguments parse");
        handle_command(
            &empty_state_config(root),
            Path::new(""),
            parsed.command,
            &BTreeMap::new(),
            &mut io::sink(),
        )
    }

    #[test]
    fn cc1d_cli_status_accepts_child_claim_id_and_reaches_store_lookup() {
        let root = tempfile::tempdir().expect("temporary state root");
        for claim in [
            "parent-claim+research".to_owned(),
            format!("parent-claim+{}", "n".repeat(64)),
            format!("{}+{}", "p".repeat(63), "n".repeat(64)),
        ] {
            let result = status_result(root.path(), &claim);
            assert!(
                matches!(result, Err(CliError::Store)),
                "child claim should pass CLI validation and reach the missing-state store lookup; got {result:?} for {claim:?}"
            );
        }
    }

    #[test]
    fn cc1d_cli_status_rejects_malformed_child_claim_ids() {
        let root = tempfile::tempdir().expect("temporary state root");
        for claim in [
            "parent+name+again",
            "+name",
            "parent+",
            "parent+research+",
            "parent+bad/name",
            "parent+bad name",
            &format!("parent+{}", "n".repeat(65)),
            &format!("{}+{}", "p".repeat(64), "n".repeat(64)),
        ] {
            assert!(
                matches!(
                    status_result(root.path(), claim),
                    Err(CliError::Input("claim id 格式不安全"))
                ),
                "expected unsafe claim id rejection for {claim:?}"
            );
        }
    }
}

fn read_json_file(path: &Path) -> Result<serde_json::Value, CliError> {
    let bytes = fs::read(path).map_err(|_| CliError::Input("輸入檔案無法讀取"))?;
    serde_json::from_slice(&bytes).map_err(|_| CliError::Input("輸入 JSON 格式錯誤"))
}

fn json_output(value: &impl serde::Serialize) -> Result<String, CliError> {
    serde_json::to_string_pretty(value).map_err(|_| CliError::Store)
}

pub(crate) fn open_checked_state(
    config: &DaemonConfig,
) -> Result<StoreConnectionReceipt, CliError> {
    checked_store(config, true)
}

pub(crate) fn checked_store(
    config: &DaemonConfig,
    want_write: bool,
) -> Result<StoreConnectionReceipt, CliError> {
    thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &current_schema_range(),
        want_write,
    )
    .map_err(CliError::store_open)
}

pub fn current_schema_range() -> thala_domain::release::SchemaRangeRecord {
    let latest = thala_store::migrate::registered_migrations()
        .last()
        .map_or(0, |migration| migration.0);
    thala_domain::release::SchemaRangeRecord {
        readable_min: 5,
        readable_max: latest,
        writable_min: 5,
        writable_max: latest,
        migrates_to: None,
    }
}

fn map_business_write_error(error: thala_store::connection::StoreError) -> CliError {
    match error {
        thala_store::connection::StoreError::ReleaseSwitchInProgress => {
            CliError::Rejected("維護中")
        }
        thala_store::connection::StoreError::IntakeClosed => CliError::Rejected("目前不收新 claim"),
        _ => CliError::Store,
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn merge_local_discovery(
    previous: Option<&thala_domain::agent::DiscoveryRecord>,
    record: thala_domain::agent::DiscoveryRecord,
    now: u64,
) -> thala_domain::agent::DiscoveryRecord {
    let mut merged = thala_domain::agent::merge_discovery(previous, record, now);
    thala_domain::agent::preserve_login_required(previous, &mut merged, false);
    merged
}

#[cfg(test)]
mod wp5_refresh_tests {
    #[test]
    fn local_refresh_keeps_login_required() {
        let mut previous =
            crate::discovery::empty_discovery(thala_domain::agent::HarnessKind::Codex);
        thala_domain::agent::mark_login_required(&mut previous, 100);
        let mut fresh = crate::discovery::empty_discovery(previous.harness);
        fresh.login = thala_domain::agent::LoginState::LoggedIn;
        let merged = super::merge_local_discovery(Some(&previous), fresh, 5000);
        assert!(thala_domain::agent::is_login_required(&merged));
        assert_eq!(merged.login, thala_domain::agent::LoginState::LoggedOut);
        assert_eq!(merged.login_failure_valid_until_unix, None);
    }
    use super::*;
    use std::time::{Duration, Instant};
    use thala_domain::release::RefreshKind;

    #[test]
    fn s11_12_manual_refresh_does_not_accept_an_older_success() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let paths = crate::config::runtime_paths_from(root, root);
        fs::create_dir_all(&paths.state_dir).unwrap();
        fs::write(Path::new(&paths.state_dir).join("daemon-ready.json"), b"{}").unwrap();
        let table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/codex.json"
        ))
        .unwrap();
        let config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": paths, "repo_dir": root, "harness_tables": [table], "deployment": "container",
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
            "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {}
        }))
        .unwrap();
        let writer = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let mut cli =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let refreshed = refresh_agent_snapshots(&config, &mut cli, &BTreeMap::new());
            done.send(refreshed).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if thala_store::facts::load_refresh_freshness(&writer)
                .unwrap()
                .iter()
                .any(|row| {
                    row.kind == RefreshKind::AgentDiscovery
                        && row.last_error.as_deref() == Some("manual agent refresh requested")
                })
            {
                break;
            }
            assert!(Instant::now() < deadline, "CLI did not request refresh");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Reproduce an old discovery completing after the request has been published.
        thala_store::write::record_refresh_freshness(
            &writer,
            RefreshKind::AgentDiscovery,
            100,
            None,
        )
        .unwrap();
        let early = result.recv_timeout(Duration::from_millis(150));
        let accepted_old = early.is_ok();
        // Always release/join the CLI before asserting so a failed fixture leaves no background work.
        thala_store::write::record_refresh_freshness(
            &writer,
            RefreshKind::AgentDiscovery,
            unix_now(),
            None,
        )
        .unwrap();
        let refreshed = match early {
            Ok(result) => result,
            Err(_) => result.recv_timeout(Duration::from_secs(3)).unwrap(),
        };
        worker.join().unwrap();
        assert!(
            !accepted_old,
            "CLI acknowledged a success older than this request"
        );
        assert_eq!(refreshed.unwrap(), 1);
    }
}

#[cfg(test)]
mod wp13_render_tests {
    use super::*;

    #[test]
    fn m3_doctor_fixed_labels_cover_every_kind_without_rust_identifiers() {
        let kinds = [
            DoctorKind::SkillInvalid,
            DoctorKind::AgentUnavailable,
            DoctorKind::WorktreeKept,
            DoctorKind::WorktreeIsolated,
            DoctorKind::WorktreeCleanupFailed,
            DoctorKind::WorktreeAddFailed,
            DoctorKind::LocalBranchResidual,
            DoctorKind::TemporaryRefResidual,
            DoctorKind::CandidateRefCount,
            DoctorKind::UidSeparationUnavailable,
            DoctorKind::CredentialNotCopied,
            DoctorKind::SharedArtifactDir,
            DoctorKind::JobUndetermined,
            DoctorKind::CoreRestartsExhausted,
            DoctorKind::TickSlow,
            DoctorKind::SnapshotIsolated,
        ];
        let doctor = DoctorView {
            entries: kinds
                .into_iter()
                .map(|kind| DoctorEntry {
                    kind,
                    claim: None,
                    job: None,
                    detail: String::new(),
                })
                .collect(),
            orphan_worktrees: 0,
            residual_local_branches: 0,
            temporary_refs: 0,
            candidate_refs: 0,
            volumes: Vec::new(),
            worktree_bytes: None,
            thala_refs: Vec::new(),
        };
        let rendered = render_doctor_text(&doctor);
        assert!(rendered.starts_with("系統診斷"));
        for name in thala_domain::naming::EXACT_WHITELIST {
            assert!(!rendered.contains(name), "doctor rendered Rust name {name}");
        }
        for line in rendered.lines().skip(5) {
            let label = line.strip_prefix("- ").unwrap();
            assert!(label
                .chars()
                .any(|character| ('\u{4e00}'..='\u{9fff}').contains(&character)));
            assert!(
                !label.contains('_'),
                "doctor label must not expose snake_case: {label}"
            );
        }
    }

    #[test]
    fn s17c_9_release_switch_write_errors_are_refused_with_exit_three() {
        let maintenance =
            map_business_write_error(thala_store::connection::StoreError::ReleaseSwitchInProgress);
        assert_eq!(maintenance.exit_code(), 3);
        assert_eq!(maintenance.message(), "維護中");

        let intake_closed =
            map_business_write_error(thala_store::connection::StoreError::IntakeClosed);
        assert_eq!(intake_closed.exit_code(), 3);
        assert_eq!(intake_closed.message(), "目前不收新 claim");

        let invalid = map_business_write_error(thala_store::connection::StoreError::InvalidData(
            "invalid fixture".into(),
        ));
        assert_eq!(invalid.exit_code(), 4);
    }

    #[test]
    fn s17c_10_drain_timeout_uses_exit_code_five() {
        let timeout = CliError::DrainTimeout {
            active_jobs: vec!["job-1@1".into()],
            pending_git_operations: vec!["merge-1".into()],
        };
        assert_eq!(timeout.exit_code(), 5);
        assert_eq!(timeout.message(), "排空逾時");
    }

    #[test]
    fn s17c_10_current_schema_range_tracks_latest_migration() {
        let latest = thala_store::migrate::registered_migrations()
            .last()
            .unwrap()
            .0;
        let range = current_schema_range();
        assert_eq!(range.readable_max, latest);
        assert_eq!(range.writable_max, latest);
        assert_eq!(range.migrates_to, None);
    }
}

#[cfg(test)]
mod wp3_drain_cli_entry_tests {
    use super::*;
    use std::io::Cursor;
    use thala_store::connection::open_path;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    #[test]
    fn m4_drain_is_top_level_and_legacy_m4_prefix_is_rejected() {
        let help = Cli::try_parse_from(["thala", "drain", "--help"])
            .expect_err("drain help exits through clap after parsing the top-level command");
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        assert!(help.to_string().contains("drain"));

        let legacy = Cli::try_parse_from(["thala", "m4"])
            .expect_err("M4 commands are no longer nested below m4");
        assert_eq!(legacy.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn s17c_10_drain_timeout_cli_entry_returns_five_and_lists_active_jobs() {
        let directory = tempfile::tempdir().expect("temporary CLI runtime");
        let database = directory.path().join("state.sqlite");
        let facts = ClaimFactsBuilder::development_m3().build();
        let connection = open_path(&database).expect("create fixture database");
        write_claim_facts_fixture(&connection, &facts).expect("seed claim facts");
        connection
            .execute(
                "INSERT INTO jobs(
                   job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                   shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                   skill_list_digest, reservation_id, generation, state, is_current,
                   terminal_collected, runtime_instance_id, pid, process_start_time,
                   process_group_id, nonce, created_seq, launched_unix, launch_pending_seq,
                   expected_build_id
                 ) VALUES ('drain-entry-job', 1, ?1, 'build', 'builder', 'codex', 'model',
                   'bash', 'stage-digest', 'input-digest', '{\"expected_build\":null}',
                   'skill-digest', 'drain-entry-reservation', 1, 'launched', 1, 0,
                   'runtime-drain-entry', 101, 202, 303, 'drain-entry-nonce', 100, 100, NULL, NULL)",
                [facts.claim.id.as_ref()],
            )
            .expect("insert active job");
        drop(connection);

        let root = directory.path().to_string_lossy();
        let config_path = directory.path().join("config.json");
        let config = serde_json::json!({
            "paths": {
                "state_dir": root,
                "state_db": database,
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": root
            },
            "repo_dir": root,
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["CLI Test", "cli-test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        });
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();

        let mut stdout = Cursor::new(Vec::new());
        let mut stderr = Cursor::new(Vec::new());
        let code = run_with_output(
            [
                OsString::from("--config"),
                config_path.into_os_string(),
                OsString::from("drain"),
                OsString::from("--wait"),
                OsString::from("--timeout"),
                OsString::from("0"),
            ],
            None,
            BTreeMap::new(),
            &mut stdout,
            &mut stderr,
        );

        let stderr = String::from_utf8(stderr.into_inner()).unwrap();
        assert_eq!(code, 5, "{stderr}");
        assert!(stderr.contains("排空逾時"));
        assert!(stderr.contains("drain-entry-job@1"), "{stderr}");
    }

    #[test]
    fn s17_2_rpm_tpm_waits_not_pi() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::budget::Units;
        use thala_domain::resource::{AvailabilityDecision, FallbackSkipRecord, FallbackTrace};

        let trace = FallbackTrace {
            candidates: Vec::new(),
            excluded: Vec::new(),
            reason: None,
            skipped: vec![FallbackSkipRecord {
                agent_model: AgentModel {
                    harness: "codex".into(),
                    model: "gpt".into(),
                },
                subscription: "codex".into(),
                decision: AvailabilityDecision::WaitingOnly {
                    retry_after_secs: Some(30),
                },
                effective_weekly_remaining_pct: Some(40),
                reset_unix: Some(99),
            }],
            selected: None,
            entered_api: false,
            api_budget_remaining: None,
            api_estimate: Some(Units(1)),
            refusal: None,
            tier: None,
            quota_gate_notes: Vec::new(),
            scheduling: None,
        };
        let lines = super::status_budget_lines(None, Some(&trace));
        let text = lines.join("\n");
        assert!(
            text.contains("跳過 codex/gpt（等待 30 秒，40，99）"),
            "{text}"
        );
        assert!(!text.contains("選中"), "{text}");
        assert!(!trace.entered_api);
    }

    #[test]
    fn s17_1_fallback_trace_explains_skip_and_pi_text() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::budget::{CostView, Units};
        use thala_domain::ids::ClaimId;
        use thala_domain::resource::{AvailabilityDecision, FallbackSkipRecord, FallbackTrace};

        let cost = CostView {
            claim: ClaimId::from("claim"),
            claim_tokens: 140,
            root_tokens: 180,
            claim_jobs_settled: Units(1),
            api_settled: Units(0),
            api_overrun: Units(0),
            unobserved_jobs: 1,
            cost_micros: None,
        };
        let trace = FallbackTrace {
            candidates: Vec::new(),
            excluded: Vec::new(),
            reason: None,
            skipped: vec![FallbackSkipRecord {
                agent_model: AgentModel {
                    harness: "claude".into(),
                    model: "opus".into(),
                },
                subscription: "claude".into(),
                decision: AvailabilityDecision::SkipToNext,
                effective_weekly_remaining_pct: Some(7),
                reset_unix: None,
            }],
            selected: Some(AgentModel {
                harness: "pi".into(),
                model: "model".into(),
            }),
            entered_api: true,
            api_budget_remaining: Some(Units(100)),
            api_estimate: Some(Units(50)),
            refusal: None,
            tier: None,
            quota_gate_notes: Vec::new(),
            scheduling: None,
        };
        let text = super::status_budget_lines(Some(&cost), Some(&trace)).join("\n");
        assert!(
            text.contains("成本：claim token 140，root token 180，不可觀測 job 1"),
            "{text}"
        );
        assert!(
            text.contains("跳過 claude/opus（改選下一個，7，無）"),
            "{text}"
        );
        assert!(text.contains("選中 pi/model"), "{text}");
        assert!(text.contains("API 剩餘 100"), "{text}");
    }

    #[test]
    fn m5_status_budget_lines_include_tier_when_present() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::capability::{
            CapabilityTierKind, ReviewerTierRuleKind, ReviewerTierVerdict, TierSelectionTrace,
        };
        use thala_domain::resource::FallbackTrace;

        let trace = FallbackTrace {
            candidates: Vec::new(),
            excluded: Vec::new(),
            reason: None,
            skipped: Vec::new(),
            selected: Some(AgentModel {
                harness: "pi".into(),
                model: "model".into(),
            }),
            entered_api: true,
            api_budget_remaining: None,
            api_estimate: None,
            refusal: None,
            tier: Some(TierSelectionTrace {
                tier_set_revision: "m5-owner-63".to_owned(),
                rule: ReviewerTierRuleKind::ReviewerAboveBuilder,
                builder: Some(AgentModel {
                    harness: "pi".into(),
                    model: "gemini-4-argon".into(),
                }),
                verdict_per_candidate: vec![(
                    AgentModel {
                        harness: "claude".into(),
                        model: "claude-haiku-5-5".into(),
                    },
                    ReviewerTierVerdict::ReviewerNotHigher {
                        builder: CapabilityTierKind::Tier1,
                        reviewer: CapabilityTierKind::Tier1,
                    },
                )],
                downgraded_from: None,
            }),
            quota_gate_notes: Vec::new(),
            scheduling: None,
        };
        let text = super::status_budget_lines(None, Some(&trace)).join("\n");
        assert!(
            text.contains("tier 表 m5-owner-63（規則 reviewer_above_builder）"),
            "{text}"
        );
        assert!(text.contains("builder pi/gemini-4-argon"), "{text}");
        assert!(text.contains("未高於 builder Tier1≤Tier1"), "{text}");
    }

    #[test]
    fn m5_status_budget_lines_omit_tier_when_absent() {
        use thala_domain::resource::FallbackTrace;
        let trace = FallbackTrace {
            candidates: Vec::new(),
            excluded: Vec::new(),
            reason: None,
            skipped: Vec::new(),
            selected: None,
            entered_api: false,
            api_budget_remaining: None,
            api_estimate: None,
            refusal: None,
            tier: None,
            quota_gate_notes: Vec::new(),
            scheduling: None,
        };
        let text = super::status_budget_lines(None, Some(&trace)).join("\n");
        assert!(!text.contains("tier 表"), "{text}");
    }
}

#[cfg(test)]
mod wp7_inspect_tests {
    use super::*;
    #[test]
    fn s17_1_inspect_job_cli_accepts_usage_trace_query() {
        assert!(Cli::try_parse_from(["thala", "inspect", "--claim", "c", "j@1", "--text"]).is_ok());
    }
}

#[cfg(all(test, unix))]
mod p13_doctor_tests {
    use super::*;
    #[test]
    fn doctor_permission_error_keeps_structured_report() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
        let mut doctor = DoctorView {
            entries: Vec::new(),
            thala_refs: Vec::new(),
            volumes: Vec::new(),
            worktree_bytes: None,
            orphan_worktrees: 0,
            residual_local_branches: 0,
            temporary_refs: 0,
            candidate_refs: 0,
        };
        scan_worktree_diagnostics(
            &root,
            &root,
            &temp.path().join("main"),
            &temp.path().join("main/.git"),
            &mut BTreeSet::new(),
            &mut doctor,
        );
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(doctor.entries.len(), 1);
        assert!(doctor.entries[0]
            .detail
            .starts_with("error: worktree scan:"));
        assert!(serde_json::to_string(&doctor).unwrap().contains("error:"));
    }
}

#[cfg(test)]
mod doctor_worktree_refusal_tests {
    use super::*;

    #[test]
    fn strict_refusal_includes_all_scan_details() {
        let entries: Vec<_> = [
            "error: worktree scan: open: denied",
            "other",
            "error: worktree scan: list: unavailable",
        ]
        .into_iter()
        .map(|detail| DoctorEntry {
            kind: DoctorKind::WorktreeIsolated,
            claim: None,
            job: None,
            detail: detail.into(),
        })
        .collect();
        let error = strict_worktree_scan_error(&entries).unwrap();
        assert_eq!(error.exit_code(), 3);
        assert_eq!(error.message(), "doctor --strict 無法完成 worktree 檢查：error: worktree scan: open: denied；error: worktree scan: list: unavailable");
    }
}

#[cfg(test)]
mod subscription_quota_tests {
    use super::subscription_quota_lines;
    use thala_domain::projection::SubscriptionQuotaView;

    #[test]
    fn unknown_and_expired_quota_lines() {
        assert_eq!(
            subscription_quota_lines(&[], 100),
            ["週額度：monitor 未提供（舊版）"]
        );
        let quota = SubscriptionQuotaView {
            subscription: "claude".into(),
            agent_model: None,
            weekly_remaining_pct: None,
            weekly_reset_unix: None,
            weekly_observed_unix: Some(50),
            source: None,
        };
        assert_eq!(
            subscription_quota_lines(&[quota], 100),
            ["週額度 claude：未知（觀測已過期），重置時間未知，50 秒前觀測，來源未知"]
        );
    }
    #[test]
    fn known_quota_durations_and_unknown() {
        use thala_domain::resource::QuotaSourceKind;
        let mut quota = SubscriptionQuotaView {
            subscription: "copilot".into(),
            agent_model: None,
            weekly_remaining_pct: Some(0),
            weekly_reset_unix: Some(100 + 4 * 86_400 + 12 * 3600),
            weekly_observed_unix: None,
            source: Some(QuotaSourceKind::FreeCommand),
        };
        assert_eq!(
            subscription_quota_lines(std::slice::from_ref(&quota), 100),
            ["週額度 copilot：剩餘 0%，4 天 12 小時後重置，觀測時間未知，來源：免費查詢"]
        );
        quota.weekly_reset_unix = Some(100 + 3600 + 120);
        assert_eq!(
            subscription_quota_lines(std::slice::from_ref(&quota), 100),
            ["週額度 copilot：剩餘 0%，1 小時 2 分後重置，觀測時間未知，來源：免費查詢"]
        );
        quota.weekly_reset_unix = Some(110);
        assert_eq!(
            subscription_quota_lines(std::slice::from_ref(&quota), 100),
            ["週額度 copilot：剩餘 0%，10 秒後重置，觀測時間未知，來源：免費查詢"]
        );
        quota.weekly_remaining_pct = None;
        assert_eq!(
            subscription_quota_lines(&[quota], 100),
            ["週額度 copilot：未知（尚未觀測）"]
        );
    }

    #[test]
    fn known_model_quota_line() {
        let quota = SubscriptionQuotaView {
            subscription: "claude".into(),
            agent_model: Some(thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "model".into(),
            }),
            weekly_remaining_pct: Some(63),
            weekly_reset_unix: Some(1_000 + 4 * 86_400 + 12 * 3600),
            weekly_observed_unix: Some(880),
            source: Some(thala_domain::resource::QuotaSourceKind::RealJobEvent),
        };
        assert_eq!(
            subscription_quota_lines(&[quota], 1_000),
            ["週額度 claude/model：剩餘 63%，4 天 12 小時後重置，120 秒前觀測，來源：真實 job"]
        );
    }
}
