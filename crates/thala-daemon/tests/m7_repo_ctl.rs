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

#[test]
fn container_help_describes_pause_and_resume_without_a_running_container() {
    let help = Fixture::new()
        .command(&["exec", "--help"])
        .env("THALA_DEPLOYMENT", "container")
        .output()
        .unwrap();
    assert!(help.status.success(), "{help:?}");
    let text = String::from_utf8(help.stdout).unwrap();
    for (command, option) in [("pause", "--wait"), ("resume", "--expect-seq")] {
        assert!(text.contains(&format!("thala-ctl {command}")), "{text}");
        let help = ctl("container", &[command, "--help"]);
        assert!(help.status.success(), "{help:?}");
        let usage = String::from_utf8(help.stdout).unwrap();
        assert!(
            usage.starts_with("OK ")
                && usage.contains("--claim")
                && usage.contains("--repo")
                && usage.contains(option),
            "{usage}"
        );
    }
}

#[test]
fn pause_and_resume_use_the_selected_instance_and_keep_reasons_out_of_the_ops_log() {
    let f = Fixture::new();
    assert!(f
        .run(&[
            "pause",
            "--repo",
            "team/beta",
            "--reason",
            "private-text",
            "--wait",
            "--timeout",
            "1"
        ])
        .status
        .success());
    assert!(f
        .run(&["resume", "--claim", "claim-a", "--expect-seq", "7"])
        .status
        .success());
    assert_eq!(
        f.run(&[
            "pause",
            "--config=foreign",
            "--repo",
            "team/beta",
            "--reason",
            "refused"
        ])
        .status
        .code(),
        Some(2)
    );
    let calls = f.calls();
    assert!(calls.contains("pause --repo team/beta --reason private-text --wait --timeout 1"));
    assert!(calls.contains("resume --claim claim-a --expect-seq 7"));
    assert!(!calls.contains("foreign"));
    let log = fs::read_to_string(f.tmp.path().join("audit/ops.jsonl")).unwrap();
    assert!(log.contains("pause") && log.contains("resume") && !log.contains("private-text"));

    direct_ctl::executable(
        &f.tmp.path().join("program/bin/thala"),
        "#!/bin/sh\ncase \"$*\" in *pause*) echo '請求仍有效' >&2; exit 5;; esac\n",
    );
    let timed = f.run(&["pause", "--repo", "team/beta", "--reason", "維護", "--wait"]);
    assert_eq!(timed.status.code(), Some(5), "{timed:?}");
    let text = String::from_utf8(timed.stdout).unwrap();
    assert!(
        text.contains("等待逾時") && text.contains("請求仍有效") && !text.contains("容器"),
        "{text}"
    );
}
