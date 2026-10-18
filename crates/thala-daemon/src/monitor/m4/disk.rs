//! monitor 的 M4 狀態欄 `disk`（規格 §3.9、§11.2；WP13）。
//!
//! monitor 執行緒與 daemon 主迴圈同行程，直接讀 `disk` 模組的行程內最新量測；`monitor/server.rs`
//! 的 Doctor 與 RuntimeStatus 回覆在組裝後各呼叫一次本檔的函式。

use thala_domain::projection::{DoctorView, RuntimeStatusView};

/// Doctor：填 `volumes`、`worktree_bytes`、`thala_refs`，暫存 ref 計數納入 ship ref。磁碟、retention 與
/// 儲存故障的 doctor 項目由 daemon 寫進 `daemon-doctor.json`，monitor 讀檔時併入。
pub fn augment_doctor(view: &mut DoctorView) {
    crate::disk::fill_doctor_view(view);
}

/// `thala status --runtime`：各 volume 水位（§3.9）。
pub fn augment_runtime_status(view: &mut RuntimeStatusView) {
    if let Some(report) = crate::disk::latest_report() {
        view.volumes = report.volumes;
    }
}
