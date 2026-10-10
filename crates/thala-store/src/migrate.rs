//! migration runner（規格 §2.3、§5）。
//!
//! 交易外暫關 foreign keys，整批在單一 `BEGIN IMMEDIATE` 內套用 migration，
//! 每個版本後執行 `foreign_key_check`，commit 後交易外恢復 foreign keys。

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::connection::StoreError;

/// 已內嵌的 migration（版本號, SQL）。版本號必須遞增。
pub const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../migrations/0001_init.sql")),
    (2, include_str!("../migrations/0002_m2.sql")),
    (3, include_str!("../migrations/0003_m2_evidence_guards.sql")),
    (4, include_str!("../migrations/0004_m3.sql")),
];

/// 套用 [`MIGRATIONS`] 到目前的版本。
pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    migrate_with(conn, MIGRATIONS)
}

/// 以指定的 migration 清單套用（測試注入 broken migration 用）。
///
/// `migrations` 必須依版本號遞增；版本號 ≤ 目前 `user_version` 的檔案略過。
pub fn migrate_with(conn: &mut Connection, migrations: &[(u32, &str)]) -> Result<(), StoreError> {
    let foreign_keys_before: i64 =
        conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;

    if let Err(error) = apply_migrations(conn, migrations) {
        let value = if foreign_keys_before == 0 {
            "OFF"
        } else {
            "ON"
        };
        conn.pragma_update(None, "foreign_keys", value)?;
        return Err(error);
    }

    conn.pragma_update(None, "foreign_keys", "ON")?;
    let foreign_keys_after: i64 =
        conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if foreign_keys_after != 1 {
        return Err(StoreError::ForeignKeysDisabled);
    }
    Ok(())
}

fn apply_migrations(conn: &mut Connection, migrations: &[(u32, &str)]) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for &(version, sql) in migrations {
        if version <= current {
            continue;
        }
        tx.execute_batch(sql)
            .map_err(|source| StoreError::Migration { version, source })?;
        let violations = foreign_key_violations(&tx)?;
        if violations != 0 {
            return Err(StoreError::ForeignKeyCheck {
                version,
                violations,
            });
        }
        tx.pragma_update(None, "user_version", version)?;
    }
    // 任何 `?` 提前返回時 `tx` 被 drop，rusqlite 預設行為為 rollback。
    tx.commit()?;
    Ok(())
}

fn foreign_key_violations(tx: &Transaction<'_>) -> Result<usize, StoreError> {
    let mut stmt = tx.prepare("PRAGMA foreign_key_check")?;
    let mut rows = stmt.query([])?;
    let mut violations = 0;
    while rows.next()?.is_some() {
        violations += 1;
    }
    Ok(violations)
}
