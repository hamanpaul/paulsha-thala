#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::Fixture;

#[test]
fn fresh_without_runtime_or_image_is_refused() {
    let f = Fixture::new();
    let output = f.run(&["up", "--fresh"]);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("THALA_IMAGE"));
}
