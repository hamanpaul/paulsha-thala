//! 調度策略版本與啟用狀態讀取。
use super::*;
use thala_domain::facts::{AuthorizationRevisionRecord, AuthorizationRevisionSourceKind};
use thala_domain::ids::NonEmptyString;
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord,
};

type VersionRow = (String, String, i64, String, i64, i64);
fn version_row(row: &Row<'_>) -> rusqlite::Result<VersionRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}
fn decode_version(
    (revision, digest, schema, content, time, seq): VersionRow,
) -> Result<SchedulingPolicyVersionRecord, StoreError> {
    let invalid = |message: String| StoreError::InvalidData(message);
    let policy = SchedulingPolicyRecord::parse(&content).map_err(|e| invalid(e.to_string()))?;
    let stored_digest: Digest = serde_json::from_value(serde_json::Value::String(digest))
        .map_err(|e| invalid(format!("{e}")))?;
    if policy.revision != revision
        || i64::from(policy.schema_version) != schema
        || policy.digest() != stored_digest
    {
        return Err(invalid("調度策略內容與版本欄位不符".into()));
    }
    Ok(SchedulingPolicyVersionRecord {
        revision,
        policy_digest: stored_digest,
        schema_version: policy.schema_version,
        policy,
        recorded_unix: u64::try_from(time).map_err(|e| invalid(e.to_string()))?,
        recorded_seq: Seq(u64::try_from(seq).map_err(|e| invalid(e.to_string()))?),
    })
}
/// 讀取指定調度策略版本。
pub fn load_scheduling_policy_version(
    conn: &Connection,
    revision: &str,
) -> Result<Option<SchedulingPolicyVersionRecord>, StoreError> {
    conn.query_row("SELECT revision, policy_digest, schema_version, content_json, recorded_unix, recorded_seq FROM scheduling_policy_versions WHERE revision = ?1", [revision], version_row).optional()?.map(decode_version).transpose()
}
/// 依記錄序號讀取調度策略版本。
pub fn load_scheduling_policy_versions(
    conn: &Connection,
) -> Result<Vec<SchedulingPolicyVersionRecord>, StoreError> {
    let mut stmt = conn.prepare("SELECT revision, policy_digest, schema_version, content_json, recorded_unix, recorded_seq FROM scheduling_policy_versions ORDER BY recorded_seq")?;
    let result = stmt
        .query_map([], version_row)?
        .map(|row| decode_version(row?))
        .collect();
    result
}
/// 讀取狀態序號：policy_activated 與 policy_deactivated 事件中最大的 recorded_seq；沒有任何事件時為 None。
pub fn load_scheduling_state_seq(conn: &Connection) -> Result<Option<Seq>, StoreError> {
    let seq: Option<i64> = conn.query_row(
        "SELECT max(recorded_seq) FROM scheduling_events WHERE kind IN ('policy_activated', 'policy_deactivated')",
        [],
        |r| r.get(0),
    )?;
    seq.map(|s| {
        u64::try_from(s)
            .map(Seq)
            .map_err(|e| StoreError::InvalidData(e.to_string()))
    })
    .transpose()
}
/// 在同一個讀取交易內讀取狀態序號與目前啟用的策略，兩者必屬同一狀態（show 與停用的預期序號依此對應）。
pub fn load_scheduling_snapshot(
    conn: &Connection,
) -> Result<(Option<SchedulingActivationRecord>, Option<Seq>), StoreError> {
    load_scheduling_snapshot_with(conn, || {})
}
/// 同 [`load_scheduling_snapshot`]；`between` 在兩次讀取之間執行，僅供測試注入並行寫入。
#[doc(hidden)]
pub fn load_scheduling_snapshot_with(
    conn: &Connection,
    between: impl FnOnce(),
) -> Result<(Option<SchedulingActivationRecord>, Option<Seq>), StoreError> {
    let tx = conn.unchecked_transaction()?;
    let state = load_scheduling_state_seq(&tx)?;
    between();
    let active = load_active_scheduling_policy(&tx)?;
    tx.commit()?;
    Ok((active, state))
}
/// 讀取目前啟用的調度策略；狀態序號對應停用事件或沒有事件時為 None。
pub fn load_active_scheduling_policy(
    conn: &Connection,
) -> Result<Option<SchedulingActivationRecord>, StoreError> {
    let Some(state) = load_scheduling_state_seq(conn)? else {
        return Ok(None);
    };
    let state = i64::try_from(state.0).map_err(|e| StoreError::InvalidData(e.to_string()))?;
    let event: (String, String, String, i64, String, String) = conn.query_row("SELECT kind, policy_digest, profile, recorded_seq, reason, detail_json FROM scheduling_events WHERE recorded_seq = ?1", [state], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?;
    if event.0 == "policy_deactivated" {
        return Ok(None);
    }
    let event = Some((event.1, event.2, event.3, event.4, event.5));
    event
        .map(|(digest, profile, seq, reason, detail)| {
            let revision: String = conn.query_row(
                "SELECT revision FROM scheduling_policy_versions WHERE policy_digest = ?1",
                [digest],
                |r| r.get(0),
            )?;
            let version = load_scheduling_policy_version(conn, &revision)?
                .ok_or_else(|| StoreError::InvalidData("啟用策略不存在".into()))?;
            let profile: ProfileNameKind =
                serde_json::from_value(serde_json::Value::String(profile))?;
            let detail: serde_json::Value = serde_json::from_str(&detail)?;
            let previous_activated_seq = serde_json::from_value(
                detail
                    .get("previous_activated_seq")
                    .cloned()
                    .ok_or_else(|| StoreError::InvalidData("缺少前次啟用序號".into()))?,
            )?;
            Ok(SchedulingActivationRecord {
                version,
                profile,
                activated_seq: Seq(
                    u64::try_from(seq).map_err(|e| StoreError::InvalidData(e.to_string()))?
                ),
                previous_activated_seq,
                reason: NonEmptyString::new(&reason)
                    .map_err(|e| StoreError::InvalidData(e.to_string()))?,
            })
        })
        .transpose()
}

/// 依序號及選用的 claim 篩選調度事件。
pub fn load_scheduling_events(
    conn: &Connection,
    after: Option<Seq>,
    claim: Option<&ClaimId>,
) -> Result<Vec<thala_domain::scheduling::SchedulingEventRecord>, StoreError> {
    let after = after
        .map(|s| i64::try_from(s.0).map_err(|e| StoreError::InvalidData(e.to_string())))
        .transpose()?;
    let mut stmt = conn.prepare("SELECT kind, input_digest, reason, claim_id, job_id, attempt, successor_job_id, successor_attempt, policy_digest, profile, authorization_version, detail_json, recorded_unix, recorded_seq FROM scheduling_events WHERE (?1 IS NULL OR recorded_seq > ?1) AND (?2 IS NULL OR claim_id = ?2) ORDER BY recorded_seq")?;
    let mut rows = stmt.query(params![after, claim.map(|c| &c.0)])?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        let job: Option<String> = row.get(4)?;
        let attempt: Option<u32> = row.get(5)?;
        let successor: Option<String> = row.get(6)?;
        let successor_attempt: Option<u32> = row.get(7)?;
        let detail: String = row.get(11)?;
        let intent: thala_domain::scheduling::SchedulingEventIntent = serde_json::from_value(
            serde_json::json!({
                "kind": row.get::<_, String>(0)?, "input_digest": row.get::<_, String>(1)?,
                "reason": row.get::<_, String>(2)?, "claim": row.get::<_, Option<String>>(3)?,
                "job": job.zip(attempt).map(|(job, attempt)| serde_json::json!({"job": job, "attempt": attempt})),
                "successor": successor.zip(successor_attempt).map(|(job, attempt)| serde_json::json!({"job": job, "attempt": attempt})),
                "policy_digest": row.get::<_, Option<String>>(8)?, "profile": row.get::<_, Option<String>>(9)?,
                "authorization_version": row.get::<_, Option<u32>>(10)?, "detail": serde_json::from_str::<serde_json::Value>(&detail)?,
            }),
        )?;
        intent
            .validate()
            .map_err(|e| StoreError::InvalidData(e.to_string()))?;
        events.push(thala_domain::scheduling::SchedulingEventRecord {
            intent,
            recorded_unix: row.get(12)?,
            recorded_seq: Seq(row.get(13)?),
        });
    }
    Ok(events)
}

/// 依 claim 與版本列出到期且尚未處理的授權。
pub fn load_due_authorization_expiries(
    conn: &Connection,
    now_unix: u64,
) -> Result<Vec<(ClaimId, u32)>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT a.claim_id, a.version, a.content_json FROM authorization a
         JOIN claims c ON c.claim_id = a.claim_id
         WHERE c.closure_kind IS NULL AND NOT EXISTS (
           SELECT 1 FROM scheduling_events e WHERE e.claim_id = a.claim_id
             AND e.kind IN ('authorization_restored', 'authorization_restore_skipped')
             AND json_extract(e.detail_json, '$.expired_version') = a.version)
         ORDER BY a.claim_id, a.version",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut due = Vec::new();
    for row in rows {
        let (claim, version, content) = row?;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) else {
            continue;
        };
        let expiry = &value["expiry"];
        if expiry["restore"]["version"].as_u64().is_some()
            && expiry["expires_at_unix"]
                .as_u64()
                .is_some_and(|time| time <= now_unix)
        {
            due.push((ClaimId::from(claim), version));
        }
    }
    Ok(due)
}

/// 該 claim 的授權版本依 seq、版本號排序。Core 寫入指有 authorization_restored 事件，
/// 或有 authorization_changed 決定（核准子 claim 時補 allowance）。
fn load_claim_authorization_versions(
    conn: &Connection,
    claim: &ClaimId,
) -> Result<Vec<AuthorizationRevisionRecord>, StoreError> {
    // 還原和變更各取一次版本集合，未指定版本不算命中。
    // 遇到損壞的決定時保留原先 EXISTS 的停止位置，避免誤報命中之後的解析錯誤。
    let mut stmt = conn.prepare_cached(
        "SELECT a.created_seq, a.content_json,
           (a.version IN (SELECT e.authorization_version FROM scheduling_events e
                          WHERE e.claim_id = ?1 AND e.kind = 'authorization_restored')) IS TRUE
           OR CASE WHEN EXISTS(SELECT 1 FROM decisions WHERE claim_id = ?1
                               AND kind = 'authorization_changed' AND NOT json_valid(content_json))
              THEN EXISTS(SELECT 1 FROM decisions d WHERE d.claim_id = a.claim_id
                           AND d.kind = 'authorization_changed'
                           AND json_extract(d.content_json, '$.authorization_changed.version') = a.version)
              ELSE (a.version IN (SELECT json_extract(content_json, '$.authorization_changed.version')
                                  FROM decisions WHERE claim_id = ?1 AND kind = 'authorization_changed')) IS TRUE
              END
         FROM authorization a WHERE a.claim_id = ?1 ORDER BY a.created_seq, a.version",
    )?;
    let mut rows = stmt.query([claim.as_ref()])?;
    let mut versions = Vec::new();
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let content = text_column(row, 1)?;
        let automatic: bool = row.get(2)?;
        let seq = u64::try_from(seq)
            .map(Seq)
            .map_err(|_| StoreError::InvalidData("authorization created_seq 超出範圍".into()))?;
        let authorization = serde_json::from_str(&content)
            .map_err(|e| StoreError::InvalidData(format!("authorization 內容無法解析：{e}")))?;
        versions.push(AuthorizationRevisionRecord {
            seq,
            source: if automatic {
                AuthorizationRevisionSourceKind::Automatic
            } else {
                AuthorizationRevisionSourceKind::Explicit
            },
            authorization,
        });
    }
    Ok(versions)
}

/// 授權還原之後的版本來源（依 seq 排序）。沒有 scheduling_events 表（schema 低於 7）
/// 或該 claim 沒有 authorization_restored 事件時為空清單。
pub fn load_authorization_revisions(
    conn: &Connection,
    claim: &ClaimId,
) -> Result<Vec<AuthorizationRevisionRecord>, StoreError> {
    Ok(authorization_sources(conn, claim, false)?.0)
}

/// 已改版的子 claim 即使沒發生過到期還原，也要核對最新版本是否隨父授權收窄。
/// 只回傳這個判定，啟動中的 job 仍只在發生過還原時才使用整份修訂紀錄。
pub(super) fn authorization_sources(
    conn: &Connection,
    claim: &ClaimId,
    revised_child: bool,
) -> Result<(Vec<AuthorizationRevisionRecord>, bool), StoreError> {
    let has_events: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = 'scheduling_events')",
        [],
        |row| row.get(0),
    )?;
    if !has_events {
        return Ok((Vec::new(), false));
    }
    let restored: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM scheduling_events WHERE claim_id = ?1 AND kind = 'authorization_restored')",
        [claim.as_ref()],
        |row| row.get(0),
    )?;
    if !restored && !revised_child {
        return Ok((Vec::new(), false));
    }
    let records = authorization_history(conn, claim)?;
    let automatic = records
        .iter()
        .filter(|record| record.source != AuthorizationRevisionSourceKind::Parent)
        .max_by_key(|record| record.authorization.version)
        .is_some_and(|record| record.source == AuthorizationRevisionSourceKind::Automatic);
    Ok((if restored { records } else { Vec::new() }, automatic))
}

fn authorization_history(
    conn: &Connection,
    claim: &ClaimId,
) -> Result<Vec<AuthorizationRevisionRecord>, StoreError> {
    let mut records = load_claim_authorization_versions(conn, claim)?;
    let spawn = super::m5::load_spawn_record(conn, claim)?;
    let (Some(spawn), Some((first, rest))) = (spawn, records.split_first_mut()) else {
        return Ok(records);
    };
    let mut parents = load_claim_authorization_versions(conn, &spawn.parent)?;
    parents.retain_mut(|parent| {
        if parent.seq <= first.seq || parent.source == AuthorizationRevisionSourceKind::Automatic {
            return false;
        }
        parent.source = AuthorizationRevisionSourceKind::Parent;
        true
    });

    // 相鄰子版本之間的開區間互不重疊，每筆父版本只需判斷一次。
    let mut pending = parents.iter().peekable();
    let mut previous = first;
    for current in rest {
        while let Some(parent) = pending.next_if(|parent| parent.seq < current.seq) {
            if parent.seq <= previous.seq
                || current.source == AuthorizationRevisionSourceKind::Automatic
            {
                continue;
            }
            let mut derived = thala_domain::child_claim::rederive_child_authorization(
                &parent.authorization,
                &previous.authorization,
            );
            // 只改版號不算收窄。比對時各自對齊前後版本號。
            derived.version = previous.authorization.version;
            if derived == previous.authorization {
                continue;
            }
            derived.version = current.authorization.version;
            if derived == current.authorization {
                current.source = AuthorizationRevisionSourceKind::Automatic;
            }
        }
        previous = current;
    }
    // 同 seq 時，維持子版本在父版本之前，以及各自的版本順序。
    records.extend(parents);
    records.sort_by_key(|record| record.seq);
    Ok(records)
}
