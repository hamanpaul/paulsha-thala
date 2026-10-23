//! M5 CLI 子命令 `ops`（規格 §4.14、§6.4）。
//! WP5-7（本段）：ops.jsonl 唯讀匯入與稽核判定（報表與 `intervene unclassified` 共用）。
//! `receipt` handler 由後續子任務實作，目前回「尚未實作」（退出碼 2）。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::Path;

use rusqlite::Connection;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::ids::ClaimId;
use thala_domain::intervention::{
    classify_operator_action, operator_audit_verdict, CommandClassRecord, OperatorActionClassKind,
    OperatorActionRecord, OperatorAuditVerdict,
};
use thala_store::connection::StoreError;
use thala_store::facts::load_decisions;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala ops` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct OpsArgs {
    #[command(subcommand)]
    command: OpsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum OpsCommand {
    /// 容器內簽收 host ops 鏈的一行（由 thala-ctl hook 呼叫，不給人工使用）。
    Receipt(ReceiptArgs),
}

#[derive(Debug, clap::Args)]
struct ReceiptArgs {
    /// 要簽收的 op_id（`THALA_OP_ID`）。
    #[arg(long, value_name = "OP")]
    op: String,
    /// 該行的 hash（ops.jsonl 的行 hash）。
    #[arg(long, value_name = "HEAD")]
    head: String,
}

/// 執行 `thala ops`。WP5 骨架：所有子命令回 `NOT_IMPLEMENTED`（退出碼 2）。
pub(crate) fn run(
    args: &OpsArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let _ = (&args.command, config, environment);
    Err(CliError::Input(super::NOT_IMPLEMENTED))
}

/// ops.jsonl 唯讀匯入失敗的原因；呼叫者一律轉成 `OperatorAuditVerdict::Missing`（fail-closed）。
#[derive(Debug)]
pub(crate) enum OpsLoadError {
    /// 檔案不存在。
    Missing,
    /// 存在但無法開啟或讀取。
    Unreadable,
    /// 某行不是合法的 `OperatorActionRecord`（含未知欄位）；空行也視為格式錯。
    Malformed,
}

/// 唯讀讀取 ops.jsonl（§6.4 第 5 點）：每行一個 JSON，`deny_unknown_fields` 由 domain 型別保證。
pub(crate) fn load_ops_actions(path: &Path) -> Result<Vec<OperatorActionRecord>, OpsLoadError> {
    let file = std::fs::File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => OpsLoadError::Missing,
        _ => OpsLoadError::Unreadable,
    })?;
    let mut records = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|_| OpsLoadError::Unreadable)?;
        let record: OperatorActionRecord =
            serde_json::from_str(&line).map_err(|_| OpsLoadError::Malformed)?;
        records.push(record);
    }
    Ok(records)
}

/// 唯讀載入 op_id → decision 種類（§6.4 第 3 點）。
///
/// 暫行實作（spec gap，待 WP3 追補 facts API）：thala-store 尚無「依 `decision_clock.op_id` 查 decision」的
/// facts 函式。此處以唯讀 SELECT 取得 (op_id, decision_id, claim_id)，再以既有 `facts::load_decisions`
/// 還原完整 `DecisionKind`（只由 `decisions.kind` 的 tag 無法重建 payload）。同一 op_id 對到多筆 decision，
/// 或 claim 缺失，一律不納入（fail-closed：之後不會被自動歸為不計入）。
pub(crate) fn load_decision_kinds_by_op_id(
    connection: &Connection,
) -> Result<BTreeMap<String, DecisionKind>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT k.op_id, d.decision_id, d.claim_id
         FROM decision_clock k JOIN decisions d USING(decision_id)
         WHERE k.op_id IS NOT NULL
         ORDER BY k.op_id, d.decision_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut candidates: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    for row in rows {
        let (op_id, decision_id, claim_id) = row?;
        candidates
            .entry(op_id)
            .or_default()
            .push((decision_id, claim_id));
    }

    let mut claims: BTreeMap<String, Vec<Decision>> = BTreeMap::new();
    let mut kinds = BTreeMap::new();
    for (op_id, entries) in candidates {
        let (decision_id, claim_id) = match entries.as_slice() {
            [(decision_id, Some(claim_id))] => (decision_id, claim_id),
            _ => continue,
        };
        if !claims.contains_key(claim_id) {
            let decisions = load_decisions(connection, &ClaimId::from(claim_id.clone()))?;
            claims.insert(claim_id.clone(), decisions);
        }
        let Some(decisions) = claims.get(claim_id) else {
            continue;
        };
        if let Some(decision) = decisions
            .iter()
            .find(|decision| decision.id.as_ref() == decision_id.as_str())
        {
            kinds.insert(op_id, decision.kind.clone());
        }
    }
    Ok(kinds)
}

/// 稽核純函式（§6.4 第 4～5 點）：自動分類 → 判定。
///
/// 回傳 `(verdict, not_counted_ops)`。`not_counted_ops` 只含「變更型且被自動判為不計入」的 op_id
/// （submit；decide 且 op_id 對到最終核准；hook 固定 declared_purpose）；人工簽註的不計入不在此列。
/// 唯讀命令不是介入，不列入。
pub(crate) fn ops_audit(
    actions: &[OperatorActionRecord],
    classified_op_ids: &BTreeSet<String>,
    decision_kinds: &BTreeMap<String, DecisionKind>,
    command_map: &[CommandClassRecord],
) -> (OperatorAuditVerdict, BTreeSet<String>) {
    let mut classified = classified_op_ids.clone();
    let mut not_counted_ops = BTreeSet::new();
    for action in actions.iter().filter(|action| action.mutating) {
        let decision_kind = decision_kinds.get(&action.op_id).cloned();
        match classify_operator_action(action, command_map, decision_kind) {
            OperatorActionClassKind::NotCounted => {
                classified.insert(action.op_id.clone());
                not_counted_ops.insert(action.op_id.clone());
            }
            OperatorActionClassKind::Counted => {
                classified.insert(action.op_id.clone());
            }
            OperatorActionClassKind::Unclassified => {}
        }
    }
    (
        operator_audit_verdict(actions, &classified),
        not_counted_ops,
    )
}

/// 報表與 `intervene unclassified` 共用的檔案入口：讀 ops.jsonl（唯讀）後稽核。
/// 檔案不存在、不可讀、格式錯或空檔 → `Missing`（fail-closed，不得當 Clean）。
pub fn audit_ops_file(
    path: &Path,
    classified_op_ids: &BTreeSet<String>,
    decision_kinds: &BTreeMap<String, DecisionKind>,
    command_map: &[CommandClassRecord],
) -> (OperatorAuditVerdict, BTreeSet<String>) {
    match load_ops_actions(path) {
        Ok(actions) => ops_audit(&actions, classified_op_ids, decision_kinds, command_map),
        Err(_) => (OperatorAuditVerdict::Missing, BTreeSet::new()),
    }
}

/// 同 `audit_ops_file`，但 decision 種類由 store 的唯讀連線載入（§6.4 第 3 點）。store 讀取失敗回 `Err`，不以 `Missing` 掩蓋。
pub fn audit_ops_log(
    path: &Path,
    connection: &Connection,
    classified_op_ids: &BTreeSet<String>,
    command_map: &[CommandClassRecord],
) -> Result<(OperatorAuditVerdict, BTreeSet<String>), StoreError> {
    let decision_kinds = load_decision_kinds_by_op_id(connection)?;
    Ok(audit_ops_file(
        path,
        classified_op_ids,
        &decision_kinds,
        command_map,
    ))
}
