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
    load_through(tx, key.clone(), None)
}

// view_for 只需要第一個符合的 claim 和它之前的項目。仍讀完每列，保留 SQLite
// 型別與編碼錯誤優先於負序號的順序，避免截短後掩蓋損壞的資料。
pub(crate) fn load_through(
    connection: &Connection,
    key: MergeQueueKey,
    through: Option<&ClaimId>,
) -> Result<MergeQueue, StoreError> {
    let mut statement = connection.prepare(
        "SELECT claim_id, ready_seq FROM merge_queue WHERE repo = ?1 AND target_branch = ?2 ORDER BY ready_seq",
    )?;
    let mut rows = statement.query(params![key.repo.as_ref(), key.branch.as_ref()])?;
    let mut entries = Vec::new();
    let mut complete = false;
    let mut negative = None;
    while let Some(row) = rows.next()? {
        let id = crate::facts::text_column(row, 0)?;
        let raw = row.get::<_, i64>(1)?;
        let Ok(seq) = u64::try_from(raw) else {
            negative.get_or_insert(raw);
            continue;
        };
        if !complete && negative.is_none() {
            let claim = ClaimId::from(id.into_owned());
            complete = through == Some(&claim);
            entries.push(MergeQueueEntry {
                claim,
                ready_seq: Seq(seq),
            });
        }
    }
    if let Some(ready_seq) = negative {
        return Err(StoreError::InvalidData(format!(
            "merge queue 序號為負值：{ready_seq}"
        )));
    }
    Ok(MergeQueue { key, entries })
}

/// Apply a queue event and replace the persisted queue rows in the caller's transaction.
pub fn apply(
    tx: &Transaction<'_>,
    key: &MergeQueueKey,
    event: &MergeQueueEvent,
) -> Result<(MergeQueue, bool), StoreError> {
    let current = load(tx, key)?;
    if let MergeQueueEvent::ClaimReady { claim, .. } = event {
        if crate::write::pauses::is_paused(tx, claim)? {
            return Ok((current, false));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::ids::CommitId;

    #[test]
    fn queue_prefix_preserves_first_position_and_checks_remaining_columns() {
        let mut db = crate::connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        let key = key_for(RepoId::from("r"), BranchName::from("main"));
        // 暫存表允許重複、同序號及損壞的列，確認原本的排序、第一筆命中與錯誤順序。
        tx.execute_batch(
            "CREATE TEMP TABLE merge_queue(repo, target_branch, claim_id, ready_seq);
             INSERT INTO merge_queue VALUES ('r','main','last',9),('r','main','head',1),
                ('r','main','mid',5),('r','main','head',5),('r','else',NULL,-1);",
        )
        .unwrap();
        let full = load(&tx, &key).unwrap();
        assert_eq!(full.entries.len(), 4);
        for id in ["head", "mid", "last", "absent"] {
            let claim = ClaimId::from(id);
            let tip = CommitId::from("tip");
            let expected = full.view_for(&claim, tip.clone());
            let prefix = load_through(&tx, key.clone(), Some(&claim)).unwrap();
            assert_eq!(
                prefix.entries.len(),
                expected.position.map_or(4, |pos| pos + 1)
            );
            assert_eq!(prefix.view_for(&claim, tip), expected);
        }

        let head = ClaimId::from("head");
        let read = || load_through(&tx, key.clone(), Some(&head)).unwrap_err();
        tx.execute_batch("INSERT INTO merge_queue VALUES ('r','main',CAST(x'ff' AS TEXT),10)")
            .unwrap();
        assert!(matches!(
            read(),
            StoreError::Sqlite(rusqlite::Error::FromSqlConversionFailure(0, _, _))
        ));
        tx.execute_batch(
            "UPDATE merge_queue SET claim_id='ok', ready_seq=x'00' WHERE ready_seq=10;
             INSERT INTO merge_queue VALUES ('r','main','bad',-1), ('r','main','bad',-2);",
        )
        .unwrap();
        assert!(matches!(
            read(),
            StoreError::Sqlite(rusqlite::Error::InvalidColumnType(1, _, _))
        ));
        tx.execute_batch("DELETE FROM merge_queue WHERE typeof(ready_seq)='blob'")
            .unwrap();
        assert!(
            matches!(read(), StoreError::InvalidData(msg) if msg == "merge queue 序號為負值：-2")
        );
    }
}
