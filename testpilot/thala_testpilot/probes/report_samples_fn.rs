pub(super) fn render(path: &Path) -> String {
    let metrics = SideMetrics {
        throttles: None,
        suspensions: None,
        quota_skips: None,
        refreshed_grants: Some(0),
        auth_failures: None,
        gate_scopes: Vec::new(),
        lane_results: Vec::new(),
        load: load_samples(path),
    };
    append("report".into(), &metrics)
}
