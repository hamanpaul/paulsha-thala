//! 調度策略版本與啟用寫入。
use super::*;
use crate::facts;
use thala_domain::scheduling::{
    scheduling_activation_input_digest, ProfileNameKind, SchedulingEventIntent,
    SchedulingEventKind, SchedulingEventOutcome, SchedulingPolicyRecord,
};

/// 保存不可覆寫的調度策略版本。
pub fn record_scheduling_policy_version(
    conn: &rusqlite::Connection,
    policy: &SchedulingPolicyRecord,
    now_unix: u64,
) -> Result<bool, StoreError> {
    policy.validate().map_err(m5::refused)?;
    let digest = policy.digest().to_string();
    let content = String::from_utf8(canonical_json(policy))
        .map_err(|e| StoreError::InvalidData(e.to_string()))?;
    immediate(conn, |tx| {
        require_no_release_switch(tx)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT policy_digest FROM scheduling_policy_versions WHERE revision = ?1",
                [&policy.revision],
                |r| r.get(0),
            )
            .optional()?;
        match existing {
            Some(value) if value == digest => Ok(false),
            Some(_) => Err(m5::refused("同一 revision 的調度策略內容不同")),
            None => {
                let seq = allocate_seq(tx)?;
                let n = tx.execute("INSERT INTO scheduling_policy_versions(revision, policy_digest, schema_version, content_json, recorded_unix, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![policy.revision, digest, policy.schema_version, content, sqlite_units(now_unix, "recorded_unix")?, seq])?;
                witness_bump(tx, "scheduling_policy_versions", n)?;
                Ok(true)
            }
        }
    })
}
/// 以預期序號切換啟用策略。
pub fn activate_scheduling_policy(
    conn: &rusqlite::Connection,
    revision: &str,
    profile: ProfileNameKind,
    expected_active_seq: Option<Seq>,
    reason: &NonEmptyString,
    now_unix: u64,
) -> Result<SchedulingEventOutcome, StoreError> {
    immediate(conn, |tx| {
        require_no_release_switch(tx)?;
        let version = facts::load_scheduling_policy_version(tx, revision)?
            .ok_or_else(|| m5::refused("調度策略版本不存在"))?;
        let intent = SchedulingEventIntent {
            kind: SchedulingEventKind::PolicyActivated,
            input_digest: scheduling_activation_input_digest(
                version.policy_digest,
                profile,
                expected_active_seq,
            ),
            reason: reason.clone(),
            claim: None,
            job: None,
            successor: None,
            policy_digest: Some(version.policy_digest),
            profile: Some(profile),
            authorization_version: None,
            detail: serde_json::json!({"previous_activated_seq": expected_active_seq}),
        };
        insert_scheduling_event(tx, &intent, now_unix, || {
            let current: Option<i64> = tx.query_row(
                "SELECT max(recorded_seq) FROM scheduling_events WHERE kind = 'policy_activated'",
                [],
                |r| r.get(0),
            )?;
            let current = current
                .map(|s| {
                    u64::try_from(s)
                        .map(Seq)
                        .map_err(|e| StoreError::InvalidData(e.to_string()))
                })
                .transpose()?;
            if current != expected_active_seq {
                return Err(m5::refused("策略已被其他操作切換"));
            }
            Ok(())
        })
    })
}

// 同一交易內先比對主鍵內容，再執行插入前檢查與更新 witness。
fn insert_scheduling_event(
    tx: &Transaction<'_>,
    intent: &SchedulingEventIntent,
    now: u64,
    before_insert: impl FnOnce() -> Result<(), StoreError>,
) -> Result<SchedulingEventOutcome, StoreError> {
    intent.validate().map_err(m5::refused)?;
    let kind = crate::facts::m5::tag!(intent.kind)?;
    let input = intent.input_digest.to_string();
    let value = serde_json::to_value(intent)?;
    let claim = value["claim"].as_str();
    let job = value["job"]["job"].as_str();
    let attempt = value["job"]["attempt"].as_u64();
    let successor = value["successor"]["job"].as_str();
    let successor_attempt = value["successor"]["attempt"].as_u64();
    let digest = value["policy_digest"].as_str();
    let profile = value["profile"].as_str();
    let detail = intent.detail.to_string();
    let existing: Option<(i64, String)> = tx.query_row(
        "SELECT recorded_seq, json_object('claim', claim_id, 'job', job_id, 'attempt', attempt, 'successor', successor_job_id, 'successor_attempt', successor_attempt, 'policy_digest', policy_digest, 'profile', profile, 'authorization_version', authorization_version, 'detail', json(detail_json)) FROM scheduling_events WHERE kind = ?1 AND input_digest = ?2 AND reason = ?3",
        params![kind, input, intent.reason.as_str()], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    if let Some((seq, stored)) = existing {
        let expected = serde_json::json!({"claim": claim, "job": job, "attempt": attempt, "successor": successor, "successor_attempt": successor_attempt, "policy_digest": digest, "profile": profile, "authorization_version": intent.authorization_version, "detail": intent.detail});
        if serde_json::from_str::<serde_json::Value>(&stored)? != expected {
            return Err(m5::refused("調度事件主鍵內容不符"));
        }
        return Ok(SchedulingEventOutcome::Duplicate(Seq(u64::try_from(seq)
            .map_err(|e| {
            StoreError::InvalidData(e.to_string())
        })?)));
    }
    before_insert()?;
    let seq = allocate_seq(tx)?;
    let n = tx.execute("INSERT INTO scheduling_events(kind, input_digest, reason, claim_id, job_id, attempt, successor_job_id, successor_attempt, policy_digest, profile, authorization_version, detail_json, recorded_unix, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)", params![kind, input, intent.reason.as_str(), claim, job, attempt, successor, successor_attempt, digest, profile, intent.authorization_version, detail, sqlite_units(now, "recorded_unix")?, seq])?;
    witness_bump(tx, "scheduling_events", n)?;
    Ok(SchedulingEventOutcome::Inserted(Seq(
        u64::try_from(seq).map_err(|e| StoreError::InvalidData(e.to_string()))?
    )))
}

/// 在既有交易中記錄一般調度事件。
pub fn record_scheduling_event_tx(
    tx: &Transaction<'_>,
    intent: &SchedulingEventIntent,
    now_unix: u64,
) -> Result<SchedulingEventOutcome, StoreError> {
    if intent.kind == SchedulingEventKind::PolicyActivated {
        return Err(m5::refused("策略啟用必須使用啟用操作"));
    }
    insert_scheduling_event(tx, intent, now_unix, || {
        if let Some(claim) = &intent.claim {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1)",
                [&claim.0],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(m5::refused("claim 不存在"));
            }
            for job in [&intent.job, &intent.successor].into_iter().flatten() {
                let belongs: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1 AND attempt = ?2 AND claim_id = ?3)", params![job.job.0, job.attempt, claim.0], |r| r.get(0))?;
                if !belongs {
                    return Err(m5::refused("job 不屬於 claim"));
                }
            }
            if let Some(version) = intent.authorization_version {
                let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM authorization WHERE claim_id = ?1 AND version = ?2)", params![claim.0, version], |r| r.get(0))?;
                if !exists {
                    return Err(m5::refused("授權版本不存在"));
                }
            }
        }
        Ok(())
    })
}

/// 在獨立交易中記錄一般調度事件。
pub fn record_scheduling_event(
    conn: &rusqlite::Connection,
    intent: &SchedulingEventIntent,
    now_unix: u64,
) -> Result<SchedulingEventOutcome, StoreError> {
    immediate(conn, |tx| {
        require_no_release_switch(tx)?;
        record_scheduling_event_tx(tx, intent, now_unix)
    })
}
