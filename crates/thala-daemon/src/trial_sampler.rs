//! M5 試跑取樣器（trial sampler）：daemon 主迴圈每 tick 的取樣入口（規格 §11.1、§13.4「取樣器」）。
//!
//! WP4 提供試跑包絡自動觀測與暫停（規格 §9.6 第 4 點、§13.2 WP4）；
//! egress 取樣與 UID 探針由 WP8（`m5-isolation-egress`）接續交付。
//!
//! 跨包掛點交接：WP8 實作 egress 取樣與主迴圈單行呼叫時，應在取樣循環中保留呼叫
//! [`observe_envelope_tick`] 以完成 daemon 每五分鐘自動觀測與額度耗盡止血。

use rusqlite::Connection;
use thala_domain::trial::EnvelopeUsageView;
use thala_store::connection::StoreError;

use crate::config::DaemonConfig;

/// §9.6 第 4 點：daemon 取樣器週期性執行的試跑包絡自動觀測與暫停。
/// 跨包掛點：由 WP4 交付實作，由 WP8（或 daemon 排程）在主迴圈每 tick 呼叫。
pub fn observe_envelope_tick(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    crate::cli_m5::trial_envelope::daemon_envelope_tick(conn, config, now_unix)
}

/// daemon 每 tick 的取樣入口（跨包掛點）。
pub fn tick(conn: &Connection, config: &DaemonConfig, now_unix: u64) -> Result<(), StoreError> {
    observe_envelope_tick(conn, config, now_unix)?;
    Ok(())
}
