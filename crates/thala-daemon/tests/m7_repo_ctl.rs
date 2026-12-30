#![cfg(target_os = "linux")]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use direct_ctl::{ctl, Fixture};
use std::fs;

#[test]
fn repo_uses_only_the_selected_instance_and_never_audits_the_source() {
    assert_eq!(ctl("container", &["repo", "list"]).status.code(), Some(2));
    let f = Fixture::new();
    let audit = f.tmp.path().join("audit/ops.jsonl");
    assert!(f.run(&["repo", "list"]).status.success());
    assert!(!audit.exists());
    for bad in [
        &["repo", "--config", "foreign", "list"][..],
        &["repo", "list", "--config=other"],
    ] {
        let out = f.run(bad);
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stdout).contains("THALA_DIRECT_CONFIG"));
    }
    let source = "temporary checkout";
    let out = f.run(&[
        "repo",
        "add",
        "--repo",
        "team/beta",
        "--target-branch",
        "main",
        source,
    ]);
    assert!(out.status.success(), "{out:?}");
    let removed = f.run(&["repo", "remove", "--repo", "team/beta"]);
    assert!(removed.status.success(), "{removed:?}");
    let calls = f.calls();
    assert!(calls.contains("repo add --repo team/beta --target-branch main temporary checkout"));
    assert!(calls.contains("repo remove --repo team/beta"));
    assert!(!calls.contains("foreign"));
    assert!(!calls.contains("other"));
    let log = fs::read_to_string(audit).unwrap();
    assert!(log.contains("repo add"));
    assert!(log.contains("repo remove"));
    assert!(!log.contains(source));
    assert!(!f.tmp.path().join("docker").exists());
}
