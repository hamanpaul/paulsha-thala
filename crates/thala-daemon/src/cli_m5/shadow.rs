//! `thala shadow audit`／`thala shadow export --since SEQ`（規格 §4.14、§10.3 第 5 點）。
//!
//! 全唯讀：結果只由 daemon shadow worker 寫入，`import` 子命令不存在。I-SH2 允許本檔讀 shadow 表；
//! store 沒有結果列的載入函式，export 在同一 snapshot 內直接查。
//!
//! 來源標示（編排者裁決）：`inputs_dropped` 在推導模式恆為 0（`derive`）；`pending_by_deferral` 的分組只存在
//! daemon worker 記憶體（`worker_memory`），本 CLI 是另一個程序讀不到，空 map 不代表沒有延後。

use std::collections::BTreeMap;

use clap::{Args, Subcommand};
use serde_json::{json, Value};
use thala_domain::capability::ShadowAuditView;
use thala_domain::judgment_provider::JudgmentProviderCallRecord;
use thala_store::facts::{load_judgment_provider_calls, load_shadow_audit, load_shadow_inputs};

use super::trial::{open_read, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;
use crate::judgment_provider::{outbound_secret_scan, SecretScanContext};

/// 短於此長度的 env 值與無目錄的檔名不列入比對：`C`、`1`、`key` 這類值會命中任何 JSON，匯出將永遠被拒。
const MIN_LISTED_LEN: usize = 8;

/// `--text` 每列的欄位順序。`pending_by_deferral_source` 放最後，緊接來源說明。
const TEXT_FIELDS: [&str; 18] = [
    "point",
    "decisions_total",
    "inputs_recorded",
    "missing_inputs",
    "results_recorded",
    "agreements",
    "disagreements",
    "unavailable",
    "missing_results",
    "pending_results",
    "inputs_dropped",
    "inputs_dropped_source",
    "expired_by_deferral",
    "provider_calls",
    "provider_cost_micros",
    "qualification_keys",
    "pending_by_deferral",
    "pending_by_deferral_source",
];

#[derive(Debug, Args)]
pub(crate) struct ShadowArgs {
    #[command(subcommand)]
    command: ShadowCommand,
}

#[derive(Debug, Subcommand)]
enum ShadowCommand {
    /// 匯出 recorded_seq 大於 SEQ 的輸入、結果與呼叫摘要（不含 header、request／response 原文）。
    Export {
        #[arg(long, value_name = "SEQ")]
        since: u64,
    },
    /// 每個 shadow 決策點一列：覆蓋率、一致率、provider 呼叫與成本。
    Audit {
        /// 輸出固定文字（預設 JSON）。
        #[arg(long)]
        text: bool,
    },
}

pub(crate) fn run(
    args: &ShadowArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        ShadowCommand::Export { since } => export(config, environment, *since),
        ShadowCommand::Audit { text } => audit(config, *text),
    }
}

fn audit(config: &DaemonConfig, text: bool) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let views = load_shadow_audit(&transaction).map_err(|_| CliError::Store)?;
    transaction.commit().map_err(|_| CliError::Store)?;
    let rows = views.iter().map(audit_row).collect::<Result<Vec<_>, _>>()?;
    if text {
        let lines: Vec<String> = rows.iter().map(audit_line).collect();
        return Ok(lines.join("\n"));
    }
    serde_json::to_string_pretty(&rows).map_err(|_| CliError::Io)
}

fn audit_row(view: &ShadowAuditView) -> Result<Value, CliError> {
    let mut row = serde_json::to_value(view).map_err(|_| CliError::Io)?;
    let Value::Object(fields) = &mut row else {
        return Err(CliError::Io);
    };
    fields.insert("inputs_dropped_source".to_owned(), json!("derive"));
    fields.insert(
        "pending_by_deferral_source".to_owned(),
        json!("worker_memory"),
    );
    Ok(row)
}

fn audit_line(row: &Value) -> String {
    let fields: Vec<String> = TEXT_FIELDS
        .iter()
        .map(|name| match &row[*name] {
            Value::String(text) => format!("{name}={text}"),
            other => format!("{name}={other}"),
        })
        .collect();
    format!(
        "{}（分組僅 daemon 內可得，排查看 doctor）",
        fields.join(" ")
    )
}

/// 三類列在同一 snapshot 讀出；輸出前整份過外送掃描，命中就不輸出任何片段。
fn export(
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
    since: u64,
) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let inputs = load_shadow_inputs(&transaction)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|input| input.recorded_seq.0 > since)
        .map(|input| serde_json::to_value(input).map_err(|_| CliError::Io))
        .collect::<Result<Vec<_>, _>>()?;
    let results = load_results(&transaction, since)?;
    let calls: Vec<Value> = load_judgment_provider_calls(&transaction)
        .map_err(|_| CliError::Store)?
        .iter()
        .filter(|call| call.recorded_seq.0 > since)
        .map(call_summary)
        .collect();
    transaction.commit().map_err(|_| CliError::Store)?;

    let context = scan_context(config, environment);
    let document = json!({
        "since": since,
        "inputs": inputs,
        "results": results,
        "calls": calls,
        // 憑證物化檔只有 root 可讀（I-JP3），以 thala-core 執行時這裡不為 0：值的比對是部分的。
        "secret_scan_skipped_files": context.skipped_files(),
    });
    let body = serde_json::to_string_pretty(&document).map_err(|_| CliError::Io)?;
    // 掃描器的路徑片段規則只看 JSON 字串值；`actual`、`answer` 是自由 JSON，鍵另外過同一函式。
    let mut keys = Vec::new();
    collect_object_keys(&document, &mut keys);
    let keys = serde_json::to_vec(&keys).map_err(|_| CliError::Io)?;
    if outbound_secret_scan(body.as_bytes(), &context).is_err()
        || outbound_secret_scan(&keys, &context).is_err()
    {
        return Err(refuse("shadow export 命中機密掃描，未輸出任何內容"));
    }
    Ok(body)
}

fn load_results(connection: &rusqlite::Connection, since: u64) -> Result<Vec<Value>, CliError> {
    let since = i64::try_from(since).unwrap_or(i64::MAX);
    let mut statement = connection
        .prepare(
            "SELECT shadow_id, provider_id, final_call_id, qualification_json, reply_kind, answer_json,
                    agrees, evaluated_unix, recorded_seq
             FROM judgment_shadow_results WHERE recorded_seq > ?1
             ORDER BY recorded_seq, shadow_id, provider_id",
        )
        .map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([since], |row| {
            Ok(json!({
                "shadow": row.get::<_, String>(0)?,
                "provider_id": row.get::<_, String>(1)?,
                "final_call": row.get::<_, String>(2)?,
                "qualification": json_column(row, 3)?,
                "reply_kind": row.get::<_, String>(4)?,
                "answer": json_column(row, 5)?,
                "agrees": row.get::<_, Option<bool>>(6)?,
                "evaluated_unix": row.get::<_, i64>(7)?,
                "recorded_seq": row.get::<_, i64>(8)?,
            }))
        })
        .map_err(|_| CliError::Store)?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|_| CliError::Store)
}

fn json_column(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<Value>> {
    row.get::<_, Option<String>>(index)?
        .map(|text| {
            serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
}

/// 呼叫摘要是明示白名單：紀錄新增欄位不會自動進匯出。
fn call_summary(call: &JudgmentProviderCallRecord) -> Value {
    json!({
        "call_id": call.call_id,
        "provider_id": call.provider_id,
        "kind": call.kind,
        "shadow": call.shadow,
        "attempt": call.attempt,
        "outcome": call.outcome,
        "http_status": call.http_status,
        "started_unix_ms": call.started_unix_ms,
        "finished_unix_ms": call.finished_unix_ms,
        "endpoint_host": call.endpoint_host,
        "model": call.model,
        "input_tokens": call.input_tokens,
        "output_tokens": call.output_tokens,
        "cost_micros": call.cost_micros,
        "cost_estimated": call.cost_estimated,
        "deferral": call.deferral,
        "recorded_seq": call.recorded_seq.0,
    })
}

/// 物化憑證的值，加上 job HOME、host 路徑、env 值與憑證檔名。掃描器以子字串比對 `extra_prefixes`，
/// 所以 F-SHD7 列管的檔名與 env 值都走同一個入口，不另寫比對。
fn scan_context(
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> SecretScanContext {
    let mut listed = vec![config.paths.job_home_root.clone()];
    listed.extend(
        ["HOME", "THALA_HOST_ROOT"]
            .iter()
            .filter_map(|name| environment.get(*name))
            .filter(|value| value.len() > 1)
            .cloned(),
    );
    listed.extend(
        environment
            .values()
            .chain(config.inherited_env.values())
            .chain(
                config
                    .api_profiles
                    .iter()
                    .flat_map(|profile| profile.provider_env.values()),
            )
            .filter(|value| value.len() >= MIN_LISTED_LEN)
            .cloned(),
    );
    let credential_files = config
        .harness_tables
        .iter()
        .flat_map(|table| table.credential_files.iter().map(String::as_str))
        .chain(
            config
                .api_profiles
                .iter()
                .map(|profile| profile.key_file.as_str()),
        )
        .chain(config.forge.iter().map(|forge| forge.token_file.as_str()))
        .chain(
            config
                .judgment_providers
                .iter()
                .filter_map(|row| row.get("credential_file")?.as_str()),
        );
    for file in credential_files {
        if file.contains('/') {
            listed.push(file.to_owned());
        }
        let name = file.rsplit('/').next().unwrap_or(file);
        if name.len() >= MIN_LISTED_LEN {
            listed.push(name.to_owned());
        }
    }
    SecretScanContext::from_dirs(&[&config.paths.credential_cache_dir], &listed)
}

fn collect_object_keys(value: &Value, keys: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                keys.push(key.clone());
                collect_object_keys(item, keys);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_object_keys(item, keys);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}
