//! 依 repo 取得仍有 claim 依賴的 forge 物件，並核對快照歸屬。
use crate::connection::StoreError;
use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::forge::{ForgeObjectKey, ForgeResponseKind};

fn last_ok_key(repo_id: &str) -> ForgeObjectKey {
    // 只在失敗即將覆寫成功的 provider 快取時保留。此鍵不是請求，沒有 ETag 或 snapshot。
    ForgeObjectKey("provider:github:last_ok".into()).for_repo(repo_id)
}

fn successful_fetch(
    connection: &Connection,
    key: &ForgeObjectKey,
    response: &ForgeResponseKind,
) -> Result<bool, StoreError> {
    Ok(match response {
        ForgeResponseKind::Fresh | ForgeResponseKind::NotFound => true,
        // 沒有可用 snapshot 的 304 仍需重新取得，不能算刷新成功。
        ForgeResponseKind::NotModified => {
            crate::facts::forge_etag_has_valid_snapshot(connection, key)?
        }
        _ => false,
    })
}

/// 與寫入失敗結果共用交易。排程仍用最新嘗試的 fetched_unix，health 則用最近成功的時間。
pub(super) fn preserve_provider_success(
    connection: &Connection,
    key: &ForgeObjectKey,
) -> Result<(), StoreError> {
    let Some((repo_id, "provider:github")) = key.repo_object() else {
        return Ok(());
    };
    let Some(previous) = crate::facts::load_forge_etag(connection, key)? else {
        return Ok(());
    };
    if successful_fetch(connection, key, &previous.last_response)? {
        connection.execute(
            "INSERT INTO forge_etags(object_key, last_response, fetched_unix)
             SELECT ?1, last_response, fetched_unix FROM forge_etags WHERE object_key = ?2
             ON CONFLICT(object_key) DO UPDATE SET
                last_response = excluded.last_response, fetched_unix = excluded.fetched_unix",
            params![last_ok_key(repo_id).0, key.0],
        )?;
    }
    Ok(())
}

/// 未曾排入刷新時不計逾期。憑證失敗會留下待辦，首次成功前沿用 daemon 啟動時間。
pub fn provider_refresh_baseline(
    connection: &Connection,
    repo_id: &str,
    started_unix: u64,
) -> Result<Option<u64>, StoreError> {
    let key = ForgeObjectKey("provider:github".into()).for_repo(repo_id);
    let Some(current) = crate::facts::load_forge_etag(connection, &key)? else {
        let pending: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM forge_refresh_requests
             WHERE object_key = ?1 AND served_seq IS NULL)",
            [&key.0],
            |row| row.get(0),
        )?;
        return Ok(pending.then_some(started_unix));
    };
    if successful_fetch(connection, &key, &current.last_response)? {
        return Ok(Some(current.fetched_unix));
    }
    let previous = crate::facts::load_forge_etag(connection, &last_ok_key(repo_id))?;
    Ok(Some(
        previous.map_or(started_unix, |record| record.fetched_unix),
    ))
}

/// 依實際成功的 PR 操作判斷。多個 claim 可以共用同一筆待辦，不能只看請求發起者。
pub fn load_active_forge_dependency_keys(
    connection: &Connection,
    repo_slug: &str,
    repo_id: Option<&str>,
) -> Result<Vec<ForgeObjectKey>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT DISTINCT operation.result_pr_number
         FROM git_operations AS operation
         JOIN claims ON claims.claim_id = operation.claim_id
         WHERE operation.kind = 'create_pull_request'
           AND operation.result_kind = 'succeeded'
           AND operation.result_pr_number IS NOT NULL
           AND claims.closure_kind IS NULL
           AND (?1 IS NULL OR claims.repo = ?1)
         ORDER BY operation.result_pr_number",
    )?;
    let keys = statement
        .query_map([repo_id], |row| row.get::<_, u64>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|number| {
            let key = ForgeObjectKey(format!("pr:{repo_slug}#{number}"));
            match repo_id {
                Some(id) => key.for_repo(id),
                None => key,
            }
        })
        .collect();
    Ok(keys)
}

/// forge worker 用建立請求時配置的全域序號寫 snapshot。同一交易也記錄已服務的請求，
/// 故即使 ETag 已被新觀測取代，仍可找回舊觀測所屬的 repo，無須改動原有 digest。
pub(super) fn snapshot_matches_repo(
    connection: &Connection,
    snapshot_id: &str,
    repo_id: &str,
) -> Result<bool, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT r.object_key, c.repo
         FROM snapshots s JOIN forge_refresh_requests r ON r.requested_seq = s.observed_seq
         LEFT JOIN claims c ON c.claim_id = r.claim_id
         WHERE s.snapshot_id = ?1 AND r.outcome = 'fresh' AND r.served_seq IS NOT NULL",
    )?;
    let record = statement
        .query_row([snapshot_id], |row| {
            Ok((
                ForgeObjectKey(row.get(0)?),
                row.get::<_, Option<String>>(1)?,
            ))
        })
        .optional()?;
    let Some((key, owner)) = record else {
        // 非 forge worker 產生的觀測維持既有適用規則。
        return Ok(true);
    };
    if owner.as_deref().is_some_and(|id| id != repo_id) {
        return Ok(false);
    }
    match key.repo_object() {
        Some((id, _)) => Ok(id == repo_id),
        None if owner.is_some() => Ok(true),
        // 舊版定期刷新沒有 claim，已有多個 repo 時不能以 PR 編號猜測歸屬。
        None => Ok(connection.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM claims WHERE repo <> ?1)",
            params![repo_id],
            |row| row.get(0),
        )?),
    }
}
