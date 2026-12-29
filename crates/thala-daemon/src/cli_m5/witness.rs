//! M5 state witness 掃描與自動 BreakGlass（規格 §6.6 第 2～5 點；WP5-3／WP5-4）。
//!
//! daemon 每 60 秒、`report`、`doctor --exit-gate` 共用 `witness_scan_once`。本函式使用既有 store API
//! （`facts::witness_check` 在同一 read transaction 比對、`facts::visit_interventions` 查去重鍵、
//! `write::record_intervention` 寫列），並以 store 的 `witness_epoch`／`last_unpaired_observed_audit_id` 推導偵測鍵，不新增契約。
//!
//! 寫列規則（§6.6 第 4 點）：每個非 `Consistent` 的 verdict 取 `detection_key_for` 鍵；鍵已存在於
//! `interventions.detection_key` 就不重寫（同一偵測在 60 秒重掃時不產生新列）；否則寫一列
//! `source=DetectedByWitness`、`kind=BreakGlass`、`actions={DirectDb}`、`claim=None`。
//! 不符的數值改變時鍵改變，會另寫一列。
//!
//! `UnattestedMutation` 的鍵帶該 (table, row_id) 最後一筆未成對 observed 的 audit_id；自動列寫入不改變它，故每輪同鍵。

use std::collections::BTreeSet;

use rusqlite::Connection;
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::intervention::{
    detection_key_for, InterventionActionKind, InterventionKind, InterventionRecord,
    InterventionSourceKind, WitnessMismatchKind, WitnessVerdict,
};
use thala_domain::measurement::TAXONOMY_REVISION;
use thala_store::connection::StoreError;
use thala_store::facts::{load_active_measurement_freeze, visit_interventions, witness_check};
use thala_store::write::{last_unpaired_observed_audit_id, record_intervention, witness_epoch};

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
    let mut existing_keys = BTreeSet::new();
    visit_interventions(conn_write, &mut |record| {
        if let Some(key) = record.detection_key {
            existing_keys.insert(key);
        }
    })?;
    for verdict in &verdicts {
        let (epoch, unpaired_audit_id) = match verdict {
            WitnessVerdict::Mismatch { table, .. } => (witness_epoch(conn_write, table)?, None),
            WitnessVerdict::UnattestedMutation { table, row_id, .. } => (
                0,
                last_unpaired_observed_audit_id(conn_write, table, *row_id)?,
            ),
            _ => (0, None),
        };
        let Some(key) = detection_key_for(verdict, epoch, unpaired_audit_id) else {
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
            detection_key: Some(key.clone()),
            occurred_unix: now_unix,
            recorded_unix: now_unix,
            recorded_seq: Seq(0),
        };
        // §6.6 第 4 點：detection_key 唯一索引去重。同一偵測若在兩次掃描之間已由其他連線
        // 寫入（或 existing_keys 漏記），寫入會撞上唯一索引；視為「已存在」並繼續，
        // 不讓整次掃描回 Err（finding r5-7a）。其他約束錯誤不在此略過（審查 #4）。
        match record_intervention(conn_write, &record, None) {
            Ok(_) => {}
            Err(conflict) if is_existing_detection(conn_write, &conflict, &key)? => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(verdicts)
}

/// 寫入失敗是否屬於「同一 `detection_key` 已存在」（審查 #4）。
///
/// 只有兩個條件同時成立才視為已存在：extended code 為 `SQLITE_CONSTRAINT_UNIQUE`（唯一索引衝突，
/// 排除 PRIMARY KEY、FK、CHECK、trigger RAISE 等其他約束錯誤），且重查確認該 `detection_key` 已有列。
fn is_existing_detection(
    conn: &Connection,
    err: &StoreError,
    key: &str,
) -> Result<bool, StoreError> {
    let unique_conflict = matches!(
        err,
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(e, _))
            if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
    );
    if !unique_conflict {
        return Ok(false);
    }
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM interventions WHERE detection_key = ?1",
        [key],
        |row| row.get(0),
    )?;
    Ok(count > 0)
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

#[cfg(test)]
mod tests {
    use rusqlite::ffi;

    use super::*;

    fn constraint_error(extended_code: i32) -> StoreError {
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(
            ffi::Error {
                code: ffi::ErrorCode::ConstraintViolation,
                extended_code,
            },
            None,
        ))
    }

    fn insert_detection(conn: &Connection, key: &str) {
        conn.execute(
            "INSERT INTO interventions(intervention_id, claim_id, freeze_digest, taxonomy_revision,
               kind, source, actions_json, detail, decision_id, op_id, signoff, detection_key,
               occurred_unix, recorded_unix, recorded_seq)
             VALUES ('int-unit', NULL, NULL, 'test-rev', 'break_glass', 'detected_by_witness',
               '[\"direct_db\"]', 'unit detection', NULL, NULL, NULL, ?1, 1, 1, 0)",
            [key],
        )
        .expect("insert detection row");
    }

    /// 審查 #4：只有唯一鍵衝突且該鍵已有列，才視為已存在。
    #[test]
    fn unique_conflict_on_existing_key_counts_as_existing() {
        let conn = thala_store::connection::open_in_memory().expect("migrated in-memory store");
        insert_detection(&conn, "witness:specs:1:2");
        let err = constraint_error(ffi::SQLITE_CONSTRAINT_UNIQUE);
        assert!(is_existing_detection(&conn, &err, "witness:specs:1:2").expect("recheck"));
    }

    /// 唯一鍵衝突但該鍵沒有列：不是「已存在」，必須回 Err 而非略過。
    #[test]
    fn unique_conflict_without_existing_key_propagates() {
        let conn = thala_store::connection::open_in_memory().expect("migrated in-memory store");
        let err = constraint_error(ffi::SQLITE_CONSTRAINT_UNIQUE);
        assert!(!is_existing_detection(&conn, &err, "witness:specs:1:2").expect("recheck"));
    }

    /// 非唯一鍵的約束錯誤（PRIMARY KEY、CHECK、trigger RAISE 等）即使鍵已存在也不略過。
    #[test]
    fn non_unique_constraint_on_existing_key_propagates() {
        let conn = thala_store::connection::open_in_memory().expect("migrated in-memory store");
        insert_detection(&conn, "witness:specs:1:2");
        for extended in [
            ffi::SQLITE_CONSTRAINT_PRIMARYKEY,
            ffi::SQLITE_CONSTRAINT_CHECK,
            ffi::SQLITE_CONSTRAINT_TRIGGER,
        ] {
            let err = constraint_error(extended);
            assert!(
                !is_existing_detection(&conn, &err, "witness:specs:1:2").expect("recheck"),
                "extended={extended}"
            );
        }
    }
}
