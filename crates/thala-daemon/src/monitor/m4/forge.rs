//! monitor 的 M4 狀態欄 `forge`（規格 §13.3 預切檔）。WP0b：空模組。

/// Rebuild the forge view from local SQLite only. It deliberately takes no worker or network
/// dependency, which keeps monitor/status queries outside the forge refresh path (F-GH1).
#[allow(dead_code)]
pub(crate) fn load_status(
    connection: &rusqlite::Connection,
    now_unix: u64,
    hourly_request_limit: u32,
) -> Result<thala_domain::forge::ExternalApiBudgetFacts, thala_store::connection::StoreError> {
    thala_store::facts::load_external_api_budget(connection, now_unix, hourly_request_limit, 3_600)
}

#[cfg(test)]
mod tests {
    use super::load_status;

    #[test]
    fn x8_monitor_forge_status_is_local_and_starts_with_an_empty_window() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let status = load_status(&connection, 500, 7).unwrap();
        assert_eq!(status.window_start_unix, 0);
        assert_eq!(status.used_requests, 0);
        assert_eq!(status.limit_requests, 7);
    }
}
