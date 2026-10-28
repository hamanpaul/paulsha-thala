//! M5 CLI 子命令 `doctor compact-audit`（規格 §4.14、§6.6 第 7 點；finding 5）。
//! WP5-12：mutation audit 壓縮（彙總成對相鄰範圍並刪除明細）。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use thala_domain::intervention::MutationAuditRollupRecord;
use thala_store::connection::{open_checked, StoreError};
use thala_store::facts::load_active_measurement_freeze;
use thala_store::write::compact_mutation_audit;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala doctor compact-audit` 參數（規格 §4.14）。
#[derive(Debug, Clone, clap::Args)]
pub(crate) struct CompactAuditArgs {
    /// 保留距最新 audit_id 至少 N 列不壓縮（預設 100000）。
    #[arg(long, default_value_t = 100000, value_name = "N")]
    pub(crate) keep_rows: u64,
}

/// 執行 `thala doctor compact-audit`（CLI 分派入口）。
pub(crate) fn run(
    args: &CompactAuditArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let connection = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;

    let now = unix_now();
    execute_compact_audit_tx(&connection, args.keep_rows, now)
}

/// 供測試或外部呼叫的 compact-audit 流程（含 active 凍結檢查與輸出格式化）。
pub fn execute_compact_audit(config: &DaemonConfig, keep_rows: u64) -> Result<String, String> {
    let args = CompactAuditArgs { keep_rows };
    let environment = BTreeMap::new();
    match run(&args, config, &environment) {
        Ok(msg) => Ok(msg),
        Err(CliError::Rejected(msg)) => Err(format!("REFUSED: {msg}")),
        Err(err) => Err(format!("error: {err:?}")),
    }
}

/// 在指定連線上執行 mutation audit 壓縮（規格 §4.14、§6.6 第 7 點）。
pub fn compact_audit(
    connection: &Connection,
    keep_rows: u64,
    now: u64,
) -> Result<Option<MutationAuditRollupRecord>, StoreError> {
    if load_active_measurement_freeze(connection)?.is_some() {
        return Err(StoreError::InvalidData(
            "REFUSED: 凍結有效期間不壓縮 mutation audit".to_owned(),
        ));
    }
    compact_mutation_audit(connection, keep_rows, now)
}

fn execute_compact_audit_tx(
    connection: &Connection,
    keep_rows: u64,
    now: u64,
) -> Result<String, CliError> {
    match compact_audit(connection, keep_rows, now) {
        Ok(Some(rollup)) => Ok(format!(
            "彙總範圍 {}..={}，刪除 {} 筆",
            rollup.first_audit_id, rollup.last_audit_id, rollup.row_count
        )),
        Ok(None) => Ok("none".to_string()),
        Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED") => {
            eprintln!("{message}");
            Err(CliError::Rejected("compact-audit 被拒（REFUSED）"))
        }
        Err(error) => {
            eprintln!("compact-audit 失敗：{error}");
            Err(CliError::Store)
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
