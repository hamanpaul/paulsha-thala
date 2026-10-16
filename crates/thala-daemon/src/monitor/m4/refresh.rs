//! monitor 的 M4 狀態欄 `refresh`（規格 §3.9；WP13）。
//!
//! 各刷新種類最後成功時間與最後錯誤（`refresh_freshness`；skill 沿用 M3 的 `scan_freshness`，不在此列）。

use rusqlite::Connection;
use thala_domain::projection::RuntimeStatusView;
use thala_store::connection::StoreError;

/// `thala status --runtime`：填 `refresh`。
pub fn augment_runtime_status(
    view: &mut RuntimeStatusView,
    connection: &Connection,
) -> Result<(), StoreError> {
    view.refresh = thala_store::facts::load_refresh_freshness(connection)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::release::RefreshKind;

    #[test]
    fn s17f_5_runtime_status_lists_disk_sample_freshness() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        thala_store::write::record_refresh_freshness(
            &connection,
            RefreshKind::DiskSample,
            100,
            None,
        )
        .unwrap();
        thala_store::write::record_refresh_freshness(
            &connection,
            RefreshKind::DiskSample,
            130,
            Some("沒有可量測的 volume"),
        )
        .unwrap();
        let mut view = thala_store::facts::load_runtime_status(&connection, 200).unwrap();
        assert!(
            view.refresh.is_empty(),
            "the store leaves refresh to the monitor"
        );
        augment_runtime_status(&mut view, &connection).unwrap();
        let disk = view
            .refresh
            .iter()
            .find(|record| record.kind == RefreshKind::DiskSample)
            .expect("disk sample freshness");
        assert_eq!(
            disk.last_ok_unix,
            Some(100),
            "an error keeps the last success time"
        );
        assert_eq!(disk.last_error.as_deref(), Some("沒有可量測的 volume"));
    }
}
