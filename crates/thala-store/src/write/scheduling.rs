//! 調度策略版本與啟用寫入。
use super::*;
use crate::facts;
use thala_domain::scheduling::{
    scheduling_activation_input_digest, scheduling_deactivation_input_digest, ProfileNameKind,
    SchedulingEventIntent, SchedulingEventKind, SchedulingEventOutcome, SchedulingPolicyRecord,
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
            let current = facts::load_scheduling_state_seq(tx)?;
            if current != expected_active_seq {
                return Err(m5::refused("策略已被其他操作切換"));
            }
            Ok(())
        })
    })
}
/// 以預期狀態序號停用目前啟用的策略；停用後回到沒有策略的行為。
pub fn deactivate_scheduling_policy(
    conn: &rusqlite::Connection,
    expected_state_seq: Seq,
    reason: &NonEmptyString,
    now_unix: u64,
) -> Result<SchedulingEventOutcome, StoreError> {
    immediate(conn, |tx| {
        require_no_release_switch(tx)?;
        let input_digest = scheduling_deactivation_input_digest(expected_state_seq);
        // 重送時目前狀態已是該停用事件，因此從事件本身取得被停用的策略與 profile。
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT policy_digest, profile FROM scheduling_events WHERE kind = 'policy_deactivated' AND input_digest = ?1 AND reason = ?2",
                params![input_digest.to_string(), reason.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (digest, profile) = match existing {
            Some(found) => found,
            None => {
                let active = facts::load_active_scheduling_policy(tx)?
                    .ok_or_else(|| m5::refused("目前沒有啟用的調度策略"))?;
                (
                    active.version.policy_digest.to_string(),
                    serde_json::to_value(active.profile)?
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            }
        };
        let intent = SchedulingEventIntent {
            kind: SchedulingEventKind::PolicyDeactivated,
            input_digest,
            reason: reason.clone(),
            claim: None,
            job: None,
            successor: None,
            policy_digest: Some(serde_json::from_value(serde_json::Value::String(digest))?),
            profile: Some(serde_json::from_value(serde_json::Value::String(profile))?),
            authorization_version: None,
            detail: serde_json::json!({"expected_state_seq": expected_state_seq}),
        };
        insert_scheduling_event(tx, &intent, now_unix, || {
            if facts::load_scheduling_state_seq(tx)? != Some(expected_state_seq) {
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
    if matches!(
        intent.kind,
        SchedulingEventKind::PolicyActivated | SchedulingEventKind::PolicyDeactivated
    ) {
        return Err(m5::refused("策略啟用與停用必須使用專用操作"));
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

/// 重選結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReselectOutcome {
    /// 舊預留已釋放，並已派出後繼 job。
    Reselected(JobRef),
    /// 舊預留已釋放，沒有建立後繼；附上派工被拒的原因（沒有可歸類原因時為 None）。
    Waiting(Option<DispatchRefusalKind>),
    /// 舊 job 已不符合重選條件或準備已過期；沒有寫入任何列。
    Stale,
}

fn refusal_tag(kind: DispatchRefusalKind) -> &'static str {
    match kind {
        DispatchRefusalKind::LaunchGateClosed => "launch_gate_closed",
        DispatchRefusalKind::SlotUsageUnavailable => "slot_usage_unavailable",
        DispatchRefusalKind::ProviderUnclassified => "provider_unclassified",
        DispatchRefusalKind::GlobalFull => "global_full",
        DispatchRefusalKind::ProviderFull => "provider_full",
        DispatchRefusalKind::SubscriptionSlotsFull => "subscription_slots_full",
        DispatchRefusalKind::WorktreeFull => "worktree_full",
        DispatchRefusalKind::QuotaRefused => "quota_refused",
        DispatchRefusalKind::PreparationStale => "preparation_stale",
    }
}

fn refusal_from_tag(tag: &str) -> Option<DispatchRefusalKind> {
    [
        DispatchRefusalKind::LaunchGateClosed,
        DispatchRefusalKind::SlotUsageUnavailable,
        DispatchRefusalKind::ProviderUnclassified,
        DispatchRefusalKind::GlobalFull,
        DispatchRefusalKind::ProviderFull,
        DispatchRefusalKind::SubscriptionSlotsFull,
        DispatchRefusalKind::WorktreeFull,
        DispatchRefusalKind::QuotaRefused,
        DispatchRefusalKind::PreparationStale,
    ]
    .into_iter()
    .find(|kind| refusal_tag(*kind) == tag)
}

/// 讀取以指定舊 job 為對象、已記錄的重選結果事件（Reselected 或 SelectionWaiting）。
pub fn load_reselect_event_for_job(
    conn: &rusqlite::Connection,
    job: &JobRef,
) -> Result<Option<SchedulingEventIntent>, StoreError> {
    let row: Option<(String, Option<String>, Option<u32>, String)> = conn
        .query_row(
            "SELECT kind, successor_job_id, successor_attempt, detail_json FROM scheduling_events
             WHERE job_id = ?1 AND attempt = ?2 AND kind IN ('reselected', 'selection_waiting')
             ORDER BY recorded_seq LIMIT 1",
            params![job.job.as_ref(), job.attempt],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((kind, successor, attempt, detail)) = row else {
        return Ok(None);
    };
    let kind: SchedulingEventKind = serde_json::from_value(serde_json::Value::String(kind))?;
    Ok(Some(SchedulingEventIntent {
        kind,
        input_digest: Digest::of(&("reselect", job)),
        reason: NonEmptyString::new("reselect")
            .map_err(|e| StoreError::InvalidData(e.to_string()))?,
        claim: None,
        job: Some(job.clone()),
        successor: successor.zip(attempt).map(|(job, attempt)| JobRef {
            job: thala_domain::ids::JobId::from(job),
            attempt,
        }),
        policy_digest: None,
        profile: None,
        authorization_version: None,
        detail: serde_json::from_str(&detail)?,
    }))
}

fn replay_reselect(event: SchedulingEventIntent) -> Result<ReselectOutcome, StoreError> {
    match (event.kind, event.successor) {
        (SchedulingEventKind::Reselected, Some(successor)) => {
            Ok(ReselectOutcome::Reselected(successor))
        }
        (SchedulingEventKind::SelectionWaiting, None) => Ok(ReselectOutcome::Waiting(
            event
                .detail
                .get("refusal")
                .and_then(|value| value.as_str())
                .and_then(refusal_from_tag),
        )),
        _ => Err(StoreError::InvalidData("重選事件內容不一致".into())),
    }
}

/// Ready job 預留後策略或授權改變時，在同一個 Immediate 交易內釋放舊預留並（可選）派出後繼。
///
/// 舊 job 必須是 current Ready、沒有 launch pending，且 `ready_reselect_reason` 為 Some，否則回
/// `Stale` 且不寫任何列。後繼為 None 代表本輪沒有可派的 ReadyJob。派工被拒或沒有後繼時，只提交
/// 釋放與 SelectionWaiting 事件。同一舊 JobRef 重送時回傳已記錄的結果，不再派工。
/// 不論有沒有後繼，準備時的策略與授權序號都必須仍是最新，否則回 `Stale` 且不寫任何列。
#[allow(clippy::too_many_arguments)]
pub fn reselect_ready_job(
    connection: &rusqlite::Connection,
    old: &JobRef,
    successor: Option<&DispatchRecord>,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&thala_domain::resource::FallbackTrace>,
    quota_reservation_pct: &std::collections::BTreeMap<thala_domain::persona::Persona, u8>,
    diagnostic: Option<&DerivedViewRecord>,
    weekly_quota_ttl_secs: u64,
    configured_limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
    preparation: &DispatchPreparationRecord,
) -> Result<ReselectOutcome, StoreError> {
    immediate(connection, |tx| {
        if let Some(event) = load_reselect_event_for_job(tx, old)? {
            return replay_reselect(event);
        }
        let row: Option<(String, String, i64, Option<i64>)> = tx
            .query_row(
                "SELECT claim_id, state, is_current, launch_pending_seq FROM jobs
                 WHERE job_id = ?1 AND attempt = ?2",
                params![old.job.as_ref(), old.attempt],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((claim, state, is_current, pending)) = row else {
            return Ok(ReselectOutcome::Stale);
        };
        if state != "ready" || is_current != 1 || pending.is_some() {
            return Ok(ReselectOutcome::Stale);
        }
        let claim = ClaimId::from(claim);
        if super::pauses::is_paused(tx, &claim)? {
            return Ok(ReselectOutcome::Stale);
        }
        let Some((reason, facts)) = ready_reselect_reason_tx(tx, &claim, old)? else {
            return Ok(ReselectOutcome::Stale);
        };
        if let Some(record) = successor {
            if record.job.claim != claim {
                return Err(StoreError::InvalidData(
                    "重選後繼不屬於舊 job 的 claim".into(),
                ));
            }
        }
        // 沒有後繼也是依準備時的策略與授權推導出的結論，同樣必須核對。
        if preparation_is_stale_tx(tx, preparation, facts.authorization_latest_seq)? {
            return Ok(ReselectOutcome::Stale);
        }
        supersede_ready_job_tx(tx, old, now)?;

        let args = successor.map(|record| DispatchArgs {
            record,
            worktree_capacity,
            now,
            api_profile,
            api_reserve_per_job,
            selection_trace,
            quota_reservation_pct,
            diagnostic,
            weekly_quota_ttl_secs,
            configured_limits,
            provider_of_model,
            preparation: Some(preparation),
        });
        let (refusal_text, refusal) = match args {
            None => ("no_successor", None),
            Some(args) => {
                let report = dispatch_job_tx(tx, &args)?;
                match (report.outcome, report.refusal) {
                    (DispatchOutcome::Dispatched, _) => {
                        let successor = &args.record.job.r#ref;
                        record_reselect_event_tx(
                            tx,
                            &facts,
                            old,
                            Some(successor),
                            &reason,
                            serde_json::json!({}),
                            now,
                        )?;
                        return Ok(ReselectOutcome::Reselected(successor.clone()));
                    }
                    (
                        DispatchOutcome::CapacityFull,
                        Some(DispatchRefusalKind::PreparationStale),
                    ) => {
                        return Err(StoreError::InvalidData(
                            "重選的準備核對在同一交易內不應過期".into(),
                        ));
                    }
                    (DispatchOutcome::CapacityFull, Some(kind)) => (refusal_tag(kind), Some(kind)),
                    (DispatchOutcome::StageOccupied, _) => ("stage_occupied", None),
                    (DispatchOutcome::BudgetExhausted, _) => ("budget_exhausted", None),
                    (DispatchOutcome::CapacityFull, None)
                    | (DispatchOutcome::AlreadyDispatched, _) => {
                        return Err(StoreError::InvalidData(
                            "重選後繼派工結果不可歸類，整筆回滾".into(),
                        ));
                    }
                }
            }
        };
        record_reselect_event_tx(
            tx,
            &facts,
            old,
            None,
            &reason,
            serde_json::json!({"refusal": refusal.map(refusal_tag), "reason": refusal_text}),
            now,
        )?;
        Ok(ReselectOutcome::Waiting(refusal))
    })
}

fn record_reselect_event_tx(
    tx: &Transaction<'_>,
    facts: &thala_domain::facts::ClaimFacts,
    old: &JobRef,
    successor: Option<&JobRef>,
    reason: &thala_domain::job::ReadyReselectReason,
    mut detail: serde_json::Value,
    now: u64,
) -> Result<(), StoreError> {
    let (tag, why) = match reason {
        thala_domain::job::ReadyReselectReason::PolicyActivated { .. } => {
            ("policy_activated", "reselect:policy_activated")
        }
        thala_domain::job::ReadyReselectReason::AuthorizationRevised { .. } => {
            ("authorization_revised", "reselect:authorization_revised")
        }
    };
    detail["cause"] = serde_json::json!(tag);
    let intent = SchedulingEventIntent {
        kind: if successor.is_some() {
            SchedulingEventKind::Reselected
        } else {
            SchedulingEventKind::SelectionWaiting
        },
        input_digest: Digest::of(&("reselect", old)),
        reason: NonEmptyString::new(why).map_err(|e| StoreError::InvalidData(e.to_string()))?,
        claim: Some(facts.claim.id.clone()),
        job: Some(old.clone()),
        successor: successor.cloned(),
        policy_digest: facts.scheduling.as_ref().map(|s| s.policy_digest),
        profile: facts.scheduling.as_ref().map(|s| s.profile),
        authorization_version: Some(facts.authorization_latest_version),
        detail,
    };
    record_scheduling_event_tx(tx, &intent, now)?;
    Ok(())
}

/// 到期授權的處理結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationRestoreOutcome {
    /// 已新增還原版本。
    Restored(u32),
    /// 最新版本已改變，無須還原。
    Skipped(u32),
    /// 尚未到期或已處理。
    Unchanged,
}

/// 讀取指定版本的授權內容；版本不存在回 `None`。
fn load_authorization_version(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    version: u32,
) -> Result<Option<Authorization>, StoreError> {
    let content: Option<String> = tx
        .query_row(
            "SELECT content_json FROM authorization WHERE claim_id = ?1 AND version = ?2",
            params![claim.as_ref(), version],
            |r| r.get(0),
        )
        .optional()?;
    content
        .map(|content| serde_json::from_str(&content).map_err(StoreError::from))
        .transpose()
}

/// 讀取還原目標：必須存在而且本身沒有 expiry。
fn load_restore_target(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    target: u32,
) -> Result<Authorization, StoreError> {
    let restored = load_authorization_version(tx, claim, target)?
        .ok_or_else(|| m5::refused("還原目標不存在"))?;
    if restored.expiry.is_some() {
        return Err(m5::refused("還原目標不可帶到期條件"));
    }
    Ok(restored)
}

/// 帶 expiry 的授權只有在到期後確實能還原時才可寫入，否則 claim 會因無法還原且已到期而卡住。
pub(super) fn require_restorable_expiry_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    use thala_domain::authorization::AuthorizationRestoreKind;
    let Some(expiry) = &authorization.expiry else {
        return Ok(());
    };
    let has_version = facts::m5::latest_authorization(tx, claim)?.is_some();
    let parent: Option<String> = tx
        .query_row(
            "SELECT parent_claim_id FROM claims WHERE claim_id = ?1",
            [claim.as_ref()],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    // spawn 交易先寫子授權 v1，後寫 child_claim_spawns；送件建立的 claim 沒有 parent。
    let spawning_child = !has_version && parent.is_some();
    if !has_version && !spawning_child {
        return Err(m5::refused(
            "新送件不可帶到期條件：沒有可還原的版本，請先送件，再用 --revise-authorization 修訂",
        ));
    }
    match expiry.restore {
        AuthorizationRestoreKind::WithParent => {
            let spawned: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM child_claim_spawns WHERE child_claim_id = ?1)",
                [claim.as_ref()],
                |r| r.get(0),
            )?;
            if !spawned && !spawning_child {
                return Err(m5::refused(
                    "到期條件 with_parent 只適用於子 claim：此 claim 沒有 spawn 紀錄，不會有人還原它",
                ));
            }
        }
        AuthorizationRestoreKind::Version(target) => {
            let restored = load_restore_target(tx, claim, target)?;
            m5::require_measurement_authorization(tx, &restored)?;
        }
    }
    if authorization.expired_at(current_unix_seconds()) {
        return Err(m5::refused("到期時間已過或等於現在"));
    }
    Ok(())
}

/// 在同一交易中檢查到期狀態、還原授權並記錄事件。
pub fn restore_expired_authorization(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    expired_version: u32,
    now_unix: u64,
) -> Result<AuthorizationRestoreOutcome, StoreError> {
    use thala_domain::authorization::AuthorizationRestoreKind;
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        if !facts::load_due_authorization_expiries(tx, now_unix)?
            .contains(&(claim.clone(), expired_version))
        {
            return Ok(AuthorizationRestoreOutcome::Unchanged);
        }
        let (latest, _) =
            facts::m5::latest_authorization(tx, claim)?.ok_or_else(|| m5::refused("授權不存在"))?;
        if latest != expired_version {
            record_authorization_restore_event(
                tx,
                claim,
                expired_version,
                latest,
                SchedulingEventKind::AuthorizationRestoreSkipped,
                serde_json::json!({"expired_version": expired_version}),
                now_unix,
            )?;
            return Ok(AuthorizationRestoreOutcome::Skipped(latest));
        }
        let authorization = load_authorization_version(tx, claim, expired_version)?
            .ok_or_else(|| m5::refused("授權不存在"))?;
        let Some(AuthorizationRestoreKind::Version(target)) =
            authorization.expiry.map(|expiry| expiry.restore)
        else {
            return Err(m5::refused("還原目標無效"));
        };
        let mut restored = load_restore_target(tx, claim, target)?;
        let version = latest
            .checked_add(1)
            .ok_or_else(|| m5::refused("授權版本溢位"))?;
        restored.version = version;
        let before = current_facts_seq(tx)?.0;
        insert_authorization_version_tx(tx, claim, version, &restored)?;
        let mut stmt = tx.prepare("SELECT a.claim_id, a.version, c.parent_claim_id FROM authorization a JOIN claims c ON c.claim_id = a.claim_id WHERE a.created_seq > ?1 ORDER BY a.created_seq")?;
        let rows = stmt
            .query_map(
                [i64::try_from(before).map_err(|e| StoreError::InvalidData(e.to_string()))?],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u32>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for (id, new_version, parent) in rows {
            let event_claim = ClaimId::from(id);
            let (old_version, detail) = if &event_claim == claim {
                (
                    expired_version,
                    serde_json::json!({"expired_version": expired_version, "restored_from": target}),
                )
            } else {
                let old = new_version
                    .checked_sub(1)
                    .ok_or_else(|| m5::refused("子授權版本無效"))?;
                let parent = parent.ok_or_else(|| m5::refused("子授權缺少父 claim"))?;
                let parent_version: u32 = tx.query_row(
                    "SELECT max(version) FROM authorization WHERE claim_id = ?1",
                    [&parent],
                    |r| r.get(0),
                )?;
                (
                    old,
                    serde_json::json!({"expired_version": old, "parent": parent, "parent_version": parent_version}),
                )
            };
            record_authorization_restore_event(
                tx,
                &event_claim,
                old_version,
                new_version,
                SchedulingEventKind::AuthorizationRestored,
                detail,
                now_unix,
            )?;
        }
        insert_notification_tx(
            tx,
            Some(claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            now_unix,
        )?;
        Ok(AuthorizationRestoreOutcome::Restored(version))
    })
}

fn record_authorization_restore_event(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    expired_version: u32,
    version: u32,
    kind: SchedulingEventKind,
    detail: serde_json::Value,
    now: u64,
) -> Result<(), StoreError> {
    let intent = SchedulingEventIntent {
        kind,
        input_digest: Digest::of(&("authorization_expired", claim, expired_version)),
        reason: NonEmptyString::new("authorization_expired")
            .map_err(|e| StoreError::InvalidData(e.to_string()))?,
        claim: Some(claim.clone()),
        job: None,
        successor: None,
        policy_digest: None,
        profile: None,
        authorization_version: Some(version),
        detail,
    };
    record_scheduling_event_tx(tx, &intent, now)?;
    Ok(())
}
