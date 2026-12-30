//! 暫停與派工、啟動、合併意圖共用 SQLite 寫入順序。Git 與程序都在交易外執行。
use super::*;
use rusqlite::Connection;
use thala_domain::merge_queue::MergeQueueEvent;
use thala_domain::projection::{PauseKey, PauseRecord};

#[derive(Debug, PartialEq, Eq)]
pub struct PausePendingRecord {
    pub jobs: Vec<JobRef>,
    pub merges: Vec<OperationId>,
}

#[derive(Debug)]
pub struct PauseReceipt {
    pub changed: bool,
    pub active: Vec<PauseRecord>,
    pub pending: PausePendingRecord,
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
            "SELECT EXISTS(SELECT 1 FROM pauses WHERE closed_seq IS NULL
        AND (claim_id=?1 OR repo=(SELECT repo FROM claims WHERE claim_id=?1)))",
        )?
        .query_row([claim.as_ref()], |row| row.get(0))?)
}

pub(super) fn require_running(db: &Connection, claim: &ClaimId) -> Result<(), StoreError> {
    if is_paused(db, claim)? {
        return Err(StoreError::ClaimPaused);
    }
    Ok(())
}

/// 離列後即使已經恢復，舊的合併請求也不能沿用原本的隊首資格。
pub fn merge_interrupted(
    db: &Connection,
    claim: &ClaimId,
    requested: Seq,
) -> Result<bool, StoreError> {
    if schema(db)? < 8 {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pauses WHERE (closed_seq IS NULL OR opened_seq >= ?2)
         AND (claim_id=?1 OR repo=(SELECT repo FROM claims WHERE claim_id=?1)))",
        params![claim.as_ref(), requested.0],
        |r| r.get(0),
    )?)
}

/// claim 包含所屬 repo，repo 包含其中各張 claim。呼叫者可用同一讀取交易取得進度。
pub fn active(db: &Connection, scope: Option<&PauseKey>) -> Result<Vec<PauseRecord>, StoreError> {
    if schema(db)? < 8 {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare_cached(
        "SELECT p.claim_id,p.repo,p.opened_seq,p.opened_unix,p.opened_by,p.reason
        FROM pauses p WHERE p.closed_seq IS NULL AND (
        (?1 IS NULL AND ?2 IS NULL) OR p.claim_id=?1 OR p.repo=?2
        OR p.repo=(SELECT repo FROM claims WHERE claim_id=?1)
        OR p.claim_id IN (SELECT claim_id FROM claims WHERE repo=?2))
        ORDER BY p.opened_seq",
    )?;
    let rows = stmt.query_map(scope.map_or([None, None], ids), read)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<PauseRecord> {
    Ok(PauseRecord {
        scope: match r.get::<_, Option<String>>(0)? {
            Some(id) => PauseKey::Claim(id.into()),
            None => PauseKey::Repo(r.get::<_, String>(1)?.into()),
        },
        opened_seq: Seq(r.get(2)?),
        opened_unix: r.get(3)?,
        opened_by: r.get(4)?,
        reason: r.get(5)?,
    })
}

/// 同一個 snapshot 一次列出受影響的未結案 claim，包含尚未產生第一份投影的收件。
pub fn open_claims(
    db: &Connection,
    claim: Option<&ClaimId>,
) -> Result<BTreeMap<ClaimId, (RepoId, Vec<PauseRecord>)>, StoreError> {
    let mut grouped = BTreeMap::new();
    if schema(db)? < 8 {
        return Ok(grouped);
    }
    let mut stmt = db.prepare_cached(
        "SELECT p.claim_id,p.repo,p.opened_seq,p.opened_unix,p.opened_by,p.reason,c.claim_id,c.repo
         FROM pauses p JOIN claims c ON p.claim_id=c.claim_id OR p.repo=c.repo
         WHERE p.closed_seq IS NULL AND c.closure_kind IS NULL AND (?1 IS NULL OR c.claim_id=?1)
         ORDER BY p.opened_seq",
    )?;
    let mut rows = stmt.query([claim.map(ClaimId::as_ref)])?;
    while let Some(r) = rows.next()? {
        let entry = grouped
            .entry(r.get::<_, String>(6)?.into())
            .or_insert((r.get::<_, String>(7)?.into(), Vec::new()));
        entry.1.push(read(r)?);
    }
    Ok(grouped)
}

pub fn pending(db: &Connection, scope: &PauseKey) -> Result<PausePendingRecord, StoreError> {
    let jobs = db
        .prepare_cached(
            "SELECT job_id,attempt FROM jobs JOIN claims USING (claim_id)
        WHERE (claim_id=?1 OR repo=?2) AND ((state='launched' AND terminal_collected=0)
        OR (state='ready' AND launch_pending_seq IS NOT NULL)) ORDER BY job_id,attempt",
        )?
        .query_map(ids(scope), job_ref)?
        .collect::<Result<_, _>>()?;
    let merges = db
        .prepare_cached(
            "SELECT operation_id FROM git_operations g
        JOIN merge_intents USING (operation_id) JOIN claims c USING (claim_id)
        WHERE (c.claim_id=?1 OR c.repo=?2) AND g.result_kind IS NULL ORDER BY operation_id",
        )?
        .query_map(ids(scope), |r| {
            Ok(OperationId::from(r.get::<_, String>(0)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(PausePendingRecord { jobs, merges })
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
    change(db, scope, actor, Some(reason.trim()), None)
}

pub fn resume(
    db: &Connection,
    scope: &PauseKey,
    actor: &str,
    expect: Option<Seq>,
) -> Result<PauseReceipt, StoreError> {
    change(db, scope, actor, None, expect)
}

// repo 登記由持有既有設定鎖的 CLI 核對，空 repo 也可以先暫停。
fn change(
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
        let mut records = active(tx, Some(scope))?;
        let existing = records.iter().find(|p| p.scope == *scope);
        if let (Some(old), Some(seq)) = (existing, expect) {
            if seq != old.opened_seq {
                return Err(StoreError::InvalidData("暫停序號已變更".into()));
            }
        }
        let changed = reason.is_some() != existing.is_some();
        if changed {
            let now = current_unix_seconds();
            let seq = allocate_seq(tx)?;
            let [id, repo] = ids(scope);
            if let Some(reason) = reason {
                witness_bump(tx,"pauses",tx.execute("INSERT INTO pauses
                    (claim_id,repo,opened_seq,opened_unix,opened_by,reason) VALUES (?1,?2,?3,?4,?5,?6)",
                    params![id,repo,seq,now,actor,reason])?)?;
                release_ready(tx, scope, now)?;
            } else {
                tx.execute(
                    "UPDATE pauses SET closed_seq=?3, closed_unix=?4, closed_by=?5
                    WHERE closed_seq IS NULL AND (claim_id=?1 OR repo=?2)",
                    params![id, repo, seq, now, actor],
                )?;
            }
            insert_notification_tx(
                tx,
                claim,
                NotificationKind::NextStepChanged,
                current_facts_seq(tx)?,
                now,
            )?;
            records = active(tx, Some(scope))?;
        }
        Ok(PauseReceipt {
            changed,
            active: records,
            pending: pending(tx, scope)?,
        })
    })
}

pub(super) fn close_claim(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    seq: i64,
    now: i64,
) -> Result<(), StoreError> {
    if schema(tx)? >= 8 {
        tx.execute(
            "UPDATE pauses SET closed_seq=?2, closed_unix=?3, closed_by='core'
            WHERE claim_id=?1 AND closed_seq IS NULL",
            params![claim.as_ref(), seq, now],
        )?;
    }
    Ok(())
}
