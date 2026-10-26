//! facts 序號（規格 §2.3、§5 `sequence` 表）。
//!
//! `next_seq` 在呼叫者的寫入交易內取得下一個序號；序號單調遞增，首個為 1。
//! 回傳型別暫為 `i64`（SQLite INTEGER 原生型別）；規格寫的 `Seq` newtype 屬 domain，WP10 不依賴 domain 型別（見回覆 spec_gaps）。

use rusqlite::Connection;

use crate::connection::StoreError;

/// 取得 `facts` 序號並把計數器前進一格。必須在 `BEGIN IMMEDIATE` 交易內呼叫。
/// 參數收 `Connection`，讓已開啟的交易（`Transaction` 可自動轉型）共用同一筆序號。
pub fn next_seq(tx: &Connection) -> Result<i64, StoreError> {
    // RETURNING 回傳的是更新後的值；減一即本次取得的序號。
    let seq: i64 = tx.query_row(
        "UPDATE sequence SET next = next + 1 WHERE name = 'facts' RETURNING next - 1",
        [],
        |row| row.get(0),
    )?;
    Ok(seq)
}
