//! ISO-6（審查 #4 隔離事故方案）：owner 對隔離事故的裁決 `trial isolation resolve` 與唯讀的
//! `trial isolation list`（host 經 `thala-ctl exec trial isolation …` 以 thala-core 執行）。
//!
//! resolve 只呼叫 store 的 [`resolve_isolation_incident`]：裁決與 job／claim 收尾在 store 同一交易完成，
//! 重送相同裁決冪等、相反裁決 `REFUSED`；現場清理由 root daemon 執行（ISO-4），本 CLI 不做任何 root 動作。
//! hook 傳入的 `THALA_OP_ID` 由 store 寫進 withdraw 撤回 decision 的 `decision_clock.op_id`。
//! 回傳：用法錯→`CliError::Input`（退出 2）、`REFUSED`→`CliError::Rejected`（退出 3）、
//! store 錯→`CliError::Store`（退出 4）。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::error::ErrorKind;
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};
use thala_store::connection::{open_checked, StoreConnectionReceipt, StoreError};
use thala_store::facts::load_isolation_incidents;
use thala_store::write::resolve_isolation_incident;

use crate::cli::CliError;
use crate::config::DaemonConfig;

#[derive(Debug, Parser)]
#[command(about = "隔離事故：owner 裁決與唯讀列表")]
struct IsolationArgs {
    #[command(subcommand)]
    command: IsolationCommand,
}

#[derive(Debug, Subcommand)]
enum IsolationCommand {
    /// owner 裁決隔離事故；重送相同裁決冪等，相反裁決 REFUSED。現場清理由 root daemon 執行。
    Resolve {
        /// 隔離事故 id（見 `trial isolation list`）。
        #[arg(long)]
        incident: String,
        /// retry：讓事故 attempt 不再是 current，Core 之後推導新 attempt；withdraw：撤回並結案 claim。
        #[arg(long, value_enum)]
        resolution: Resolution,
        /// 裁決說明（非空；host ops 紀錄只記旗標名）。
        #[arg(long)]
        note: String,
    },
    /// 列出全部隔離事故、裁決與清理狀態（唯讀）。
    List,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Resolution {
    Retry,
    Withdraw,
}

impl Resolution {
    fn as_str(self) -> &'static str {
        match self {
            Self::Retry => "retry",
            Self::Withdraw => "withdraw",
        }
    }
}

/// `args` 為 `trial isolation` 之後的參數。
pub(super) fn run(args: &[String], config: &DaemonConfig) -> Result<String, CliError> {
    let argv = std::iter::once("thala trial isolation").chain(args.iter().map(String::as_str));
    let parsed = match IsolationArgs::try_parse_from(argv) {
        Ok(parsed) => parsed,
        Err(error) if error.kind() == ErrorKind::DisplayHelp => {
            return Ok(error.render().to_string().trim_end().to_owned());
        }
        Err(_) => return Err(CliError::Input("參數格式錯誤")),
    };
    match parsed.command {
        IsolationCommand::Resolve {
            incident,
            resolution,
            note,
        } => resolve(config, &incident, resolution, &note),
        IsolationCommand::List => list(config),
    }
}

fn resolve(
    config: &DaemonConfig,
    incident: &str,
    resolution: Resolution,
    note: &str,
) -> Result<String, CliError> {
    if !safe_incident(incident) {
        return Err(CliError::Input("incident id 格式不安全"));
    }
    if note.trim().is_empty() {
        return Err(CliError::Input("--note 不能為空"));
    }
    let receipt = open_store(config, true)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Io)?
        .as_secs();
    let resolved_seq = resolve_isolation_incident(
        &receipt,
        incident,
        resolution.as_str(),
        note,
        now,
        config.retention_secs,
    )
    .map_err(resolve_error)?;
    json_output(&json!({
        "incident": incident,
        "resolution": resolution.as_str(),
        "resolved_seq": resolved_seq.0,
        "訊息": "已記錄裁決；現場清理由 root daemon 執行",
    }))
}

/// 事故、裁決與清理同一 snapshot 讀取；只讀，不寫任何列。
fn list(config: &DaemonConfig) -> Result<String, CliError> {
    let receipt = open_store(config, false)?;
    let tx = receipt
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let incidents = load_isolation_incidents(&tx).map_err(|_| CliError::Store)?;
    let mut resolutions = keyed_rows(
        &tx,
        "SELECT incident_id, resolution, note, resolved_unix, resolved_seq
         FROM isolation_incident_resolutions",
        |row| {
            Ok(json!({
                "resolution": row.get::<_, String>(1)?,
                "note": row.get::<_, String>(2)?,
                "resolved_unix": row.get::<_, i64>(3)?,
                "resolved_seq": row.get::<_, i64>(4)?,
            }))
        },
    )?;
    let mut cleanups = keyed_rows(
        &tx,
        "SELECT incident_id, cleaned_unix, cleaned_seq, detail FROM isolation_incident_cleanups",
        |row| {
            Ok(json!({
                "cleaned_unix": row.get::<_, i64>(1)?,
                "cleaned_seq": row.get::<_, i64>(2)?,
                "detail": row.get::<_, String>(3)?,
            }))
        },
    )?;
    tx.commit().map_err(|_| CliError::Store)?;
    let incidents: Vec<Value> = incidents
        .into_iter()
        .map(
            |(incident, job, claim, phase, kind, reason, detected_unix, detected_seq)| {
                json!({
                    "incident": incident,
                    "job": job,
                    "claim": claim,
                    "phase": phase,
                    "kind": kind,
                    "reason": reason,
                    "detected_unix": detected_unix,
                    "detected_seq": detected_seq.0,
                    "resolution": resolutions.remove(&incident).unwrap_or(Value::Null),
                    "cleanup": cleanups.remove(&incident).unwrap_or(Value::Null),
                })
            },
        )
        .collect();
    json_output(&json!({ "incidents": incidents }))
}

fn keyed_rows(
    connection: &rusqlite::Connection,
    sql: &str,
    value: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<Value>,
) -> Result<BTreeMap<String, Value>, CliError> {
    let mut statement = connection.prepare(sql).map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, value(row)?)))
        .map_err(|_| CliError::Store)?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|_| CliError::Store)
}

fn open_store(config: &DaemonConfig, want_write: bool) -> Result<StoreConnectionReceipt, CliError> {
    open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        want_write,
    )
    .map_err(|_| CliError::Store)
}

/// store 的拒絕原因（未知事故、相反裁決、claim 已結案不收 retry）先印到 stderr，再回 `REFUSED`。
fn resolve_error(error: StoreError) -> CliError {
    match &error {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => {
            eprintln!("{message}");
        }
        StoreError::Sqlite(sqlite)
            if sqlite.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
        {
            eprintln!("{error}");
        }
        StoreError::ReleaseSwitchInProgress => return CliError::Rejected("維護中"),
        _ => {
            eprintln!("{error}");
            return CliError::Store;
        }
    }
    CliError::Rejected("隔離事故裁決被拒（REFUSED）")
}

fn json_output(value: &Value) -> Result<String, CliError> {
    serde_json::to_string_pretty(value).map_err(|_| CliError::Io)
}

fn safe_incident(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
