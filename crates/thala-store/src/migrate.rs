//! migration runner（規格 §2.3、§5）。
//!
//! 只做：讀 `PRAGMA user_version` → 對尚未套用的檔案依序執行 → 寫入新 `user_version` → `COMMIT`。
//! 整批在單一 `BEGIN IMMEDIATE` 交易內；任一檔失敗即 rollback，`user_version` 不變。
//! 不設定任何 per-connection PRAGMA（那些歸 `connection.rs`，且 `foreign_keys` 在交易內無效）。

use rusqlite::{Connection, TransactionBehavior};

use crate::connection::StoreError;

/// 已內嵌的 migration（版本號, SQL）。版本號必須遞增。
pub const MIGRATIONS: &[(u32, &str)] = &[(1, include_str!("../migrations/0001_init.sql"))];

/// 套用 [`MIGRATIONS`] 到目前的版本。
pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    migrate_with(conn, MIGRATIONS)
}

/// 以指定的 migration 清單套用（測試注入 broken migration 用）。
///
/// `migrations` 必須依版本號遞增；版本號 ≤ 目前 `user_version` 的檔案略過。
pub fn migrate_with(conn: &mut Connection, migrations: &[(u32, &str)]) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for &(version, sql) in migrations {
        if version <= current {
            continue;
        }
        tx.execute_batch(sql)
            .map_err(|source| StoreError::Migration { version, source })?;
        tx.pragma_update(None, "user_version", version)?;
    }
    // 任何 `?` 提前返回時 `tx` 被 drop，rusqlite 預設行為為 rollback。
    tx.commit()?;
    Ok(())
}
