//! M5 store 讀取（WP3；規格 §4.7、§4.13 同步清單 7、§5、§6.6、§8.3～§8.5、§10.4）。
//!
//! 新表的 facts 載入與唯讀稽核查詢；所有查詢不寫回任何表。shadow／judgment provider 的查詢放在
//! `facts.rs` 本體（§10.3 第 6 點的表名 lint 只允許 `thala-store/src/{write,facts}.rs`）。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::budget::{
    hold_settlement_for, Budget, BudgetOwner, BudgetScope, LedgerEntry, SettlementKey, Units,
    HOLD_RESERVATION_PREFIX,
};
use thala_domain::capability::CapabilityTierSetRecord;
use thala_domain::child_claim::ChildClaimSpawnRecord;
use thala_domain::claim::Claim;
use thala_domain::closure::Closure;
use thala_domain::digest::Digest;
use thala_domain::evidence::{ModelEvidenceView, QualityCaptureKind, ReviewQualityRecord};
use thala_domain::facts::IsolationIncidentRecord;
use thala_domain::ids::{
    BudgetId, CandidateId, ChildName, ClaimId, DecisionId, EvidenceId, JobId, LedgerEntryId,
    NonEmptyString, ReservationId, Seq, ShipCandidateId, StageId,
};
use thala_domain::intervention::{
    counted_intervention_kinds, FollowUpFetchKind, FollowUpIssueCheckRecord,
    InterventionFollowUpRecord, InterventionRecord, InterventionRetractionRecord,
    JobCheckpointKind, MutationAuditRetractionRecord, MutationAuditRollupRecord, OpsChainReceipt,
    StateWitnessRecord, WitnessVerdict, WorktreeDigestRecord,
};
use thala_domain::job::JobRef;
use thala_domain::measurement::{
    cohort_item_key, cohort_membership, wall_time_secs, ApprovalWaitRecord, ClaimClockView,
    CohortIssueEventRecord, CohortItemKey, CohortItemView, CohortMembershipView, CohortOutcomeKind,
    MeasurementFreezeRecord, MeasurementLaneRecord, ParallelWindowView, PriceTableRecord,
    QueueTelemetryView, ReservationAuditView,
};
use thala_domain::trial::{
    EgressResolutionRecord, EgressSampleRecord, EgressVerdictRecord, EnvelopeUsageView,
    IsolationProbeRecord, IsolationVerdict, ProviderThrottleRecord, SuspensionCauseKind,
};

use crate::connection::StoreError;

/// 單一授權：版本號與內容（`latest_authorization` 的回傳形狀，§4.13 同步清單 7）。
type AuthorizedVersion = (u32, thala_domain::authorization::Authorization);

/// lane 列形狀：`lane_row` 解構、`lane_from_row` 消费的欄位元組（§4.13 同步清單 7）。
type LaneFields = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    (i64, i64),
    Option<i64>,
);

/// 單一場 suspend 區段：`(span_id, cause, started_unix, ended_unix)`（§4.5）。
type SuspensionSpan = (String, SuspensionCauseKind, u64, Option<u64>);

/// 試跑自身用量：(harness, api profile) → 凍結後開始之 job 的 `UsageRecord`（`trial_job_usage_since_freeze` 的回傳形狀）。
type TrialUsageByHarness =
    BTreeMap<(String, Option<String>), Vec<thala_domain::budget::UsageRecord>>;

/// 單一 repo 內每張根 claim 的 job 區段集合（`load_parallel_windows` 的中間形狀）。
type RepoClaimJobs = BTreeMap<ClaimId, Vec<(u64, u64, JobRef)>>;

/// enum 的 snake_case 標籤（`serde_json::Value::String`）。
macro_rules! tag {
    ($value:expr $(,)?) => {
        match serde_json::to_value($value)? {
            serde_json::Value::String(name) => Ok::<String, crate::connection::StoreError>(name),
            _ => Err(crate::connection::StoreError::InvalidData(
                "無法取得 enum 標籤".into(),
            )),
        }
    };
}
pub(crate) use tag;

/// 由 snake_case 標籤（或 digest 十六進位字串）還原。
fn untag<T: serde::de::DeserializeOwned>(tag: String) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(tag)).map_err(StoreError::from)
}

pub(crate) fn unsigned(value: i64, label: &str) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::InvalidData(format!("{label} 為負值：{value}")))
}

fn seq_of(value: i64) -> Result<Seq, StoreError> {
    unsigned(value, "序號").map(Seq)
}

fn non_empty(value: &str) -> Result<NonEmptyString, StoreError> {
    NonEmptyString::new(value).map_err(|error| StoreError::InvalidData(error.to_string()))
}

/// 讀 claim 列（write 端的 M5 交易共用）。
pub(crate) fn claim_row(connection: &Connection, claim: &ClaimId) -> Result<Claim, StoreError> {
    super::load_claim_row(connection, claim)
}

/// claim 最新授權（版本號、內容）。
pub(crate) fn latest_authorization(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<AuthorizedVersion>, StoreError> {
    let row: Option<(u32, String)> = connection
        .prepare_cached(
            "SELECT version, content_json FROM authorization WHERE claim_id = ?1
             ORDER BY version DESC LIMIT 1",
        )?
        .query_row([claim.as_ref()], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    row.map(|(version, source)| Ok((version, serde_json::from_str(&source)?)))
        .transpose()
}

// ---- 凍結、lane、issue 事件 ----

/// 單一行凍結列：`(內容, installed_unix, installed_seq, superseded_reason)`（§4.5）。
type MeasurementFreezeRow = (MeasurementFreezeRecord, u64, Seq, Option<String>);

/// 全部凍結列：(內容, installed_unix, installed_seq, superseded_reason)；superseded_reason 為 None＝active。
pub fn load_measurement_freezes(
    connection: &Connection,
) -> Result<Vec<MeasurementFreezeRow>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT content_json, installed_unix, installed_seq, superseded_reason
         FROM measurement_freezes ORDER BY installed_seq, freeze_digest",
    )?;
    let mut rows = statement.query([])?;
    let mut freezes = Vec::new();
    while let Some(row) = rows.next()? {
        let content = super::text_column(row, 0)?;
        let installed = row.get(1)?;
        let installed_seq = row.get(2)?;
        let reason = row.get(3)?;
        freezes.push((
            serde_json::from_slice(content.as_bytes())?,
            unsigned(installed, "installed_unix")?,
            seq_of(installed_seq)?,
            reason,
        ));
    }
    Ok(freezes)
}

/// 作廢凍結的 digest、作廢序號與原因；保留實際作廢順序，不以 unix 時刻推估。
pub fn load_measurement_freeze_supersessions(
    connection: &Connection,
) -> Result<Vec<(Digest, Seq, String)>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT freeze_digest, superseded_seq, superseded_reason
         FROM measurement_freezes WHERE active = 0 ORDER BY superseded_seq, freeze_digest",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (digest, seq, reason) = row?;
        Ok((untag(digest)?, seq_of(seq)?, reason))
    })
    .collect()
}

/// 根 claim 的提交序號；build 區間以 claims.created_seq 分組，子 claim 不另算 item。
pub fn load_root_claim_submission_seqs(
    connection: &Connection,
) -> Result<BTreeMap<ClaimId, Seq>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT claim_id, created_seq FROM claims WHERE parent_claim_id IS NULL ORDER BY claim_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    rows.map(|row| {
        let (claim, seq) = row?;
        Ok((ClaimId::from(claim), seq_of(seq)?))
    })
    .collect()
}

/// active 凍結與其安裝時刻；無 active 凍結 → None。
pub fn load_active_measurement_freeze(
    connection: &Connection,
) -> Result<Option<(MeasurementFreezeRecord, u64)>, StoreError> {
    let mut statement = connection
        .prepare("SELECT content_json, installed_unix FROM measurement_freezes WHERE active = 1")?;
    let mut rows = statement.query([])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let content = super::text_column(row, 0)?;
    let installed = row.get(1)?;
    Ok(Some((
        serde_json::from_slice(content.as_bytes())?,
        unsigned(installed, "installed_unix")?,
    )))
}

/// R105-F6：本次 active 凍結最近寫入的一列非對照臂用量觀測的時間。以安裝序號界定本次凍結（觀測 id
/// 的序號大於 `installed_seq`，與 resume 的高水位判定同一寫法）；依寫入順序取最後一列（rowid：表不可改寫、
/// 不可刪除，rowid 隨寫入遞增；從表尾往回找到第一列即停，不做全表排序），而非最大時間，牆鐘回跳後新寫的列才是準的。沒有 active 凍結或尚無觀測 → None。觀測寫列節流、resume 與 launch 新鮮度共用。
pub fn latest_envelope_observation_unix(
    connection: &Connection,
) -> Result<Option<u64>, StoreError> {
    let observed: Option<i64> = connection
        .query_row(
            "SELECT observed_unix FROM envelope_observations
             WHERE harness <> 'control_group'
               AND CAST(substr(observation_id, 5) AS INTEGER) >
                 (SELECT installed_seq FROM measurement_freezes WHERE active = 1)
             ORDER BY rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    observed
        .map(|unix| unsigned(unix, "observed_unix"))
        .transpose()
}

/// R105-F6：凍結期間 launch 授權的觀測新鮮度。沒有 active 凍結 → true；有凍結時以本次凍結最近一列觀測
/// （尚無則用安裝時間）判定 [`thala_domain::trial::envelope_observation_stale`]。
pub fn envelope_observation_fresh(
    connection: &Connection,
    now_unix: u64,
) -> Result<bool, StoreError> {
    let installed: Option<i64> = connection
        .query_row(
            "SELECT installed_unix FROM measurement_freezes WHERE active = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(installed) = installed else {
        return Ok(true);
    };
    let last = match latest_envelope_observation_unix(connection)? {
        Some(observed) => observed,
        None => unsigned(installed, "installed_unix")?,
    };
    Ok(!thala_domain::trial::envelope_observation_stale(
        last, now_unix,
    ))
}

/// launch 授權的單一判定（R105-F6）：dispatch gate 允許 launch，且凍結期間包絡觀測新鮮。
/// launcher 每輪入口（N-17）與 store 的兩個 launch 授權交易共用。
pub fn launch_permitted(connection: &Connection, now_unix: u64) -> Result<bool, StoreError> {
    if let Some((freeze, _)) = load_active_measurement_freeze(connection)? {
        // R105-F11：舊格式生效凍結沒有量測名單，launch 一律不准（fail-closed），但不回錯，
        // 讓 launcher 與 daemon 迴圈照常運作。
        if thala_domain::measurement::is_legacy_freeze_without_input(&freeze) {
            return Ok(false);
        }
        thala_domain::measurement::measurement_input(&freeze).map_err(StoreError::InvalidData)?;
    }
    Ok(
        thala_domain::release::launch_allowed(&crate::facts::load_open_dispatch_gates(connection)?)
            && envelope_observation_fresh(connection, now_unix)?,
    )
}

fn lane_from_row(fields: LaneFields) -> Result<MeasurementLaneRecord, StoreError> {
    let (lane_id, freeze, kind, reason, scenario, signoff, opened, closed) = fields;
    Ok(MeasurementLaneRecord {
        lane_id,
        freeze: untag(freeze)?,
        kind: untag(kind)?,
        reason: non_empty(&reason)?,
        scenario: scenario.map(untag).transpose()?,
        signoff,
        opened_unix: unsigned(opened.0, "opened_unix")?,
        opened_seq: seq_of(opened.1)?,
        closed_unix: closed
            .map(|value| unsigned(value, "closed_unix"))
            .transpose()?,
    })
}

const LANE_COLUMNS: &str =
    "lane_id, freeze_digest, kind, reason, scenario, signoff, opened_unix, opened_seq, closed_unix";

fn lane_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LaneFields> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        (row.get(6)?, row.get(7)?),
        row.get(8)?,
    ))
}

/// 單一 lane。
pub fn load_measurement_lane(
    connection: &Connection,
    lane_id: &str,
) -> Result<Option<MeasurementLaneRecord>, StoreError> {
    let row = connection
        .prepare_cached(&format!(
            "SELECT {LANE_COLUMNS} FROM measurement_lanes WHERE lane_id = ?1"
        ))?
        .query_row([lane_id], lane_row)
        .optional()?;
    row.map(|(a, b, c, d, e, f, g, h)| lane_from_row((a, b, c, d, e, f, g, h)))
        .transpose()
}

/// 全部 lane 與其下根 claim 數（`lane_caps` 只計根 claim，§5.4 第 7 點）。
pub fn load_measurement_lanes(
    connection: &Connection,
) -> Result<Vec<(MeasurementLaneRecord, u32)>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {LANE_COLUMNS} FROM measurement_lanes ORDER BY opened_seq, lane_id"
    ))?;
    let rows = statement
        .query_map([], lane_row)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    rows.into_iter()
        .map(|(a, b, c, d, e, f, g, h)| {
            let usage = lane_root_claims(connection, &a)?;
            Ok((lane_from_row((a, b, c, d, e, f, g, h))?, usage))
        })
        .collect()
}

/// lane 內根 claim 數。
pub fn lane_root_claims(connection: &Connection, lane_id: &str) -> Result<u32, StoreError> {
    let count: i64 = connection.query_row(
        "SELECT count(*) FROM claim_lanes l JOIN claims c ON c.claim_id = l.claim_id
         WHERE l.lane_id = ?1 AND c.parent_claim_id IS NULL",
        [lane_id],
        |row| row.get(0),
    )?;
    u32::try_from(count).map_err(|_| StoreError::InvalidData("lane claim 數溢位".into()))
}

/// claim 的 lane（無 lane → None）。
pub fn load_claim_lane(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<String>, StoreError> {
    Ok(connection
        .prepare_cached("SELECT lane_id FROM claim_lanes WHERE claim_id = ?1")?
        .query_row([claim.as_ref()], |row| row.get(0))
        .optional()?)
}

/// claim 的 spec 輸入（A→B）。
pub fn load_claim_spec_inputs(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<ClaimId>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT input_claim_id FROM claim_spec_inputs WHERE claim_id = ?1 ORDER BY input_claim_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(ClaimId::from(row?))).collect()
}

/// 全部 cohort issue 事件（依 recorded_seq）。
pub fn load_cohort_issue_events(
    connection: &Connection,
) -> Result<Vec<CohortIssueEventRecord>, StoreError> {
    let mut events = Vec::new();
    visit_cohort_issue_events(connection, &mut |event| events.push(event))?;
    Ok(events)
}

pub(crate) fn visit_cohort_issue_events(
    connection: &Connection,
    visit: &mut dyn FnMut(CohortIssueEventRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT freeze_digest, repo, issue, kind, reason, skip_reason, evidence, signoff,
                recorded_unix, recorded_seq
         FROM cohort_issue_events ORDER BY recorded_seq, event_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
            (row.get::<_, i64>(8)?, row.get::<_, i64>(9)?),
        ))
    })?;
    for row in rows {
        let (freeze, repo, issue, kind, reason, skip, evidence, signoff, (unix, seq)) = row?;
        visit(CohortIssueEventRecord {
            freeze: untag(freeze)?,
            issue: CohortItemKey { repo, issue },
            kind: untag(kind)?,
            reason: non_empty(&reason)?,
            skip_reason: skip.map(untag).transpose()?,
            evidence,
            signoff,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        });
    }
    Ok(())
}

// ---- 時鐘 ----

/// claim_clock.submitted_unix。
pub fn load_claim_clock(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<u64>, StoreError> {
    connection
        .prepare_cached("SELECT submitted_unix FROM claim_clock WHERE claim_id = ?1")?
        .query_row([claim.as_ref()], |row| row.get::<_, i64>(0))
        .optional()?
        .map(|value| unsigned(value, "submitted_unix"))
        .transpose()
}

/// claim 的最終核准等待紀錄。
pub fn load_approval_waits(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<ApprovalWaitRecord>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT ship_candidate_id, opened_unix, opened_seq FROM approval_waits
         WHERE claim_id = ?1 ORDER BY opened_seq, ship_candidate_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (ship, opened, opened_seq) = row?;
        Ok(ApprovalWaitRecord {
            claim: claim.clone(),
            ship_candidate: ShipCandidateId::from(ship),
            opened_unix: unsigned(opened, "opened_unix")?,
            opened_seq: seq_of(opened_seq)?,
        })
    })
    .collect()
}

/// 每筆等待的 (opened_unix, 結束時刻)：結束＝之後第一筆 final_approval／derived_approval／reject decision 的
/// decision_clock.decided_unix（§5.6 第 3 點）；尚無或缺 decision_clock → None。
fn approval_wait_spans(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<(u64, Option<u64>)>, StoreError> {
    let mut spans = Vec::new();
    for wait in load_approval_waits(connection, claim)? {
        let end: Option<i64> = connection
            .prepare_cached(
                "SELECT k.decided_unix FROM decisions d LEFT JOIN decision_clock k USING(decision_id)
                 WHERE d.claim_id = ?1 AND d.created_seq > ?2
                   AND d.kind IN ('final_approval','derived_approval','reject')
                 ORDER BY d.created_seq LIMIT 1",
            )?
            .query_row(
                params![
                    claim.as_ref(),
                    i64::try_from(wait.opened_seq.0).unwrap_or(i64::MAX)
                ],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        spans.push((
            wait.opened_unix,
            end.map(|value| unsigned(value, "decided_unix"))
                .transpose()?,
        ));
    }
    Ok(spans)
}

/// 暫停時段：(span_id, cause, started_unix, ended_unix)。
pub fn load_suspension_spans(
    connection: &Connection,
    freeze: &Digest,
) -> Result<Vec<SuspensionSpan>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT span_id, cause, started_unix, ended_unix FROM suspension_spans
         WHERE freeze_digest = ?1 ORDER BY started_unix, span_id",
    )?;
    let rows = statement.query_map([freeze.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, cause, started, ended) = row?;
        Ok((
            id,
            untag(cause)?,
            unsigned(started, "started_unix")?,
            ended
                .map(|value| unsigned(value, "ended_unix"))
                .transpose()?,
        ))
    })
    .collect()
}

/// §4.5 `ClaimClockView`：raw／adjusted 皆經 `wall_time_secs`。
pub fn load_claim_clock_view(
    connection: &Connection,
    claim: &ClaimId,
    freeze: &MeasurementFreezeRecord,
    now_unix: u64,
) -> Result<ClaimClockView, StoreError> {
    let submitted = load_claim_clock(connection, claim)?;
    let closure: Option<i64> = connection
        .prepare_cached("SELECT closure_unix FROM claims WHERE claim_id = ?1")?
        .query_row([claim.as_ref()], |row| row.get(0))
        .optional()?
        .flatten();
    let closure = closure
        .map(|value| unsigned(value, "closure_unix"))
        .transpose()?;
    let waits = approval_wait_spans(connection, claim)?;
    let suspensions = load_suspension_spans(connection, &freeze.freeze_digest)?
        .into_iter()
        .map(|(_, cause, start, end)| (cause, start, end))
        .collect::<Vec<_>>();
    let (raw, adjusted) =
        wall_time_secs(submitted, closure, now_unix, &waits, &suspensions, freeze);
    let end = submitted.map(|submitted| closure.unwrap_or(now_unix).max(submitted));
    let clipped = |start: u64, stop: Option<u64>| match (submitted, end) {
        (Some(submitted), Some(end)) => stop
            .unwrap_or(end)
            .min(end)
            .saturating_sub(start.max(submitted)),
        _ => 0,
    };
    let approval_wait_secs = match freeze.wall_clock_policy {
        thala_domain::measurement::WallClockPolicyKind::ExcludeFinalApprovalWait => waits
            .iter()
            .map(|(opened, closed)| clipped(*opened, *closed).min(freeze.approval_wait_cap_secs))
            .fold(0_u64, u64::saturating_add),
        thala_domain::measurement::WallClockPolicyKind::Raw => 0,
    };
    let suspended_secs = suspensions
        .iter()
        .filter(|(cause, _, _)| *cause == SuspensionCauseKind::EnvelopeTrialUsage)
        .map(|(_, start, stop)| clipped(*start, *stop))
        .fold(0_u64, u64::saturating_add);
    Ok(ClaimClockView {
        claim: claim.clone(),
        submitted_unix: submitted,
        closure_unix: closure,
        approval_wait_secs,
        suspended_secs,
        raw_wall_secs: raw,
        adjusted_wall_secs: adjusted,
    })
}

// ---- 介入、follow-up、沖銷、witness ----

const INTERVENTION_COLUMNS: &str = "intervention_id, claim_id, freeze_digest, taxonomy_revision, kind, source,
     actions_json, detail, decision_id, op_id, signoff, detection_key, occurred_unix, recorded_unix, recorded_seq";

fn intervention_from_row(row: &rusqlite::Row<'_>) -> Result<InterventionRecord, StoreError> {
    // 先按欄位順序核對所有 SQLite 型別，再解析內容。只複製回傳紀錄仍要持有的文字。
    let mut fields: [Option<std::borrow::Cow<'_, str>>; 12] = Default::default();
    for (column, field) in fields.iter_mut().enumerate() {
        *field = super::optional_text_column(row, column)?;
    }
    decode_intervention(fields, (row.get(12)?, row.get(13)?, row.get(14)?))
}

fn decode_intervention<T: AsRef<str> + Into<String>>(
    fields: [Option<T>; 12],
    times: (i64, i64, i64),
) -> Result<InterventionRecord, StoreError> {
    let [id, claim, freeze, taxonomy, kind, source, actions, detail, decision, op_id, signoff, detection] =
        fields;
    let required = |value: Option<T>, name: &str| {
        value.ok_or_else(|| StoreError::InvalidData(format!("介入列缺 {name}")))
    };
    Ok(InterventionRecord {
        id: required(id, "intervention_id")?.into(),
        claim: claim.map(|v| ClaimId(v.into())),
        freeze: freeze.map(|v| super::decode_tag(v.as_ref())).transpose()?,
        taxonomy_revision: required(taxonomy, "taxonomy_revision")?.into(),
        kind: super::decode_tag(required(kind, "kind")?.as_ref())?,
        source: super::decode_tag(required(source, "source")?.as_ref())?,
        actions: serde_json::from_str(required(actions, "actions_json")?.as_ref())?,
        detail: non_empty(required(detail, "detail")?.as_ref())?,
        decision: decision.map(|v| DecisionId(v.into())),
        op_id: op_id.map(Into::into),
        signoff: signoff.map(Into::into),
        detection_key: detection.map(Into::into),
        occurred_unix: unsigned(times.0, "occurred_unix")?,
        recorded_unix: unsigned(times.1, "recorded_unix")?,
        recorded_seq: seq_of(times.2)?,
    })
}

/// 全部介入列（依 recorded_seq）。
pub fn load_interventions(connection: &Connection) -> Result<Vec<InterventionRecord>, StoreError> {
    let mut records = Vec::new();
    visit_interventions(connection, &mut |row| records.push(row))?;
    Ok(records)
}

/// 依 load_interventions 的次序逐筆解碼。任何一列讀取失敗，呼叫端要捨棄已累計的結果。
pub fn visit_interventions(
    connection: &Connection,
    visit: &mut dyn FnMut(InterventionRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {INTERVENTION_COLUMNS} FROM interventions ORDER BY recorded_seq, intervention_id"
    ))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        visit(intervention_from_row(row)?);
    }
    Ok(())
}

/// 單一介入列。
pub fn load_intervention(
    connection: &Connection,
    id: &str,
) -> Result<Option<InterventionRecord>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {INTERVENTION_COLUMNS} FROM interventions WHERE intervention_id = ?1"
    ))?;
    let mut rows = statement.query([id])?;
    rows.next()?.map(intervention_from_row).transpose()
}

/// 全部 follow-up 登記。
pub fn load_intervention_follow_ups(
    connection: &Connection,
) -> Result<Vec<InterventionFollowUpRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT intervention_id, repo, issue, recorded_unix, recorded_seq
         FROM intervention_follow_ups ORDER BY recorded_seq, intervention_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    rows.map(|row| {
        let (intervention, repo, issue, unix, seq) = row?;
        Ok(InterventionFollowUpRecord {
            intervention,
            issue: CohortItemKey { repo, issue },
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// 全部 follow-up issue 讀回快照（依 recorded_seq）。
pub fn load_follow_up_issue_checks(
    connection: &Connection,
) -> Result<Vec<FollowUpIssueCheckRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT check_id, repo, issue, request_id, fetch, http_status, is_pull_request, created_unix,
                author_login, state, markers_json, body_digest, etag, checked_unix, recorded_seq
         FROM follow_up_issue_checks ORDER BY recorded_seq, check_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            [
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(10)?,
            ],
            (
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<i64>>(7)?,
            ),
            [
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
            ],
            (row.get::<_, i64>(13)?, row.get::<_, i64>(14)?),
        ))
    })?;
    rows.map(|row| {
        let (
            [check, repo, issue, request, fetch, markers],
            (status, pr, created),
            [author, state, body, etag],
            (checked, seq),
        ) = row?;
        let fetch: FollowUpFetchKind = untag(fetch)?;
        Ok(FollowUpIssueCheckRecord {
            check_id: check,
            issue: CohortItemKey { repo, issue },
            request,
            fetch,
            http_status: status
                .map(|value| {
                    u16::try_from(value)
                        .map_err(|_| StoreError::InvalidData("http_status 超出範圍".into()))
                })
                .transpose()?,
            is_pull_request: pr.map(|value| value == 1),
            created_unix: created
                .map(|value| unsigned(value, "created_unix"))
                .transpose()?,
            author_login: author,
            state,
            markers: serde_json::from_str(&markers)?,
            body_digest: body.map(untag).transpose()?,
            etag,
            checked_unix: unsigned(checked, "checked_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// 全部 owner 沖銷。
pub fn load_intervention_retractions(
    connection: &Connection,
) -> Result<Vec<InterventionRetractionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT intervention_id, signoff, reason, recorded_unix, recorded_seq
         FROM intervention_retractions ORDER BY recorded_seq, intervention_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    rows.map(|row| {
        let (intervention, signoff, reason, unix, seq) = row?;
        Ok(InterventionRetractionRecord {
            intervention,
            signoff,
            reason: non_empty(&reason)?,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// state_witness 全部計數列。
pub fn load_state_witness(connection: &Connection) -> Result<Vec<StateWitnessRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT table_name, expected_rows, rowid_gap FROM state_witness ORDER BY table_name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<i64>>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (table, expected, gap) = row?;
        Ok(StateWitnessRecord {
            table,
            expected_rows: unsigned(expected, "expected_rows")?,
            rowid_gap: gap.map(|value| unsigned(value, "rowid_gap")).transpose()?,
        })
    })
    .collect()
}

/// 全部 mutation audit 沖銷。
pub fn load_mutation_audit_retractions(
    connection: &Connection,
) -> Result<Vec<MutationAuditRetractionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT table_name, row_id, through_audit_id, observed_count, attested_count, intervention_id,
                signoff, reason, recorded_unix, recorded_seq
         FROM mutation_audit_retractions ORDER BY table_name, row_id, through_audit_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            (
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ),
            (row.get::<_, i64>(3)?, row.get::<_, i64>(4)?),
            (
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ),
            (row.get::<_, i64>(8)?, row.get::<_, i64>(9)?),
        ))
    })?;
    rows.map(|row| {
        let (
            (table, row_id, through),
            (observed, attested),
            (intervention, signoff, reason),
            (unix, seq),
        ) = row?;
        Ok(MutationAuditRetractionRecord {
            table,
            row_id,
            through_audit_id: through,
            observed_count: unsigned(observed, "observed_count")?,
            attested_count: unsigned(attested, "attested_count")?,
            intervention,
            signoff,
            reason: non_empty(&reason)?,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// 全部 mutation audit 彙總。
pub fn load_mutation_audit_rollups(
    connection: &Connection,
) -> Result<Vec<MutationAuditRollupRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix,
                recorded_seq FROM mutation_audit_rollups ORDER BY first_audit_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            (
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ),
            (row.get::<_, String>(3)?, row.get::<_, String>(4)?),
            (row.get::<_, i64>(5)?, row.get::<_, i64>(6)?),
        ))
    })?;
    rows.map(|row| {
        let ((first, last, count), (per_table, digest), (unix, seq)) = row?;
        Ok(MutationAuditRollupRecord {
            first_audit_id: first,
            last_audit_id: last,
            row_count: unsigned(count, "row_count")?,
            per_table: serde_json::from_str(&per_table)?,
            rows_digest: untag(digest)?,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

fn checked_table_name(table: &str) -> Result<&str, StoreError> {
    if table.is_empty()
        || !table
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(StoreError::InvalidData(format!("表名不合法：{table}")));
    }
    Ok(table)
}

/// 同步清單 7 的 verdict 讀取：每個 (table, row_id) 的 observed／attested 彙總，扣除 through 最大一列沖銷差額；
/// 殘差 ≠ 0 → `UnattestedMutation`（與 `mutation_audit_verdict` 同義，以 SQL 彙總避免讀出全部明細）。
pub fn mutation_audit_findings(connection: &Connection) -> Result<Vec<WitnessVerdict>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT m.table_name, m.row_id, sum(m.kind = 'observed'), sum(m.kind = 'attested'),
                coalesce((SELECT r.observed_count - r.attested_count FROM mutation_audit_retractions r
                           WHERE r.table_name = m.table_name AND r.row_id = m.row_id
                           ORDER BY r.through_audit_id DESC LIMIT 1), 0)
         FROM mutation_audit m GROUP BY m.table_name, m.row_id ORDER BY m.table_name, m.row_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut findings = Vec::new();
    for row in rows {
        let (table, row_id, observed, attested, retracted) = row?;
        if observed - attested - retracted != 0 {
            findings.push(WitnessVerdict::UnattestedMutation {
                table,
                row_id,
                observed: unsigned(observed, "observed")?,
                attested: unsigned(attested, "attested")?,
                retracted: unsigned(retracted.max(0), "retracted")?,
            });
        }
    }
    Ok(findings)
}

// 同一個 statement 的兩個純量子查詢共用同一份資料。SQLite 可以分別取 B-tree 筆數
// 與最大 rowid，避免混合兩個彙總時逐列執行。
pub(crate) fn witness_counts(
    connection: &Connection,
    table: &str,
) -> Result<(i64, i64), StoreError> {
    let table = checked_table_name(table)?;
    Ok(connection.query_row(
        &format!(
            "SELECT (SELECT count(*) FROM main.{table}),
                    (SELECT coalesce(max(rowid), 0) FROM main.{table})"
        ),
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// §6.6 第 3 點：在**同一個 read transaction** 內讀 state_witness、各表 count(*)／max(rowid)、mutation audit 彙總
/// 與沖銷、sqlite_master 觸發器集合，回傳所有不一致（空＝全部 Consistent）。不寫任何列。
pub fn witness_check(connection: &Connection) -> Result<Vec<WitnessVerdict>, StoreError> {
    let transaction = connection.unchecked_transaction()?;
    let expected = load_state_witness(&transaction)?;
    let mut actual = BTreeMap::new();
    for witness in &expected {
        let table = checked_table_name(&witness.table)?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )?;
        if !exists {
            continue;
        }
        let (count, max_rowid) = witness_counts(&transaction, table)?;
        actual.insert(
            witness.table.clone(),
            (unsigned(count, "count")?, unsigned(max_rowid, "max rowid")?),
        );
    }
    let mut verdicts = thala_domain::intervention::witness_verdict(&expected, &actual);
    verdicts.extend(mutation_audit_findings(&transaction)?);
    let mut statement = transaction
        .prepare("SELECT name FROM main.sqlite_master WHERE type = 'trigger' ORDER BY name")?;
    let present = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<BTreeSet<_>, _>>()?;
    drop(statement);
    let wanted: BTreeSet<String> = crate::schema::TRIGGERS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let missing: Vec<String> = wanted.difference(&present).cloned().collect();
    let unexpected: Vec<String> = present.difference(&wanted).cloned().collect();
    if !missing.is_empty() || !unexpected.is_empty() {
        verdicts.push(WitnessVerdict::TriggerSetDrift {
            missing,
            unexpected,
        });
    }
    transaction.commit()?;
    Ok(verdicts)
}

// ---- worktree 摘要、ops 簽收、探針、外連、限流、包絡、tier、quality ----

/// worktree 摘要（job 為 None → 全部）。
pub fn load_worktree_digests(
    connection: &Connection,
    job: Option<&JobRef>,
) -> Result<Vec<WorktreeDigestRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT job_id, attempt, checkpoint, head_commit, tree_digest, recorded_unix, recorded_seq
         FROM worktree_digests WHERE (?1 IS NULL OR (job_id = ?1 AND attempt = ?2))
         ORDER BY recorded_seq, job_id, attempt, checkpoint",
    )?;
    let rows = statement.query_map(
        params![job.map(|job| job.job.as_ref()), job.map(|job| job.attempt)],
        |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, u32>(1)?),
                (
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ),
                (row.get::<_, i64>(5)?, row.get::<_, i64>(6)?),
            ))
        },
    )?;
    rows.map(|row| {
        let ((job, attempt), (checkpoint, head, tree), (unix, seq)) = row?;
        Ok(WorktreeDigestRecord {
            job: JobRef {
                job: JobId::from(job),
                attempt,
            },
            checkpoint: untag(checkpoint)?,
            head_commit: head,
            tree_digest: tree,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// rv5 #2：該 job 最新的 harvest 前摘要請求序號。
pub fn latest_harvest_digest_request(
    connection: &Connection,
    job: &JobRef,
) -> Result<Option<u32>, StoreError> {
    Ok(connection.query_row(
        "SELECT MAX(request_seq) FROM harvest_digest_events
         WHERE job_id = ?1 AND attempt = ?2 AND event = 'requested'",
        params![job.job.as_ref(), job.attempt],
        |row| row.get::<_, Option<u32>>(0),
    )?)
}

/// rv5 #2：某請求序號的答覆。`Ok((head, tree))`＝完成；`Err(detail)`＝持久化的計算失敗；`None`＝尚待計算。
#[allow(clippy::type_complexity)]
pub fn harvest_digest_answer(
    connection: &Connection,
    job: &JobRef,
    request_seq: u32,
) -> Result<Option<Result<(String, String), String>>, StoreError> {
    let row = connection
        .query_row(
            "SELECT event, head_commit, tree_digest, detail FROM harvest_digest_events
             WHERE job_id = ?1 AND attempt = ?2 AND request_seq = ?3 AND event IN ('done','failed')",
            params![job.job.as_ref(), job.attempt, request_seq],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(event, head, tree, detail)| {
        if event == "done" {
            Ok((head.unwrap_or_default(), tree.unwrap_or_default()))
        } else {
            Err(detail.unwrap_or_default())
        }
    }))
}

/// rv5 #2：某請求序號的答覆是否已被 Core 採用。
pub fn harvest_digest_consumed(
    connection: &Connection,
    job: &JobRef,
    request_seq: u32,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM harvest_digest_events
         WHERE job_id = ?1 AND attempt = ?2 AND request_seq = ?3 AND event = 'consumed')",
        params![job.job.as_ref(), job.attempt, request_seq],
        |row| row.get::<_, bool>(0),
    )?)
}

/// rv5 #2：尚未答覆的 harvest 前摘要請求（供 root daemon 逐筆重算）。
pub fn pending_harvest_digest_requests(
    connection: &Connection,
) -> Result<Vec<(JobRef, u32)>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT r.job_id, r.attempt, r.request_seq FROM harvest_digest_events r
         WHERE r.event = 'requested' AND NOT EXISTS (
           SELECT 1 FROM harvest_digest_events a
           WHERE a.job_id = r.job_id AND a.attempt = r.attempt AND a.request_seq = r.request_seq
             AND a.event IN ('done','failed'))
         ORDER BY r.recorded_seq",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, u32>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (job, attempt, seq) = row?;
        Ok((
            JobRef {
                job: JobId::from(job),
                attempt,
            },
            seq,
        ))
    })
    .collect()
}

/// 全部 ops 簽收。
pub fn load_ops_chain_receipts(
    connection: &Connection,
) -> Result<Vec<OpsChainReceipt>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT op_id, head_hash, received_unix, received_seq FROM ops_chain_receipts
         ORDER BY received_seq, op_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (op_id, head_hash, unix, seq) = row?;
        Ok(OpsChainReceipt {
            op_id,
            head_hash,
            received_unix: unsigned(unix, "received_unix")?,
            received_seq: seq_of(seq)?,
        })
    })
    .collect()
}

// ISO-1 尚未授權新的公開 record 型別；以既有型別組成列，欄序見公開 API 說明。
type IsolationIncidentRow = (String, JobRef, ClaimId, String, String, String, u64, Seq);

/// ISO-1 全部事故歷史，依 detected_seq、incident_id 排序，不因裁決或清理而隱藏。
/// 列為 (incident_id, job, claim, phase, kind, reason, detected_unix, detected_seq)。
pub fn load_isolation_incidents(
    connection: &Connection,
) -> Result<Vec<IsolationIncidentRow>, StoreError> {
    load_isolation_incidents_by_status(connection, false, false, None)
}

/// ISO-1 尚無 resolution 的事故；列形狀與 [`load_isolation_incidents`] 相同。
pub fn load_unresolved_isolation_incidents(
    connection: &Connection,
) -> Result<Vec<IsolationIncidentRow>, StoreError> {
    load_isolation_incidents_by_status(connection, true, false, None)
}

/// ISO-1 尚無 cleanup 的事故；無論是否已裁決。列形狀與 [`load_isolation_incidents`] 相同。
pub fn load_isolation_incidents_pending_cleanup(
    connection: &Connection,
) -> Result<Vec<IsolationIncidentRow>, StoreError> {
    load_isolation_incidents_by_status(connection, false, true, None)
}

/// ISO-3：`ClaimFacts.unresolved_isolation_incidents`——本 claim 尚無 resolution 的事故（清理與否不論），
/// 依 detected_seq、incident_id 排序。
pub(crate) fn load_claim_unresolved_isolation_incidents(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<IsolationIncidentRecord>, StoreError> {
    Ok(
        load_isolation_incidents_by_status(connection, true, false, Some(claim))?
            .into_iter()
            .map(
                |(incident_id, job, _, _, kind, ..)| IsolationIncidentRecord {
                    incident_id,
                    job: job.job,
                    attempt: job.attempt,
                    kind,
                },
            )
            .collect(),
    )
}

/// M5 實作期修訂（WP8 review6 #4）：載入本 claim 經 owner 判定 retry 的事故 attempt。
/// 同一 attempt 若有多個事故只保留一個 JobRef；withdraw 與未裁決事故不列入。
pub(crate) fn load_claim_isolation_retried_attempts(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<BTreeSet<JobRef>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT DISTINCT i.job_id, i.attempt FROM isolation_incidents i
         JOIN isolation_incident_resolutions r ON r.incident_id = i.incident_id
         WHERE i.claim_id = ?1 AND r.resolution = 'retry'
         ORDER BY i.job_id, i.attempt",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok(JobRef {
            job: JobId::from(row.get::<_, String>(0)?),
            attempt: row.get(1)?,
        })
    })?;
    rows.collect::<Result<BTreeSet<_>, _>>()
        .map_err(StoreError::from)
}

/// ISO-3：含已裁決和已清理的事故，命中後仍要檢查後續資料。
pub fn has_isolation_incident(connection: &Connection, job: &JobRef) -> Result<bool, StoreError> {
    let mut found = false;
    visit_isolation_incidents_by_status(connection, false, false, None, &mut |incident| {
        found |= incident.1 == *job;
    })?;
    Ok(found)
}

fn load_isolation_incidents_by_status(
    connection: &Connection,
    unresolved_only: bool,
    pending_cleanup_only: bool,
    claim: Option<&ClaimId>,
) -> Result<Vec<IsolationIncidentRow>, StoreError> {
    let mut incidents = Vec::new();
    visit_isolation_incidents_by_status(
        connection,
        unresolved_only,
        pending_cleanup_only,
        claim,
        &mut |incident| incidents.push(incident),
    )?;
    Ok(incidents)
}

fn visit_isolation_incidents_by_status(
    connection: &Connection,
    unresolved_only: bool,
    pending_cleanup_only: bool,
    claim: Option<&ClaimId>,
    visit: &mut dyn FnMut(IsolationIncidentRow),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT i.incident_id, i.job_id, i.attempt, i.claim_id, i.phase, i.kind, i.reason,
                i.detected_unix, i.detected_seq FROM isolation_incidents i
         WHERE (?1 = 0 OR NOT EXISTS (SELECT 1 FROM isolation_incident_resolutions r
                                     WHERE r.incident_id = i.incident_id))
           AND (?2 = 0 OR NOT EXISTS (SELECT 1 FROM isolation_incident_cleanups c
                                     WHERE c.incident_id = i.incident_id))
           AND (?3 IS NULL OR i.claim_id = ?3)
         ORDER BY i.detected_seq, i.incident_id",
    )?;
    let claim = claim.map(|claim| claim.as_ref());
    let rows = statement.query_map(
        params![unresolved_only, pending_cleanup_only, claim],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                JobRef {
                    job: JobId::from(row.get::<_, String>(1)?),
                    attempt: row.get(2)?,
                },
                ClaimId::from(row.get::<_, String>(3)?),
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
            ))
        },
    )?;
    for row in rows {
        let (id, job, claim, phase, kind, reason, unix, seq) = row?;
        visit((
            id,
            job,
            claim,
            phase,
            kind,
            reason,
            unsigned(unix, "detected_unix")?,
            seq_of(seq)?,
        ));
    }
    Ok(())
}

/// 全部隔離探針結果。
pub fn load_isolation_probes(
    connection: &Connection,
) -> Result<Vec<IsolationProbeRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT job_id, attempt, checkpoint, uid, attempts, denied, leaked_json, residue_found
         FROM isolation_probes ORDER BY recorded_seq, job_id, attempt, checkpoint",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            (
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ),
            (
                row.get::<_, u32>(3)?,
                row.get::<_, u32>(4)?,
                row.get::<_, u32>(5)?,
            ),
            (row.get::<_, String>(6)?, row.get::<_, u32>(7)?),
        ))
    })?;
    rows.map(|row| {
        let ((job, attempt, checkpoint), (uid, attempts, denied), (leaked, residue)) = row?;
        Ok(IsolationProbeRecord {
            job: JobRef {
                job: JobId::from(job),
                attempt,
            },
            checkpoint: untag(checkpoint)?,
            uid,
            attempts,
            denied,
            leaked: serde_json::from_str(&leaked)?,
            residue_found: residue,
        })
    })
    .collect()
}

/// 全部外連樣本（依 sample_id）。
pub fn load_egress_samples(connection: &Connection) -> Result<Vec<EgressSampleRecord>, StoreError> {
    let mut samples = Vec::new();
    visit_egress_samples(connection, |sample| samples.push(sample.clone()))?;
    Ok(samples)
}

/// 依 sample_id 逐列解碼，包含呼叫者最後不採用的樣本。任何一列失敗仍中止整次讀取。
pub fn visit_egress_samples(
    connection: &Connection,
    mut visit: impl FnMut(&EgressSampleRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT job_id, attempt, proto, socket_state, observed_unix_ms, remote_addr, uid, local_addr
         FROM egress_samples ORDER BY sample_id",
    )?;
    // 串流判定只會留下少數樣本。重用上一列的字串容量，必要時才複製整列。
    let mut sample = EgressSampleRecord {
        job: None,
        proto: String::new(),
        socket_state: String::new(),
        observed_unix_ms: 0,
        remote_addr: String::new(),
        uid: None,
        local_addr: None,
    };
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let text = |column| super::text_column(row, column);
        let job = super::optional_text_column(row, 0)?;
        let attempt = row.get::<_, Option<u32>>(1)?;
        if let (Some(id), Some(attempt)) = (job, attempt) {
            let current = sample.job.get_or_insert_with(|| JobRef {
                job: JobId(String::new()),
                attempt,
            });
            id.as_ref().clone_into(&mut current.job.0);
            current.attempt = attempt;
        } else {
            sample.job = None;
        }
        text(2)?.as_ref().clone_into(&mut sample.proto);
        text(3)?.as_ref().clone_into(&mut sample.socket_state);
        let observed: i64 = row.get(4)?;
        text(5)?.as_ref().clone_into(&mut sample.remote_addr);
        sample.uid = row.get(6)?;
        if let Some(local) = super::optional_text_column(row, 7)? {
            local
                .as_ref()
                .clone_into(sample.local_addr.get_or_insert_with(String::new));
        } else {
            sample.local_addr = None;
        }
        sample.observed_unix_ms = unsigned(observed, "observed_unix_ms")?;
        visit(&sample);
    }
    Ok(())
}

/// WP8 第四次審查裁決：launch 白名單解析（job 為 None → 全部）。
pub fn load_egress_resolutions(
    connection: &Connection,
    job: Option<&JobRef>,
) -> Result<Vec<EgressResolutionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT job_id, attempt, harness, hosts_json, ips_json, unresolved_json, recorded_unix, recorded_seq
         FROM egress_resolutions WHERE (?1 IS NULL OR (job_id = ?1 AND attempt = ?2))
         ORDER BY recorded_seq, job_id, attempt",
    )?;
    let rows = statement.query_map(
        params![job.map(|job| job.job.as_ref()), job.map(|job| job.attempt)],
        |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, u32>(1)?),
                (row.get::<_, String>(2)?, row.get::<_, String>(3)?),
                (row.get::<_, String>(4)?, row.get::<_, String>(5)?),
                (row.get::<_, i64>(6)?, row.get::<_, i64>(7)?),
            ))
        },
    )?;
    rows.map(|row| {
        let ((job, attempt), (harness, hosts), (ips, unresolved), (unix, seq)) = row?;
        Ok(EgressResolutionRecord {
            job: JobRef {
                job: JobId::from(job),
                attempt,
            },
            harness: untag(harness)?,
            hosts: serde_json::from_str(&hosts)?,
            ips: serde_json::from_str(&ips)?,
            unresolved: serde_json::from_str(&unresolved)?,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// WP8 第四次審查裁決：外連判定（session 為 None → 全部），依寫入順序。
pub fn load_egress_verdicts(
    connection: &Connection,
    session: Option<&str>,
) -> Result<Vec<EgressVerdictRecord>, StoreError> {
    let mut records = Vec::new();
    visit_egress_verdicts(connection, session, |record| records.push(record))?;
    Ok(records)
}

/// 依 verdict_id 讀取判定。呼叫端可逐筆累計歷史狀態，任何一列解碼失敗都要捨棄累計結果。
pub fn visit_egress_verdicts(
    connection: &Connection,
    session: Option<&str>,
    mut visit: impl FnMut(EgressVerdictRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT session, job_id, attempt, egress_suspect, verdict_json, recorded_unix, recorded_seq
         FROM egress_verdicts WHERE (?1 IS NULL OR session = ?1) ORDER BY verdict_id",
    )?;
    let rows = statement.query_map(params![session], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<u32>>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, String>(4)?,
            (row.get::<_, i64>(5)?, row.get::<_, i64>(6)?),
        ))
    })?;
    for row in rows {
        let (session, job, attempt, suspect, verdict, (unix, seq)) = row?;
        visit(EgressVerdictRecord {
            session,
            job: match (job, attempt) {
                (Some(job), Some(attempt)) => Some(JobRef {
                    job: JobId::from(job),
                    attempt,
                }),
                _ => None,
            },
            egress_suspect: suspect,
            verdict: serde_json::from_str(&verdict)?,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        });
    }
    Ok(())
}

/// m5-contract-plus（§6.4 第 3 點；F-AUD4／F-AUD10）：以 `decision_clock.op_id` 對到 `decisions`，回傳該 decision 的
/// kind；找不到（含 op_id 為 NULL 的 decision）→ None。同一 op_id 對到多筆時取 `created_seq` 最早者。唯讀。
pub fn decision_kind_for_op_id(
    connection: &Connection,
    op_id: &str,
) -> Result<Option<thala_domain::decision::DecisionKind>, StoreError> {
    let row: Option<(String, String)> = connection
        .query_row(
            "SELECT d.kind, d.content_json FROM decision_clock k JOIN decisions d USING(decision_id)
             WHERE k.op_id = ?1 ORDER BY d.created_seq, d.decision_id LIMIT 1",
            [op_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(kind, content)| {
        // 與 `load_decisions` 同一解碼：reject 只存 payload，其餘存完整 DecisionKind。
        if kind == "reject" {
            Ok(serde_json::from_value(super::tagged_reject(&content)?)?)
        } else {
            Ok(serde_json::from_str(&content)?)
        }
    })
    .transpose()
}

/// m5-contract-plus（§9.6 第 4 點，r2 finding 19）：凍結安裝之後開始（`jobs.created_seq` > `installed_seq`）的 job 的
/// `job_usage`，依 (harness, api profile) 分組；profile 取 `job_api_reservations.profile`（訂閱型 harness 為 None）。
/// 未知凍結 → `InvalidData`（不得回空用量）；尚無 usage 的 job 不列入。唯讀。
pub fn trial_job_usage_since_freeze(
    connection: &Connection,
    freeze: &Digest,
) -> Result<TrialUsageByHarness, StoreError> {
    let installed_seq: i64 = connection
        .query_row(
            "SELECT installed_seq FROM measurement_freezes WHERE freeze_digest = ?1",
            [freeze.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| StoreError::InvalidData(format!("凍結不存在：{freeze}")))?;
    let mut statement = connection.prepare(
        "SELECT u.job_id, u.attempt, r.profile FROM job_usage u JOIN jobs j USING(job_id, attempt)
         LEFT JOIN job_api_reservations r USING(job_id, attempt)
         WHERE j.created_seq > ?1 ORDER BY j.created_seq, u.job_id, u.attempt",
    )?;
    let rows = statement.query_map([installed_seq], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut grouped: BTreeMap<_, Vec<_>> = BTreeMap::new();
    // 讀到第一筆有效鍵才準備明細查詢。每次呼叫都重新核對讀取權限，空集合不讀明細。
    let mut detail = None;
    for row in rows {
        let (job, attempt, profile) = row?;
        let job = JobRef {
            job: JobId::from(job),
            attempt,
        };
        let statement = match &mut detail {
            Some(statement) => statement,
            None => detail.insert(connection.prepare(super::SELECT_JOB_USAGE)?),
        };
        let record = super::read_job_usage(statement, &job)?
            .ok_or_else(|| StoreError::InvalidData(format!("job_usage 讀取不一致：{}", job.job)))?;
        grouped
            .entry((record.agent_model.harness.clone(), profile))
            .or_default()
            .push(record);
    }
    Ok(grouped)
}

/// 全部 provider 限流事件。
pub fn load_provider_throttle_events(
    connection: &Connection,
) -> Result<Vec<ProviderThrottleRecord>, StoreError> {
    let mut events = Vec::new();
    visit_provider_throttle_events(connection, |event| events.push(event))?;
    Ok(events)
}

/// 依觀測時刻、事件編號逐筆交付。後續資料有誤時須丟棄先前的結果。
pub fn visit_provider_throttle_events(
    connection: &Connection,
    mut visit: impl FnMut(ProviderThrottleRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT throttle_id, provider, observed_unix, retry_after_secs, job_id, attempt
         FROM provider_throttle_events ORDER BY observed_unix, throttle_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<u32>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<u32>>(5)?,
        ))
    })?;
    for row in rows {
        let (id, provider, observed, retry, job, attempt) = row?;
        visit(ProviderThrottleRecord {
            id,
            provider: untag(provider)?,
            observed_unix: unsigned(observed, "observed_unix")?,
            retry_after_secs: retry,
            job: match (job, attempt) {
                (Some(job), Some(attempt)) => Some(JobRef {
                    job: JobId::from(job),
                    attempt,
                }),
                _ => None,
            },
        });
    }
    Ok(())
}

/// 本次 active 凍結之後最近成功的對照組回報；daemon 觀測不刷新此時刻。
pub fn latest_control_group_report_unix(connection: &Connection) -> rusqlite::Result<Option<u64>> {
    connection.query_row(
        "SELECT MAX(o.observed_unix) FROM envelope_observations o
         JOIN measurement_freezes f ON f.active = 1
         WHERE o.harness = 'control_group'
           AND CAST(substr(o.observation_id, 5) AS INTEGER) > f.installed_seq",
        [],
        |row| row.get(0),
    )
}

/// 全部包絡觀測（依 observed_unix）。
pub fn load_envelope_observations(
    connection: &Connection,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT harness, profile, model, trial_used_basis_points, account_exhausted, condition, observed_unix
         FROM envelope_observations ORDER BY observed_unix, observation_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, u32>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?,
        ))
    })?;
    rows.map(|row| {
        let (harness, profile, model, used, exhausted, condition, observed) = row?;
        Ok(EnvelopeUsageView {
            harness: untag(harness)?,
            profile,
            model,
            trial_used_basis_points: used,
            account_exhausted: exhausted == 1,
            condition: untag(condition)?,
            observed_unix: unsigned(observed, "observed_unix")?,
        })
    })
    .collect()
}

/// 全部已載入的 tier 表（依 loaded_seq）。
pub fn load_capability_tier_sets(
    connection: &Connection,
) -> Result<Vec<CapabilityTierSetRecord>, StoreError> {
    let mut statement = connection
        .prepare("SELECT body_json FROM capability_tier_sets ORDER BY loaded_seq, revision")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

/// 已結案 claim 的穩定清單，供 daemon 事後推導 shadow 輸入。
pub fn load_terminal_claim_ids(connection: &Connection) -> Result<Vec<ClaimId>, StoreError> {
    let mut statement = connection
        .prepare("SELECT claim_id FROM claims WHERE closure_kind IS NOT NULL ORDER BY claim_id")?;
    let ids = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|row| row.map(ClaimId::from))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// 全部 review quality 列（依 recorded_seq）。
pub fn load_review_quality(
    connection: &Connection,
) -> Result<Vec<ReviewQualityRecord>, StoreError> {
    let mut records = Vec::new();
    visit_review_quality(connection, |record| records.push(record))?;
    Ok(records)
}

// 依原順序檢查所有列，包含未列入報表的後續審查。
fn visit_review_quality(
    connection: &Connection,
    mut visit: impl FnMut(ReviewQualityRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT evidence_id, claim_id, stage_id, reviewer_harness, reviewer_model, builder_harness,
                builder_model, capture, scores_json, missing_reason, prompt_revision, recorded_seq
         FROM review_quality ORDER BY recorded_seq, evidence_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            [
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(10)?,
            ],
            [
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ],
            row.get::<_, i64>(11)?,
        ))
    })?;
    for row in rows {
        let (
            [evidence, claim, stage, reviewer_harness, reviewer_model, capture, prompt],
            [builder_harness, builder_model, scores, missing],
            seq,
        ) = row?;
        let capture = match capture.as_str() {
            "reported" => QualityCaptureKind::Reported {
                scores: serde_json::from_str(scores.as_deref().ok_or_else(|| {
                    StoreError::InvalidData("reported quality 缺 scores".into())
                })?)?,
            },
            _ => QualityCaptureKind::Missing {
                reason: untag(
                    missing
                        .ok_or_else(|| StoreError::InvalidData("missing quality 缺原因".into()))?,
                )?,
            },
        };
        visit(ReviewQualityRecord {
            evidence: EvidenceId::from(evidence),
            claim: ClaimId::from(claim),
            stage: StageId::from(stage),
            reviewer: thala_domain::authorization::AgentModel {
                harness: reviewer_harness,
                model: reviewer_model,
            },
            builder: match (builder_harness, builder_model) {
                (Some(harness), Some(model)) => {
                    Some(thala_domain::authorization::AgentModel { harness, model })
                }
                _ => None,
            },
            capture,
            prompt_revision: prompt,
            recorded_seq: seq_of(seq)?,
        });
    }
    Ok(())
}

// ---- 子 claim ----

/// §13.5 第 10 列：讀 child_claim_spawns 填 `ClaimFacts.child_spawns`。
pub fn load_child_spawns(
    connection: &Connection,
    parent: &ClaimId,
) -> Result<Vec<ChildClaimSpawnRecord>, StoreError> {
    child_spawn_rows(
        connection,
        "parent_claim_id = ?1 ORDER BY recorded_seq, child_claim_id",
        parent,
    )
}

/// §13.5 第 33 列（m5-owner-64）：本 claim 是 Core 建立的子 claim 時的 spawn 列（`ClaimFacts.spawn_record`）；
/// 根 claim 與沒有 spawn 列的 M1～M4 舊子 claim 為 None。
pub(crate) fn load_spawn_record(
    connection: &Connection,
    child: &ClaimId,
) -> Result<Option<ChildClaimSpawnRecord>, StoreError> {
    Ok(child_spawn_rows(connection, "child_claim_id = ?1", child)?.pop())
}

/// §13.5 第 33 列（m5-owner-64）：父端 `ClaimFacts.child_outputs`。對每個未結案、有 spawn 列的子 claim 以同一
/// 交易載入其 facts（深度 1：不推導子 claim 自己的 child_outputs），呼叫與子 claim 端相同的 `child_output_ready`；
/// 每次載入重新推導，不持久化。
pub(super) fn load_child_outputs(
    connection: &Connection,
    spawns: &[ChildClaimSpawnRecord],
    subscriptions: &mut Option<Vec<super::SubscriptionAvailability>>,
) -> Result<BTreeMap<ClaimId, CandidateId>, StoreError> {
    let mut outputs = BTreeMap::new();
    for spawn in spawns {
        if claim_row(connection, &spawn.child)?.closure.is_some() {
            continue;
        }
        let facts = super::load_claim_base(
            connection,
            &spawn.child,
            super::ClaimRead::Stored(subscriptions.take()),
        )?;
        if let Some(candidate) = thala_domain::child_claim::child_output_ready(&facts) {
            outputs.insert(spawn.child.clone(), candidate);
        }
        *subscriptions = Some(facts.resources.subscriptions);
    }
    Ok(outputs)
}

fn child_spawn_rows(
    connection: &Connection,
    filter: &str,
    key: &ClaimId,
) -> Result<Vec<ChildClaimSpawnRecord>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT child_claim_id, child_name, source, decision_id, child_authorization_digest,
                parent_authorization_version, budget_units, parent_reservation_id, intent_digest,
                recorded_unix, recorded_seq, parent_claim_id
         FROM child_claim_spawns WHERE {filter}"
    ))?;
    let rows = statement.query_map([key.as_ref()], |row| {
        Ok((
            [
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(11)?,
            ],
            (row.get::<_, u32>(5)?, row.get::<_, i64>(6)?),
            (row.get::<_, i64>(9)?, row.get::<_, i64>(10)?),
        ))
    })?;
    rows.map(|row| {
        let (
            [child, name, source, decision, auth_digest, reservation, intent, parent],
            (version, units),
            (unix, seq),
        ) = row?;
        Ok(ChildClaimSpawnRecord {
            child: ClaimId::from(child),
            parent: ClaimId::from(parent),
            name: ChildName::from(name),
            source: untag(source)?,
            decision: DecisionId::from(decision),
            child_authorization_digest: untag(auth_digest)?,
            parent_authorization_version: version,
            budget_units: Units(unsigned(units, "budget_units")?),
            parent_reservation: ReservationId::from(reservation),
            intent_digest: untag(intent)?,
            recorded_unix: unsigned(unix, "recorded_unix")?,
            recorded_seq: seq_of(seq)?,
        })
    })
    .collect()
}

/// 子樹（子 claim 本身與其後代）的 (claim, 是否結案)。
pub(crate) fn subtree_claims(
    connection: &Connection,
    root: &ClaimId,
) -> Result<Vec<(ClaimId, bool)>, StoreError> {
    let mut statement = connection.prepare_cached(
        "WITH RECURSIVE subtree(claim_id) AS (
           SELECT ?1 UNION SELECT c.claim_id FROM claims c JOIN subtree s ON c.parent_claim_id = s.claim_id)
         SELECT c.claim_id, c.closure_kind IS NOT NULL FROM claims c JOIN subtree s USING(claim_id)
         ORDER BY c.claim_id",
    )?;
    let rows = statement.query_map([root.as_ref()], |row| {
        Ok((
            ClaimId::from(row.get::<_, String>(0)?),
            row.get::<_, bool>(1)?,
        ))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 子樹 claim 的全部 budget（claim／round scope）與 budget_ledger 列（不含 hold 類）。
pub(crate) fn subtree_budgets_and_ledger(
    connection: &Connection,
    claims: &[(ClaimId, bool)],
) -> Result<(Vec<Budget>, Vec<LedgerEntry>), StoreError> {
    // subtree_claims 依 claim_id 排序且不重複，budget_id 是主鍵。
    // 每批只展開參數位置，避免為每個 claim 與 budget 各掃一遍全表。
    const BATCH: usize = 256;
    let mut budgets = Vec::new();
    for group in claims.chunks(BATCH) {
        if let [(claim, _)] = group {
            budgets.extend(
                super::load_budgets(connection, claim)?
                    .into_iter()
                    .filter(|b| b.scope != BudgetScope::Api),
            );
            continue;
        }
        // API 列仍須解碼，與第一個 claim 一同依 budget_id 排序，保留先遇到的欄位錯誤。
        let keys = vec!["?"; group.len()].join(",");
        let mut statement = connection.prepare_cached(&format!(
            "SELECT budget_id, scope, claim_id, preparation_id, round_no, provider, limit_units
             FROM budgets WHERE claim_id IN ({keys}) OR scope = 'api'
             ORDER BY CASE WHEN scope = 'api' THEN ?1 ELSE claim_id END, budget_id"
        ))?;
        let args = rusqlite::params_from_iter(group.iter().map(|(claim, _)| claim.as_ref()));
        for row in statement.query_and_then(args, super::budget_row)? {
            let budget = row?;
            if budget.scope != BudgetScope::Api {
                budgets.push(budget);
            }
        }
    }
    let mut ledger = Vec::new();
    for group in budgets.chunks(BATCH) {
        let keys = vec!["?"; group.len()].join(",");
        // 依 claim、budget、序號解碼。只查詢一個 budget 時不需要再讀取它的 claim。
        let order = if group.len() == 1 {
            ""
        } else {
            "(SELECT claim_id FROM budgets b WHERE b.budget_id = budget_ledger.budget_id), budget_id,"
        };
        let mut statement = connection.prepare_cached(&format!(
            "SELECT entry_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq, budget_id
             FROM budget_ledger WHERE budget_id IN ({keys}) ORDER BY {order} seq, entry_id"
        ))?;
        let args = rusqlite::params_from_iter(group.iter().map(|b| b.id.as_ref()));
        let mut rows = statement.query(args)?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let reservation: String = row.get(1)?;
            let kind: String = row.get(2)?;
            let amount = row.get(3)?;
            let job: Option<String> = row.get(4)?;
            let attempt = row.get(5)?;
            let key: Option<String> = row.get(6)?;
            let entry_seq = row.get(7)?;
            let budget: String = row.get(8)?;
            ledger.push(LedgerEntry {
                id: LedgerEntryId::from(id),
                budget: BudgetId::from(budget),
                reservation: ReservationId::from(reservation),
                kind: untag(kind)?,
                amount: Units(unsigned(amount, "ledger amount")?),
                job: match (job, attempt) {
                    (Some(job), Some(attempt)) => Some(JobRef {
                        job: JobId::from(job),
                        attempt,
                    }),
                    _ => None,
                },
                settlement_key: key.map(SettlementKey::new),
                seq: seq_of(entry_seq)?,
            });
        }
    }
    Ok((budgets, ledger))
}

/// 父 claim 的 claim-scope budget。
pub(crate) fn claim_scope_budget(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<Budget>, StoreError> {
    Ok(super::load_budgets(connection, claim)?
        .into_iter()
        .find(|budget| {
            budget.scope == BudgetScope::Claim && budget.owner == BudgetOwner::Claim(claim.clone())
        }))
}

// ---- 唯讀稽核查詢（§4.7）----

/// §5.5 結果判定（依序）。`raw` 為 None＝必要時間戳缺失。
fn cohort_outcome(
    connection: &Connection,
    claim: &Claim,
    clock: &ClaimClockView,
    wall_limit_secs: u64,
) -> Result<CohortOutcomeKind, StoreError> {
    let decision_clock_missing: bool = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM approval_waits w WHERE w.claim_id = ?1 AND EXISTS(
               SELECT 1 FROM decisions d WHERE d.claim_id = w.claim_id AND d.created_seq > w.opened_seq
                 AND d.kind IN ('final_approval','derived_approval','reject')
                 AND NOT EXISTS (SELECT 1 FROM decision_clock k WHERE k.decision_id = d.decision_id)))",
        )?
        .query_row([claim.id.as_ref()], |row| row.get(0))?;
    let closed_without_time = claim.closure.is_some() && clock.closure_unix.is_none();
    let Some(raw) = clock.raw_wall_secs else {
        return Ok(CohortOutcomeKind::Unmeasurable);
    };
    if closed_without_time || decision_clock_missing {
        return Ok(CohortOutcomeKind::Unmeasurable);
    }
    if raw > wall_limit_secs {
        return Ok(CohortOutcomeKind::Timeout);
    }
    Ok(match &claim.closure {
        Some(Closure::Done(_)) => CohortOutcomeKind::Merged,
        Some(Closure::Reject { decided_by, .. }) if decided_by.as_ref().starts_with("cancel-") => {
            CohortOutcomeKind::Withdrawn
        }
        Some(Closure::Reject { .. }) => CohortOutcomeKind::Rejected,
        None => CohortOutcomeKind::Open,
    })
}

/// 單一 claim 的 §5.5 結果。
pub fn load_cohort_outcome(
    connection: &Connection,
    claim: &ClaimId,
    freeze: &MeasurementFreezeRecord,
    now_unix: u64,
) -> Result<CohortOutcomeKind, StoreError> {
    let row = claim_row(connection, claim)?;
    let clock = load_claim_clock_view(connection, claim, freeze, now_unix)?;
    cohort_outcome(connection, &row, &clock, freeze.wall_limit_secs)
}

fn claim_freeze(connection: &Connection, claim: &ClaimId) -> Result<Option<Digest>, StoreError> {
    Ok(latest_authorization(connection, claim)?
        .and_then(|(_, authorization)| authorization.measurement_freeze))
}

/// §7.1 的 work item 併合（R2）：凍結 `freeze` 下 membership 為 Cohort 的根 claim 依 `CohortItemKey` 併合；
/// 子 claim 只累加介入與成本（§5.4 第 7 點）。成本以 `price_table` 經 `normalized_cost` 計價。
pub fn load_cohort_items(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    installed_unix: u64,
    price_table: &PriceTableRecord,
    now_unix: u64,
) -> Result<Vec<CohortItemView>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT claim_id FROM claims WHERE parent_claim_id IS NULL ORDER BY created_seq, claim_id",
    )?;
    let roots = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    // 仍須先解碼整份介入紀錄。沒有根 claim 或沒有歸屬時不必保留內容。
    // 分批保存，分配完一批就歸還該批的空間，避免新舊兩份完整陣列同時存活。
    const BATCH: usize = 128;
    let mut interventions = Vec::new();
    let mut batch = Vec::new();
    visit_interventions(connection, &mut |record| {
        if !roots.is_empty() && record.claim.is_some() {
            if batch.len() == BATCH {
                interventions.push(std::mem::replace(&mut batch, Vec::with_capacity(BATCH)));
            }
            batch.push(record);
        }
    })?;
    if !batch.is_empty() {
        interventions.push(batch);
    }
    let mut items: BTreeMap<CohortItemKey, Vec<(Claim, ClaimClockView)>> = BTreeMap::new();
    for root in roots {
        let id = ClaimId::from(root);
        let lane = match load_claim_lane(connection, &id)? {
            Some(lane) => load_measurement_lane(connection, &lane)?,
            None => None,
        };
        let submitted = load_claim_clock(connection, &id)?;
        let membership = cohort_membership(
            &freeze.freeze_digest,
            installed_unix,
            claim_freeze(connection, &id)?.as_ref(),
            submitted,
            lane.as_ref(),
        );
        if membership != CohortMembershipView::Cohort {
            continue;
        }
        let claim = claim_row(connection, &id)?;
        let Some(key) = claim
            .issue
            .as_deref()
            .and_then(|issue| cohort_item_key(claim.repo.as_ref(), issue))
        else {
            continue;
        };
        let clock = load_claim_clock_view(connection, &id, freeze, now_unix)?;
        items.entry(key).or_default().push((claim, clock));
    }
    let mut views = Vec::with_capacity(items.len());
    let mut owners = BTreeMap::<ClaimId, Vec<usize>>::new();
    for (key, mut claims) in items {
        claims.sort_by(|(left, a), (right, b)| {
            (a.submitted_unix.unwrap_or(u64::MAX), &left.id)
                .cmp(&(b.submitted_unix.unwrap_or(u64::MAX), &right.id))
        });
        let mut outcomes = Vec::new();
        for (claim, clock) in &claims {
            outcomes.push(cohort_outcome(
                connection,
                claim,
                clock,
                freeze.wall_limit_secs,
            )?);
        }
        let root_ids: Vec<ClaimId> = claims.iter().map(|(claim, _)| claim.id.clone()).collect();
        let mut child_ids = Vec::new();
        for root in &root_ids {
            for (child, _) in subtree_claims(connection, root)? {
                if &child != root {
                    child_ids.push(child);
                }
            }
        }
        let members: BTreeSet<&ClaimId> = root_ids.iter().chain(child_ids.iter()).collect();
        if !interventions.is_empty() {
            for &claim in &members {
                owners.entry(claim.clone()).or_default().push(views.len());
            }
        }
        let raw = claims.iter().try_fold(0_u64, |sum, (_, clock)| {
            clock.raw_wall_secs.map(|value| sum.saturating_add(value))
        });
        let adjusted = claims.iter().try_fold(0_u64, |sum, (_, clock)| {
            clock
                .adjusted_wall_secs
                .map(|value| sum.saturating_add(value))
        });
        let (first_review_pass, review_rounds) = review_summary(connection, &root_ids)?;
        let rework_attempts = rework_attempts(connection, &root_ids)?;
        let cost = item_cost(connection, members.iter().copied(), price_table)?;
        views.push(CohortItemView {
            item: key,
            claims: root_ids,
            child_claims: child_ids,
            outcome: *outcomes.last().unwrap_or(&CohortOutcomeKind::Open),
            first_claim_outcome: *outcomes.first().unwrap_or(&CohortOutcomeKind::Open),
            reopen_count: u32::try_from(claims.len().saturating_sub(1)).unwrap_or(u32::MAX),
            clocks: claims.into_iter().map(|(_, clock)| clock).collect(),
            raw_wall_secs: raw,
            adjusted_wall_secs: adjusted,
            counted_interventions: 0,
            distinct_counted_kinds: 0,
            interventions: Vec::new(),
            first_review_pass,
            review_rounds,
            rework_attempts,
            cost,
            regression_found: None,
        });
    }
    // 依原先的 recorded_seq、intervention_id 順序逐筆分配。子樹重疊時，
    // 同一筆仍須出現在各自的項目，只有這種情況需要複製。
    for record in interventions.into_iter().flatten() {
        if let Some((last, others)) = record
            .claim
            .as_ref()
            .and_then(|claim| owners.get(claim))
            .and_then(|indices| indices.split_last())
        {
            for &index in others {
                views[index].interventions.push(record.clone());
            }
            views[*last].interventions.push(record);
        }
    }
    let counted = counted_intervention_kinds();
    for view in &mut views {
        let mut distinct = BTreeSet::new();
        for record in &view.interventions {
            if counted.contains(&record.kind) {
                view.counted_interventions = view.counted_interventions.saturating_add(1);
                distinct.insert(record.kind);
            }
        }
        view.distinct_counted_kinds = u32::try_from(distinct.len()).unwrap_or(u32::MAX);
    }
    Ok(views)
}

/// (第一份被接受 reviewer evidence 是否 pass, reviewer evidence 數)。
fn review_summary(
    connection: &Connection,
    claims: &[ClaimId],
) -> Result<(Option<bool>, u32), StoreError> {
    let mut first: Option<(i64, bool)> = None;
    let mut rounds = 0_u32;
    for claim in claims {
        let mut statement = connection.prepare_cached(
            "SELECT accepted_seq, verdict, accepted FROM evidence
             WHERE claim_id = ?1 AND producer_kind = 'reviewer' ORDER BY created_seq",
        )?;
        let rows = statement.query_map([claim.as_ref()], |row| {
            Ok((
                row.get::<_, Option<i64>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (accepted_seq, verdict, accepted) = row?;
            rounds = rounds.saturating_add(1);
            if accepted == 1 {
                let seq = accepted_seq.unwrap_or(i64::MAX);
                if first.map_or(true, |(known, _)| seq < known) {
                    first = Some((seq, verdict == "pass"));
                }
            }
        }
    }
    Ok((first.map(|(_, pass)| pass), rounds))
}

/// 每張 claim 的 builder job 數 − 1 之和。
fn rework_attempts(connection: &Connection, claims: &[ClaimId]) -> Result<u32, StoreError> {
    let mut total = 0_u32;
    for claim in claims {
        let count: i64 = connection
            .prepare_cached(
                "SELECT count(*) FROM jobs WHERE claim_id = ?1 AND persona = 'builder'",
            )?
            .query_row([claim.as_ref()], |row| row.get(0))?;
        total =
            total.saturating_add(u32::try_from(count.saturating_sub(1).max(0)).unwrap_or(u32::MAX));
    }
    Ok(total)
}

fn item_cost<'a>(
    connection: &Connection,
    claims: impl Iterator<Item = &'a ClaimId>,
    table: &PriceTableRecord,
) -> Result<thala_domain::measurement::NormalizedCostRecord, StoreError> {
    let mut usage = Vec::new();
    let mut reserve_upper = Vec::new();
    for claim in claims {
        for job in super::load_jobs(connection, claim)? {
            let record = super::load_job_usage(connection, &job.r#ref)?;
            if record.as_ref().map_or(true, |record| {
                record.source == thala_domain::budget::UsageSourceKind::Unobservable
            }) {
                let reserved: Option<i64> = connection
                    .query_row(
                        // 正式資料的 reserve 列 job_id 為 NULL；job 經 jobs.reservation_id 連到預留。
                        "SELECT sum(l.amount) FROM jobs j
                           JOIN budget_ledger l ON l.reservation_id = j.reservation_id
                          WHERE j.job_id = ?1 AND j.attempt = ?2 AND l.kind = 'reserve'",
                        params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                        |row| row.get(0),
                    )
                    .optional()?
                    .flatten();
                if let Some(reserved) = reserved {
                    reserve_upper.push((job.r#ref.clone(), Units(unsigned(reserved, "reserve")?)));
                }
            }
            if let Some(record) = record {
                usage.push(record);
            }
        }
    }
    Ok(thala_domain::measurement::normalized_cost(
        &usage,
        &reserve_upper,
        table,
    ))
}

/// §8.3 對帳（跨 claim、跨重啟）：每個訂閱、API budget provider 與 claim budget 一列。
pub fn load_reservation_audit(
    connection: &Connection,
    now_unix: u64,
) -> Result<Vec<ReservationAuditView>, StoreError> {
    #[derive(Default)]
    struct Reservation {
        id: String,
        settles: u32,
        released: bool,
        hold: bool,
        job: Option<JobRef>,
    }
    #[derive(Default)]
    struct Scope {
        reserved: u64,
        settled: u64,
        released: u64,
        current: Option<Reservation>,
        double_settled: Vec<String>,
        open_holds: Vec<String>,
        pending: Vec<(String, JobRef)>,
    }
    impl Scope {
        // 帳本按 reservation_id 排序。同一個 scope 換編號時，上一筆的資料已齊。
        fn finish_reservation(&mut self) {
            let Some(entry) = self.current.take() else {
                return;
            };
            if entry.settles > 1 {
                self.double_settled.push(entry.id.clone());
            }
            if entry.released {
                return;
            }
            if entry.hold {
                if entry.id.starts_with(HOLD_RESERVATION_PREFIX) {
                    self.open_holds.push(entry.id);
                }
            } else if let Some(job) = entry.job {
                self.pending.push((entry.id, job));
            }
        }
    }
    let mut scopes: BTreeMap<String, Scope> = BTreeMap::new();
    // 每個預留編號只連接一筆訂閱。編號若有重複，沿用原本的純量子查詢
    // 取第一筆，避免直接 JOIN 重複計算 budget 金額。
    // SQLite 的欄位型別錯誤會包含投影名稱，別名須保留原查詢的文字。
    let mut statement = connection.prepare(
        "WITH subscriptions AS (
            SELECT ledger_reservation_id, subscription, count(*) AS entries
            FROM subscription_reservations GROUP BY ledger_reservation_id
         )
         SELECT l.reservation_id, l.kind, l.amount, l.budget_id, b.scope, b.provider,
                CASE WHEN s.entries > 1 THEN (
                    SELECT r.subscription FROM subscription_reservations r
                    WHERE r.ledger_reservation_id = l.reservation_id
                ) ELSE s.subscription END
                    AS [(SELECT s.subscription FROM subscription_reservations s WHERE s.ledger_reservation_id = l.reservation_id)],
                l.job_id, l.attempt
         FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id
         LEFT JOIN subscriptions s ON s.ledger_reservation_id=l.reservation_id
         UNION ALL
         SELECT h.reservation_id, h.kind, h.amount, h.budget_id, b.scope, b.provider, NULL, NULL, NULL
         FROM budget_holds h JOIN budgets b ON b.budget_id = h.budget_id
         ORDER BY 1",
    )?;
    let mut rows = statement.query_map([], |row| {
        let reservation = row.get::<_, String>(0)?;
        let kind = row.get::<_, String>(1)?;
        let amount = row.get::<_, i64>(2)?;
        let _budget = super::text_column(row, 3)?;
        let scope = super::text_column(row, 4)?;
        let provider = row.get::<_, Option<String>>(5)?;
        let subscription = row.get::<_, Option<String>>(6)?;
        let job = row.get::<_, Option<String>>(7)?;
        let attempt = row.get::<_, Option<u32>>(8)?;
        let name = match (subscription, scope.as_ref(), provider) {
            (Some(subscription), _, _) => subscription,
            (None, "api", Some(provider)) => provider,
            _ => "claim".to_owned(),
        };
        Ok((reservation, kind, amount, name, job.zip(attempt)))
    })?;
    while let Some(row) = rows.next() {
        let (reservation, kind, amount, name, job) = row?;
        let amount = match unsigned(amount, "ledger amount") {
            Ok(amount) => amount,
            Err(error) => {
                // 過去先讀完所有列才檢查金額，後續 SQLite 欄位錯誤仍須優先回報。
                for later in rows {
                    later?;
                }
                return Err(error);
            }
        };
        let scope = scopes.entry(name).or_default();
        if scope
            .current
            .as_ref()
            .is_some_and(|entry| entry.id != reservation)
        {
            scope.finish_reservation();
        }
        let entry = scope.current.get_or_insert_with(|| Reservation {
            id: reservation,
            ..Reservation::default()
        });
        if let Some((job, attempt)) = job {
            entry.job = Some(JobRef {
                job: JobId::from(job),
                attempt,
            });
        }
        match kind.as_str() {
            "reserve" | "hold" => scope.reserved = scope.reserved.saturating_add(amount),
            "settle" | "hold_settle" => {
                scope.settled = scope.settled.saturating_add(amount);
                if kind == "settle" {
                    entry.settles += 1;
                }
            }
            "release" | "hold_release" => {
                scope.released = scope.released.saturating_add(amount);
                entry.released = true;
            }
            _ => {}
        }
        if kind == "hold" {
            entry.hold = true;
        }
    }
    drop(rows);
    drop(statement);
    let over_limit = budgets_over_limit(connection)?;
    let limit = min_authorized_concurrency(connection)?;
    let slots_peak = slots_peak(connection, now_unix)?;
    let mut views = Vec::new();
    for (name, mut scope) in scopes {
        scope.finish_reservation();
        // 沿用 Rust 字串順序，包含非 UTF-8 編碼的 SQLite 資料庫。
        scope.double_settled.sort_unstable();
        scope.open_holds.sort_unstable();
        scope.pending.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut orphans = Vec::new();
        let mut stale = Vec::new();
        for (reservation, job) in scope.pending {
            let terminal: bool = connection
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM job_results WHERE job_id=?1 AND attempt=?2)
                             OR EXISTS(SELECT 1 FROM jobs
                                       WHERE job_id=?1 AND attempt=?2 AND state='terminal')",
                )?
                .query_row(params![job.job.as_ref(), job.attempt], |row| row.get(0))?;
            if terminal {
                orphans.push(reservation);
            }
        }
        for hold in &scope.open_holds {
            let child = ClaimId::from(hold.trim_start_matches(HOLD_RESERVATION_PREFIX).to_owned());
            let closed_at: Option<i64> = connection
                .prepare_cached(
                    "SELECT closure_unix FROM claims
                     WHERE claim_id=?1 AND closure_kind IS NOT NULL",
                )?
                .query_row([child.as_ref()], |row| row.get(0))
                .optional()?
                .flatten();
            let Some(closed_at) = closed_at else { continue };
            if unsigned(closed_at, "closure_unix")?.saturating_add(3600) > now_unix {
                continue;
            }
            if let Some(reason) = hold_refusal(connection, &child)? {
                stale.push((hold.clone(), reason));
            }
        }
        views.push(ReservationAuditView {
            scope: name,
            reserved_total: scope.reserved,
            settled_total: scope.settled,
            released_total: scope.released,
            open_total: scope
                .reserved
                .saturating_sub(scope.settled)
                .saturating_sub(scope.released),
            double_settled: scope.double_settled,
            orphan_reservations: orphans,
            budgets_over_limit: over_limit.clone(),
            open_holds: scope.open_holds,
            stale_holds: stale,
            slots_peak,
            limit,
        });
    }
    Ok(views)
}

/// 子 claim hold 目前無法結算的原因（可結算 → None）。
pub(crate) fn hold_refusal(
    connection: &Connection,
    child: &ClaimId,
) -> Result<Option<thala_domain::budget::HoldSettlementRefusalReason>, StoreError> {
    let Some(parent) = claim_row(connection, child)?.parent else {
        return Ok(None);
    };
    let history = super::load_ledger(connection, &parent)?;
    let subtree = subtree_claims(connection, child)?;
    let (budgets, ledger) = subtree_budgets_and_ledger(connection, &subtree)?;
    Ok(hold_settlement_for(
        &thala_domain::budget::hold_reservation_id(child),
        &history,
        &subtree,
        &budgets,
        &ledger,
    )
    .err())
}

/// Σ Settle＋Σ 未釋放 Reserve（含 hold 類）> limit 的 budget。
fn budgets_over_limit(connection: &Connection) -> Result<Vec<BudgetId>, StoreError> {
    let mut statement =
        connection.prepare("SELECT budget_id, limit_units FROM budgets ORDER BY budget_id")?;
    let budgets = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let mut over = Vec::new();
    for (budget, limit) in budgets {
        // 固定使用同一份明細，讓 SQLite 為對帳用的預留編號建立暫時索引。
        let committed: i64 = connection.query_row(
            "WITH entries AS MATERIALIZED (
               SELECT reservation_id, kind, amount, seq FROM budget_ledger WHERE budget_id = ?1
               UNION ALL SELECT reservation_id, kind, amount, seq FROM budget_holds WHERE budget_id = ?1)
             SELECT coalesce((SELECT sum(amount) FROM entries WHERE kind IN ('settle','hold_settle')), 0)
               + coalesce((SELECT sum(e.amount) FROM entries e WHERE e.kind IN ('reserve','hold')
                   AND NOT EXISTS (SELECT 1 FROM entries r WHERE r.reservation_id = e.reservation_id
                     AND r.kind IN ('release','hold_release','settle','hold_settle'))), 0)",
            [&budget],
            |row| row.get(0),
        )?;
        if committed > limit {
            over.push(BudgetId::from(budget));
        }
    }
    Ok(over)
}

/// 所有 claim 最新授權的全域並行上限最小值（期間內實際生效上限的保守估計）。
fn min_authorized_concurrency(connection: &Connection) -> Result<u32, StoreError> {
    let mut statement = connection.prepare(
        "SELECT a.content_json FROM authorization a
         WHERE a.version = (SELECT max(version) FROM authorization b WHERE b.claim_id = a.claim_id)",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut limit = u32::MAX;
    for row in rows {
        let authorization: thala_domain::authorization::Authorization =
            serde_json::from_str(&row?)?;
        limit = limit.min(authorization.max_concurrent_jobs_global);
    }
    Ok(if limit == u32::MAX { 0 } else { limit })
}

/// 期間內同時 launched 未 terminal 的 job 數峰值。
fn slots_peak(connection: &Connection, now_unix: u64) -> Result<u32, StoreError> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    // 開始時間遞增。同一秒先移除結束的 job，零長度區間不占名額。
    let mut ends = BinaryHeap::new();
    let mut peak = 0;
    visit_job_intervals(connection, now_unix, |_, _, _, start, end| {
        if start == end {
            return;
        }
        while ends.peek().is_some_and(|&Reverse(time)| time <= start) {
            ends.pop();
        }
        ends.push(Reverse(end));
        peak = peak.max(ends.len());
    })?;
    Ok(u32::try_from(peak).unwrap_or(u32::MAX))
}

/// 依 launched_unix 走訪每個已啟動的 job。只計算並行上限時仍檢查所有欄位。
fn visit_job_intervals(
    connection: &Connection,
    now_unix: u64,
    mut visit: impl FnMut(&str, &str, u32, u64, u64),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT c.root_claim_id, j.job_id, j.attempt, j.launched_unix, k.terminal_unix
         FROM jobs j JOIN claims c ON c.claim_id = j.claim_id
         LEFT JOIN job_result_clock k ON k.job_id = j.job_id AND k.attempt = j.attempt
         WHERE j.launched_unix IS NOT NULL ORDER BY j.launched_unix, j.job_id, j.attempt",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let root = super::text_column(row, 0)?;
        let job = super::text_column(row, 1)?;
        let attempt = row.get::<_, u32>(2)?;
        let launched = row.get::<_, i64>(3)?;
        let terminal = row.get::<_, Option<i64>>(4)?;
        let start = unsigned(launched, "launched_unix")?;
        let end = terminal
            .map(|value| unsigned(value, "terminal_unix"))
            .transpose()?
            .unwrap_or(now_unix)
            .max(start);
        visit(&root, &job, attempt, start, end);
    }
    Ok(())
}

/// §8.4：同 repo ≥ `parallel_min_active_claims` 張根 claim 同時有 active job、持續 ≥ `parallel_window_secs`；
/// 同 claim 相鄰 job 間 ≤ `parallel_gap_tolerance_secs` 且期間未進 awaiting（approval_waits 開啟）的空檔視為 active。
/// 認證另讀時段內 job 的兩個 checkpoint 探針與 worktree 摘要（§8.4 第 2 點）；ISO-5 另讀全部歷史隔離事故，
/// 同 repo、落在視窗 seq 範圍內者（不論事故 job 是否 launch、claim 是否在視窗內、owner 是否已裁決）計入違規。
pub fn load_parallel_windows(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    now_unix: u64,
) -> Result<Vec<ParallelWindowView>, StoreError> {
    parallel_windows(connection, freeze, now_unix, true)
}

/// 全庫歷史視窗僅供診斷，不供正式 (j)(q) 使用。
pub fn load_historical_parallel_windows(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    now_unix: u64,
) -> Result<Vec<ParallelWindowView>, StoreError> {
    parallel_windows(connection, freeze, now_unix, false)
}

fn parallel_windows(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    now_unix: u64,
    current_only: bool,
) -> Result<Vec<ParallelWindowView>, StoreError> {
    let mut intervals = Vec::new();
    visit_job_intervals(connection, now_unix, |root, job, attempt, start, end| {
        intervals.push((
            ClaimId::from(root),
            JobRef {
                job: JobId::from(job),
                attempt,
            },
            start,
            end,
        ));
    })?;
    let mut by_repo: BTreeMap<String, RepoClaimJobs> = BTreeMap::new();
    let mut belongs = if current_only && !intervals.is_empty() {
        Some(connection.prepare(
            "SELECT EXISTS(SELECT 1 FROM authorization a JOIN claim_clock k USING(claim_id)
             JOIN measurement_freezes f ON f.freeze_digest=?2
             WHERE a.claim_id=?1 AND a.version=(SELECT MIN(version) FROM authorization WHERE claim_id=a.claim_id)
               AND json_extract(a.content_json,'$.measurement_freeze')=f.freeze_digest
               AND k.submitted_unix >= f.installed_unix AND ?3 >= f.installed_unix)",
        )?)
    } else {
        None
    };
    let freeze_digest = freeze.freeze_digest.to_string();
    let mut repo_for_root = connection.prepare("SELECT repo FROM claims WHERE claim_id = ?1")?;
    for (root, job, start, end) in intervals {
        if let Some(statement) = &mut belongs {
            if !statement.query_row(params![root.as_ref(), freeze_digest, start], |row| {
                row.get::<_, bool>(0)
            })? {
                continue;
            }
        }
        let repo: String = repo_for_root.query_row([root.as_ref()], |row| row.get(0))?;
        by_repo
            .entry(repo)
            .or_default()
            .entry(root)
            .or_default()
            .push((start, end, job));
    }
    // 依 job 穩定排序，保留同一 attempt 內的紀錄順序及 checkpoint 取捨。
    let mut probes = load_isolation_probes(connection)?;
    probes.sort_by(|a, b| a.job.cmp(&b.job));
    let mut digests = load_worktree_digests(connection, None)?;
    digests.sort_by(|a, b| a.job.cmp(&b.job));
    // R22：依 job／attempt 的實際登記判定，不依 stage 猜測。保留已刪除的
    // worktree 關聯，清理不能讓歷史視窗免除摘要檢查。
    let mut statement = connection.prepare("SELECT job_id, attempt FROM worktrees")?;
    let worktree_jobs = statement
        .query_map([], |row| {
            Ok(JobRef {
                job: JobId::from(row.get::<_, String>(0)?),
                attempt: row.get(1)?,
            })
        })?
        .collect::<Result<BTreeSet<_>, _>>()?;
    let incidents = WindowIncidents::load(connection)?;
    let tolerance = freeze.parallel_gap_tolerance_secs;
    let mut windows = Vec::new();
    for (repo, claims) in by_repo {
        // visit_job_intervals 已按 launch 時間排序，同起點的 job 必然合併。
        let mut events = Vec::new();
        for (claim, jobs) in &claims {
            let mut segment = |from, to| {
                events.push((from, 1_i64, claim));
                events.push((to, -1, claim));
            };
            let mut current: Option<(u64, u64)> = None;
            for &(start, end, _) in jobs {
                current = match current {
                    Some((from, to)) if start <= to => Some((from, to.max(end))),
                    Some((from, to))
                        if start - to <= tolerance
                            && !awaiting_between(connection, claim, to, start)? =>
                    {
                        Some((from, end))
                    }
                    Some((from, to)) => {
                        segment(from, to);
                        Some((start, end))
                    }
                    None => Some((start, end)),
                };
            }
            if let Some((from, to)) = current {
                segment(from, to);
            }
        }
        // 同秒先結束再開始，全部處理完才判定該秒是否達標。
        events.sort_unstable();
        let min_active = i64::from(freeze.parallel_min_active_claims);
        let mut active: BTreeMap<&ClaimId, i64> = BTreeMap::new();
        let mut open: Option<(u64, BTreeSet<ClaimId>, u32)> = None;
        let mut index = 0;
        while index < events.len() {
            let time = events[index].0;
            let first = index;
            while index < events.len() && events[index].0 == time {
                let (_, delta, claim) = events[index];
                let entry = active.entry(claim).or_default();
                *entry += delta;
                if *entry <= 0 {
                    active.remove(claim);
                }
                index += 1;
            }
            let count = i64::try_from(active.len()).unwrap_or(i64::MAX);
            if count >= min_active {
                let size = u32::try_from(count).unwrap_or(u32::MAX);
                if let Some((_, members, min)) = &mut open {
                    // 開窗時已納入全部 active，之後只需納入新開始的區段。
                    for &(_, delta, claim) in &events[first..index] {
                        if delta > 0 {
                            members.insert(claim.clone());
                        }
                    }
                    *min = (*min).min(size);
                } else {
                    open = Some((time, active.keys().copied().cloned().collect(), size));
                }
            } else if let Some((start, set, min)) = open.take() {
                if time.saturating_sub(start) >= freeze.parallel_window_secs {
                    windows.push(window_view(
                        &repo,
                        (start, time),
                        set,
                        min,
                        tolerance,
                        &claims,
                        &probes,
                        &digests,
                        &worktree_jobs,
                        &incidents,
                    ));
                }
            }
        }
        if let Some((start, set, min)) = open.take() {
            if now_unix.saturating_sub(start) >= freeze.parallel_window_secs {
                windows.push(window_view(
                    &repo,
                    (start, now_unix),
                    set,
                    min,
                    tolerance,
                    &claims,
                    &probes,
                    &digests,
                    &worktree_jobs,
                    &incidents,
                ));
            }
        }
    }
    Ok(windows)
}

fn awaiting_between(
    connection: &Connection,
    claim: &ClaimId,
    from: u64,
    to: u64,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM approval_waits w JOIN claims c ON c.claim_id = w.claim_id
           WHERE c.root_claim_id = ?1 AND w.opened_unix BETWEEN ?2 AND ?3)
         OR EXISTS(SELECT 1 FROM jobs j JOIN claims c ON c.claim_id=j.claim_id
           JOIN workflows f ON f.workflow_identity=c.workflow_identity
           JOIN job_result_clock k USING(job_id,attempt)
           WHERE c.root_claim_id=?1 AND k.terminal_unix BETWEEN ?2 AND ?3
             AND j.stage_id=json_extract(f.definition_json,'$.params.generate_select.selection.selector'))",
        params![
            claim.as_ref(),
            i64::try_from(from).unwrap_or(i64::MAX),
            i64::try_from(to).unwrap_or(i64::MAX)
        ],
        |row| row.get(0),
    )?)
}

/// ISO-5：視窗判定用的隔離事故來源。
struct WindowIncidents {
    /// 全部歷史事故（owner 裁決與清理都不隱藏）：(repo, 事故 job, detected_seq)，依 detected_seq、incident_id 排序。
    /// repo 經 job→claim→根 claim 取得，與視窗以根 claim 分組一致。
    incidents: Vec<(String, JobRef, u64)>,
    /// launched job → (launch 前 seq 錨點, terminal seq)。錨點取 `launch_pending_seq`（未經 launch 中登記則
    /// `created_seq`），一定不晚於實際 launch；terminal seq 取最早的 `job_results.result_seq`，
    /// 沒有終態時鐘（區段算到 now）時為 None。
    job_seqs: BTreeMap<JobRef, (u64, Option<u64>)>,
}

impl WindowIncidents {
    fn load(connection: &Connection) -> Result<Self, StoreError> {
        let mut statement = connection.prepare(
            "SELECT r.repo, i.job_id, i.attempt, i.detected_seq FROM isolation_incidents i
             JOIN jobs j ON j.job_id = i.job_id AND j.attempt = i.attempt
             JOIN claims c ON c.claim_id = j.claim_id
             JOIN claims r ON r.claim_id = c.root_claim_id
             ORDER BY i.detected_seq, i.incident_id",
        )?;
        let incidents = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .map(|row| {
                let (repo, job, attempt, seq) = row?;
                Ok((
                    repo,
                    JobRef {
                        job: JobId::from(job),
                        attempt,
                    },
                    unsigned(seq, "detected_seq")?,
                ))
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        drop(statement);
        let mut statement = connection.prepare(
            "SELECT j.job_id, j.attempt, coalesce(j.launch_pending_seq, j.created_seq),
                    CASE WHEN k.terminal_unix IS NULL THEN NULL ELSE
                      (SELECT min(r.result_seq) FROM job_results r
                       WHERE r.job_id = j.job_id AND r.attempt = j.attempt) END
             FROM jobs j
             LEFT JOIN job_result_clock k ON k.job_id = j.job_id AND k.attempt = j.attempt
             WHERE j.launched_unix IS NOT NULL",
        )?;
        let job_seqs = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .map(|row| {
                let (job, attempt, anchor, terminal) = row?;
                Ok((
                    JobRef {
                        job: JobId::from(job),
                        attempt,
                    },
                    (
                        unsigned(anchor, "launch_pending_seq")?,
                        terminal
                            .map(|seq| unsigned(seq, "result_seq"))
                            .transpose()?,
                    ),
                ))
            })
            .collect::<Result<BTreeMap<_, _>, StoreError>>()?;
        Ok(Self {
            incidents,
            job_seqs,
        })
    }
}

fn job_records<'a, T>(records: &'a [T], job: &JobRef, key: impl Fn(&T) -> &JobRef) -> &'a [T] {
    let from = records.partition_point(|record| key(record) < job);
    let tail = &records[from..];
    &tail[..tail.partition_point(|record| key(record) == job)]
}

#[allow(clippy::too_many_arguments)]
fn window_view(
    repo: &str,
    (start, end): (u64, u64),
    claims: BTreeSet<ClaimId>,
    min_concurrent: u32,
    tolerance: u64,
    jobs: &BTreeMap<ClaimId, Vec<(u64, u64, JobRef)>>,
    probes: &[IsolationProbeRecord],
    digests: &[WorktreeDigestRecord],
    worktree_jobs: &BTreeSet<JobRef>,
    incidents: &WindowIncidents,
) -> ParallelWindowView {
    let mut violations = 0_u32;
    let mut window_jobs: BTreeSet<&JobRef> = BTreeSet::new();
    // ISO-5：視窗起訖以 seq 定義（同秒先後亦由 seq 決定），邊界取保守側：起點＝在開窗那一秒 launch 的視窗 job
    // 之錨點最小者；終點＝在關窗那一秒結束的視窗 job 之 terminal seq 最大者，其中任一沒有 terminal seq 即無上界。
    let mut start_seq: Option<u64> = None;
    let mut end_seq: Option<Option<u64>> = None;
    for claim in &claims {
        for (job_start, job_end, job) in jobs.get(claim).into_iter().flatten() {
            if *job_end < start || *job_start > end {
                continue;
            }
            window_jobs.insert(job);
            let (anchor, terminal) = incidents.job_seqs.get(job).copied().unwrap_or((0, None));
            if *job_start == start {
                start_seq = Some(start_seq.map_or(anchor, |seq| seq.min(anchor)));
            }
            if *job_end == end {
                end_seq = Some(match (end_seq, terminal) {
                    (Some(Some(seq)), Some(terminal)) => Some(seq.max(terminal)),
                    (None, terminal) => terminal,
                    _ => None,
                });
            }
            let job_probes = job_records(probes, job, |probe| &probe.job);
            let probe = |checkpoint| {
                job_probes
                    .iter()
                    .find(|probe| probe.checkpoint == checkpoint)
            };
            let verdict = thala_domain::trial::isolation_verdict(
                probe(JobCheckpointKind::BeforeAgent),
                probe(JobCheckpointKind::AgentExited),
                job,
            );
            if verdict != IsolationVerdict::Clean {
                violations = violations.saturating_add(1);
            }
            if worktree_jobs.contains(job) {
                let job_digests = job_records(digests, job, |digest| &digest.job);
                if job_digests.is_empty()
                    || !thala_domain::intervention::worktree_digest_verdict(job_digests).is_empty()
                {
                    violations = violations.saturating_add(1);
                }
            }
        }
    }
    // 同 repo 的事故落在 seq 範圍內就計入，不要求事故 job 曾 launch、也不要求事故 claim 在視窗內；
    // 視窗 job 自身的事故不論偵測先後都計入（與上方探針／摘要的逐 job 判定一致）。每個事故列只走訪一次，
    // 同時符合兩項條件也只計一次。
    let start_seq = start_seq.unwrap_or(0);
    let end_seq = end_seq.flatten();
    for (incident_repo, job, detected_seq) in &incidents.incidents {
        if incident_repo != repo {
            continue;
        }
        let in_range =
            *detected_seq >= start_seq && !matches!(end_seq, Some(seq) if *detected_seq > seq);
        if in_range || window_jobs.contains(job) {
            violations = violations.saturating_add(1);
        }
    }
    ParallelWindowView {
        repo: repo.to_owned(),
        start_unix: start,
        end_unix: end,
        claims,
        min_concurrent_claims: min_concurrent,
        gap_tolerance_secs: tolerance,
        isolation_violations: violations,
        certified: violations == 0,
    }
}

/// Every lane root remains visible, including failed roots from superseded freezes.
pub fn load_lane_root_results(
    connection: &Connection,
    now: u64,
) -> Result<Vec<serde_json::Value>, StoreError> {
    let freezes = load_measurement_freezes(connection)?;
    let mut results = Vec::new();
    let mut statement = connection.prepare("SELECT l.lane_id,c.claim_id FROM claim_lanes l JOIN claims c USING(claim_id) WHERE c.parent_claim_id IS NULL ORDER BY l.lane_id,c.claim_id")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (lane_id, root) = row?;
        let lane = load_measurement_lane(connection, &lane_id)?
            .ok_or_else(|| StoreError::InvalidData("缺少 lane".into()))?;
        let freeze = freezes
            .iter()
            .find(|(freeze, _, _, _)| freeze.freeze_digest == lane.freeze)
            .ok_or_else(|| StoreError::InvalidData("缺少 lane 凍結".into()))?;
        let outcome =
            load_cohort_outcome(connection, &ClaimId::from(root.clone()), &freeze.0, now)?;
        results.push(serde_json::json!({"lane":lane_id,"freeze":lane.freeze,"claim":root,"outcome":outcome,"superseded":freeze.3.is_some()}));
    }
    Ok(results)
}

/// §8.5 第 4 點：merge queue 觀測，每個 (repo, target_branch) 一列。
pub fn load_queue_telemetry(
    connection: &Connection,
) -> Result<Vec<QueueTelemetryView>, StoreError> {
    load_queue_telemetry_with_scope(connection, "")
}

pub fn load_queue_telemetry_for_freeze(
    connection: &Connection,
    freeze: &Digest,
) -> Result<Vec<QueueTelemetryView>, StoreError> {
    let scope = format!(
        "{}, decisions AS (SELECT d.* FROM main.decisions d JOIN claims c USING(claim_id)),
        candidates AS (SELECT x.* FROM main.candidates x JOIN claims c USING(claim_id)),
        git_operations AS (SELECT g.* FROM main.git_operations g JOIN claims c USING(claim_id)),
        ship_candidates AS (SELECT s.* FROM main.ship_candidates s JOIN claims c USING(claim_id)) ",
        super::measurement_scope_cte(freeze).trim_end()
    );
    load_queue_telemetry_with_scope(connection, &scope)
}

fn load_queue_telemetry_with_scope(
    connection: &Connection,
    scope: &str,
) -> Result<Vec<QueueTelemetryView>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "{scope}SELECT DISTINCT repo, target_branch FROM claims ORDER BY repo, target_branch"
    ))?;
    let targets = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let mut views = Vec::new();
    for (repo, branch) in targets {
        let count = |sql: &str| -> Result<u32, StoreError> {
            let value: i64 =
                connection.query_row(&format!("{scope}{sql}"), params![repo, branch], |row| {
                    row.get(0)
                })?;
            Ok(u32::try_from(value).unwrap_or(u32::MAX))
        };
        views.push(QueueTelemetryView {
            head_merged_events: count(
                "SELECT count(*) FROM git_operations WHERE repo = ?1 AND target_branch = ?2
                   AND kind = 'merge' AND result_kind = 'succeeded'",
            )?,
            resync_operations: count(
                "SELECT count(*) FROM git_operations WHERE repo = ?1 AND target_branch = ?2 AND kind = 'resync'",
            )?,
            reused_approvals: count(
                "SELECT count(*) FROM decisions d JOIN claims c ON c.claim_id = d.claim_id
                 WHERE c.repo = ?1 AND c.target_branch = ?2 AND d.kind = 'derived_approval'",
            )?,
            re_approvals: count(
                "SELECT coalesce(sum(n - 1), 0) FROM (
                   SELECT count(*) AS n FROM decisions d JOIN claims c ON c.claim_id = d.claim_id
                   WHERE c.repo = ?1 AND c.target_branch = ?2 AND d.kind = 'final_approval'
                   GROUP BY d.claim_id)",
            )?,
            conflict_flows: count(
                "SELECT count(*) FROM ship_candidates s JOIN claims c ON c.claim_id = s.claim_id
                 WHERE c.repo = ?1 AND c.target_branch = ?2 AND s.conflict_json IS NOT NULL",
            )?,
            max_queue_wait_secs: None,
            repo: repo.clone(),
            target_branch: branch.clone(),
        });
    }
    Ok(views)
}

/// §10.4 第 4～5 點：每個 (claim, stage) 第一份被接受的 reviewer evidence（`accepted_seq` 最小者），
/// 依 builder agent＋model 彙總；Missing 只計入 `missing`，不計入 `score_sums`。
pub fn load_model_evidence(connection: &Connection) -> Result<Vec<ModelEvidenceView>, StoreError> {
    // 從有審查記錄的 evidence 開始，避免掃過無關的 gate。每組僅求一次最早序號，
    // 保留同序號的所有 evidence，claim 仍依原欄位配對。
    let mut statement = connection.prepare(
        "SELECT q.evidence_id, e.verdict FROM review_quality q JOIN evidence e ON e.evidence_id = q.evidence_id
         WHERE e.accepted = 1 AND (e.accepted_seq, q.claim_id, q.stage_id) IN (
           SELECT min(f.accepted_seq), f.claim_id, g.stage_id
           FROM review_quality g CROSS JOIN evidence f ON g.evidence_id = f.evidence_id
           WHERE f.accepted = 1 AND f.producer_kind = 'reviewer'
           GROUP BY f.claim_id, g.stage_id
         )
         ORDER BY q.evidence_id",
    )?;
    let firsts: BTreeMap<String, String> = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<_, _>>()?;
    drop(statement);
    let mut by_builder: BTreeMap<(String, String), ModelEvidenceView> = BTreeMap::new();
    visit_review_quality(connection, |record| {
        let Some(verdict) = firsts.get(record.evidence.as_ref()) else {
            return;
        };
        let Some(builder) = record.builder else {
            return;
        };
        let view = by_builder
            .entry((builder.harness.clone(), builder.model.clone()))
            .or_insert_with(|| ModelEvidenceView {
                builder,
                first_reviews: 0,
                reported: 0,
                missing: 0,
                first_review_pass: 0,
                score_sums: BTreeMap::new(),
            });
        view.first_reviews += 1;
        if verdict == "pass" {
            view.first_review_pass += 1;
        }
        match &record.capture {
            QualityCaptureKind::Reported { scores } => {
                view.reported += 1;
                for (dimension, score) in scores {
                    *view.score_sums.entry(*dimension).or_default() += u32::from(*score);
                }
            }
            QualityCaptureKind::Missing { .. } => view.missing += 1,
        }
    })?;
    Ok(by_builder.into_values().collect())
}

/// §11.1 第 5 點 (e) ②：(repo, issue) 是否已有 follow-up 登記。
pub(crate) fn follow_up_registered(
    connection: &Connection,
    repo: &str,
    issue: &str,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM intervention_follow_ups WHERE repo = ?1 AND issue = ?2)",
        params![repo, issue],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
#[test]
fn trial_tags_keep_json_errors_and_missing_values() {
    use thala_domain::trial::ProviderKind;

    assert_eq!(
        untag::<ProviderKind>("open_ai".into()).unwrap(),
        ProviderKind::OpenAi
    );
    assert_eq!(
        untag::<Digest>("a5".repeat(32)).unwrap(),
        Digest([0xa5; 32])
    );
    for text in ["", "null", "OpenAi", "a5", "錯誤"] {
        assert!(matches!(
            untag::<ProviderKind>(text.into()),
            Err(StoreError::Json(_))
        ));
        assert!(matches!(
            untag::<Digest>(text.into()),
            Err(StoreError::Json(_))
        ));
    }
    let fields = |value: Option<&str>| {
        let mut row: [Option<String>; 12] = Default::default();
        row[0] = Some("i".into());
        row[2] = value.map(String::from);
        row
    };
    assert!(matches!(
        decode_intervention(fields(Some("")), (0, 0, 0)),
        Err(StoreError::Json(_))
    ));
    assert!(matches!(
        decode_intervention(fields(None), (0, 0, 0)),
        Err(StoreError::InvalidData(reason)) if reason == "介入列缺 taxonomy_revision"
    ));
}

#[cfg(test)]
#[test]
fn subtree_budgets_keep_claim_order_and_validate_api_before_ledger() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE claims(claim_id TEXT PRIMARY KEY, parent_claim_id TEXT, closure_kind TEXT);
         CREATE TABLE budgets(budget_id TEXT PRIMARY KEY, scope, claim_id, preparation_id, round_no, provider, limit_units);
         CREATE TABLE budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq);
         WITH RECURSIVE ids(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM ids WHERE i<512)
         INSERT INTO claims SELECT printf('c%03d',i), CASE WHEN i>0 THEN 'c000' END, NULL FROM ids;
         INSERT INTO budgets SELECT printf('b%03d',513-rowid), 'claim', claim_id,NULL,NULL,NULL,5 FROM claims;
         INSERT INTO budgets VALUES ('r','round','c000',NULL,2,NULL,4),
             ('api','api',NULL,NULL,NULL,'p',12), ('other','claim','else',NULL,NULL,NULL,50);
         INSERT INTO budget_ledger SELECT 'b-'||budget_id,budget_id,'x','reserve',1,NULL,NULL,NULL,1 FROM budgets;
         INSERT INTO budget_ledger VALUES ('a','b512','y','reserve',2,NULL,NULL,NULL,1),
              ('z','b512','y','reserve',1,NULL,NULL,NULL,0);"
    ).unwrap();
    let claims = subtree_claims(&db, &ClaimId::from("c000")).unwrap();
    let read = || subtree_budgets_and_ledger(&db, &claims);
    let (budgets, ledger) = read().unwrap();
    let mut expected: Vec<_> = (0..=512).rev().map(|i| format!("b{i:03}")).collect();
    expected.insert(1, "r".into());
    assert!(budgets.iter().map(|b| b.id.as_ref()).eq(&expected));
    assert_eq!(ledger[0].id.as_ref(), "z");
    assert_eq!(ledger[1].id.as_ref(), "a");
    assert!(ledger[2..].iter().map(|l| l.budget.as_ref()).eq(&expected));

    // 同時有壞掉的 API budget 和帳本時，讀完 budget 以前不可先回報帳本的錯誤。
    db.execute_batch(
        "UPDATE budgets SET provider=NULL WHERE scope='api';
         UPDATE budget_ledger SET amount=-1 WHERE budget_id IN ('b512','b000');
         UPDATE budget_ledger SET amount=-2 WHERE budget_id='b000';",
    )
    .unwrap();
    assert!(
        matches!(read(), Err(StoreError::InvalidData(message)) if message.contains("api provider"))
    );
    db.execute("UPDATE budgets SET provider='p' WHERE scope='api'", [])
        .unwrap();
    assert!(
        matches!(read(), Err(StoreError::InvalidData(message)) if message=="ledger amount 為負值：-1")
    );
}

#[cfg(test)]
mod r26_cost_tests {
    use super::*;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, UsageRecord, UsageSourceKind};
    use thala_domain::ids::{BudgetId, JobId, ReservationId};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
    use thala_domain::measurement::{NormalizedCostRecord, PriceRecord};
    use thala_domain::persona::Persona;
    use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

    #[test]
    fn m5_r26_item_cost_loads_reserve_for_persisted_unobservable_usage() {
        let conn = crate::connection::open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&conn, &facts).unwrap();
        let budget = Budget::new(
            BudgetId::from("r26-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        crate::write::insert_budget(&conn, &budget).unwrap();
        let stage = &facts.plan.as_ref().unwrap().stages[0];
        let job = Job {
            r#ref: JobRef {
                job: JobId::from("r26-job"),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: Persona::Builder,
            agent_model: builder_model(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: Default::default(),
                seed_inputs: Default::default(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: Default::default(),
            },
            reservation: ReservationId::from("r26-reserve"),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        crate::write::insert_job(&conn, &job).unwrap();
        let entry = thala_domain::budget::LedgerEntry {
            id: thala_domain::ids::LedgerEntryId::from("r26-reserve-row"),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: thala_domain::budget::LedgerKind::Reserve,
            amount: Units(10),
            job: Some(job.r#ref.clone()),
            settlement_key: None,
            seq: Seq(0),
        };
        crate::write::insert_ledger_entry(&conn, &entry).unwrap();
        let usage = UsageRecord {
            job: job.r#ref,
            agent_model: job.agent_model.clone(),
            source: UsageSourceKind::Unobservable,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: None,
        };
        crate::write::record_job_usage(&conn, &usage, Units(10), Units(0)).unwrap();
        let table = PriceTableRecord {
            revision: "r26".into(),
            effective_date: "2026-11-14".into(),
            currency: "USD".into(),
            entries: vec![PriceRecord {
                agent_model: job.agent_model,
                input_micros_per_mtok: 1_000_000,
                output_micros_per_mtok: 4_000_000,
                cache_read_micros_per_mtok: 0,
                cache_write_micros_per_mtok: 0,
                per_request_micros: None,
            }],
        };
        assert_eq!(
            item_cost(&conn, std::iter::once(&facts.claim.id), &table).unwrap(),
            NormalizedCostRecord {
                micros: 40_000,
                estimated_jobs: 1,
                unpriced_jobs: 0
            }
        );
    }

    #[test]
    fn m5_exit_a01_item_cost_resolves_reserve_via_job_reservation_id() {
        let conn = crate::connection::open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&conn, &facts).unwrap();
        let budget = Budget::new(
            BudgetId::from("r26-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        crate::write::insert_budget(&conn, &budget).unwrap();
        let stage = &facts.plan.as_ref().unwrap().stages[0];
        let job = Job {
            r#ref: JobRef {
                job: JobId::from("r26-job"),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: Persona::Builder,
            agent_model: builder_model(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: Default::default(),
                seed_inputs: Default::default(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: Default::default(),
            },
            reservation: ReservationId::from("r26-reserve"),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        crate::write::insert_job(&conn, &job).unwrap();
        let entry = thala_domain::budget::LedgerEntry {
            id: thala_domain::ids::LedgerEntryId::from("r26-reserve-row"),
            budget: budget.id,
            reservation: job.reservation.clone(),
            kind: thala_domain::budget::LedgerKind::Reserve,
            amount: Units(10),
            // 正式寫入路徑：reserve 列不帶 job_id，job 經 jobs.reservation_id（與 bind 列）連到預留。
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        crate::write::insert_ledger_entry(&conn, &entry).unwrap();
        let usage = UsageRecord {
            job: job.r#ref,
            agent_model: job.agent_model.clone(),
            source: UsageSourceKind::Unobservable,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: None,
        };
        crate::write::record_job_usage(&conn, &usage, Units(10), Units(0)).unwrap();
        let table = PriceTableRecord {
            revision: "r26".into(),
            effective_date: "2026-11-14".into(),
            currency: "USD".into(),
            entries: vec![PriceRecord {
                agent_model: job.agent_model,
                input_micros_per_mtok: 1_000_000,
                output_micros_per_mtok: 4_000_000,
                cache_read_micros_per_mtok: 0,
                cache_write_micros_per_mtok: 0,
                per_request_micros: None,
            }],
        };
        assert_eq!(
            item_cost(&conn, std::iter::once(&facts.claim.id), &table).unwrap(),
            NormalizedCostRecord {
                micros: 40_000,
                estimated_jobs: 1,
                unpriced_jobs: 0
            }
        );
    }
}
