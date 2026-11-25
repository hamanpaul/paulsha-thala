//! Transactional persistence for the pure merge queue model.

use rusqlite::{params, Connection, Transaction};
use thala_domain::ids::{BranchName, ClaimId, RepoId, Seq};
use thala_domain::merge_queue::{
    merge_queue_apply, MergeQueue, MergeQueueEntry, MergeQueueEvent, MergeQueueKey,
};

use crate::connection::StoreError;
use crate::seq::next_seq;

/// Read the current queue for one repository and target branch.
pub fn load(tx: &Transaction<'_>, key: &MergeQueueKey) -> Result<MergeQueue, StoreError> {
    let mut statement = tx.prepare(
        "SELECT claim_id, ready_seq FROM merge_queue WHERE repo = ?1 AND target_branch = ?2 ORDER BY ready_seq",
    )?;
    let rows = statement.query_map(params![key.repo.as_ref(), key.branch.as_ref()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let entries = rows
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|(claim, ready_seq)| {
            let ready_seq = u64::try_from(ready_seq).map_err(|_| {
                StoreError::InvalidData(format!("merge queue 序號為負值：{ready_seq}"))
            })?;
            Ok(MergeQueueEntry {
                claim: ClaimId::from(claim),
                ready_seq: Seq(ready_seq),
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    Ok(MergeQueue {
        key: key.clone(),
        entries,
    })
}

/// Apply a queue event and replace the persisted queue rows in the caller's transaction.
pub fn apply(
    tx: &Transaction<'_>,
    key: &MergeQueueKey,
    event: &MergeQueueEvent,
) -> Result<(MergeQueue, bool), StoreError> {
    let current = load(tx, key)?;
    let event = match event {
        MergeQueueEvent::ClaimReady { claim, .. }
            if !current.entries.iter().any(|entry| &entry.claim == claim) =>
        {
            let allocated = u64::try_from(next_seq(tx)?)
                .map_err(|_| StoreError::InvalidData("merge queue 序號為負值".into()))?;
            MergeQueueEvent::ClaimReady {
                claim: claim.clone(),
                seq: Seq(allocated),
            }
        }
        other => other.clone(),
    };
    let (next, applied) = match merge_queue_apply(&current, &event) {
        Ok(result) => result,
        Err(MergeQueueEvent::HeadMerged { claim, ready_seq }) => {
            let actual_head = current
                .entries
                .first()
                .map(|entry| (entry.claim.to_string(), entry.ready_seq.0));
            return Err(StoreError::MergeQueueHeadMismatch {
                claim: claim.to_string(),
                ready_seq: ready_seq.0,
                actual_head,
            });
        }
        Err(event) => {
            return Err(StoreError::InvalidData(format!(
                "merge queue reducer rejected unexpected event: {event:?}"
            )))
        }
    };
    if !applied {
        return Ok((next, false));
    }
    tx.execute(
        "DELETE FROM merge_queue WHERE repo = ?1 AND target_branch = ?2",
        params![key.repo.as_ref(), key.branch.as_ref()],
    )?;
    for entry in &next.entries {
        tx.execute(
            "INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES (?1, ?2, ?3, ?4)",
            params![
                key.repo.as_ref(),
                key.branch.as_ref(),
                entry.claim.as_ref(),
                i64::try_from(entry.ready_seq.0).map_err(|_| {
                    StoreError::InvalidData("merge queue 序號超出 SQLite INTEGER 範圍".into())
                })?,
            ],
        )?;
    }
    Ok((next, true))
}

/// Persist one event in a fresh `BEGIN IMMEDIATE` transaction.
pub fn apply_event(
    connection: &Connection,
    key: &MergeQueueKey,
    event: &MergeQueueEvent,
) -> Result<(MergeQueue, bool), StoreError> {
    crate::write::with_immediate_retry(connection, |tx| apply(tx, key, event))
}

/// Read queue entries whose claim has already reached a terminal closure.
pub fn load_closed_claims(
    connection: &Connection,
) -> Result<Vec<(MergeQueueKey, ClaimId)>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT q.repo, q.target_branch, q.claim_id
         FROM merge_queue q
         JOIN claims c ON c.claim_id = q.claim_id
         WHERE c.closure_kind IS NOT NULL
         ORDER BY q.repo, q.target_branch, q.ready_seq",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                MergeQueueKey {
                    repo: RepoId::from(row.get::<_, String>(0)?),
                    branch: BranchName::from(row.get::<_, String>(1)?),
                },
                ClaimId::from(row.get::<_, String>(2)?),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    Ok(rows)
}

/// Remove persisted legacy queue entries for closed claims through the queue reducer.
pub fn reconcile_closed_claims(connection: &Connection) -> Result<(), StoreError> {
    // 每輪 tick 都會呼叫：沒有殘留時只做一次唯讀查詢，不取寫鎖。
    if load_closed_claims(connection)?.is_empty() {
        return Ok(());
    }
    crate::write::with_immediate_retry(connection, |tx| {
        for (key, claim) in load_closed_claims(tx)? {
            let event = MergeQueueEvent::ClaimClosed(claim.clone());
            apply(tx, &key, &event)?;
        }
        Ok(())
    })
}

/// Build a key from the claim's repository and branch identity.
pub fn key_for(repo: RepoId, branch: BranchName) -> MergeQueueKey {
    MergeQueueKey { repo, branch }
}
