//! M5 store 寫入 API（WP3；規格 §4.13 同步清單 2a～9、§5、§6、§11.1 第 5 點、§11.2）。
//!
//! 每個公開寫入函式自開一個 `BEGIN IMMEDIATE` 交易；`_tx` 結尾者參與呼叫端交易、不 commit。
//! 拒絕（REFUSED）一律以 `StoreError::InvalidData("REFUSED：…")` 回報且不寫任何列。
//! shadow／judgment provider 的寫入放在 `write.rs` 本體（§10.3 第 6 點的表名 lint）。

use super::*;
use crate::facts::m5 as m5_facts;
use crate::facts::m5::tag;
use thala_domain::budget::{
    hold_reservation_id, hold_settlement_for, hold_settlement_key, HoldSettlementOutcome,
    HoldSettlementRefusalReason, LedgerKind, SettlementKey, Units,
};
use thala_domain::capability::CapabilityTierSetRecord;
use thala_domain::child_claim::{
    authorization_within, child_claim_id, child_output_integrated, child_output_ready,
    ChildAuthorizationSourceKind, ChildClaimAllowanceRecord, ChildClaimIntent,
    ChildClaimRefusalReason, ChildClaimSpawnRecord,
};
use thala_domain::closure::DoneRecord;
use thala_domain::evidence::{QualityCaptureKind, ReviewQualityRecord};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{BudgetId, ChildName, ShipCandidateId};
use thala_domain::intervention::{
    follow_up_fetch_kind, validate_intervention, FollowUpFetchKind, ForgeIssueRecord,
    InterventionFollowUpRecord, InterventionKind, InterventionRecord, InterventionRetractionRecord,
    InterventionSourceKind, MutationAuditRollupRecord, OpsChainReceipt, WorktreeDigestRecord,
};
use thala_domain::measurement::{
    cohort_item_key, freeze_digest, validate_submit_m5, CohortIssueEventKind,
    CohortIssueEventRecord, CohortItemKey, LaneKind, MeasurementFreezeRecord,
    MeasurementLaneRecord, RegisteredIssueRecord,
};
use thala_domain::projection::SubmitPlacementRecord;
use thala_domain::trial::{
    EgressResolutionRecord, EgressSampleRecord, EgressVerdictRecord, EnvelopeUsageView,
    InjectionKind, IsolationProbeRecord, ProviderThrottleRecord, SuspensionCauseKind,
};

pub(super) fn refused(message: impl std::fmt::Display) -> StoreError {
    StoreError::InvalidData(format!("REFUSED：{message}"))
}

fn seq_value(seq: i64) -> Result<Seq, StoreError> {
    u64::try_from(seq)
        .map(Seq)
        .map_err(|_| StoreError::InvalidData("facts 序號為負值".into()))
}

fn unix(value: u64, label: &str) -> Result<i64, StoreError> {
    sqlite_units(value, label)
}

fn positive_unix(value: u64, label: &str) -> Result<i64, StoreError> {
    if value == 0 {
        return Err(StoreError::InvalidData(format!("{label} 必須大於 0")));
    }
    unix(value, label)
}

fn sqlite_count(value: usize) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::InvalidData("計數超出 SQLite INTEGER 範圍".into()))
}

// ---- 提交（§4.13 同步清單 6、§5.4、§5.6 第 1 點）----

/// §4.13 同步清單 6：提交交易的最後一個語句寫 `claim_clock`（有此列＝提交已完成）。
pub(super) fn insert_claim_clock_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    submitted_unix: u64,
) -> Result<(), StoreError> {
    let inserted = tx.execute(
        "INSERT INTO claim_clock(claim_id, submitted_unix) VALUES (?1, ?2)",
        params![
            claim.as_ref(),
            positive_unix(submitted_unix, "submitted_unix")?
        ],
    )?;
    witness_bump(tx, "claim_clock", inserted)
}

/// 凍結有效時 `submit --smoke` 一律拒絕（F-LNE6）。
pub(super) fn refuse_smoke_under_freeze_tx(tx: &Transaction<'_>) -> Result<(), StoreError> {
    if m5_facts::load_active_measurement_freeze(tx)?.is_some() {
        return Err(refused("凍結有效期間不接受 smoke 提交"));
    }
    Ok(())
}

/// 登記順序（§5.3 第 2 點）：(registry_position, 編號更小且既未提交也未 skip 的登記 issue 數)。
/// RC 缺陷 issue（`rc_defect_added`）不受登記順序約束。
fn registry_order(
    tx: &Transaction<'_>,
    freeze: Option<&MeasurementFreezeRecord>,
    record: &SubmitRecord,
    placement: &SubmitPlacementRecord,
    registry: &[RegisteredIssueRecord],
) -> Result<(Option<u32>, u32), StoreError> {
    let (Some(freeze), None) = (freeze, placement.lane.as_ref()) else {
        return Ok((None, 0));
    };
    let Some(key) = record
        .issue
        .as_deref()
        .and_then(|issue| cohort_item_key(&record.repo, issue))
    else {
        return Ok((None, 0));
    };
    // 仍依序驗證每筆事件，含其他凍結與 RC 缺陷之後的紀錄。
    let mut resolved = BTreeSet::new();
    let mut added = false;
    m5_facts::visit_cohort_issue_events(tx, &mut |event| {
        if event.freeze == freeze.freeze_digest {
            match event.kind {
                CohortIssueEventKind::RcDefectAdded => added |= event.issue == key,
                CohortIssueEventKind::Skip => {
                    resolved.insert(event.issue);
                }
            }
        }
    })?;
    if added {
        return Ok((Some(u32::try_from(registry.len()).unwrap_or(u32::MAX)), 0));
    }
    let Some(first) = registry.iter().position(|entry| entry.issue == key) else {
        return Ok((None, 0));
    };
    let mut statement = tx.prepare(
        "SELECT c.repo, c.issue_ref FROM claims c JOIN authorization a USING(claim_id)
         JOIN claim_clock k USING(claim_id) JOIN measurement_freezes f ON f.freeze_digest=?1
         WHERE c.parent_claim_id IS NULL AND c.issue_ref IS NOT NULL
           AND a.version=(SELECT MIN(version) FROM authorization WHERE claim_id=c.claim_id)
           AND json_extract(a.content_json,'$.measurement_freeze')=f.freeze_digest
           AND k.submitted_unix>=f.installed_unix
           AND NOT EXISTS(SELECT 1 FROM claim_lanes l WHERE l.claim_id=c.claim_id)",
    )?;
    let mut rows = statement.query([freeze.freeze_digest.to_string()])?;
    while let Some(row) = rows.next()? {
        let repo = crate::facts::text_column(row, 0)?;
        let issue = crate::facts::text_column(row, 1)?;
        if let Some(key) = cohort_item_key(&repo, &issue) {
            resolved.insert(key);
        }
    }

    // 只需知道有幾筆排在目標前面。同編號且同 repo 時，原始位置決定穩定順序。
    let number = |issue: &CohortItemKey| issue.issue.parse::<u64>().unwrap_or(u64::MAX);
    let target = (number(&key), &key.repo, first);
    let mut position = 0usize;
    let mut unresolved = 0usize;
    for (index, entry) in registry.iter().enumerate() {
        if (number(&entry.issue), &entry.issue.repo, index) < target {
            position += 1;
            unresolved += usize::from(!resolved.contains(&entry.issue));
        }
    }
    Ok((
        Some(u32::try_from(position).unwrap_or(u32::MAX)),
        u32::try_from(unresolved).unwrap_or(u32::MAX),
    ))
}

/// M5 提交（§4.13 同步清單 6；§13.5 第 11 列）：在同一 IMMEDIATE 交易內套用 `validate_submit_m5`、寫既有
/// claim／授權／budget、`claim_lanes`、`claim_spec_inputs`，最後寫 `claim_clock`。`registry` 為呼叫端讀入的
/// 凍結 issue 登記清單（凍結有效且無 lane 時用於登記順序判定）。不收 parent（子 claim 只由 Core 建立，F-CHD1）。
pub fn submit_claim_m5(
    connection: &rusqlite::Connection,
    record: &SubmitRecord,
    workflow: &Workflow,
    placement: &SubmitPlacementRecord,
    registry: &[RegisteredIssueRecord],
    now_unix: u64,
) -> Result<ClaimId, StoreError> {
    submit_selected_claim(
        connection, record, workflow, placement, registry, now_unix, None,
    )
}

/// 同 `submit_claim_m5`，另把改用別種流程的理由記在同一交易的送件紀錄。
pub fn submit_selected_claim(
    connection: &rusqlite::Connection,
    record: &SubmitRecord,
    workflow: &Workflow,
    placement: &SubmitPlacementRecord,
    registry: &[RegisteredIssueRecord],
    now_unix: u64,
    workflow_reason: Option<NonEmptyString>,
) -> Result<ClaimId, StoreError> {
    validate_submit_record(record, workflow)?;
    positive_unix(now_unix, "submitted_unix")?;
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        require_submit_open(tx, false)?;
        let freeze = m5_facts::load_active_measurement_freeze(tx)?.map(|(freeze, _)| freeze);
        let lane = match &placement.lane {
            Some(lane_id) => m5_facts::load_measurement_lane(tx, lane_id)?,
            None => None,
        };
        let lane_usage = match &lane {
            Some(lane) if lane.kind == thala_domain::measurement::LaneKind::Coverage => {
                tx.query_row("SELECT count(*) FROM claim_lanes c JOIN measurement_lanes l USING(lane_id)
                  JOIN claims r ON r.claim_id=c.claim_id WHERE l.freeze_digest=?1 AND l.kind='coverage'
                    AND r.parent_claim_id IS NULL", [lane.freeze.to_string()], |r| r.get(0))?
            }
            Some(lane) => m5_facts::lane_root_claims(tx, &lane.lane_id)?,
            None => 0,
        };
        let (position, unresolved) =
            registry_order(tx, freeze.as_ref(), record, placement, registry)?;
        let mut inputs = Vec::new();
        for input in &placement.spec_inputs {
            match m5_facts::claim_row(tx, input) {
                Ok(claim) if claim.parent.is_none() => inputs.push(claim),
                Ok(_) => return Err(refused("--spec-input 只接受根 claim")),
                Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows)) => {}
                Err(error) => return Err(error),
            }
        }
        validate_submit_m5(
            record,
            placement,
            freeze.as_ref(),
            lane.as_ref(),
            lane_usage,
            position,
            unresolved,
            &inputs,
        )
        .map_err(|_| refused("提交不符合 M5 量測凍結、lane、登記順序或 spec 輸入規則"))?;
        if let Some(allowance) = &record.authorization.child_claim_allowance {
            let declared: BTreeSet<&ChildName> =
                workflow.children.iter().map(|child| &child.name).collect();
            if !allowance
                .allowed_children
                .iter()
                .all(|name| declared.contains(name))
            {
                return Err(refused("child_claim_allowance 含未宣告的子名稱"));
            }
        }
        let claim = insert_submit_tx(tx, record, workflow)?;
        if let Some(lane) = &lane {
            let inserted = tx.execute(
                "INSERT INTO claim_lanes(claim_id, lane_id) VALUES (?1, ?2)",
                params![claim.as_ref(), lane.lane_id],
            )?;
            witness_bump(tx, "claim_lanes", inserted)?;
        }
        for input in &placement.spec_inputs {
            let seq = allocate_seq(tx)?;
            let inserted = tx.execute(
                "INSERT INTO claim_spec_inputs(claim_id, input_claim_id, recorded_seq) VALUES (?1, ?2, ?3)",
                params![claim.as_ref(), input.as_ref(), seq],
            )?;
            witness_bump(tx, "claim_spec_inputs", inserted)?;
        }
        insert_claim_clock_tx(tx, &claim, now_unix)?;
        if let Some(detail) = workflow_reason {
            insert_intervention_tx(
                tx,
                &InterventionRecord {
                    id: String::new(),
                    claim: Some(claim.clone()),
                    freeze: None,
                    taxonomy_revision: thala_domain::measurement::TAXONOMY_REVISION.into(),
                    kind: InterventionKind::Submission,
                    source: InterventionSourceKind::MainAgentDeclared,
                    actions: BTreeSet::new(),
                    detail,
                    decision: None,
                    op_id: None,
                    signoff: None,
                    detection_key: None,
                    occurred_unix: now_unix,
                    recorded_unix: now_unix,
                    recorded_seq: Seq(0),
                },
                None,
            )?;
        }
        Ok(claim)
    })
}

// ---- 量測凍結、lane、issue 事件（§5.1、§5.3、§5.4）----

/// 安裝凍結（I-FZ1）：digest 必須等於重算值；同時最多一列 active（唯一索引）。其餘檢查由 CLI 先做。
pub(super) fn require_measurement_authorization(
    connection: &rusqlite::Connection,
    authorization: &thala_domain::authorization::Authorization,
) -> Result<(), StoreError> {
    if let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(connection)? {
        thala_domain::measurement::validate_measurement_authorization(&freeze, authorization)
            .map_err(|e| refused(&e))?;
    }
    Ok(())
}

pub fn install_measurement_freeze(
    connection: &rusqlite::Connection,
    record: &MeasurementFreezeRecord,
    installed_unix: u64,
) -> Result<(), StoreError> {
    if freeze_digest(record) != record.freeze_digest {
        return Err(refused("凍結 digest 與內容不符"));
    }
    let content = serde_json::to_string(record)?;
    immediate(connection, |tx| {
        if m5_facts::load_active_measurement_freeze(tx)?.is_some() {
            return Err(refused("已有 active 凍結"));
        }
        if record.measurement_input.is_some() {
            thala_domain::measurement::measurement_input(record).map_err(|e| refused(&e))?;
            let mut statement = tx.prepare("SELECT a.content_json FROM claims c JOIN authorization a ON a.claim_id=c.claim_id WHERE c.closure_kind IS NULL AND a.version=(SELECT max(version) FROM authorization WHERE claim_id=c.claim_id)")?;
            let authorizations = statement
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            for content in authorizations {
                let authorization = serde_json::from_str(&content)?;
                thala_domain::measurement::validate_measurement_authorization(
                    record,
                    &authorization,
                )
                .map_err(|e| refused(&e))?;
            }
            let input =
                thala_domain::measurement::measurement_input(record).map_err(|e| refused(&e))?;
            let mut statement = tx.prepare("SELECT j.agent_harness, j.agent_model FROM jobs j JOIN claims c ON c.claim_id=j.claim_id WHERE c.closure_kind IS NULL AND j.is_current=1 AND j.terminal_collected=0")?;
            let jobs = statement
                .query_map([], |r| {
                    Ok(thala_domain::authorization::AgentModel {
                        harness: r.get(0)?,
                        model: r.get(1)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            if jobs
                .iter()
                .any(|model| !model.is_local_gate() && !input.required_routes.contains(model))
            {
                return Err(refused("pending job 超出量測名單"));
            }
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest,
               target_repo, trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                record.freeze_digest.to_string(),
                record.rc_build_id.0.to_string(),
                record.taxonomy_revision,
                record.price_table_digest.to_string(),
                record.target_repo,
                record.trial_branch,
                record.inject_branch,
                record.base_commit,
                content,
                unix(installed_unix, "installed_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "measurement_freezes", inserted)
    })
}

/// 作廢 active 凍結（§5.8）：只改 active 1→0 一次；回傳被作廢的 digest。
pub fn supersede_measurement_freeze(
    connection: &rusqlite::Connection,
    reason: &str,
) -> Result<Digest, StoreError> {
    let reason =
        NonEmptyString::new(reason).map_err(|error| StoreError::InvalidData(error.to_string()))?;
    immediate(connection, |tx| {
        let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(tx)? else {
            return Err(refused("沒有 active 凍結"));
        };
        let seq = allocate_seq(tx)?;
        tx.execute(
            "UPDATE measurement_freezes SET active = 0, superseded_seq = ?1, superseded_reason = ?2
             WHERE freeze_digest = ?3 AND active = 1",
            params![seq, reason.as_str(), freeze.freeze_digest.to_string()],
        )?;
        Ok(freeze.freeze_digest)
    })
}

/// 開 lane（§5.4 第 2 點）：需 active 凍結；fault_injection 必帶 scenario、coverage 不得帶。
pub fn open_measurement_lane(
    connection: &rusqlite::Connection,
    kind: LaneKind,
    reason: &str,
    scenario: Option<InjectionKind>,
    signoff: &str,
    now_unix: u64,
) -> Result<MeasurementLaneRecord, StoreError> {
    let reason =
        NonEmptyString::new(reason).map_err(|error| StoreError::InvalidData(error.to_string()))?;
    if signoff.trim().is_empty() {
        return Err(refused("lane 開啟必須帶 owner 簽註參照"));
    }
    if (kind == LaneKind::FaultInjection) != scenario.is_some() {
        return Err(refused(
            "fault_injection lane 必須且只有它可以指定 scenario",
        ));
    }
    immediate(connection, |tx| {
        let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(tx)? else {
            return Err(refused("沒有 active 凍結"));
        };
        let seq = allocate_seq(tx)?;
        let record = MeasurementLaneRecord {
            lane_id: format!("lane-{seq}"),
            freeze: freeze.freeze_digest,
            kind,
            reason: reason.clone(),
            scenario,
            signoff: signoff.to_owned(),
            opened_unix: now_unix,
            opened_seq: seq_value(seq)?,
            closed_unix: None,
        };
        let inserted = tx.execute(
            "INSERT INTO measurement_lanes(lane_id, freeze_digest, kind, reason, scenario, signoff, opened_unix, opened_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                record.lane_id,
                record.freeze.to_string(),
                tag!(&kind)?,
                record.reason.as_str(),
                scenario.map(|value| tag!(&value)).transpose()?,
                record.signoff,
                unix(now_unix, "opened_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "measurement_lanes", inserted)?;
        Ok(record)
    })
}

/// 關 lane（closed_unix 只能寫一次）。
pub fn close_measurement_lane(
    connection: &rusqlite::Connection,
    lane_id: &str,
    now_unix: u64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let changed = tx.execute(
            "UPDATE measurement_lanes SET closed_unix = ?1 WHERE lane_id = ?2 AND closed_unix IS NULL",
            params![unix(now_unix, "closed_unix")?, lane_id],
        )?;
        if changed != 1 {
            return Err(refused("lane 不存在或已關閉"));
        }
        Ok(())
    })
}

/// issue 事件（skip／rc_defect_added；§5.3）：freeze 必須是 active 凍結；回傳帶 recorded_seq 的紀錄。
pub fn record_cohort_issue_event(
    connection: &rusqlite::Connection,
    record: &CohortIssueEventRecord,
) -> Result<CohortIssueEventRecord, StoreError> {
    immediate(connection, |tx| {
        let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(tx)? else {
            return Err(refused("沒有 active 凍結"));
        };
        if freeze.freeze_digest != record.freeze {
            return Err(refused("issue 事件必須綁 active 凍結"));
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, skip_reason,
               evidence, signoff, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                format!("cie-{seq}"),
                record.freeze.to_string(),
                record.issue.repo,
                record.issue.issue,
                tag!(&record.kind)?,
                record.reason.as_str(),
                record.skip_reason.map(|value| tag!(&value)).transpose()?,
                record.evidence,
                record.signoff,
                unix(record.recorded_unix, "recorded_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "cohort_issue_events", inserted)?;
        Ok(CohortIssueEventRecord {
            recorded_seq: seq_value(seq)?,
            ..record.clone()
        })
    })
}

/// §5.6 第 2 點：Core 第一次看到 `Question::FinalApproval(ship)` 時寫入（INSERT OR IGNORE，重啟冪等）；回傳是否新寫入。
pub fn record_approval_wait(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    ship_candidate: &ShipCandidateId,
    now_unix: u64,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO approval_waits(claim_id, ship_candidate_id, opened_unix, opened_seq)
             VALUES (?1, ?2, ?3, ?4)",
            params![claim.as_ref(), ship_candidate.as_ref(), unix(now_unix, "opened_unix")?, seq],
        )?;
        witness_bump(tx, "approval_waits", inserted)?;
        Ok(inserted == 1)
    })
}

/// 試跑暫停（§9.6）：需 active 凍結；回傳 span_id。
pub fn start_suspension(
    connection: &rusqlite::Connection,
    cause: SuspensionCauseKind,
    reason: &str,
    now_unix: u64,
) -> Result<String, StoreError> {
    if reason.trim().is_empty() {
        return Err(StoreError::InvalidData("暫停原因不可為空".into()));
    }
    immediate(connection, |tx| {
        let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(tx)? else {
            return Err(refused("沒有 active 凍結"));
        };
        insert_suspension_span_tx(tx, &freeze, cause, reason, now_unix)
    })
}

/// 試跑暫停的原子版本（§9.6；第五次審查 #4）：同一 IMMEDIATE 交易內確認沒有未結束的暫停，
/// 才開新 span；已有未結束者回 REFUSED、不寫入。手動暫停與包絡自動暫停都應走這裡，避免兩個程序同時通過檢查。
pub fn start_suspension_if_none(
    connection: &rusqlite::Connection,
    cause: SuspensionCauseKind,
    reason: &str,
    now_unix: u64,
) -> Result<String, StoreError> {
    if reason.trim().is_empty() {
        return Err(StoreError::InvalidData("暫停原因不可為空".into()));
    }
    immediate(connection, |tx| {
        let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(tx)? else {
            return Err(refused("沒有 active 凍結"));
        };
        if cause == SuspensionCauseKind::Manual
            && !m5_facts::load_unresolved_isolation_incidents(tx)?.is_empty()
        {
            return Err(refused("隔離事故未裁決，不接受手動暫停"));
        }
        let spans = m5_facts::load_suspension_spans(tx, &freeze.freeze_digest)?;
        if spans.iter().any(|(_, _, _, ended)| ended.is_none()) {
            return Err(refused("已有未結束的暫停"));
        }
        if cause == SuspensionCauseKind::Manual {
            for gate in [
                thala_domain::release::DispatchGateReason::IntakeClosed,
                thala_domain::release::DispatchGateReason::Drain,
            ] {
                set_dispatch_gate_tx(tx, gate, "trial_envelope", reason, true)?;
            }
        }
        insert_suspension_span_tx(tx, &freeze, cause, reason, now_unix)
    })
}

fn insert_suspension_span_tx(
    tx: &Transaction<'_>,
    freeze: &MeasurementFreezeRecord,
    cause: SuspensionCauseKind,
    reason: &str,
    now_unix: u64,
) -> Result<String, StoreError> {
    let seq = allocate_seq(tx)?;
    let span = format!("span-{seq}");
    let inserted = tx.execute(
        "INSERT INTO suspension_spans(span_id, freeze_digest, cause, started_unix, start_reason)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            span,
            freeze.freeze_digest.to_string(),
            tag!(&cause)?,
            unix(now_unix, "started_unix")?,
            reason
        ],
    )?;
    witness_bump(tx, "suspension_spans", inserted)?;
    Ok(span)
}

/// 結束暫停（只能一次）。
pub fn end_suspension(
    connection: &rusqlite::Connection,
    span_id: &str,
    note: &str,
    signoff: Option<&str>,
    now_unix: u64,
) -> Result<(), StoreError> {
    if note.trim().is_empty() {
        return Err(StoreError::InvalidData("恢復註記不可為空".into()));
    }
    immediate(connection, |tx| {
        let changed = tx.execute(
            "UPDATE suspension_spans SET ended_unix = ?1, resume_note = ?2, signoff = ?3
             WHERE span_id = ?4 AND ended_unix IS NULL",
            params![unix(now_unix, "ended_unix")?, note, signoff, span_id],
        )?;
        if changed != 1 {
            return Err(refused("暫停時段不存在或已結束"));
        }
        Ok(())
    })
}

/// §9.6／I-ENV：恢復只有一個提交點。覆核呼叫端讀到的凍結、span 與 facts 版本，
/// 持有寫鎖時呼叫唯讀 `measure` 重算完整包絡與帳號訊號，再原子更新觀測、span 與閘門。
/// 任一步驟失敗（含程序中斷）均保留原暫停；不得在 `measure` 中另開寫入交易。
pub fn resume_suspension(
    connection: &rusqlite::Connection,
    expected: (&Digest, &str, Seq),
    note: &str,
    signoff: Option<&str>,
    now_unix: u64,
    measure: impl FnOnce(
        &rusqlite::Connection,
        &MeasurementFreezeRecord,
    ) -> Result<Vec<EnvelopeUsageView>, StoreError>,
) -> Result<(), StoreError> {
    use thala_domain::trial::{envelope_condition, EnvelopeCondition};

    if note.trim().is_empty() {
        return Err(refused("恢復註記不可為空"));
    }
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        if current_facts_seq(tx)? != expected.2 {
            return Err(refused("試跑狀態版本已改變，請重新讀取後恢復"));
        }
        let Some((freeze, _)) = m5_facts::load_active_measurement_freeze(tx)? else {
            return Err(refused("沒有 active 凍結"));
        };
        if freeze.freeze_digest != *expected.0 {
            return Err(refused("試跑凍結已改變"));
        }
        if !m5_facts::load_unresolved_isolation_incidents(tx)?.is_empty() {
            return Err(refused("隔離事故必須經 isolation resolve 裁決"));
        }
        let spans = m5_facts::load_suspension_spans(tx, &freeze.freeze_digest)?;
        let open: Vec<_> = spans.iter().filter(|span| span.3.is_none()).collect();
        let (span_id, old_cause, started_unix) = match open.as_slice() {
            [(span_id, cause, started, _)] => (span_id.as_str(), *cause, *started),
            [] if expected.1.is_empty() => {
                let fenced = super::envelope_review_pending(tx)?;
                if !fenced {
                    return Err(refused("沒有包絡驗證失敗閘門"));
                }
                ("", SuspensionCauseKind::Manual, now_unix)
            }
            _ => return Err(refused("必須恰好有一筆未結束的暫停或包絡驗證失敗閘門")),
        };
        if span_id != expected.1 || now_unix < started_unix {
            return Err(refused("暫停時段已改變或恢復時刻早於暫停"));
        }
        if old_cause == SuspensionCauseKind::IsolationIncident {
            return Err(refused("隔離事故必須經 isolation resolve 裁決"));
        }

        let views = measure(tx, &freeze)?;
        // NoCopilot 路由不含 copilot 列（與 daemon calculate_rows 一致），覆核只比對適用列。
        let applicable: Vec<_> = freeze.envelope.per_harness.iter().collect();
        if views.len() != applicable.len()
            || views.iter().zip(&applicable).any(|(view, row)| {
                view.harness != row.harness
                    || view.profile != row.profile
                    || view.model != row.model
                    || view.observed_unix != now_unix
                    || view.condition
                        != if view.account_exhausted {
                            EnvelopeCondition::Suspended
                        } else {
                            envelope_condition(view.trial_used_basis_points, &freeze.envelope)
                        }
            })
        {
            return Err(refused("恢復觀測未涵蓋完整凍結包絡"));
        }
        // 試跑自身累計不可因外部對照臂樣本消失而下降。
        let trial_over = views.iter().any(|view| {
            envelope_condition(view.trial_used_basis_points, &freeze.envelope)
                == EnvelopeCondition::Suspended
        });
        let external = views.iter().any(|view| view.account_exhausted);
        let replacement =
            if trial_over || (old_cause == SuspensionCauseKind::EnvelopeTrialUsage && !external) {
                Some((
                    SuspensionCauseKind::EnvelopeTrialUsage,
                    "試跑自身用量達包絡上限，自動暫停",
                ))
            } else if external {
                Some((
                    SuspensionCauseKind::ExternalExhaustion,
                    "帳號層級額度耗盡（試跑自身未達上限），自動暫停",
                ))
            } else {
                None
            };
        // R105-F6：寫列節流以本次凍結最近寫入的一列為準，牆鐘回跳也算到期（與一般觀測共用）。
        let last = m5_facts::latest_envelope_observation_unix(tx)?;
        let mut increased = false;
        for view in &views {
            let previous: Option<u32> = tx.query_row(
                "SELECT MAX(trial_used_basis_points) FROM envelope_observations
                 WHERE harness = ?1 AND profile IS ?2 AND model IS ?3
                   AND CAST(substr(observation_id, 5) AS INTEGER) >
                     (SELECT installed_seq FROM measurement_freezes WHERE active = 1)",
                params![tag!(&view.harness)?, view.profile, view.model],
                |row| row.get(0),
            )?;
            if view.trial_used_basis_points < previous.unwrap_or(0) {
                return Err(refused("試跑累計用量不得下降"));
            }
            increased |= view.trial_used_basis_points > previous.unwrap_or(0);
        }
        if last.map_or(true, |last| {
            thala_domain::trial::envelope_observation_due(last, now_unix)
        }) || increased
        {
            for view in &views {
                let seq = allocate_seq(tx)?;
                let inserted = tx.execute(
                    "INSERT INTO envelope_observations(observation_id, harness, profile, model, trial_used_basis_points,
                       account_exhausted, condition, observed_unix) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![format!("env-{seq}"), tag!(&view.harness)?, view.profile, view.model,
                        view.trial_used_basis_points, view.account_exhausted, tag!(&view.condition)?,
                        unix(now_unix, "observed_unix")?],
                )?;
                witness_bump(tx, "envelope_observations", inserted)?;
            }
        }
        let changed = tx.execute(
            "UPDATE suspension_spans SET ended_unix = ?1, resume_note = ?2, signoff = ?3
             WHERE span_id = ?4 AND ended_unix IS NULL",
            params![
                unix(now_unix, "ended_unix")?,
                note,
                signoff.filter(|s| !s.trim().is_empty()),
                span_id
            ],
        )?;
        if changed != 1 && !span_id.is_empty() {
            return Err(refused("暫停時段不存在或已結束"));
        }
        const ORIGIN: &str = "trial_envelope";
        if let Some((cause, reason)) = replacement {
            set_dispatch_gate_tx(
                tx,
                thala_domain::release::DispatchGateReason::IntakeClosed,
                ORIGIN,
                reason,
                true,
            )?;
            set_dispatch_gate_tx(
                tx,
                thala_domain::release::DispatchGateReason::Drain,
                ORIGIN,
                reason,
                true,
            )?;
            let seq = allocate_seq(tx)?;
            let inserted = tx.execute(
                "INSERT INTO suspension_spans(span_id, freeze_digest, cause, started_unix, start_reason)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![format!("span-{seq}"), freeze.freeze_digest.to_string(), tag!(&cause)?,
                    unix(now_unix, "started_unix")?, reason],
            )?;
            witness_bump(tx, "suspension_spans", inserted)?;
        } else {
            // Successful review clears only the secondary envelope intent, preserving operator detail/origin.
            tx.execute(
                "UPDATE dispatch_gates SET detail=replace(detail, ?1, '')
                WHERE closed_seq IS NULL AND instr(detail, ?1)>0",
                [super::ENVELOPE_PENDING],
            )?;
            // 只解除本來源的閘門，其他營運或 release 閘門仍有效。
            close_dispatch_gate_origin_tx(
                tx,
                thala_domain::release::DispatchGateReason::Drain,
                ORIGIN,
            )?;
            close_dispatch_gate_origin_tx(
                tx,
                thala_domain::release::DispatchGateReason::IntakeClosed,
                ORIGIN,
            )?;
        }
        Ok(())
    })
}

/// Finish a successfully persisted throttle write without clearing envelope review intent.
/// The current collector may not yet have committed its terminal record.
pub fn close_provider_throttle_fence(
    connection: &rusqlite::Connection,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        if super::envelope_review_pending(tx)? {
            return Ok(false);
        }
        close_dispatch_gate_origin_tx(
            tx,
            thala_domain::release::DispatchGateReason::Drain,
            "core-provider-throttle",
        )
    })
}

/// Reconcile a durable throttle fence only after every launched terminal can be harvested.
/// Suspension gates survive the transfer in the same transaction.
pub fn retry_provider_throttle_fence(
    connection: &rusqlite::Connection,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        // Keep the throttle Drain until normal resume has reviewed the envelope intent.
        if super::envelope_review_pending(tx)? {
            return Ok(false);
        }

        let pending: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE launched_unix IS NOT NULL AND terminal_collected=0)", [], |r| r.get(0))?;
        if pending {
            return Ok(false);
        }
        let closed = close_dispatch_gate_origin_tx(
            tx,
            thala_domain::release::DispatchGateReason::Drain,
            "core-provider-throttle",
        )?;
        if closed {
            let suspended: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM suspension_spans s JOIN measurement_freezes f USING(freeze_digest) WHERE f.active=1 AND s.ended_unix IS NULL)", [], |r| r.get(0))?;
            if suspended {
                for gate in [
                    thala_domain::release::DispatchGateReason::Drain,
                    thala_domain::release::DispatchGateReason::IntakeClosed,
                ] {
                    set_dispatch_gate_tx(tx, gate, "trial_envelope", "持久暫停仍有效", true)?;
                }
            }
        }
        Ok(closed)
    })
}

// ---- 介入、follow-up、沖銷、witness 基線（§6.2、§6.5、§6.6）----

fn insert_intervention_tx(
    tx: &Transaction<'_>,
    record: &InterventionRecord,
    answer: Option<&Decision>,
) -> Result<InterventionRecord, StoreError> {
    let freeze = m5_facts::load_active_measurement_freeze(tx)?.map(|(freeze, _)| freeze);
    let mut record = InterventionRecord {
        freeze: freeze.as_ref().map(|freeze| freeze.freeze_digest),
        ..record.clone()
    };
    validate_intervention(&record, freeze.as_ref()).map_err(refused)?;
    if record.occurred_unix > record.recorded_unix {
        return Err(refused("介入事件時刻不得晚於記錄時刻"));
    }
    if record.source == InterventionSourceKind::DetectedByWitness {
        let key = record
            .detection_key
            .as_deref()
            .ok_or_else(|| refused("witness 自動介入列必須帶 detection_key"))?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT intervention_id FROM interventions WHERE detection_key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            return m5_facts::load_intervention(tx, &existing)?
                .ok_or_else(|| StoreError::InvalidData("介入列消失".into()));
        }
    }
    if let Some(decision) = answer {
        insert_decision_with_origin_tx(tx, decision, Some("manual_recovery"))?;
        if record.decision.is_none() {
            record.decision = Some(decision.id.clone());
        }
    }
    let seq = allocate_seq(tx)?;
    record.id = format!("int-{seq}");
    record.recorded_seq = seq_value(seq)?;
    let inserted = tx.execute(
        "INSERT INTO interventions(intervention_id, claim_id, freeze_digest, taxonomy_revision, kind, source,
           actions_json, detail, decision_id, op_id, signoff, detection_key, occurred_unix, recorded_unix, recorded_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            record.id,
            record.claim.as_ref().map(ClaimId::as_ref),
            record.freeze.map(|digest| digest.to_string()),
            record.taxonomy_revision,
            tag!(&record.kind)?,
            tag!(&record.source)?,
            serde_json::to_string(&record.actions)?,
            record.detail.as_str(),
            record.decision.as_ref().map(DecisionId::as_ref),
            record.op_id,
            record.signoff,
            record.detection_key,
            unix(record.occurred_unix, "occurred_unix")?,
            unix(record.recorded_unix, "recorded_unix")?,
            seq,
        ],
    )?;
    witness_bump(tx, "interventions", inserted)?;
    Ok(record)
}

/// §6.2：寫一列介入；帶 `answer` 時同交易寫 `decisions(origin='manual_recovery')`＋`decision_clock`
/// （`ManualRecovery` 的唯一 production 寫入點，I-IN2）。`source=DetectedByWitness` 以 `detection_key` 去重：
/// 已存在時回傳既有列、不重寫。id 與 recorded_seq 由 store 指派；freeze 取 active 凍結。
pub fn record_intervention(
    connection: &rusqlite::Connection,
    record: &InterventionRecord,
    answer: Option<&Decision>,
) -> Result<InterventionRecord, StoreError> {
    immediate(connection, |tx| {
        let inserted = insert_intervention_tx(tx, record, answer)?;
        insert_notification_tx(
            tx,
            inserted.claim.as_ref(),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(inserted)
    })
}

fn issue_key(issue: &CohortItemKey) -> String {
    format!("issue:{}#{}", issue.repo, issue.issue)
}

/// §6.5 第 3 點：登記 break-glass 的 follow-up issue，並在同一交易寫一筆 issue key 的 `forge_refresh_requests`
/// （既有「每 key 至多一筆 pending」去重）交 forge worker 讀回；CLI 不持有 token。
pub fn record_intervention_follow_up(
    connection: &rusqlite::Connection,
    intervention: &str,
    issue: &CohortItemKey,
    now_unix: u64,
) -> Result<InterventionFollowUpRecord, StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO intervention_follow_ups(intervention_id, repo, issue, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![intervention, issue.repo, issue.issue, unix(now_unix, "recorded_unix")?, seq],
        )?;
        witness_bump(tx, "intervention_follow_ups", inserted)?;
        request_issue_refresh_tx(tx, issue)?;
        Ok(InterventionFollowUpRecord {
            intervention: intervention.to_owned(),
            issue: issue.clone(),
            recorded_unix: now_unix,
            recorded_seq: seq_value(seq)?,
        })
    })
}

fn request_issue_refresh_tx(
    tx: &Transaction<'_>,
    issue: &CohortItemKey,
) -> Result<bool, StoreError> {
    let key = issue_key(issue);
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM forge_refresh_requests WHERE object_key = ?1 AND served_seq IS NULL)",
        [&key],
        |row| row.get(0),
    )?;
    if pending {
        return Ok(false);
    }
    let requested_seq = allocate_seq(tx)?;
    let inserted = tx.execute(
        "INSERT INTO forge_refresh_requests(request_id, object_key, reason, claim_id, requested_seq)
         VALUES (?1, ?2, 'manual', NULL, ?3)",
        params![format!("forge:{key}:{requested_seq}"), key, requested_seq],
    )?;
    witness_bump(tx, "forge_refresh_requests", inserted)?;
    Ok(true)
}

/// §6.5 第 4 點：report 對每個 follow-up issue 寫一筆讀回請求（重複者被既有唯一規則去重）；回傳是否新寫入。
pub fn request_follow_up_issue_refresh(
    connection: &rusqlite::Connection,
    issue: &CohortItemKey,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| request_issue_refresh_tx(tx, issue))
}

/// witness 偵測鍵（`witness:<表>:…`、`rowid:<表>:…`）所指的表；其他鍵（mutation、triggers 等）回 None。
fn witness_detection_table(key: &str) -> Option<&str> {
    key.strip_prefix("witness:")
        .or_else(|| key.strip_prefix("rowid:"))
        .and_then(|rest| rest.split(':').next())
        .filter(|table| !table.is_empty())
}

/// 把單一 witness 表的 expected_rows／rowid_gap 重設為當下實際值（呼叫端持有寫交易）。
fn reset_witness_baseline_tx(tx: &Transaction<'_>, table: &str) -> Result<(), StoreError> {
    if !table
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
    {
        return Err(StoreError::InvalidData(format!(
            "state_witness 表名不合法：{table}"
        )));
    }
    let (count, max_rowid) = m5_facts::witness_counts(tx, table)?;
    tx.execute(
        "UPDATE state_witness SET expected_rows = ?2,
            rowid_gap = CASE WHEN rowid_gap IS NULL THEN NULL ELSE ?3 - ?2 END
         WHERE table_name = ?1",
        params![table, count, max_rowid],
    )?;
    Ok(())
}

/// §6.6 第 4～5 點：owner 沖銷 witness 自動列。`detection_key` 以 `mutation:` 開頭時同一交易依當下計數寫
/// `mutation_audit_retractions`（同一份簽註；觸發器核對計數、through 遞增與綁定）。`witness:`／`rowid:`
/// 開頭（筆數不符、rowid 跳號的誤報）時，同一交易只把該鍵所指表的 witness 基線重設為當下值——不另寫介入列、
/// 不帶 DirectDb，沖銷後下一輪掃描不再不符（m5-owner：confirm-witness 不用於誤報）。
pub fn retract_intervention(
    connection: &rusqlite::Connection,
    intervention: &str,
    signoff: &str,
    reason: &str,
    now_unix: u64,
) -> Result<InterventionRetractionRecord, StoreError> {
    let reason =
        NonEmptyString::new(reason).map_err(|error| StoreError::InvalidData(error.to_string()))?;
    immediate(connection, |tx| {
        let Some(record) = m5_facts::load_intervention(tx, intervention)? else {
            return Err(refused("介入列不存在"));
        };
        // 先重設基線再寫沖銷列：本交易隨後對 intervention_retractions 的 bump 仍於 commit 時照常套用。
        // 偵測鍵過時（偵測後已有直連變更）時拒絕，否則重設會把未掃到的變更吸進基線（X3 漏報）。
        if let Some(key) = record.detection_key.as_deref() {
            if let Some(table) = witness_detection_table(key) {
                if !witness_key_matches(tx, key, table)? {
                    return Err(refused("偵測鍵已過時，請待下一輪掃描產生新偵測後再沖銷"));
                }
                reset_witness_baseline_tx(tx, table)?;
            }
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO intervention_retractions(intervention_id, signoff, reason, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![intervention, signoff, reason.as_str(), unix(now_unix, "recorded_unix")?, seq],
        )?;
        witness_bump(tx, "intervention_retractions", inserted)?;
        if let Some(target) = record
            .detection_key
            .as_deref()
            .and_then(|key| key.strip_prefix("mutation:"))
        {
            let mut parts = target.splitn(3, ':');
            let table = parts.next().unwrap_or_default();
            let mut parse_part = || parts.next().and_then(|value| value.parse::<i64>().ok());
            let format_error = || StoreError::InvalidData("mutation detection_key 格式錯誤".into());
            let row_id = parse_part().ok_or_else(format_error)?;
            // 上限為鍵內 u（偵測當下最後一筆未成對 observed）；偵測後新增的直連變更不得被本次沖銷吸收。
            let cap = parse_part().ok_or_else(format_error)?;
            if !witness_key_matches(
                tx,
                record.detection_key.as_deref().unwrap_or_default(),
                table,
            )? {
                return Err(refused("偵測鍵已過時，請待下一輪掃描產生新偵測後再沖銷"));
            }
            let (through, observed, attested): (Option<i64>, i64, i64) = tx.query_row(
                "SELECT max(audit_id), coalesce(sum(kind = 'observed'), 0), coalesce(sum(kind = 'attested'), 0)
                 FROM mutation_audit WHERE table_name = ?1 AND row_id = ?2 AND audit_id <= ?3",
                params![table, row_id, cap],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            if let Some(through) = through.filter(|_| observed > attested) {
                let inserted = tx.execute(
                    "INSERT INTO mutation_audit_retractions(table_name, row_id, through_audit_id, observed_count,
                       attested_count, intervention_id, signoff, reason, recorded_unix, recorded_seq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![table, row_id, through, observed, attested, intervention, signoff, reason.as_str(),
                        unix(now_unix, "recorded_unix")?, seq],
                )?;
                witness_bump(tx, "mutation_audit_retractions", inserted)?;
            }
        }
        Ok(InterventionRetractionRecord {
            intervention: intervention.to_owned(),
            signoff: signoff.to_owned(),
            reason: reason.clone(),
            recorded_unix: now_unix,
            recorded_seq: seq_value(seq)?,
        })
    })
}

/// §6.6 第 4 點 `intervene confirm-witness`：同一交易先核對 `detected` 偵測列（來源須為 witness 自動偵測、
/// 鍵須為 `witness:`／`rowid:`、未被沖銷、鍵內數值與當下不符一致），再寫一列介入（重設基線本身是一列介入），
/// 並只把偵測鍵所指表的 expected_rows／rowid_gap 重設為當下值；其他表的不符保留給各自的偵測（F-WIT4）。
pub fn confirm_witness_baseline(
    connection: &rusqlite::Connection,
    detected: &str,
    record: &InterventionRecord,
) -> Result<InterventionRecord, StoreError> {
    immediate(connection, |tx| {
        let Some(found) = m5_facts::load_intervention(tx, detected)? else {
            return Err(refused("介入列不存在"));
        };
        if found.source != InterventionSourceKind::DetectedByWitness {
            return Err(refused("只能確認 witness 自動寫入的介入列"));
        }
        let key = found.detection_key.as_deref().unwrap_or_default();
        let Some(table) = witness_detection_table(key) else {
            return Err(refused("只能確認 witness:／rowid: 鍵的偵測列"));
        };
        let retracted: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM intervention_retractions WHERE intervention_id = ?1)",
            [detected],
            |row| row.get(0),
        )?;
        if retracted {
            return Err(refused("偵測列已沖銷"));
        }
        ensure_witness_key_current(tx, key, table)?;
        let inserted = insert_intervention_tx(tx, record, None)?;
        // 偵測表就是 interventions 時，重設後的實際筆數已含上一行插入，丟棄本交易暫存差額以免 commit 時重複 +1；
        // 其他表保留本交易對 interventions 基線的正常遞增（F-WIT4）。
        if table == "interventions" {
            super::discard_pending_witness_deltas(tx);
        }
        reset_witness_baseline_tx(tx, table)?;
        Ok(inserted)
    })
}

/// 偵測鍵內的數值必須仍等於當下不符（`witness:{table}:{expected}:{actual}`／`rowid:{table}:{observed_gap}`）；
/// 過時（已被後續變動或重設改變）的偵測不得拿來重設基線。
fn ensure_witness_key_current(
    tx: &Transaction<'_>,
    key: &str,
    table: &str,
) -> Result<(), StoreError> {
    if witness_key_matches(tx, key, table)? {
        Ok(())
    } else {
        Err(refused("偵測列已過時：當下不符數值與偵測鍵不一致"))
    }
}

/// 該表 witness 基線被重設的次數（epoch）：以 `witness:{table}:`／`rowid:{table}:` 自動列中「已沖銷或已被
/// confirm-witness 確認」者計。自動列寫入本身不改變 epoch，所以偵測鍵不受自動列影響（審查 #1a）。
pub fn witness_epoch(connection: &rusqlite::Connection, table: &str) -> Result<i64, StoreError> {
    witness_epoch_inner(connection, table)
}

fn witness_epoch_inner(connection: &rusqlite::Connection, table: &str) -> Result<i64, StoreError> {
    Ok(connection.query_row(
        "SELECT count(*) FROM interventions a
         WHERE a.source = 'detected_by_witness'
           AND (substr(a.detection_key, 1, length(?1)) = ?1 OR substr(a.detection_key, 1, length(?2)) = ?2)
           AND (EXISTS (SELECT 1 FROM intervention_retractions r WHERE r.intervention_id = a.intervention_id)
             OR EXISTS (SELECT 1 FROM interventions c
                  WHERE c.source = 'main_agent_declared' AND c.kind = 'break_glass'
                    AND substr(c.detail, 1, length('確認 witness 介入 ' || a.intervention_id || '，'))
                        = '確認 witness 介入 ' || a.intervention_id || '，'))",
        params![format!("witness:{table}:"), format!("rowid:{table}:")],
        |row| row.get(0),
    )?)
}

/// 該 (table,row_id) 最後一筆「未成對」observed 的 audit_id（沒有 audit_id−1 的同表同列 attested；
/// 已沖銷到 through_audit_id 以前者扣除）。與 `witness_epoch` 同為唯讀查詢，供 mutation 偵測鍵使用。
pub fn last_unpaired_observed_audit_id(
    connection: &rusqlite::Connection,
    table: &str,
    row_id: i64,
) -> Result<Option<i64>, StoreError> {
    Ok(connection.query_row(
        "SELECT max(o.audit_id) FROM mutation_audit o
         WHERE o.table_name = ?1 AND o.row_id = ?2 AND o.kind = 'observed'
           AND o.audit_id > coalesce((SELECT max(x.through_audit_id) FROM mutation_audit_retractions x
                                      WHERE x.table_name = ?1 AND x.row_id = ?2), 0)
           AND NOT EXISTS (SELECT 1 FROM mutation_audit a WHERE a.audit_id = o.audit_id - 1
                AND a.kind = 'attested' AND a.table_name = o.table_name AND a.row_id = o.row_id)",
        params![table, row_id],
        |row| row.get(0),
    )?)
}

/// 偵測鍵內數值是否仍與當下狀態一致。新格式：`witness:{table}:e{epoch}:d{delta}`、
/// `rowid:{table}:e{epoch}:{gap}`、`mutation:{table}:{row_id}:{u}`；舊格式視為過時回 false（不做相容）。
fn witness_key_matches(tx: &Transaction<'_>, key: &str, table: &str) -> Result<bool, StoreError> {
    let parts: Vec<&str> = key.split(':').collect();
    let format_error = || StoreError::InvalidData("witness detection_key 格式錯誤".into());
    if parts[0] == "mutation" {
        if parts.len() != 4 {
            return Ok(false);
        }
        let (Ok(row_id), Ok(u)) = (parts[2].parse::<i64>(), parts[3].parse::<i64>()) else {
            return Ok(false);
        };
        return Ok(last_unpaired_observed_audit_id(tx, parts[1], row_id)? == Some(u));
    }
    if parts.len() != 4 || parts[1] != table {
        return Ok(false);
    }
    let Some(key_epoch) = parts[2]
        .strip_prefix('e')
        .and_then(|v| v.parse::<i64>().ok())
    else {
        return Ok(false);
    };
    let baseline: Option<(i64, Option<i64>)> = tx
        .query_row(
            "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = ?1",
            [table],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((expected_rows, rowid_gap)) = baseline else {
        return Ok(false);
    };
    if !table
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
    {
        return Err(StoreError::InvalidData(format!(
            "state_witness 表名不合法：{table}"
        )));
    }
    if key_epoch != witness_epoch_inner(tx, table)? {
        return Ok(false);
    }
    let (count, max_rowid) = m5_facts::witness_counts(tx, table)?;
    match parts[0] {
        "rowid" => {
            let observed_gap = max_rowid.saturating_sub(count);
            let Ok(gap) = parts[3].parse::<i64>() else {
                return Ok(false);
            };
            Ok(gap == observed_gap && rowid_gap.is_some_and(|g| observed_gap > g))
        }
        "witness" => {
            let Some(delta) = parts[3]
                .strip_prefix('d')
                .and_then(|v| v.parse::<i64>().ok())
            else {
                return Ok(false);
            };
            Ok(delta != 0 && delta == count - expected_rows)
        }
        _ => Err(format_error()),
    }
}

// ---- worktree 摘要、ops 簽收、探針、外連、限流、包絡、tier、quality ----

/// §6.6 第 6 點：worktree 摘要（三個檢查點）；回傳帶 recorded_seq 的紀錄。
pub fn record_worktree_digest(
    connection: &rusqlite::Connection,
    record: &WorktreeDigestRecord,
) -> Result<WorktreeDigestRecord, StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO worktree_digests(job_id, attempt, checkpoint, head_commit, tree_digest, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                record.job.job.as_ref(),
                record.job.attempt,
                tag!(&record.checkpoint)?,
                record.head_commit,
                record.tree_digest,
                unix(record.recorded_unix, "recorded_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "worktree_digests", inserted)?;
        Ok(WorktreeDigestRecord {
            recorded_seq: seq_value(seq)?,
            ..record.clone()
        })
    })
}

/// rv5 #2：Core 在每次實際 harvest 前請求新的 harvest 前摘要。最新請求尚未被採用（`consumed`）時回傳該序號（冪等）；
/// 已採用或尚無請求時寫入下一個序號。回傳請求序號。
pub fn request_harvest_digest(
    connection: &rusqlite::Connection,
    job: &JobRef,
    now: u64,
) -> Result<u32, StoreError> {
    immediate(connection, |tx| {
        if let Some(latest) = m5_facts::latest_harvest_digest_request(tx, job)? {
            if !m5_facts::harvest_digest_consumed(tx, job, latest)? {
                return Ok(latest);
            }
        }
        let next = m5_facts::latest_harvest_digest_request(tx, job)?.map_or(1, |n| n + 1);
        insert_harvest_digest_event(tx, job, next, "requested", None, None, None, now)?;
        Ok(next)
    })
}

/// rv5 #2：root daemon 答覆一筆請求。`Ok((head, tree))` 寫 `done`，`Err(detail)` 寫 `failed`（持久化的計算失敗）。
/// 請求不存在 → REFUSED；已答覆或已被採用 → `Ok(false)`（不覆寫）。
pub fn answer_harvest_digest(
    connection: &rusqlite::Connection,
    job: &JobRef,
    request_seq: u32,
    outcome: Result<(&str, &str), &str>,
    now: u64,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let latest = m5_facts::latest_harvest_digest_request(tx, job)?;
        if request_seq == 0 || latest.map_or(true, |n| n < request_seq) {
            return Err(refused("harvest 摘要請求不存在"));
        }
        if m5_facts::harvest_digest_answer(tx, job, request_seq)?.is_some() {
            return Ok(false);
        }
        match outcome {
            Ok((head, tree)) => insert_harvest_digest_event(
                tx,
                job,
                request_seq,
                "done",
                Some(head),
                Some(tree),
                None,
                now,
            )?,
            Err(detail) => insert_harvest_digest_event(
                tx,
                job,
                request_seq,
                "failed",
                None,
                None,
                Some(detail),
                now,
            )?,
        }
        Ok(true)
    })
}

/// rv5 #2：Core 採用某筆答覆後寫 `consumed`；之後的 harvest（含重試）必須請求新序號。
/// 尚無答覆 → REFUSED；已採用 → `Ok(false)`。
pub fn consume_harvest_digest(
    connection: &rusqlite::Connection,
    job: &JobRef,
    request_seq: u32,
    now: u64,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        if m5_facts::harvest_digest_answer(tx, job, request_seq)?.is_none() {
            return Err(refused("harvest 摘要尚無答覆，不可採用"));
        }
        if m5_facts::harvest_digest_consumed(tx, job, request_seq)? {
            return Ok(false);
        }
        insert_harvest_digest_event(tx, job, request_seq, "consumed", None, None, None, now)?;
        Ok(true)
    })
}

#[allow(clippy::too_many_arguments)]
fn insert_harvest_digest_event(
    tx: &rusqlite::Transaction<'_>,
    job: &JobRef,
    request_seq: u32,
    event: &str,
    head: Option<&str>,
    tree: Option<&str>,
    detail: Option<&str>,
    now: u64,
) -> Result<(), StoreError> {
    let seq = allocate_seq(tx)?;
    let inserted = tx.execute(
        "INSERT INTO harvest_digest_events(job_id, attempt, request_seq, event, head_commit, tree_digest, detail, recorded_unix, recorded_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            job.job.as_ref(),
            job.attempt,
            request_seq,
            event,
            head,
            tree,
            detail,
            unix(now, "recorded_unix")?,
            seq,
        ],
    )?;
    witness_bump(tx, "harvest_digest_events", inserted)
}

/// §6.4 第 6 點 `thala ops receipt`：op_id 已簽收且 head 相同 → 冪等回傳既有；head 不同 → REFUSED。
pub fn record_ops_chain_receipt(
    connection: &rusqlite::Connection,
    op_id: &str,
    head_hash: &str,
    now_unix: u64,
) -> Result<OpsChainReceipt, StoreError> {
    immediate(connection, |tx| {
        if let Some(existing) = m5_facts::load_ops_chain_receipts(tx)?
            .into_iter()
            .find(|receipt| receipt.op_id == op_id)
        {
            if existing.head_hash == head_hash {
                return Ok(existing);
            }
            return Err(refused("op_id 已簽收但 head 不同"));
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO ops_chain_receipts(op_id, head_hash, received_unix, received_seq) VALUES (?1, ?2, ?3, ?4)",
            params![op_id, head_hash, unix(now_unix, "received_unix")?, seq],
        )?;
        witness_bump(tx, "ops_chain_receipts", inserted)?;
        Ok(OpsChainReceipt {
            op_id: op_id.to_owned(),
            head_hash: head_hash.to_owned(),
            received_unix: now_unix,
            received_seq: seq_value(seq)?,
        })
    })
}

/// ISO-1：記錄隔離事故；同 (job, attempt, phase) 保留首次偵測並回傳既有 incident_id。
/// 裁決與清理各有獨立旁表；本 API 不改 job 狀態、不釋放 UID。
pub fn record_isolation_incident(
    connection: &rusqlite::Connection,
    job: &JobRef,
    claim: &ClaimId,
    phase: &str,
    kind: &str,
    reason: &str,
    detected_unix: u64,
) -> Result<String, StoreError> {
    immediate(connection, |tx| {
        let existing: Option<String> = tx
            .query_row(
                "SELECT incident_id FROM isolation_incidents
             WHERE job_id = ?1 AND attempt = ?2 AND phase = ?3",
                params![job.job.as_ref(), job.attempt, phase],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(incident) = existing {
            return Ok(incident);
        }
        let belongs: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1 AND attempt = ?2 AND claim_id = ?3)",
            params![job.job.as_ref(), job.attempt, claim.as_ref()],
            |row| row.get(0),
        )?;
        if !belongs {
            return Err(refused("隔離事故的 job／attempt 不存在或不屬於該 claim"));
        }
        let detected_unix = unix(detected_unix, "detected_unix")?;
        let seq = allocate_seq(tx)?;
        let incident = format!("isolation-{seq}");
        let inserted = tx.execute(
            "INSERT INTO isolation_incidents(incident_id, job_id, attempt, claim_id, phase, kind,
               reason, detected_unix, detected_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                incident,
                job.job.as_ref(),
                job.attempt,
                claim.as_ref(),
                phase,
                kind,
                reason,
                detected_unix,
                seq
            ],
        )?;
        witness_bump(tx, "isolation_incidents", inserted)?;
        Ok(incident)
    })
}

// (job_id, attempt, claim_id, 既有 resolution, 既有 resolved_seq)。
type IncidentResolutionRow = (String, u32, String, Option<String>, Option<i64>);

/// ISO-2：owner 裁決隔離事故，裁決與 job／claim 收尾在同一 IMMEDIATE 交易完成；回傳 resolved_seq。
/// `retry`：claim 必須開放；事故 attempt 仍為 Ready 時以既有 supersede 鏈讓它不再是 current，
/// budget／subscription／API reservation 依既有結算鏈回收，UID 依 ISO-1 守衛保持持有，Core 之後推導新 attempt；
/// 已啟動的 attempt 沒有 Ready attempt 可 supersede，只寫裁決，收尾走既有收取路徑。
/// `withdraw`：claim 開放時以 [`cancel_claim`] 的撤回語意（CLI decision＋`close_claim_tx`）結案，
/// `retention_secs` 同 `cancel_claim`；claim 已被一般 cancel 關閉時只寫裁決。
/// 重送相同裁決回傳既有 resolved_seq 且不寫入；對已裁決事故送相反裁決 → REFUSED。
pub fn resolve_isolation_incident(
    connection: &rusqlite::Connection,
    incident: &str,
    resolution: &str,
    note: &str,
    now_unix: u64,
    retention_secs: u64,
) -> Result<Seq, StoreError> {
    if !matches!(resolution, "retry" | "withdraw") {
        return Err(refused(format!("未知的隔離事故裁決：{resolution}")));
    }
    let note = NonEmptyString::new(note).map_err(|_| refused("隔離事故裁決需要非空的說明"))?;
    let resolved_unix = unix(now_unix, "resolved_unix")?;
    let retain_until = resolved_unix
        .checked_add(unix(retention_secs, "retention_secs")?)
        .ok_or_else(|| StoreError::InvalidData("candidate ref retain_until_unix 溢位".into()))?;
    immediate(connection, |tx| {
        let row: Option<IncidentResolutionRow> = tx
            .query_row(
                "SELECT i.job_id, i.attempt, i.claim_id, r.resolution, r.resolved_seq
                 FROM isolation_incidents i
                 LEFT JOIN isolation_incident_resolutions r ON r.incident_id = i.incident_id
                 WHERE i.incident_id = ?1",
                [incident],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((job, attempt, claim, existing, existing_seq)) = row else {
            return Err(refused(format!("隔離事故不存在：{incident}")));
        };
        if let (Some(existing), Some(existing_seq)) = (existing, existing_seq) {
            if existing == resolution {
                return seq_value(existing_seq);
            }
            return Err(refused(format!(
                "隔離事故 {incident} 已裁決為 {existing}，不接受 {resolution}"
            )));
        }
        let job = JobRef {
            job: thala_domain::ids::JobId::from(job),
            attempt,
        };
        let claim = ClaimId::from(claim);
        let claim_open = crate::facts::load_claim_row_is_open(tx, &claim)?;
        if resolution == "retry" && !claim_open {
            return Err(refused(format!("claim 已結案，不接受 retry：{claim}")));
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO isolation_incident_resolutions(incident_id, resolution, note,
               resolved_unix, resolved_seq) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![incident, resolution, note.as_str(), resolved_unix, seq],
        )?;
        witness_bump(tx, "isolation_incident_resolutions", inserted)?;
        if resolution == "retry" {
            let state: String = tx.query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )?;
            if state == "ready" {
                supersede_ready_job_tx(tx, &job, now_unix)?;
            }
        } else if claim_open {
            withdraw_isolation_claim_tx(tx, &claim, incident, &note, resolved_unix, retain_until)?;
        }
        seq_value(seq)
    })
}

/// 與 [`cancel_claim`] 相同的撤回：CLI 來源的 Reject decision（id 以 `cancel-` 起頭，量測歸為 Withdrawn）與結案。
fn withdraw_isolation_claim_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    incident: &str,
    note: &NonEmptyString,
    now_unix: i64,
    retain_until: i64,
) -> Result<(), StoreError> {
    require_no_release_switch(tx)?;
    let reason = NonEmptyString::new(&format!("隔離事故 {incident} 撤回：{}", note.as_str()))
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    let seq = allocate_seq(tx)?;
    let decision_id = DecisionId::from(format!("cancel-{}-{seq}", claim.as_ref()));
    let decision = Decision {
        id: decision_id.clone(),
        claim: Some(claim.clone()),
        kind: DecisionKind::Reject {
            reason: reason.clone(),
        },
        seq: seq_value(seq)?,
    };
    insert_decision_with_origin_tx(tx, &decision, Some("main_agent_cli"))?;
    close_claim_tx(
        tx,
        claim,
        &Closure::Reject {
            reason,
            decided_by: decision_id,
        },
        now_unix,
        retain_until,
    )
}

/// ISO-2：root daemon 完成隔離清理後寫入清理證據（只給 root daemon 用）；回傳 cleaned_seq。
/// 同一交易內經既有未啟動釋放入口釋放該 attempt 的 UID lease（該 attempt 全部事故都有清理證據時 ISO-1 守衛才放行），
/// 條件與既有入口一致：attempt 仍為 Ready、無 launch 中登記，且已不是 current 或 claim 已結案。
/// 仍為開放 claim 的 current Ready 時 UID 留待 retry／withdraw 的 supersede 釋放；已啟動 attempt 走既有 process 回收路徑。
/// 重送回傳既有 cleaned_seq 且不寫入。
pub fn record_isolation_cleanup(
    connection: &rusqlite::Connection,
    incident: &str,
    detail: &str,
    cleaned_unix: u64,
) -> Result<Seq, StoreError> {
    let cleaned_unix = unix(cleaned_unix, "cleaned_unix")?;
    immediate(connection, |tx| {
        let row: Option<(String, u32, String, Option<i64>)> = tx
            .query_row(
                "SELECT i.job_id, i.attempt, i.claim_id, c.cleaned_seq
                 FROM isolation_incidents i
                 LEFT JOIN isolation_incident_cleanups c ON c.incident_id = i.incident_id
                 WHERE i.incident_id = ?1",
                [incident],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((job, attempt, claim, existing)) = row else {
            return Err(refused(format!("隔離事故不存在：{incident}")));
        };
        if let Some(existing) = existing {
            return seq_value(existing);
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO isolation_incident_cleanups(incident_id, cleaned_unix, cleaned_seq, detail)
             VALUES (?1, ?2, ?3, ?4)",
            params![incident, cleaned_unix, seq, detail],
        )?;
        witness_bump(tx, "isolation_incident_cleanups", inserted)?;
        let job = JobRef {
            job: thala_domain::ids::JobId::from(job),
            attempt,
        };
        let (state, is_current, launch_pending): (String, bool, Option<i64>) = tx.query_row(
            "SELECT state, is_current, launch_pending_seq FROM jobs
             WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if state == "ready"
            && launch_pending.is_none()
            && (!is_current || !crate::facts::load_claim_row_is_open(tx, &ClaimId::from(claim))?)
        {
            release_unlaunched_uid_lease_tx(tx, &job)?;
        }
        seq_value(seq)
    })
}

/// §9.1：隔離探針結果（只經 pipe 交 daemon 後寫入）。
pub fn record_isolation_probe(
    connection: &rusqlite::Connection,
    record: &IsolationProbeRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO isolation_probes(job_id, attempt, checkpoint, uid, attempts, denied, leaked_json,
               residue_found, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                record.job.job.as_ref(),
                record.job.attempt,
                tag!(&record.checkpoint)?,
                record.uid,
                record.attempts,
                record.denied,
                serde_json::to_string(&record.leaked)?,
                record.residue_found,
                seq,
            ],
        )?;
        witness_bump(tx, "isolation_probes", inserted)
    })
}

/// §9.3：一批外連樣本（同一交易、witness 合併一次）；回傳寫入列數。
pub fn record_egress_samples(
    connection: &rusqlite::Connection,
    samples: &[EgressSampleRecord],
) -> Result<usize, StoreError> {
    immediate(connection, |tx| insert_egress_samples(tx, samples))
}

/// M5 出關整合修正包 P10a（sol 審查 B）：與 [`record_egress_samples`] 相同，但 `BEGIN IMMEDIATE` 的忙碌等待與
/// 重試合計不超過 `max_wait`，不經一般寫入的 120／600 秒重試；逾時回錯、不寫任何列。供 daemon docker API
/// 探針在送出封包之前同步寫樣本，不得長時間在維護共享鎖下等待。
pub fn record_egress_samples_within(
    connection: &rusqlite::Connection,
    samples: &[EgressSampleRecord],
    max_wait: std::time::Duration,
) -> Result<usize, StoreError> {
    immediate_with_retry_timeout(connection, max_wait, max_wait, |tx| {
        insert_egress_samples(tx, samples)
    })
}

/// 與 [`record_egress_samples_within`] 相同，但樣本由 `produce` 在持有寫鎖的交易內產生（例如在交易內重驗
/// uid 租約再決定歸屬）；`produce` 回空向量時不寫任何列。`BEGIN IMMEDIATE` 的等待合計不超過 `max_wait`。
pub fn record_egress_samples_checked(
    connection: &rusqlite::Connection,
    max_wait: std::time::Duration,
    produce: impl FnOnce(&rusqlite::Connection) -> Result<Vec<EgressSampleRecord>, StoreError>,
) -> Result<usize, StoreError> {
    immediate_with_retry_timeout(connection, max_wait, max_wait, |tx| {
        let samples = produce(tx)?;
        insert_egress_samples(tx, &samples)
    })
}

/// 在呼叫端的交易內插入外連樣本並更新 witness。
fn insert_egress_samples(
    tx: &rusqlite::Connection,
    samples: &[EgressSampleRecord],
) -> Result<usize, StoreError> {
    let mut total = 0;
    for sample in samples {
        total += tx.execute(
            "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms, remote_addr, uid, local_addr)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                sample.job.as_ref().map(|job| job.job.as_ref()),
                sample.job.as_ref().map(|job| job.attempt),
                sample.proto,
                sample.socket_state,
                unix(sample.observed_unix_ms, "observed_unix_ms")?,
                sample.remote_addr,
                sample.uid,
                sample.local_addr,
            ],
        )?;
    }
    witness_bump(tx, "egress_samples", total)?;
    Ok(total)
}

/// WP8 第四次審查裁決：launch 白名單解析（每個 job attempt 一列）。同 job 重複寫入：內容相同 → 冪等回傳既有；不同 → REFUSED。
pub fn record_egress_resolution(
    connection: &rusqlite::Connection,
    record: &EgressResolutionRecord,
) -> Result<EgressResolutionRecord, StoreError> {
    immediate(connection, |tx| {
        if let Some(existing) = m5_facts::load_egress_resolutions(tx, Some(&record.job))?
            .into_iter()
            .next()
        {
            let same = EgressResolutionRecord {
                recorded_unix: record.recorded_unix,
                recorded_seq: record.recorded_seq,
                ..existing.clone()
            } == *record;
            return if same {
                Ok(existing)
            } else {
                Err(refused("外連白名單解析已存在且內容不同"))
            };
        }
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO egress_resolutions(job_id, attempt, harness, hosts_json, ips_json, unresolved_json,
               recorded_unix, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                record.job.job.as_ref(),
                record.job.attempt,
                tag!(&record.harness)?,
                serde_json::to_string(&record.hosts)?,
                serde_json::to_string(&record.ips)?,
                serde_json::to_string(&record.unresolved)?,
                unix(record.recorded_unix, "recorded_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "egress_resolutions", inserted)?;
        Ok(EgressResolutionRecord {
            recorded_seq: seq_value(seq)?,
            ..record.clone()
        })
    })
}

/// WP8 第四次審查裁決：一批外連判定（同一交易、同一 recorded_seq、witness 合併一次）；回傳寫入列數。
pub fn record_egress_verdicts(
    connection: &rusqlite::Connection,
    records: &[EgressVerdictRecord],
) -> Result<usize, StoreError> {
    if records.is_empty() {
        return Ok(0);
    }
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let mut total = 0;
        // 先驗證當列的參數，再準備第一筆 SQL，保留參數錯誤與 SQLite 錯誤的先後順序。
        let mut insert = None;
        for record in records {
            let verdict = serde_json::to_string(&record.verdict)?;
            let recorded_unix = unix(record.recorded_unix, "recorded_unix")?;
            let statement = match &mut insert {
                Some(statement) => statement,
                first @ None => first.insert(tx.prepare(
                    "INSERT INTO egress_verdicts(session, job_id, attempt, egress_suspect, verdict_json,
                       recorded_unix, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?),
            };
            total += statement.execute(params![
                record.session,
                record.job.as_ref().map(|job| job.job.as_ref()),
                record.job.as_ref().map(|job| job.attempt),
                record.egress_suspect,
                verdict,
                recorded_unix,
                seq,
            ])?;
        }
        witness_bump(tx, "egress_verdicts", total)?;
        Ok(total)
    })
}

/// §9.7：provider 限流事件；id 由 store 指派（"thr-<seq>"）。
pub fn record_provider_throttle(
    connection: &rusqlite::Connection,
    record: &ProviderThrottleRecord,
) -> Result<ProviderThrottleRecord, StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let id = format!("thr-{seq}");
        let inserted = tx.execute(
            "INSERT INTO provider_throttle_events(throttle_id, provider, observed_unix, retry_after_secs, job_id, attempt)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                tag!(&record.provider)?,
                unix(record.observed_unix, "observed_unix")?,
                record.retry_after_secs,
                record.job.as_ref().map(|job| job.job.as_ref()),
                record.job.as_ref().map(|job| job.attempt),
            ],
        )?;
        witness_bump(tx, "provider_throttle_events", inserted)?;
        Ok(ProviderThrottleRecord {
            id,
            ..record.clone()
        })
    })
}

/// 對照組 stdin 回報；保留 harness 值不屬於 HarnessKind。
pub fn record_control_group_report(
    connection: &mut rusqlite::Connection,
    used_basis_points: u32,
    condition: thala_domain::trial::EnvelopeCondition,
    observed_unix: u64,
) -> rusqlite::Result<()> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO envelope_observations(observation_id, harness, profile, model,
               trial_used_basis_points, account_exhausted, condition, observed_unix)
             VALUES (?1, 'control_group', NULL, NULL, ?2, 0, ?3, ?4)",
            params![
                format!("env-{seq}"),
                used_basis_points,
                tag!(&condition)?,
                unix(observed_unix, "observed_unix")?
            ],
        )?;
        witness_bump(tx, "envelope_observations", inserted)
    })
    .map_err(|error| match error {
        StoreError::Sqlite(error) => error,
        other => rusqlite::Error::ToSqlConversionFailure(Box::new(other)),
    })
}

/// §9.6：包絡觀測；回傳 observation_id。
/// 測試用（R105-F6）：寫一列 `now_unix` 的非對照臂用量觀測（claude、0 bp、within），讓凍結期間的
/// launch 授權視為觀測新鮮。不改變高水位（0 bp 不會拉低 MAX）。
#[cfg(any(test, feature = "test-support"))]
pub fn record_fresh_envelope_observation_for_test(
    connection: &rusqlite::Connection,
    now_unix: u64,
) -> Result<(), StoreError> {
    record_envelope_observation(
        connection,
        &EnvelopeUsageView {
            harness: thala_domain::agent::HarnessKind::Claude,
            profile: None,
            model: None,
            trial_used_basis_points: 0,
            account_exhausted: false,
            condition: thala_domain::trial::EnvelopeCondition::Within,
            observed_unix: now_unix,
        },
    )
    .map(|_| ())
}

pub fn record_envelope_observation(
    connection: &rusqlite::Connection,
    view: &EnvelopeUsageView,
) -> Result<String, StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let id = format!("env-{seq}");
        let inserted = tx.execute(
            "INSERT INTO envelope_observations(observation_id, harness, profile, model, trial_used_basis_points,
               account_exhausted, condition, observed_unix) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                tag!(&view.harness)?,
                view.profile,
                view.model,
                view.trial_used_basis_points,
                view.account_exhausted,
                tag!(&view.condition)?,
                unix(view.observed_unix, "observed_unix")?,
            ],
        )?;
        witness_bump(tx, "envelope_observations", inserted)?;
        Ok(id)
    })
}

/// §10.1 第 2 點：`(revision, Digest::of(entries))` 不存在 → 寫入並回 true；revision 已存在且 digest 相同 → 沿用
/// （false）；revision 相同但 digest 不同 → REFUSED。
pub fn record_capability_tier_set(
    connection: &rusqlite::Connection,
    record: &CapabilityTierSetRecord,
    now_unix: u64,
) -> Result<bool, StoreError> {
    if record.revision.trim().is_empty() {
        return Err(refused("tier 表 revision 不可為空"));
    }
    let digest = Digest::of(&record.entries).to_string();
    let body = serde_json::to_string(record)?;
    immediate(connection, |tx| {
        let existing: Option<String> = tx
            .query_row(
                "SELECT body_digest FROM capability_tier_sets WHERE revision = ?1",
                [&record.revision],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(existing) if existing == digest => Ok(false),
            Some(_) => Err(refused("同一 revision 的 tier 表內容不同")),
            None => {
                let seq = allocate_seq(tx)?;
                let inserted = tx.execute(
                    "INSERT INTO capability_tier_sets(revision, body_digest, body_json, loaded_unix, loaded_seq)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![record.revision, digest, body, unix(now_unix, "loaded_unix")?, seq],
                )?;
                witness_bump(tx, "capability_tier_sets", inserted)?;
                Ok(true)
            }
        }
    })
}

/// §10.4 第 3 點：在呼叫端的 harvest 交易內寫一列 `review_quality`（觸發器要求綁同 claim 的 reviewer evidence）。
pub fn record_review_quality_tx(
    tx: &Transaction<'_>,
    record: &ReviewQualityRecord,
) -> Result<Seq, StoreError> {
    let seq = allocate_seq(tx)?;
    let (capture, scores, missing) = match &record.capture {
        QualityCaptureKind::Reported { scores } => {
            ("reported", Some(serde_json::to_string(scores)?), None)
        }
        QualityCaptureKind::Missing { reason } => ("missing", None, Some(tag!(reason)?)),
    };
    let inserted = tx.execute(
        "INSERT INTO review_quality(evidence_id, claim_id, stage_id, reviewer_harness, reviewer_model,
           builder_harness, builder_model, capture, scores_json, missing_reason, prompt_revision, recorded_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            record.evidence.as_ref(),
            record.claim.as_ref(),
            record.stage.as_ref(),
            record.reviewer.harness,
            record.reviewer.model,
            record.builder.as_ref().map(|builder| builder.harness.as_str()),
            record.builder.as_ref().map(|builder| builder.model.as_str()),
            capture,
            scores,
            missing,
            record.prompt_revision,
            seq,
        ],
    )?;
    witness_bump(tx, "review_quality", inserted)?;
    seq_value(seq)
}

/// [`record_review_quality_tx`] 的獨立交易版本。
pub fn record_review_quality(
    connection: &rusqlite::Connection,
    record: &ReviewQualityRecord,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| record_review_quality_tx(tx, record))
}

// ---- mutation audit 保留與彙總（§4.13 同步清單 8）----

/// `thala doctor compact-audit`：在一個 IMMEDIATE 交易內確認無 active 凍結 → 從最小 audit_id 起取最長的
/// 「全部成對相鄰」前綴，終點距目前最大 audit_id 至少 `keep_rows` 列 → 寫 rollup（觸發器再核）→ 刪該範圍。
/// 沒有合格範圍 → Ok(None)。未成對列永不在合格範圍內。
pub fn compact_mutation_audit(
    connection: &rusqlite::Connection,
    keep_rows: u64,
    now_unix: u64,
) -> Result<Option<MutationAuditRollupRecord>, StoreError> {
    immediate(connection, |tx| {
        if m5_facts::load_active_measurement_freeze(tx)?.is_some() {
            return Err(refused("凍結有效期間不壓縮 mutation audit"));
        }
        let (first, max): (Option<i64>, Option<i64>) = tx.query_row(
            "SELECT min(audit_id), max(audit_id) FROM mutation_audit",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let (Some(first), Some(max)) = (first, max) else {
            return Ok(None);
        };
        let bound = max
            .saturating_sub(i64::try_from(keep_rows).unwrap_or(i64::MAX))
            .min(max - 1);
        if bound < first {
            return Ok(None);
        }
        let mut statement = tx.prepare(
            "SELECT audit_id, table_name, row_id, op, kind FROM mutation_audit
             WHERE audit_id BETWEEN ?1 AND ?2 ORDER BY audit_id",
        )?;
        use sha2::{Digest as _, Sha256};
        let mut rows = statement.query_map(params![first, bound], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut end = None;
        let mut expected = first;
        let mut count = 0_usize;
        let mut per_table: BTreeMap<String, u64> = BTreeMap::new();
        // 每列都是整數與字串組成的 tuple，沒有需要排序的物件鍵。
        // 逐對寫入同一個 JSON 陣列的摘要，與 Digest::of(&covered) 逐位元組一致。
        let mut digest = Sha256::new();
        digest.update(b"[");
        while let Some(attested) = rows.next().transpose()? {
            let Some(observed) = rows.next().transpose()? else {
                break;
            };
            let paired = attested.0 == expected
                && observed.0 == expected + 1
                && attested.4 == "attested"
                && observed.4 == "observed"
                && attested.1 == observed.1
                && attested.2 == observed.2
                && attested.3 == observed.3;
            if !paired {
                break;
            }
            if count > 0 {
                digest.update(b",");
            }
            serde_json::to_writer(&mut digest, &attested)?;
            digest.update(b",");
            serde_json::to_writer(&mut digest, &observed)?;
            *per_table.entry(attested.1).or_default() += 2;
            end = Some(observed.0);
            expected += 2;
            count += 2;
        }
        // 未成對後的尾段不封存，仍須回報原查詢的讀取與型別錯誤。
        for row in rows {
            row?;
        }
        drop(statement);
        let Some(last) = end else {
            return Ok(None);
        };
        digest.update(b"]");
        let digest = Digest(digest.finalize().into());
        let seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest,
               recorded_unix, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![first, last, sqlite_count(count)?, serde_json::to_string(&per_table)?,
                digest.to_string(), unix(now_unix, "recorded_unix")?, seq],
        )?;
        witness_bump(tx, "mutation_audit_rollups", inserted)?;
        tx.execute(
            "DELETE FROM mutation_audit WHERE audit_id BETWEEN ?1 AND ?2",
            params![first, last],
        )?;
        Ok(Some(MutationAuditRollupRecord {
            first_audit_id: first,
            last_audit_id: last,
            row_count: u64::try_from(count).unwrap_or(u64::MAX),
            per_table,
            rows_digest: digest,
            recorded_unix: now_unix,
            recorded_seq: seq_value(seq)?,
        }))
    })
}

// ---- 子 claim（§11.2；§4.13 同步清單 9）----

fn spec_from_template(
    template: &str,
    parent: &ClaimId,
    issue: &str,
    name: &ChildName,
) -> Option<Spec> {
    let escaped = |value: &str| {
        let quoted = serde_json::to_string(value).ok()?;
        Some(quoted[1..quoted.len() - 1].to_owned())
    };
    let text = template
        .replace("{parent_claim}", &escaped(parent.as_ref())?)
        .replace("{issue}", &escaped(issue)?)
        .replace("{child_name}", &escaped(name.as_ref())?);
    let spec: Spec = serde_json::from_str(&text).ok()?;
    spec.validate().is_ok().then_some(spec)
}

fn intent_digest(intent: &ChildClaimIntent) -> Result<Digest, StoreError> {
    let mut value = serde_json::to_value(intent)?;
    if let Some(object) = value.as_object_mut() {
        object.remove("intent_digest");
    }
    Ok(Digest::of(&value))
}

fn child_budget_id(child: &ClaimId) -> BudgetId {
    BudgetId::from(format!("{child}:budget"))
}

/// §11.2 第 4 點：Core 的子 claim 建立交易（單一 IMMEDIATE 交易）。依序：父最新授權版本 CAS
/// （`ParentAuthorizationChanged`）→ 同 (parent, name) 已有 spawn 列（同 intent → 冪等回傳；不同 → `SpawnConflict`）
/// → 重新核對授權、數量、預算與 lane → `ParentAllowance` 時寫 `ChildClaimAuthorized`（origin=core）→ 子 spec、
/// 子 claim、子授權 v1、子 budget、父 budget 的 `Hold`（`budget_holds`）、同 lane、spawn 列 → 最後 `claim_clock`。
/// 拒絕時不寫任何列。
pub fn spawn_child_claim(
    connection: &rusqlite::Connection,
    intent: &ChildClaimIntent,
    now_unix: u64,
) -> Result<Result<ChildClaimSpawnRecord, ChildClaimRefusalReason>, StoreError> {
    positive_unix(now_unix, "spawn time")?;
    if child_claim_id(&intent.parent, &intent.name).as_ref() != Some(&intent.child) {
        return Ok(Err(ChildClaimRefusalReason::ChildNameInvalid));
    }
    if intent_digest(intent)? != intent.intent_digest {
        return Err(StoreError::InvalidData(
            "子 claim intent digest 與內容不符".into(),
        ));
    }
    immediate(connection, |tx| {
        let parent = m5_facts::claim_row(tx, &intent.parent)?;
        if parent.closure.is_some() {
            return Err(refused("父 claim 已結案"));
        }
        if parent.parent.is_some() {
            return Ok(Err(ChildClaimRefusalReason::DepthExceeded));
        }
        let Some((actual, parent_authorization)) =
            m5_facts::latest_authorization(tx, &intent.parent)?
        else {
            return Err(StoreError::InvalidData("父 claim 沒有授權".into()));
        };
        if actual != intent.parent_authorization_version {
            return Ok(Err(ChildClaimRefusalReason::ParentAuthorizationChanged {
                expected: intent.parent_authorization_version,
                actual,
            }));
        }
        let spawns = m5_facts::load_child_spawns(tx, &intent.parent)?;
        if let Some(existing) = spawns.iter().find(|spawn| spawn.name == intent.name) {
            return Ok(if existing.intent_digest == intent.intent_digest {
                Ok(existing.clone())
            } else {
                Err(ChildClaimRefusalReason::SpawnConflict)
            });
        }
        let child_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1)
               OR EXISTS(SELECT 1 FROM claims WHERE parent_claim_id = ?2 AND child_name = ?3)",
            params![
                intent.child.as_ref(),
                intent.parent.as_ref(),
                intent.name.as_ref()
            ],
            |row| row.get(0),
        )?;
        if child_exists {
            return Ok(Err(ChildClaimRefusalReason::SpawnConflict));
        }
        if intent.root != parent.root {
            return Ok(Err(ChildClaimRefusalReason::SpawnConflict));
        }
        let Some(allowance) = parent_authorization.child_claim_allowance.as_ref() else {
            return Ok(Err(ChildClaimRefusalReason::AuthorizationNotDerivable));
        };
        if !authorization_within(&intent.authorization, &parent_authorization)
            || intent.authorization.version != 1
        {
            return Ok(Err(ChildClaimRefusalReason::AuthorizationNotDerivable));
        }
        let workflow = crate::facts::load_workflow(tx, &parent.workflow)?;
        let Some(declaration) = workflow
            .children
            .iter()
            .find(|child| child.name == intent.name)
        else {
            return Ok(Err(ChildClaimRefusalReason::UndeclaredChild));
        };
        if declaration.workflow != intent.workflow
            || Digest::of(&declaration.spec_template) != intent.spec_template_digest
        {
            return Ok(Err(ChildClaimRefusalReason::SpawnConflict));
        }
        let authorizing = match intent.source {
            ChildAuthorizationSourceKind::ParentAllowance => {
                if !allowance.allowed_children.contains(&intent.name) {
                    return Ok(Err(ChildClaimRefusalReason::AuthorizationNotDerivable));
                }
                None
            }
            ChildAuthorizationSourceKind::MainAgentDecision => {
                let Some(decision) = intent.authorizing_decision.as_ref() else {
                    return Ok(Err(ChildClaimRefusalReason::AuthorizationNotDerivable));
                };
                let valid: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM decisions WHERE decision_id = ?1 AND claim_id = ?2
                       AND kind = 'child_claim_authorized')",
                    params![decision.as_ref(), intent.parent.as_ref()],
                    |row| row.get(0),
                )?;
                if !valid {
                    return Ok(Err(ChildClaimRefusalReason::AuthorizationNotDerivable));
                }
                Some(decision.clone())
            }
        };
        if spawns.len() >= allowance.max_children as usize {
            return Ok(Err(ChildClaimRefusalReason::CountExceeded));
        }
        if intent.budget_units != allowance.budget_units_per_child {
            return Ok(Err(ChildClaimRefusalReason::AuthorizationNotDerivable));
        }
        let Some(parent_budget) = m5_facts::claim_scope_budget(tx, &intent.parent)? else {
            return Ok(Err(ChildClaimRefusalReason::BudgetInsufficient {
                requested: intent.budget_units,
                remaining: Units(0),
            }));
        };
        let history = crate::facts::load_ledger(tx, &intent.parent)?;
        let remaining = thala_domain::budget::balance(&parent_budget, &history).remaining;
        let allocated = spawns
            .iter()
            .fold(0_u64, |sum, spawn| sum.saturating_add(spawn.budget_units.0));
        let allowance_remaining = allowance.total_budget_units.0.saturating_sub(allocated);
        let hold_seq = allocate_seq(tx)?;
        let hold = LedgerEntry {
            id: LedgerEntryId::from(format!("hold-{}", intent.child)),
            budget: parent_budget.id.clone(),
            reservation: hold_reservation_id(&intent.child),
            kind: LedgerKind::Hold,
            amount: intent.budget_units,
            job: None,
            settlement_key: None,
            seq: seq_value(hold_seq)?,
        };
        if intent.budget_units.0 > allowance_remaining
            || ledger_apply(&parent_budget, &history, &hold).is_err()
        {
            return Ok(Err(ChildClaimRefusalReason::BudgetInsufficient {
                requested: intent.budget_units,
                remaining: Units(remaining.0.min(allowance_remaining)),
            }));
        }
        let lane = m5_facts::load_claim_lane(tx, &intent.parent)?;
        if let Some(lane) = &lane {
            let open = m5_facts::load_measurement_lane(tx, lane)?
                .is_some_and(|record| record.closed_unix.is_none());
            if !open {
                return Ok(Err(ChildClaimRefusalReason::LaneClosed));
            }
        }
        let Some(spec) = spec_from_template(
            &declaration.spec_template,
            &intent.parent,
            parent.issue.as_deref().unwrap_or_default(),
            &intent.name,
        ) else {
            return Ok(Err(ChildClaimRefusalReason::SpecTemplateInvalid));
        };

        // 以下開始寫入；任一語句失敗即整體回滾。
        let decision = match authorizing {
            Some(decision) => decision,
            None => {
                let seq = allocate_seq(tx)?;
                let decision = Decision {
                    id: DecisionId::from(format!("spawn-{}", intent.child)),
                    claim: Some(intent.parent.clone()),
                    kind: DecisionKind::ChildClaimAuthorized {
                        child: intent.child.clone(),
                        name: intent.name.clone(),
                    },
                    seq: seq_value(seq)?,
                };
                insert_decision_with_origin_tx(tx, &decision, Some("core"))?;
                decision.id
            }
        };
        insert_spec_tx(tx, &spec)?;
        let created_seq = allocate_seq(tx)?;
        let inserted = tx.execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, child_name, issue_ref, repo, target_branch,
               spec_id, spec_version, workflow_identity, authorization_version, created_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11)",
            params![
                intent.child.as_ref(),
                parent.root.as_ref(),
                intent.parent.as_ref(),
                intent.name.as_ref(),
                parent.issue,
                parent.repo.as_ref(),
                parent.target_branch.as_ref(),
                spec.id.as_ref(),
                spec.version,
                identity_text(&intent.workflow)?,
                created_seq,
            ],
        )?;
        witness_bump(tx, "claims", inserted)?;
        insert_authorization_version_tx(tx, &intent.child, 1, &intent.authorization)?;
        let child_budget = Budget::new(
            child_budget_id(&intent.child),
            thala_domain::budget::BudgetScope::Claim,
            BudgetOwner::Claim(intent.child.clone()),
            intent.budget_units,
        )
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        insert_budget_tx(tx, &child_budget)?;
        insert_ledger_entry_tx(tx, &hold)?;
        if let Some(lane) = &lane {
            let inserted = tx.execute(
                "INSERT INTO claim_lanes(claim_id, lane_id) VALUES (?1, ?2)",
                params![intent.child.as_ref(), lane],
            )?;
            witness_bump(tx, "claim_lanes", inserted)?;
        }
        let spawn_seq = allocate_seq(tx)?;
        let record = ChildClaimSpawnRecord {
            child: intent.child.clone(),
            parent: intent.parent.clone(),
            name: intent.name.clone(),
            source: intent.source,
            decision,
            child_authorization_digest: intent.authorization.content_digest(),
            parent_authorization_version: intent.parent_authorization_version,
            budget_units: intent.budget_units,
            parent_reservation: hold_reservation_id(&intent.child),
            intent_digest: intent.intent_digest,
            recorded_unix: now_unix,
            recorded_seq: seq_value(spawn_seq)?,
        };
        let inserted = tx.execute(
            "INSERT INTO child_claim_spawns(child_claim_id, parent_claim_id, child_name, source, decision_id,
               child_authorization_digest, parent_authorization_version, budget_units, parent_reservation_id,
               intent_digest, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                record.child.as_ref(),
                record.parent.as_ref(),
                record.name.as_ref(),
                tag!(&record.source)?,
                record.decision.as_ref(),
                record.child_authorization_digest.to_string(),
                record.parent_authorization_version,
                sqlite_units(record.budget_units.0, "budget_units")?,
                record.parent_reservation.as_ref(),
                record.intent_digest.to_string(),
                unix(now_unix, "recorded_unix")?,
                spawn_seq,
            ],
        )?;
        witness_bump(tx, "child_claim_spawns", inserted)?;
        insert_claim_clock_tx(tx, &intent.child, now_unix)?;
        insert_notification_tx(
            tx,
            Some(&intent.child),
            NotificationKind::ClaimSubmitted,
            current_facts_seq(tx)?,
            now_unix,
        )?;
        insert_notification_tx(
            tx,
            Some(&intent.parent),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            now_unix,
        )?;
        Ok(Ok(record))
    })
}

/// §4.3b Core 檢查點：子樹全部結案且子樹 reservation 最後一筆皆為 `Release` 後，單一交易寫 `HoldSettle`
/// （＝子樹 Settle 合計）與 `HoldRelease`（＝held − settle）。尚不可結算 → `Ok(Err(原因))`、不寫列。
pub fn settle_child_hold(
    connection: &rusqlite::Connection,
    child: &ClaimId,
    now_unix: u64,
) -> Result<Result<HoldSettlementOutcome, HoldSettlementRefusalReason>, StoreError> {
    immediate(connection, |tx| {
        let Some(parent) = m5_facts::claim_row(tx, child)?.parent else {
            return Ok(Err(HoldSettlementRefusalReason::HoldMissing));
        };
        let Some(budget) = m5_facts::claim_scope_budget(tx, &parent)? else {
            return Ok(Err(HoldSettlementRefusalReason::HoldMissing));
        };
        let history = crate::facts::load_ledger(tx, &parent)?;
        let subtree = m5_facts::subtree_claims(tx, child)?;
        let (budgets, ledger) = m5_facts::subtree_budgets_and_ledger(tx, &subtree)?;
        let reservation = hold_reservation_id(child);
        let outcome = match hold_settlement_for(&reservation, &history, &subtree, &budgets, &ledger)
        {
            Ok(outcome) => outcome,
            Err(reason) => return Ok(Err(reason)),
        };
        let mut current = history;
        for (kind, amount, key) in [
            (
                LedgerKind::HoldSettle,
                outcome.settle,
                Some(hold_settlement_key(child)),
            ),
            (
                LedgerKind::HoldRelease,
                outcome.release,
                None::<SettlementKey>,
            ),
        ] {
            let seq = allocate_seq(tx)?;
            let entry = LedgerEntry {
                id: LedgerEntryId::from(format!("{}-{child}", tag!(&kind)?)),
                budget: budget.id.clone(),
                reservation: reservation.clone(),
                kind,
                amount,
                job: None,
                settlement_key: key,
                seq: seq_value(seq)?,
            };
            ledger_apply(&budget, &current, &entry).map_err(|error| {
                StoreError::InvalidData(format!("hold 結算違反 ledger 規則：{error}"))
            })?;
            insert_ledger_entry_tx(tx, &entry)?;
            current.push(entry);
        }
        insert_notification_tx(
            tx,
            Some(&parent),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            now_unix,
        )?;
        Ok(Ok(outcome))
    })
}

/// §11.2 第 5a 點：父授權寫入新版本的同一交易，對每個未結案、有 spawn 列的子 claim 寫收窄後的新版本
/// （`rederive_child_authorization`，永不放寬）；內容未變者不寫。
pub(super) fn narrow_open_children_tx(
    tx: &Transaction<'_>,
    parent: &ClaimId,
    parent_authorization: &Authorization,
) -> Result<(), StoreError> {
    if !super::state_witness_exists(tx)? {
        return Ok(());
    }
    let mut statement = tx.prepare(
        "SELECT s.child_claim_id FROM child_claim_spawns s JOIN claims c ON c.claim_id = s.child_claim_id
         WHERE s.parent_claim_id = ?1 AND c.closure_kind IS NULL ORDER BY s.child_claim_id",
    )?;
    let children = statement
        .query_map([parent.as_ref()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    for child in children.into_iter().map(ClaimId::from) {
        let Some((version, current)) = m5_facts::latest_authorization(tx, &child)? else {
            continue;
        };
        let narrowed =
            thala_domain::child_claim::rederive_child_authorization(parent_authorization, &current);
        let unchanged = Authorization {
            version: narrowed.version,
            ..current.clone()
        } == narrowed;
        if unchanged {
            continue;
        }
        insert_authorization_version_tx(tx, &child, version.saturating_add(1), &narrowed)?;
    }
    Ok(())
}

/// §11.2 第 5a 點、I-CH7（D7）：有 spawn 列的子 claim，任何新授權版本都必須
/// `authorization_within(新, rederive_child_authorization(父最新, 子最新))`，否則拒絕、不寫入。
/// spawn 交易的子授權 v1 寫在 spawn 列之前，天然略過；父授權收緊的收窄版本即 rederive 結果，必通過。
pub(super) fn require_spawned_child_authorization_within_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    if !super::state_witness_exists(tx)? {
        return Ok(());
    }
    let parent: Option<String> = tx
        .query_row(
            "SELECT parent_claim_id FROM child_claim_spawns WHERE child_claim_id = ?1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(parent) = parent.map(ClaimId::from) else {
        return Ok(());
    };
    let (Some((_, parent_latest)), Some((_, child_latest))) = (
        m5_facts::latest_authorization(tx, &parent)?,
        m5_facts::latest_authorization(tx, claim)?,
    ) else {
        return Err(refused(format!(
            "子 claim {claim} 的授權無法核對：父或子沒有授權"
        )));
    };
    let bound =
        thala_domain::child_claim::rederive_child_authorization(&parent_latest, &child_latest);
    if authorization_within(authorization, &bound) {
        Ok(())
    } else {
        Err(refused(format!(
            "子 claim {claim} 的授權不得比父授權重推結果寬（§11.2 第 5a 點）"
        )))
    }
}

/// §11.2 第 2 點（m5-owner-26）：`ApproveChildClaim` 的 approve 答覆交易同時補父授權 allowance，寫父授權新版本
/// 與 `AuthorizationChanged{version}`（origin 同答覆）。cap 取父授權綁定凍結的 `child_allowance_cap`，無凍結時取
/// 呼叫端提供的設定值；cap 為 None → 不補。
pub(super) fn supplement_child_allowance_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    name: &ChildName,
    origin: &str,
    request_id: &str,
    config_cap: Option<&ChildClaimAllowanceRecord>,
) -> Result<(), StoreError> {
    let Some((version, current)) = m5_facts::latest_authorization(tx, claim)? else {
        return Ok(());
    };
    let freeze_cap = match current.measurement_freeze {
        Some(digest) => m5_facts::load_measurement_freezes(tx)?
            .into_iter()
            .find(|(freeze, ..)| freeze.freeze_digest == digest)
            .map(|(freeze, ..)| freeze.child_allowance_cap),
        None => None,
    };
    let cap = match freeze_cap {
        Some(cap) => cap,
        None => config_cap.cloned(),
    };
    let Some(allowance) = thala_domain::child_claim::approve_allowance_for(
        name,
        current.child_claim_allowance.as_ref(),
        cap.as_ref(),
    ) else {
        return Ok(());
    };
    let next_version = version.saturating_add(1);
    let next = Authorization {
        version: next_version,
        child_claim_allowance: Some(allowance),
        ..current
    };
    insert_authorization_version_tx(tx, claim, next_version, &next)?;
    let seq = allocate_seq(tx)?;
    let decision = Decision {
        id: DecisionId::from(format!("answer-{request_id}-authorization")),
        claim: Some(claim.clone()),
        kind: DecisionKind::AuthorizationChanged {
            version: next_version,
        },
        seq: seq_value(seq)?,
    };
    insert_decision_with_origin_tx(tx, &decision, Some(origin))
}

/// §11.2 第 6 點：父 claim reject 結案交易對每個未結案、有 spawn 列的子 claim 先寫 Core 的
/// `Reject{reason: "parent_closed:<parent>"}`（含 decision_clock），再以該 decision id 為 `decided_by` 結案
/// （既有結案路徑寫 running job 的 `job_cancel_requests`）。不動任何 hold。
pub(super) fn cascade_parent_reject_tx(
    tx: &Transaction<'_>,
    parent: &ClaimId,
    closure_unix: i64,
    retain_until: i64,
) -> Result<(), StoreError> {
    if !super::state_witness_exists(tx)? {
        return Ok(());
    }
    for child in open_spawned_children_tx(tx, parent)? {
        reject_for_parent_closed_tx(tx, parent, &child, closure_unix, retain_until)?;
    }
    Ok(())
}

/// §11.2 第 6 點（r7c，m5-owner-64 的 (c′)）：父 claim done 結案交易的分區級聯。對每個未結案、有 spawn 列的子
/// claim，以同一交易載入父與子 facts：`child_output_ready` 回 Some(c) 且 `child_output_integrated(父, 父 ship 的
/// source, c)` 為真（已整合）→ 以父的 ship／merge 紀錄寫 `Closure::Done`，closing 操作取子 claim 在 c 上成功者；
/// 其他未結案者 → 與父 reject 級聯相同的單元（Core `Reject{parent_closed:<parent>}`）；已結案者不動。merge 已入
/// target、不可逆，分區結果永不回滾父 Done；只有 store 的真錯誤讓整個交易回滾。不動任何 hold。
pub(super) fn cascade_parent_done_tx(
    tx: &Transaction<'_>,
    parent: &ClaimId,
    done: &DoneRecord,
    closure_unix: i64,
    retain_until: i64,
) -> Result<(), StoreError> {
    if !super::state_witness_exists(tx)? {
        return Ok(());
    }
    let children = open_spawned_children_tx(tx, parent)?;
    if children.is_empty() {
        return Ok(());
    }
    let parent_facts = crate::facts::load_claim_facts_without_child_outputs(tx, parent)?;
    // 以 ship 的 source 為起點、不用 current source：Archive 是 merge 後的 closing 操作。DoneRecord 指不到
    // 父的 ship candidate 時沒有可判定的整合，所有子 claim 走 reject 分區（仍不回滾父）。
    let ship_source = parent_facts
        .ship_candidates
        .iter()
        .find(|ship| ship.id == done.ship_candidate)
        .map(|ship| ship.source.clone());
    for child in children {
        let child_facts = crate::facts::load_claim_facts_without_child_outputs(tx, &child)?;
        let integrated = child_output_ready(&child_facts).filter(|output| {
            ship_source
                .as_ref()
                .is_some_and(|source| child_output_integrated(&parent_facts, source, output))
        });
        match integrated {
            Some(output) => {
                let closure = Closure::Done(DoneRecord {
                    closing_operations: closing_operations_on(&child_facts, &output),
                    ..done.clone()
                });
                close_claim_tx(tx, &child, &closure, closure_unix, retain_until)?;
            }
            None => reject_for_parent_closed_tx(tx, parent, &child, closure_unix, retain_until)?,
        }
    }
    Ok(())
}

fn open_spawned_children_tx(
    tx: &Transaction<'_>,
    parent: &ClaimId,
) -> Result<Vec<ClaimId>, StoreError> {
    let mut statement = tx.prepare(
        "SELECT s.child_claim_id FROM child_claim_spawns s JOIN claims c ON c.claim_id = s.child_claim_id
         WHERE s.parent_claim_id = ?1 AND c.closure_kind IS NULL ORDER BY s.child_claim_id",
    )?;
    let children = statement
        .query_map([parent.as_ref()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(children.into_iter().map(ClaimId::from).collect())
}

/// 父結案級聯的 reject 單元（§11.2 第 6 點）：先寫 Core 的 `Reject{reason: "parent_closed:<parent>"}`
/// decision（含 decision_clock），再以該 decision id 為 `decided_by` 結案。
fn reject_for_parent_closed_tx(
    tx: &Transaction<'_>,
    parent: &ClaimId,
    child: &ClaimId,
    closure_unix: i64,
    retain_until: i64,
) -> Result<(), StoreError> {
    let reason = NonEmptyString::new(&format!("parent_closed:{parent}"))
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    let seq = allocate_seq(tx)?;
    let decision = Decision {
        id: DecisionId::from(format!("cascade-{child}-{seq}")),
        claim: Some(child.clone()),
        kind: DecisionKind::Reject {
            reason: reason.clone(),
        },
        seq: seq_value(seq)?,
    };
    insert_decision_with_origin_tx(tx, &decision, Some("core"))?;
    close_claim_tx(
        tx,
        child,
        &Closure::Reject {
            reason,
            decided_by: decision.id,
        },
        closure_unix,
        retain_until,
    )
}

/// 子 claim 在就緒 candidate 上成功的 closing 操作，與 domain merge 對帳推出 `Close` 時同一規則（plan 要求的
/// 種類、成功、屬本 claim；`CreateCandidateRef` 須綁該 candidate；依 requested_seq、id 排序）。
fn closing_operations_on(facts: &ClaimFacts, output: &CandidateId) -> Vec<OperationId> {
    let Some(plan) = facts.plan.as_ref() else {
        return Vec::new();
    };
    let mut operations = facts
        .git_operations
        .iter()
        .filter(|operation| {
            plan.required_closing_operations.contains(&operation.kind)
                && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
                && operation.claim == facts.claim.id
                && (operation.kind != GitOperationKind::CreateCandidateRef
                    || operation.candidate.as_ref() == Some(output))
        })
        .collect::<Vec<_>>();
    operations.sort_by(|left, right| {
        (left.requested_seq, &left.id).cmp(&(right.requested_seq, &right.id))
    });
    operations
        .into_iter()
        .map(|operation| operation.id.clone())
        .collect()
}

// ---- forge issue 讀回（§11.1 第 5 點 (e)；r6 N2）----

/// §11.1 第 5 點 (e)：issue key 的 forge 回應入口（單一 IMMEDIATE 交易）。① 查 pending 請求 ② 確認 follow-up 登記
/// ③ 以 `follow_up_fetch_kind` 決定 (fetch, http_status) 寫一列 `follow_up_issue_checks` ④ 既有
/// `record_forge_api_response_tx` 更新視窗 ⑤ served 規則（fetched／moved／not_found／Malformed → served；
/// Transport／Forbidden／TooManyRequests → 仍 pending，但寫一列 `forge_unavailable`）。不寫 snapshots、forge_etags。
#[allow(clippy::too_many_arguments)]
pub fn record_forge_issue_response(
    connection: &rusqlite::Connection,
    key: &thala_domain::forge::ForgeObjectKey,
    requested_seq: Seq,
    request_window_start_unix: u64,
    completed_unix: u64,
    limit_requests: u32,
    window_secs: u64,
    response: &thala_domain::forge::ForgeResponseKind,
    etag: Option<&str>,
    issue: Option<&ForgeIssueRecord>,
) -> Result<(), StoreError> {
    use thala_domain::forge::ForgeResponseKind;
    if window_secs == 0 {
        return Err(StoreError::InvalidData("forge API window 不可為 0".into()));
    }
    let Some((repo, number)) = key
        .0
        .strip_prefix("issue:")
        .and_then(|rest| rest.rsplit_once('#'))
        .filter(|(repo, number)| {
            !repo.is_empty()
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    else {
        return Err(StoreError::InvalidData(format!(
            "不是 issue key：{}",
            key.0
        )));
    };
    let issue_number: u64 = number
        .parse()
        .map_err(|_| StoreError::InvalidData("issue 號碼超出範圍".into()))?;
    immediate(connection, |tx| {
        let request: Option<String> = tx
            .query_row(
                "SELECT request_id FROM forge_refresh_requests
                 WHERE object_key = ?1 AND requested_seq = ?2 AND served_seq IS NULL",
                params![key.0, sqlite_seq(requested_seq)?],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(request) = &request {
            if m5_facts::follow_up_registered(tx, repo, number)? {
                let (fetch, status) = follow_up_fetch_kind(repo, issue_number, response, issue);
                let detail = issue.filter(|_| {
                    matches!(fetch, FollowUpFetchKind::Fetched | FollowUpFetchKind::Moved)
                });
                let seq = allocate_seq(tx)?;
                let inserted = tx.execute(
                    "INSERT INTO follow_up_issue_checks(check_id, repo, issue, request_id, fetch, http_status,
                       is_pull_request, created_unix, author_login, state, markers_json, body_digest, etag,
                       checked_unix, recorded_seq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                    params![
                        format!("fic-{seq}"),
                        repo,
                        number,
                        request,
                        tag!(&fetch)?,
                        status,
                        detail.and_then(|record| record.is_pull_request),
                        detail
                            .and_then(|record| record.created_unix)
                            .map(|value| unix(value, "created_unix"))
                            .transpose()?,
                        detail.and_then(|record| record.author_login.clone()),
                        detail.and_then(|record| record.state.clone()),
                        serde_json::to_string(
                            &detail.map(|record| record.markers.clone()).unwrap_or_default()
                        )?,
                        detail.and_then(|record| record.body_digest).map(|digest| digest.to_string()),
                        etag,
                        unix(completed_unix, "checked_unix")?,
                        seq,
                    ],
                )?;
                witness_bump(tx, "follow_up_issue_checks", inserted)?;
            }
        }
        record_forge_api_response_tx(
            tx,
            request_window_start_unix,
            completed_unix,
            limit_requests,
            window_secs,
            response,
        )?;
        let served = !matches!(
            response,
            ForgeResponseKind::Transport
                | ForgeResponseKind::Forbidden { .. }
                | ForgeResponseKind::TooManyRequests { .. }
        );
        if request.is_some() && served {
            tx.execute(
                "UPDATE forge_refresh_requests SET served_seq = ?1, outcome = ?2
                 WHERE object_key = ?3 AND requested_seq = ?4 AND served_seq IS NULL",
                params![
                    sqlite_seq(requested_seq)?,
                    forge_response_name(response),
                    key.0,
                    sqlite_seq(requested_seq)?,
                ],
            )?;
        }
        Ok(())
    })
}
