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

/// 新 revision 的 entries 与既有某列（revision 不同）body_digest 相同：`body_digest` UNIQUE 会撞
/// 约束。不改 schema 與 store，由 daemon 端直接沿用既有列、不寫入、回 `TierSetRejected`
/// （WP12 第二次審查 finding #7）。
fn same_body_other_revision(new_revision: &str, old_revision: &str) -> DoctorEntry {
    DoctorEntry {
        kind: DoctorKind::TierSetRejected,
        claim: None,
        job: None,
        detail: format!(
            "tier 表 revision {new_revision} 內容與已載入 revision {old_revision} 相同（body_digest 唯一），未另存；沿用 revision {old_revision}"
        ),
    }
}

/// Core 啟動時把設定的 tier 表寫進 `capability_tier_sets`。
///
/// 同 revision 不同內容回 `TierSetRejected`（store 回 REFUSED）。新 revision 的 entries 与既有某列
/// （revision 不同）body_digest 相同時 → 直接沿用既有列、不寫入，回 `TierSetRejected`（`body_digest`
/// UNIQUE 撞約束時不改 store、不改 schema，由本函式在呼叫 store 前先判定，避免 Core 進重啟循環；
/// WP12 第二次審查 finding #7）。
pub fn record_configured_tier_set(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> io::Result<Option<DoctorEntry>> {
    let Some(set) = &config.capability_tiers else {
        return Ok(None);
    };
    let sets = load_sets(conn)?;
    if let Some(previous) = same_revision_set(&sets, &set.revision) {
        if Digest::of(&previous.entries) != Digest::of(&set.entries) {
            return Ok(Some(rejected(&set.revision)));
        }
    } else if let Some(previous) = same_entries_other_revision(&sets, set) {
        // 只有 revision 不存在時才以不同 revision 的相同 entries 去重。
        return Ok(Some(same_body_other_revision(
            &set.revision,
            &previous.revision,
        )));
    }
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

fn same_revision_set<'a>(
    sets: &'a [CapabilityTierSetRecord],
    revision: &str,
) -> Option<&'a CapabilityTierSetRecord> {
    sets.iter().find(|set| set.revision == revision)
}

fn same_entries_other_revision<'a>(
    sets: &'a [CapabilityTierSetRecord],
    configured: &CapabilityTierSetRecord,
) -> Option<&'a CapabilityTierSetRecord> {
    let digest = Digest::of(&configured.entries);
    sets.iter()
        .find(|set| set.revision != configured.revision && Digest::of(&set.entries) == digest)
}

/// 目前生效的 tier 表：
/// 1. 設定表已載入且內容相同 → 設定表；
/// 2. 設定同 revision 的表先前已被接受（設定 revision 相同但內容被拒）→ 沿用 store 中同 revision 那列；
/// 3. 沒有同 revision 列、但 store 中已有不同 revision 的相同 entries → 沿用該 store 列；
/// 4. 以上皆無 → 上一次實際生效的列（store 最後載入的一列）；store 無列 → `None`。
///
/// 第 3 點見 WP12 第二次審查 finding #7：新 revision 的 entries 与既有某列相同（revision 不同）時，
/// 生效表沿用 store 中那列，與不寫入的處理一致。
/// 第 2、4 點見 I-TR3 與編排者裁決（第 18 輪 finding #4）：設定改回先前已接受但內容不同的 revision
/// 被拒時，生效表沿用 store 中同 revision 先前接受的那列，而不是 store 最後載入的一列。
pub fn active_tier_set(
    conn: &Connection,
    config: &DaemonConfig,
) -> io::Result<Option<CapabilityTierSetRecord>> {
    let sets = load_sets(conn)?;
    if let Some(configured) = &config.capability_tiers {
        let digest = Digest::of(&configured.entries);
        if let Some(previous) = same_revision_set(&sets, &configured.revision) {
            return Ok(Some(if Digest::of(&previous.entries) == digest {
                configured.clone()
            } else {
                previous.clone()
            }));
        }
        // 設定 revision 与某已載入列不同，但 entries digest 相同：沿用 store 那列（body_digest 唯一）。
        if let Some(previous) = same_entries_other_revision(&sets, configured) {
            return Ok(Some(previous.clone()));
        }
    }
    // 沒有同 revision 的先前接受列：沿用上一次實際生效的列（store 最後載入的一列）；store 為空 → None。
    Ok(sets.last().cloned())
}

/// 唯讀判定：
/// 1. 設定 revision 已存在但內容不同 → `TierSetRejected`；
/// 2. 設定 entries digest 与既有某列（revision 不同）相同 → `TierSetRejected`（`body_digest` 唯一，未寫）。
pub fn tier_set_doctor_entry(
    conn: &Connection,
    config: &DaemonConfig,
) -> io::Result<Option<DoctorEntry>> {
    let Some(configured) = &config.capability_tiers else {
        return Ok(None);
    };
    let digest = Digest::of(&configured.entries);
    let sets = load_sets(conn)?;
    if let Some(previous) = same_revision_set(&sets, &configured.revision) {
        if Digest::of(&previous.entries) != digest {
            return Ok(Some(rejected(&configured.revision)));
        }
        return Ok(None);
    }
    if let Some(previous) = same_entries_other_revision(&sets, configured) {
        return Ok(Some(same_body_other_revision(
            &configured.revision,
            &previous.revision,
        )));
    }
    Ok(None)
}

/// 是否存在任一未結案 claim（`closure_kind IS NULL`）。
///
/// tier 規則啟用但沒有已載入的 tier 表時使用：被 tier 擋成 `NoEligibleAgentModel` 的 claim
/// 永遠不會有 ready／launched job，故不能靠 job 判是否有未結案 claim（§10.1 第 3 點、
/// WP12 第二次審查 finding #2）。
fn has_open_claim(conn: &Connection) -> io::Result<bool> {
    let mut statement = conn
        .prepare("SELECT EXISTS(SELECT 1 FROM claims WHERE closure_kind IS NULL)")
        .map_err(|error| io::Error::other(error.to_string()))?;
    let open = statement
        .query_row([], |row| row.get::<_, Option<i64>>(0))
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(open.is_some())
}

/// 所有未結案 claim（`closure_kind IS NULL`）的最新 authorization 版本內的 agent＋model。
///
/// 不再要求有 ready／launched job：被 tier 擋成 `NoEligibleAgentModel` 的 claim 永遠不會有 job，
/// 卻仍是需要補 tier 表的未結案授權（WP12 第二次審查 finding #2）。
fn load_open_claim_authorized_models(conn: &Connection) -> io::Result<BTreeSet<AgentModel>> {
    let mut statement = conn
        .prepare(
            "SELECT a.content_json FROM authorization a
             WHERE a.version = (SELECT max(b.version) FROM authorization b WHERE b.claim_id = a.claim_id)
               AND a.claim_id IN (
                 SELECT c.claim_id FROM claims c WHERE c.closure_kind IS NULL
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

/// 規則啟用且 tier 表已載入時，未結案 claim 授權內 tier 未知的 agent＋model 各出一條提示（§10.1 第 3 點；不自動補）。
///
/// 規則啟用卻無已載入表時，若存在未結案 claim 出一次通用提示（WP12 第二次審查 finding #2）。
pub fn authorization_tier_gap_entries(
    conn: &Connection,
    config: &DaemonConfig,
) -> io::Result<Vec<DoctorEntry>> {
    if config.reviewer_tier_rule == ReviewerTierRuleKind::Disabled {
        return Ok(Vec::new());
    }
    match active_tier_set(conn, config)? {
        // 規則啟用卻沒有已載入的 tier 表：若存在未結案 claim，出一次提示警告所有選模都會被擋。
        None if has_open_claim(conn)? => Ok(vec![DoctorEntry {
            kind: DoctorKind::TierUnresolved,
            claim: None,
            job: None,
            detail: "reviewer_tier_rule 已啟用但沒有已載入的 tier 表，所有 builder／reviewer 選模都會被擋；請在設定加 capability_tiers".into(),
        }]),
        None => Ok(Vec::new()),
        Some(set) => {
            let local_gate = AgentModel::local_gate();
            Ok(load_open_claim_authorized_models(conn)?
                .into_iter()
                .filter(|model| *model != local_gate && tier_of(&set, model).is_none())
                .map(|model| DoctorEntry {
                    kind: DoctorKind::TierUnresolved,
                    claim: None,
                    job: None,
                    detail: format!(
                        "授權內的 {}:{} 在 tier 表 revision {} 沒有 tier（規則啟用時不合格；請補 tier 表，不會自動補）",
                        model.harness, model.model, set.revision
                    ),
                })
                .collect())
        }
    }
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
