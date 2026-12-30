//! CLI 只追加請求。Core 在每輪收取與對帳後，依序套用同一批請求。
use super::*;
use rusqlite::Connection;
use thala_domain::merge_queue::MergeQueueEvent;
use thala_domain::projection::{
    PauseKey, PausePendingRecord, PauseRecord, PauseRequestKind, PauseStateKind,
};

#[derive(Debug)]
pub struct PauseReceipt {
    pub changed: bool,
    pub active: Vec<PauseRecord>,
}

fn ids(scope: &PauseKey) -> [Option<&str>; 2] {
    match scope {
        PauseKey::Claim(id) => [Some(id.as_ref()), None],
        PauseKey::Repo(id) => [None, Some(id.as_ref())],
    }
}

fn schema(db: &Connection) -> Result<u32, StoreError> {
    Ok(db
        .prepare_cached("PRAGMA user_version")?
        .query_row([], |r| r.get(0))?)
}

/// 較舊版本尚無暫停。schema 8 起若無法讀表，必須拒絕推進。
pub fn is_paused(db: &Connection, claim: &ClaimId) -> Result<bool, StoreError> {
    if schema(db)? < 8 {
        return Ok(false);
    }
    Ok(db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM pauses WHERE closed_seq IS NULL AND applied_seq IS NOT NULL
        AND (claim_id=?1 OR repo=(SELECT repo FROM claims WHERE claim_id=?1)))",
        )?
        .query_row([claim.as_ref()], |row| row.get(0))?)
}

fn key(row: &rusqlite::Row<'_>) -> rusqlite::Result<PauseKey> {
    Ok(match row.get::<_, Option<String>>(0)? {
        Some(id) => PauseKey::Claim(id.into()),
        None => PauseKey::Repo(row.get::<_, String>(1)?.into()),
    })
}

/// claim 包含所屬 repo，repo 包含其中各張 claim。呼叫者可用同一讀取交易取得進度。
pub fn active(db: &Connection, scope: Option<&PauseKey>) -> Result<Vec<PauseRecord>, StoreError> {
    if schema(db)? < 8 {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare_cached(
        "SELECT p.claim_id,p.repo,p.opened_seq,p.opened_unix,p.opened_by,p.reason,p.applied_seq,p.applied_unix
        FROM pauses p WHERE p.closed_seq IS NULL AND (
        (?1 IS NULL AND ?2 IS NULL) OR p.claim_id=?1 OR p.repo=?2
        OR p.repo=(SELECT repo FROM claims WHERE claim_id=?1)
        OR p.claim_id IN (SELECT claim_id FROM claims WHERE repo=?2))
        ORDER BY p.opened_seq",
    )?;

    let mut rows = stmt.query(scope.map_or([None, None], ids))?;
    let mut records = Vec::new();
    while let Some(r) = rows.next()? {
        let scope = key(r)?;
        let pending = pending(db, &scope)?;
        let applied_seq = r.get::<_, Option<u64>>(6)?.map(Seq);
        let reason = r.get::<_, Option<String>>(5)?;
        let state = if applied_seq.is_none() {
            PauseStateKind::Queued
        } else if pending.is_empty() {
            PauseStateKind::Paused
        } else {
            PauseStateKind::Waiting
        };
        records.push(PauseRecord {
            scope,
            state,
            pending,
            applied_seq,
            action: if reason.is_some() {
                PauseRequestKind::Pause
            } else {
                PauseRequestKind::Resume
            },
            reason,
            opened_seq: Seq(r.get(2)?),
            opened_unix: r.get(3)?,
            opened_by: r.get(4)?,
            applied_unix: r.get(7)?,
        });
    }
    Ok(records)
}

pub fn pending(db: &Connection, scope: &PauseKey) -> Result<PausePendingRecord, StoreError> {
    let mut jobs: Vec<JobRef> = db
        .prepare_cached(
            "SELECT job_id,attempt FROM jobs JOIN claims USING (claim_id)
        WHERE (claim_id=?1 OR repo=?2) AND ((state='launched' AND terminal_collected=0)
        OR (state='ready' AND launch_pending_seq IS NOT NULL)) ORDER BY job_id,attempt",
        )?
        .query_map(ids(scope), job_ref)?
        .collect::<Result<_, _>>()?;
    // 已採用但還沒保存 ref 的 job 仍在完成目前步驟。只為這些 claim 讀取
    // plan 與授權，避免正常查詢逐張載入 repo 的歷史。
    let mut saving = db.prepare_cached(
        "SELECT DISTINCT c.claim_id FROM candidates c JOIN claims t USING (claim_id)
         WHERE (c.claim_id=?1 OR t.repo=?2) AND t.closure_kind IS NULL
           AND c.kind='git' AND c.accepted_job_id IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM candidate_refs r WHERE r.candidate_id=c.candidate_id)",
    )?;
    for id in saving.query_map(ids(scope), |r| r.get::<_, String>(0))? {
        let facts = crate::facts::load_claim_facts_in_transaction(db, &id?.into())?;
        jobs.extend(thala_domain::next_step::jobs_awaiting_candidate_ref(&facts).cloned());
    }
    let git_operations = db
        .prepare_cached(
            "SELECT operation_id FROM git_operations g
        JOIN claims c USING (claim_id)
        WHERE (c.claim_id=?1 OR c.repo=?2) AND g.result_kind IS NULL ORDER BY operation_id",
        )?
        .query_map(ids(scope), |r| {
            Ok(OperationId::from(r.get::<_, String>(0)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(PausePendingRecord {
        jobs,
        git_operations,
    })
}

fn job_ref(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobRef> {
    Ok(JobRef {
        job: r.get::<_, String>(0)?.into(),
        attempt: r.get(1)?,
    })
}

/// 先收集再改寫，避免一邊走訪資料列一邊異動同一個索引。啟動中由復原流程對帳。
fn release_ready(tx: &Transaction<'_>, scope: &PauseKey, now: u64) -> Result<(), StoreError> {
    let ready = tx.prepare("SELECT job_id,attempt FROM jobs JOIN claims USING (claim_id)
        WHERE (claim_id=?1 OR repo=?2) AND state='ready' AND is_current=1 AND launch_pending_seq IS NULL
        ORDER BY job_id,attempt")?.query_map(ids(scope), job_ref)?.collect::<Result<Vec<_>,_>>()?;
    for job in ready {
        supersede_ready_job_tx(tx, &job, now)?;
    }
    let queued = tx
        .prepare(
            "SELECT repo,target_branch,claim_id FROM merge_queue
        WHERE claim_id=?1 OR repo=?2 ORDER BY ready_seq",
        )?
        .query_map(ids(scope), |r| {
            Ok((
                merge_queue::key_for(r.get::<_, String>(0)?.into(), r.get::<_, String>(1)?.into()),
                ClaimId::from(r.get::<_, String>(2)?),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (key, claim) in queued {
        merge_queue::apply(tx, &key, &MergeQueueEvent::ClaimNotReady(claim))?;
    }
    Ok(())
}

pub fn pause(
    db: &Connection,
    scope: &PauseKey,
    actor: &str,
    reason: &str,
) -> Result<PauseReceipt, StoreError> {
    if reason.trim().is_empty()
        || reason.chars().count() > 256
        || reason.chars().any(char::is_control)
    {
        return Err(StoreError::InvalidData(
            "暫停理由須有 1 到 256 個字且不含控制字元".into(),
        ));
    }
    enqueue(db, scope, actor, Some(reason.trim()), None)
}

pub fn resume(
    db: &Connection,
    scope: &PauseKey,
    actor: &str,
    expect: Option<Seq>,
) -> Result<PauseReceipt, StoreError> {
    enqueue(db, scope, actor, None, expect)
}

// repo 登記由持有既有設定鎖的 CLI 核對，空 repo 也可以先暫停。
fn enqueue(
    db: &Connection,
    scope: &PauseKey,
    actor: &str,
    reason: Option<&str>,
    expect: Option<Seq>,
) -> Result<PauseReceipt, StoreError> {
    immediate(db, |tx| {
        require_no_release_switch(tx)?;
        let version = schema(tx)?;
        if version < 8 {
            return Err(StoreError::SchemaNeedsMigration {
                db: version,
                required: 8,
            });
        }
        let claim = match scope {
            PauseKey::Claim(id) => {
                let closed = tx
                    .query_row(
                        "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id=?1",
                        [id.as_ref()],
                        |r| r.get::<_, bool>(0),
                    )
                    .optional()?;
                if closed.is_none() || (reason.is_some() && closed == Some(true)) {
                    return Err(StoreError::InvalidData("claim 不存在或已結案".into()));
                }
                Some(id)
            }
            PauseKey::Repo(_) => None,
        };

        let [id, repo] = ids(scope);
        let last = tx
            .query_row(
                "SELECT opened_seq,reason IS NOT NULL FROM pauses
            WHERE closed_seq IS NULL AND (claim_id=?1 OR repo=?2)
            ORDER BY opened_seq DESC LIMIT 1",
                params![id, repo],
                |r| Ok((Seq(r.get(0)?), r.get::<_, bool>(1)?)),
            )
            .optional()?;
        if let (Some((old, true)), Some(expected)) = (last, expect) {
            if old != expected {
                return Err(StoreError::InvalidData("暫停序號已變更".into()));
            }
        }
        let changed = reason.is_some() != last.is_some_and(|(_, pause)| pause);
        if changed {
            let now = current_unix_seconds();
            let seq = allocate_seq(tx)?;
            witness_bump(
                tx,
                "pauses",
                tx.execute(
                    "INSERT INTO pauses
                (claim_id,repo,opened_seq,opened_unix,opened_by,reason) VALUES (?1,?2,?3,?4,?5,?6)",
                    params![id, repo, seq, now, actor, reason],
                )?,
            )?;
            notify(tx, claim, now)?;
        }
        Ok(PauseReceipt {
            changed,
            active: active(tx, Some(scope))?,
        })
    })
}

fn notify(tx: &Transaction<'_>, claim: Option<&ClaimId>, now: u64) -> Result<(), StoreError> {
    insert_notification_tx(
        tx,
        claim,
        NotificationKind::NextStepChanged,
        current_facts_seq(tx)?,
        now,
    )
}

/// 每輪一次。沒有待處理的請求時只讀取，不占用 SQLite 寫鎖。
pub fn apply_queued(db: &Connection) -> Result<(), StoreError> {
    if schema(db)? < 8 || !db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM pauses WHERE applied_seq IS NULL AND closed_seq IS NULL)"
    )?.query_row([],|r|r.get::<_,bool>(0))? {
        return Ok(());
    }
    immediate(db, |tx| {
        match require_no_release_switch(tx) {
            Err(StoreError::ReleaseSwitchInProgress) => return Ok(()),
            other => other?,
        }
        let queued = tx
            .prepare(
                "SELECT claim_id,repo,opened_seq,reason IS NOT NULL FROM pauses
            WHERE applied_seq IS NULL AND closed_seq IS NULL ORDER BY opened_seq",
            )?
            .query_map([], |r| {
                Ok((key(r)?, r.get::<_, i64>(2)?, r.get::<_, bool>(3)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let now = current_unix_seconds();
        let mut held = BTreeSet::new();
        for (scope, request, pause) in queued {
            let seq = allocate_seq(tx)?;
            if pause {
                held.insert(scope.clone());
            } else {
                held.remove(&scope);
                let [id, repo] = ids(&scope);
                tx.execute(
                    "UPDATE pauses SET closed_seq=?3 WHERE applied_seq IS NOT NULL
                    AND closed_seq IS NULL AND (claim_id=?1 OR repo=?2)",
                    params![id, repo, seq],
                )?;
            }
            tx.execute(
                "UPDATE pauses SET applied_seq=?2,applied_unix=?3,
                closed_seq=CASE WHEN reason IS NULL THEN ?2 END WHERE opened_seq=?1",
                params![request, seq, now],
            )?;
            notify(
                tx,
                match &scope {
                    PauseKey::Claim(id) => Some(id),
                    PauseKey::Repo(_) => None,
                },
                now,
            )?;
        }
        // 同批已恢復者不撤銷預留，也不改變原合併位置。
        for scope in held {
            release_ready(tx, &scope, now)?;
        }
        Ok(())
    })
}

pub(super) fn close_claim(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    seq: i64,
) -> Result<(), StoreError> {
    if schema(tx)? >= 8 {
        tx.execute(
            "UPDATE pauses SET closed_seq=?2 WHERE claim_id=?1 AND closed_seq IS NULL",
            params![claim.as_ref(), seq],
        )?;
    }
    Ok(())
}
