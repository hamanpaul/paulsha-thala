//! M5 state witness 掃描與自動 BreakGlass（規格 §6.6 第 2～4 點；WP5-3）。
//!
//! daemon 每 60 秒、`report`、`doctor --exit-gate` 共用 `witness_scan_once`。本函式只呼叫既有 store API
//! （`facts::witness_check` 在同一 read transaction 比對、`facts::load_interventions` 查去重鍵、
//! `write::record_intervention` 寫列），不新增 SQL 契約。
//!
//! 寫列規則（§6.6 第 4 點）：每個非 `Consistent` 的 verdict 取 `detection_key_for` 鍵；鍵已存在於
//! `interventions.detection_key` 就不重寫（同一偵測在 60 秒重掃時不產生新列）；否則寫一列
//! `source=DetectedByWitness`、`kind=BreakGlass`、`actions={DirectDb}`、`claim=None`。
//! 不符的數值改變時鍵改變，會另寫一列。
//!
//! 未在本包處理：`UnattestedMutation` 的鍵需要該列當下最大 audit_id（WP5-4 的 mutation audit 判定）；
//! 在那之前 `detection_key_for(…, None)` 為 `None`，本函式不為它寫列，但仍把 verdict 回傳給呼叫端。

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
        // 無法取得鍵（UnattestedMutation 待 WP5-4 提供 max audit_id）時不寫列。
        let Some(key) = detection_key_for(verdict, None) else {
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
        record_intervention(conn_write, &record, None)?;
    }
    Ok(verdicts)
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
