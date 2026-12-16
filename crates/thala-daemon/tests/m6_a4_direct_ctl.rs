#![cfg(unix)]

#[path = "support/direct_ctl.rs"]
mod direct_ctl;

#[test]
fn direct_help_and_invalid_deployment() {
    let help = direct_ctl::ctl("direct", &["--help"]);
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("upgrade-runtime rollback-runtime"));
    assert!(!text.contains("exec-root"));
    let invalid = direct_ctl::ctl("invalid", &["up"]);
    assert_eq!(invalid.status.code(), Some(2));
}
