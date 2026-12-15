//! 調度策略版本與啟用寫入。
use super::*;
use crate::facts;
use thala_domain::scheduling::{
    scheduling_activation_input_digest, ProfileNameKind, SchedulingEventOutcome,
    SchedulingPolicyRecord,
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
        let input =
            scheduling_activation_input_digest(version.policy_digest, profile, expected_active_seq)
                .to_string();
        let profile = crate::facts::m5::tag!(profile)?;
        let detail = serde_json::json!({"previous_activated_seq": expected_active_seq}).to_string();
        let existing: Option<(i64, String, String, String, bool)> = tx.query_row("SELECT recorded_seq, policy_digest, profile, detail_json, (claim_id IS NULL AND job_id IS NULL AND attempt IS NULL AND successor_job_id IS NULL AND successor_attempt IS NULL AND authorization_version IS NULL) FROM scheduling_events WHERE kind = 'policy_activated' AND input_digest = ?1 AND reason = ?2", params![input, reason.as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).optional()?;
        if let Some((seq, digest, old_profile, old_detail, empty_fields)) = existing {
            if !empty_fields
                || digest != version.policy_digest.to_string()
                || old_profile != profile
                || serde_json::from_str::<serde_json::Value>(&old_detail)?
                    != serde_json::from_str::<serde_json::Value>(&detail)?
            {
                return Err(m5::refused("調度事件主鍵內容不符"));
            }
            return Ok(SchedulingEventOutcome::Duplicate(Seq(u64::try_from(seq)
                .map_err(|e| {
                StoreError::InvalidData(e.to_string())
            })?)));
        }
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
        insert_activation(
            tx,
            &input,
            reason,
            &version.policy_digest.to_string(),
            &profile,
            &detail,
            now_unix,
        )
    })
}
fn insert_activation(
    tx: &Transaction<'_>,
    input: &str,
    reason: &NonEmptyString,
    digest: &str,
    profile: &str,
    detail: &str,
    now: u64,
) -> Result<SchedulingEventOutcome, StoreError> {
    let seq = allocate_seq(tx)?;
    let n = tx.execute("INSERT INTO scheduling_events(kind, input_digest, reason, policy_digest, profile, detail_json, recorded_unix, recorded_seq) VALUES ('policy_activated', ?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![input, reason.as_str(), digest, profile, detail, sqlite_units(now, "recorded_unix")?, seq])?;
    witness_bump(tx, "scheduling_events", n)?;
    Ok(SchedulingEventOutcome::Inserted(Seq(
        u64::try_from(seq).map_err(|e| StoreError::InvalidData(e.to_string()))?
    )))
}
