//! migration runner（規格 §2.3、§5）。
//!
//! 交易外暫關 foreign keys，整批在單一 `BEGIN IMMEDIATE` 內套用 migration，
//! 每個版本後執行 `foreign_key_check`，commit 後交易外恢復 foreign keys。

use rusqlite::{Connection, Transaction};

use crate::connection::StoreError;

/// 已內嵌的 migration（版本號, SQL）。版本號必須遞增。
pub const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../migrations/0001_init.sql")),
    (2, include_str!("../migrations/0002_m2.sql")),
    (3, include_str!("../migrations/0003_m2_evidence_guards.sql")),
    (4, include_str!("../migrations/0004_m3.sql")),
    (5, include_str!("../migrations/0005_m4.sql")),
    (6, include_str!("../migrations/0006_m5.sql")),
    (7, include_str!("../migrations/0007_m6.sql")),
    (8, include_str!("../migrations/0008_pauses.sql")),
    (9, include_str!("../migrations/0009_memory.sql")),
];

/// test-support release fixture 接在最後一個正式 migration 之後。
pub fn fixture_schema_version() -> u32 {
    MIGRATIONS.last().expect("至少需要一個正式 migration").0 + 1
}

/// 回傳已註冊的 migration；test-support 額外包含 release fixture。
pub fn registered_migrations() -> Vec<(u32, &'static str)> {
    #[allow(unused_mut)]
    let mut migrations = MIGRATIONS.to_vec();
    #[cfg(feature = "test-support")]
    {
        static SQL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let version = fixture_schema_version();
        let sql = SQL.get_or_init(|| format!(
            "INSERT INTO schema_compat(version,min_reader,min_writer) VALUES ({version},{version},{version});"
        ));
        migrations.push((version, sql.as_str()));
    }
    migrations
}

/// 套用 [`MIGRATIONS`] 到目前的版本。
pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    migrate_with(conn, MIGRATIONS, None)
}

/// 以指定的 migration 清單套用；可在同一交易提交前執行 seed 或 guard。
///
/// `migrations` 必須依版本號遞增；版本號 ≤ 目前 `user_version` 的檔案略過。
/// `seed` 在交易內、所有 migration 之後執行一次，即使沒有新 migration 也會執行；失敗或留下外鍵違反時，
/// migrations 與 seed 一併 rollback。`--init` 只接受尚未初始化的資料庫，因此其 seed 必定與 0001～0005 同交易。
#[allow(clippy::type_complexity)]
pub fn migrate_with(
    conn: &mut Connection,
    migrations: &[(u32, &str)],
    seed: Option<&dyn Fn(&Transaction<'_>) -> Result<(), StoreError>>,
) -> Result<(), StoreError> {
    migrate_with_hooks(conn, migrations, None, seed)
}

/// Same transaction as [`migrate_with`]. `prelude` runs after the version check and before any
/// migration SQL, so a release guard can still see the source `user_version`.
#[allow(clippy::type_complexity)]
pub fn migrate_with_hooks(
    conn: &mut Connection,
    migrations: &[(u32, &str)],
    prelude: Option<&dyn Fn(&Transaction<'_>) -> Result<(), StoreError>>,
    seed: Option<&dyn Fn(&Transaction<'_>) -> Result<(), StoreError>>,
) -> Result<(), StoreError> {
    let foreign_keys_before: i64 =
        conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;

    if let Err(error) = apply_migrations(conn, migrations, prelude, seed) {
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

#[allow(clippy::type_complexity)]
fn apply_migrations(
    conn: &mut Connection,
    migrations: &[(u32, &str)],
    prelude: Option<&dyn Fn(&Transaction<'_>) -> Result<(), StoreError>>,
    seed: Option<&dyn Fn(&Transaction<'_>) -> Result<(), StoreError>>,
) -> Result<(), StoreError> {
    crate::write::with_immediate_retry(conn, |tx| {
        let current: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let max_known = migrations
            .iter()
            .map(|(version, _)| *version)
            .max()
            .unwrap_or(0);
        if current > max_known {
            return Err(StoreError::SchemaNewerThanBinary {
                db: current,
                max_known,
            });
        }
        // §4.13 開檔點表：初始版本 ≥ 6 時於 prelude 前安裝，讓 prelude 的受稽核寫入成對。
        if current >= 6 {
            crate::connection::install_mutation_attest(tx, false)?;
        }
        if let Some(prelude) = prelude {
            prelude(tx)?;
        }
        for &(version, sql) in migrations {
            if version <= current {
                continue;
            }
            let audit_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = 'mutation_audit')",
                [],
                |row| row.get(0),
            )?;
            if audit_exists {
                crate::connection::install_mutation_attest(tx, false)?;
            }
            tx.execute_batch(sql)
                .map_err(|source| StoreError::Migration { version, source })?;
            let violations = foreign_key_violations(tx)?;
            if violations != 0 {
                return Err(StoreError::ForeignKeyCheck {
                    version,
                    violations,
                });
            }
            tx.pragma_update(None, "user_version", version)?;
        }
        // §13.4「TEMP 稽核觸發器」：迴圈後、seed 前再次安裝；schema < 6 時略過，
        // schema ≥ 6 時要求所有受稽核表的觸發器全裝。
        let migrated: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        crate::connection::install_mutation_attest(tx, migrated >= 6)?;
        if let Some(seed) = seed {
            // 初始化 seed（例：寫 dispatch_gates、volume_identity）由 daemon 以原生 SQL 寫入 witness 表；
            // 本交易持有寫鎖，seed 前後的筆數差＝seed 本身的插入，於同交易合併補記（§4.13 同步清單 6）。
            let before = crate::write::witness_table_counts(tx)?;
            seed(tx)?;
            crate::write::witness_record_count_delta(tx, &before)?;
            let violations = foreign_key_violations(tx)?;
            if violations != 0 {
                let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
                return Err(StoreError::ForeignKeyCheck {
                    version,
                    violations,
                });
            }
        }
        Ok(())
    })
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
