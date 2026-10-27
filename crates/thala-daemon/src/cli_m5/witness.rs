//! M5 state witness 掃描與自動 BreakGlass（規格 §6.6 第 2～5 點；WP5-3／WP5-4）。
//!
//! daemon 每 60 秒、`report`、`doctor --exit-gate` 共用 `witness_scan_once`。本函式使用既有 store API
//! （`facts::witness_check` 在同一 read transaction 比對、`facts::load_interventions` 查去重鍵、
//! `write::record_intervention` 寫列），並讀既有 `mutation_audit` 的該列最大 audit_id，不新增契約。
//!
//! 寫列規則（§6.6 第 4 點）：每個非 `Consistent` 的 verdict 取 `detection_key_for` 鍵；鍵已存在於
//! `interventions.detection_key` 就不重寫（同一偵測在 60 秒重掃時不產生新列）；否則寫一列
//! `source=DetectedByWitness`、`kind=BreakGlass`、`actions={DirectDb}`、`claim=None`。
//! 不符的數值改變時鍵改變，會另寫一列。
//!
//! `UnattestedMutation` 的鍵帶該 (table, row_id) 當下最大 audit_id；同列新增事件時會產生新鍵。

use std::collections::BTreeSet;

use rusqlite::Connection;
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::intervention::{
    detection_key_for, InterventionActionKind, InterventionKind, InterventionRecord,
    InterventionSourceKind, WitnessMismatchKind, WitnessVerdict,
};
use thala_domain::measurement::TAXONOMY_REVISION;
use thala_store::connection::StoreError;
use thala_store::facts::{load_active_measurement_freeze, load_interventions, witness_check};
use thala_store::write::record_intervention;

/// 比對 state witness 並為每個不符寫一列自動 BreakGlass（以 `detection_key` 去重）。
///
/// 回傳本次所有非 `Consistent` 的 verdict（含已存在而未重寫者），空集合＝一致。
pub fn witness_scan_once(
    conn_write: &Connection,
    now_unix: u64,
) -> Result<Vec<WitnessVerdict>, StoreError> {
    let verdicts = witness_check(conn_write)?;
    if verdicts.is_empty() {
        return Ok(verdicts);
    }
    let existing_keys: BTreeSet<String> = load_interventions(conn_write)?
        .into_iter()
        .filter_map(|record| record.detection_key)
        .collect();
    for verdict in &verdicts {
        let max_audit_id = match verdict {
            WitnessVerdict::UnattestedMutation { table, row_id, .. } => Some(conn_write.query_row(
                "SELECT max(audit_id) FROM mutation_audit WHERE table_name = ?1 AND row_id = ?2",
                rusqlite::params![table, row_id],
                |row| row.get(0),
            )?),
            _ => None,
        };
        let Some(key) = detection_key_for(verdict, max_audit_id) else {
            continue;
        };
        if existing_keys.contains(&key) {
            continue;
        }
        let detail = NonEmptyString::new(&verdict_summary(verdict))
            .map_err(|_| StoreError::InvalidData("witness 摘要不能為空".into()))?;
        let taxonomy_revision = load_active_measurement_freeze(conn_write)?
            .map(|(freeze, _)| freeze.taxonomy_revision)
            .unwrap_or_else(|| TAXONOMY_REVISION.to_owned());
        let record = InterventionRecord {
            id: String::new(),
            claim: None,
            freeze: None, // store 依 active 凍結補 freeze
            taxonomy_revision,
            kind: InterventionKind::BreakGlass,
            source: InterventionSourceKind::DetectedByWitness,
            actions: BTreeSet::from([InterventionActionKind::DirectDb]),
            detail,
            decision: None,
            op_id: None,
            signoff: None,
            detection_key: Some(key),
            occurred_unix: now_unix,
            recorded_unix: now_unix,
            recorded_seq: Seq(0),
        };
        // §6.6 第 4 點：detection_key 唯一索引去重。同一偵測若在兩次掃描之間已由其他連線
        // 寫入（或 existing_keys 漏記），寫入會撞上唯一索引；視為「已存在」並繼續，
        // 不讓整次掃描回 Err（finding r5-7a）。
        match record_intervention(conn_write, &record, None) {
            Ok(_) => {}
            Err(conflict) if is_unique_key_conflict(&conflict) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(verdicts)
}

/// 底層 SQLite 錯誤是否為唯一索引／唯一鍵衝突（`SQLITE_CONSTRAINT_UNIQUE`）。
///
/// 只用在 witness 自動列寫入：`interventions` 的 `detection_key` 是唯一索引，
/// 只有這一路寫入會撞上。其他 ConstraintViolation（PRIMARY KEY 等）在本函式呼叫點不存在。
fn is_unique_key_conflict(err: &StoreError) -> bool {
    matches!(
        err,
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(e, _))
        if e.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

/// 不符摘要（介入列的 detail；只含表名、種類與數值，不含憑證或路徑）。
fn verdict_summary(verdict: &WitnessVerdict) -> String {
    match verdict {
        WitnessVerdict::Consistent => "state witness 一致".to_owned(),
        WitnessVerdict::Mismatch {
            table,
            kind,
            expected,
            actual,
        } => format!(
            "state witness 不符：{table} {}（expected={expected}, actual={actual}）",
            mismatch_name(*kind)
        ),
        WitnessVerdict::UnattestedMutation {
            table,
            row_id,
            observed,
            attested,
            retracted,
        } => format!(
            "未經 store 的可變表變更：{table} row_id={row_id}（observed={observed}, attested={attested}, retracted={retracted}）"
        ),
        WitnessVerdict::TriggerSetDrift {
            missing,
            unexpected,
        } => format!(
            "稽核觸發器集合不符：missing={}, unexpected={}",
            missing.join(","),
            unexpected.join(",")
        ),
        WitnessVerdict::WorktreeChanged { job, .. } => {
            format!("worktree 摘要不符：job={} attempt={}", job.job, job.attempt)
        }
        WitnessVerdict::OpsReceiptMismatch { op_id } => {
            format!("ops 簽收不符：op_id={op_id}")
        }
    }
}

fn mismatch_name(kind: WitnessMismatchKind) -> &'static str {
    match kind {
        WitnessMismatchKind::RowsAdded => "rows_added",
        WitnessMismatchKind::RowsRemoved => "rows_removed",
        WitnessMismatchKind::CounterMissing => "counter_missing",
        WitnessMismatchKind::RowidGapGrew => "rowid_gap_grew",
    }
}
