// Unit fixtures that touch process-wide state run alone in a test process. Environment access
// belongs to test helpers, keeping daemon source subject to its normal environment-read lint.
fn run_isolated(test: &str) -> bool {
    if std::env::var_os("THALA_FORGE_MAINTENANCE_CHILD").is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env("THALA_FORGE_MAINTENANCE_CHILD", "1")
        .args(["--exact", test, "--nocapture"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
