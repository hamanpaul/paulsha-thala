//! M5 WP12：設定的 tier 表載入、沿用與拒絕（規格 §10.1 第 2 點、I-TR3）。
//!
//! 同 revision 同內容沿用、新 revision 寫入；同 revision 不同內容拒絕並沿用上一個已載入表；
//! 從未載入＝全部未知（`None`）。

use std::collections::BTreeSet;
use std::io;

use rusqlite::Connection;
use thala_domain::authorization::{AgentModel, Authorization};
use thala_domain::capability::{tier_of, CapabilityTierSetRecord, ReviewerTierRuleKind};
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_store::connection::StoreError;

use crate::config::DaemonConfig;

fn store_error(error: StoreError) -> io::Error {
    io::Error::other(error.to_string())
}

fn rejected(revision: &str) -> DoctorEntry {
    DoctorEntry {
        kind: DoctorKind::TierSetRejected,
        claim: None,
        job: None,
        detail: format!(
            "tier 表 revision {revision} 內容與已載入版本不同，已拒絕並沿用上一個已載入表"
        ),
    }
}

/// Core 啟動時把設定的 tier 表寫進 `capability_tier_sets`；同 revision 不同內容回 `TierSetRejected`。
pub fn record_configured_tier_set(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> io::Result<Option<DoctorEntry>> {
    let Some(set) = &config.capability_tiers else {
        return Ok(None);
    };
    match thala_store::write::record_capability_tier_set(conn, set, now_unix) {
        Ok(_) => Ok(None),
        Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED") => {
            Ok(Some(rejected(&set.revision)))
        }
        Err(error) => Err(store_error(error)),
    }
}

fn load_sets(conn: &Connection) -> io::Result<Vec<CapabilityTierSetRecord>> {
    thala_store::facts::load_capability_tier_sets(conn).map_err(store_error)
}

/// 目前生效的 tier 表：設定表已載入且內容相同 → 設定表；否則 → 最後載入的一列；store 無列 → `None`。
pub fn active_tier_set(
    conn: &Connection,
    config: &DaemonConfig,
) -> io::Result<Option<CapabilityTierSetRecord>> {
    let mut sets = load_sets(conn)?;
    if let Some(configured) = &config.capability_tiers {
        let digest = Digest::of(&configured.entries);
        if sets
            .iter()
            .any(|set| set.revision == configured.revision && Digest::of(&set.entries) == digest)
        {
            return Ok(Some(configured.clone()));
        }
    }
    Ok(sets.pop())
}

/// 唯讀判定：設定 revision 已存在但內容不同 → `TierSetRejected`。
pub fn tier_set_doctor_entry(
    conn: &Connection,
    config: &DaemonConfig,
) -> io::Result<Option<DoctorEntry>> {
    let Some(configured) = &config.capability_tiers else {
        return Ok(None);
    };
    let digest = Digest::of(&configured.entries);
    Ok(load_sets(conn)?
        .iter()
        .any(|set| set.revision == configured.revision && Digest::of(&set.entries) != digest)
        .then(|| rejected(&configured.revision)))
}

fn load_active_authorized_models(conn: &Connection) -> io::Result<BTreeSet<AgentModel>> {
    let mut statement = conn
        .prepare(
            "SELECT a.content_json FROM authorization a
             WHERE a.version = (SELECT max(b.version) FROM authorization b WHERE b.claim_id = a.claim_id)
               AND a.claim_id IN (
                 SELECT j.claim_id FROM jobs j
                 WHERE (j.state = 'ready' AND j.is_current = 1)
                    OR (j.state = 'launched' AND j.terminal_collected = 0)
               )",
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut models = BTreeSet::new();
    for row in rows {
        let raw = row.map_err(|error| io::Error::other(error.to_string()))?;
        let auth = serde_json::from_str::<Authorization>(&raw).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed to deserialize active authorization: {error}"),
            )
        })?;
        models.extend(auth.allowed_agent_models);
    }
    Ok(models)
}

/// 規則啟用且 tier 表已載入時，active claim 授權內 tier 未知的 agent＋model 各出一條提示（§10.1 第 3 點；不自動補）。
pub fn authorization_tier_gap_entries(
    conn: &Connection,
    config: &DaemonConfig,
) -> io::Result<Vec<DoctorEntry>> {
    if config.reviewer_tier_rule == ReviewerTierRuleKind::Disabled {
        return Ok(Vec::new());
    }
    let Some(set) = active_tier_set(conn, config)? else {
        return Ok(Vec::new());
    };
    let local_gate = AgentModel::local_gate();
    Ok(load_active_authorized_models(conn)?
        .into_iter()
        .filter(|model| *model != local_gate && tier_of(&set, model).is_none())
        .map(|model| DoctorEntry {
            kind: DoctorKind::TierSetRejected,
            claim: None,
            job: None,
            detail: format!(
                "授權內的 {}:{} 在 tier 表 revision {} 沒有 tier（規則啟用時不合格；請補 tier 表，不會自動補）",
                model.harness, model.model, set.revision
            ),
        })
        .collect())
}

/// 把 tier 規則與生效的 tier 表套進 claim facts 的資源段。
pub fn apply_tier_facts(
    conn: &Connection,
    facts: &mut ClaimFacts,
    config: &DaemonConfig,
) -> io::Result<()> {
    facts.resources.reviewer_tier_rule = config.reviewer_tier_rule;
    facts.resources.capability_tiers = active_tier_set(conn, config)?;
    Ok(())
}
