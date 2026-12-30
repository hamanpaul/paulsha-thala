// Unit fixtures that touch process-wide state run alone in a test process. Environment access
// belongs to test helpers, keeping daemon source subject to its normal environment-read lint.
#[cfg(all(unix, feature = "test-support"))]
pub(super) fn run_isolated(test: &str) -> bool {
    run_in_child(test, "THALA_FORGE_MAINTENANCE_CHILD", true)
}

pub(super) fn run_in_child(test: &str, marker: &str, clear_env: bool) -> bool {
    run_in_child_with(test, marker, |command| {
        if clear_env {
            command.env_clear();
        }
    })
    .is_some()
}

pub(super) fn run_in_child_with(
    test: &str,
    marker: &str,
    configure: impl FnOnce(&mut std::process::Command),
) -> Option<std::process::Output> {
    if std::env::var_os(marker).is_some() {
        return None;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    configure(&mut command);
    let output = command
        .env(marker, "1")
        .args(["--exact", test, "--nocapture"])
        .output()
        .unwrap();
    // --exact 沒有匹配的案例也會成功退出，必須確認真的執行了這一例。
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    Some(output)
}
