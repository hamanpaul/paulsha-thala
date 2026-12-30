//! gate 定義依 repo 隔離。只有 SQLite 的儲存鍵帶前綴，所有領域資料仍使用原 GateId。
use crate::connection::{Connection, StoreError};
use thala_domain::ids::{ClaimId, RepoId};

pub(crate) fn claim_repo(db: &Connection, claim: &ClaimId) -> Result<RepoId, StoreError> {
    let repo: String = db.query_row(
        "SELECT repo FROM claims WHERE claim_id = ?1",
        [claim.as_ref()],
        |row| row.get(0),
    )?;
    Ok(RepoId::from(repo))
}

/// 舊版 Core 從單一檔名讀取 gate，不會產生以斜線開頭的識別。
/// repo 可含斜線，長度讓 `team` 與 `team/app` 的前綴互不包含。
pub(crate) fn prefix(repo: &RepoId) -> String {
    format!("/{}/{repo}/", repo.as_ref().len())
}

/// 舊版只會在 claim 存在後才登記 gate。以最後一筆未限定 repo 的 gate 為界，
/// 後來加入的 repo 不會取得舊定義，也不會使原 repo 失去它們。
pub(crate) fn legacy_owner(db: &Connection) -> Result<Option<RepoId>, StoreError> {
    let last: Option<i64> = db.query_row(
        "SELECT max(created_seq) FROM gates WHERE gate_id NOT GLOB '/*'",
        [],
        |row| row.get(0),
    )?;
    let Some(last) = last else {
        return Ok(None);
    };
    let owners = |through: i64| {
        db.query_row(
            "SELECT min(repo), max(repo) FROM claims WHERE created_seq <= ?1",
            [through],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
    };
    let (mut first, mut last_owner) = owners(last)?;
    // 早期匯入資料的 gate 序號可能早於首張 claim；僅接受全庫能唯一辨識的 repo。
    if first.is_none() {
        (first, last_owner) = owners(i64::MAX)?;
    }
    if first != last_owner {
        return Err(StoreError::InvalidData(
            "舊 gate 對應多個 repo，無法確定來源".into(),
        ));
    }
    Ok(first.map(RepoId::from))
}
