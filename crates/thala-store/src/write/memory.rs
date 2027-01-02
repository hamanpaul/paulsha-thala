//! 附給 job 的經驗與使用回報。
use super::*;
use thala_domain::experience::{bundle_digest, ExperienceRecord, ExperienceUsageKind};

/// 派工前先存下內容，job 的輸入只記摘要。已有相同內容時不再寫入。
pub fn record_memory_bundle(
    connection: &rusqlite::Connection,
    records: &[ExperienceRecord],
) -> Result<Digest, StoreError> {
    let digest = bundle_digest(records);
    if load_memory_bundle(connection, &digest)?.is_none() {
        immediate(connection, |tx| {
            let seq = allocate_seq(tx)?;
            let added = tx.execute(
                "INSERT OR IGNORE INTO memory_bundles(digest, body_json, created_seq) VALUES (?1, ?2, ?3)",
                params![digest.to_string(), json(records)?, seq],
            )?;
            witness_bump(tx, "memory_bundles", added)
        })?;
    }
    Ok(digest)
}

/// 同一筆只記第一次回報。
pub fn record_memory_usage(
    connection: &rusqlite::Connection,
    job: &JobRef,
    usage: &BTreeMap<u32, ExperienceUsageKind>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        for (item, usage) in usage {
            let added = tx.execute(
                "INSERT OR IGNORE INTO memory_usage(job_id, attempt, item, usage, recorded_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![job.job.as_ref(), job.attempt, item, enum_tag(usage)?, seq],
            )?;
            witness_bump(tx, "memory_usage", added)?;
        }
        Ok(())
    })
}
