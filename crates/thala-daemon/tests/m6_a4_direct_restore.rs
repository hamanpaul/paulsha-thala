#![cfg(unix)]
#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;
use direct_ctl::{executable, Fixture};
use std::fs;
use std::os::unix::fs::symlink;

fn system(f: &Fixture, state: &str, code: i32) {
    executable(
        &f.tmp.path().join("fakebin/systemctl"),
        &format!("#!/bin/sh\necho '{state}'\nexit {code}\n"),
    );
}
fn status(f: &Fixture, args: &[&str], expected: i32) -> String {
    let out = f.run(args);
    assert_eq!(
        out.status.code(),
        Some(expected),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
#[test]
fn volume_marker() {
    let f = Fixture::new();
    assert!(status(&f, &["volume-key"], 4).contains("FAILED"));
    fs::write(
        f.tmp.path().join("volume-set.json"),
        r#"{"state":"complete"}"#,
    )
    .unwrap();
    assert!(status(&f, &["volume-key"], 4).contains("FAILED"));
    fs::write(
        f.tmp.path().join("volume-set.json"),
        r#"{"key":"abc","state":"complete"}"#,
    )
    .unwrap();
    assert!(status(&f, &["volume-key"], 0).contains("OK volume_set=abc state=complete"));
    assert!(!f.tmp.path().join("docker").exists());
}
#[test]
fn restore_states_and_arguments() {
    let f = Fixture::new();
    for state in ["active", "activating", "reloading", "deactivating"] {
        system(&f, state, 0);
        assert!(status(&f, &["restore-backup", "a.sqlite"], 3).contains("REFUSED"));
    }
    for state in ["activating", "deactivating"] {
        system(&f, state, 3);
        assert!(status(&f, &["restore-backup", "a.sqlite"], 3).contains("REFUSED"));
    }
    system(&f, "unknown", 1);
    assert!(status(&f, &["restore-backup", "a.sqlite"], 4).contains("FAILED"));
    assert!(
        f.calls().is_empty(),
        "unexpected thala calls: {}",
        f.calls()
    );
    for state in ["failed", "inactive"] {
        system(&f, state, if state == "failed" { 3 } else { 0 });
        assert!(status(&f, &["restore-backup", "a.sqlite"], 0).contains("OK"));
    }
    assert!(status(&f, &["restore-backup", "../bad.sqlite"], 2).contains("REFUSED"));
    status(&f, &["restore-backup", "a.sqlite", "extra"], 2);
}
#[test]
fn restore_binary_environment_and_pointer() {
    let f = Fixture::new();
    let root = f.tmp.path();
    system(&f, "inactive", 3);
    fs::create_dir_all(root.join("old/bin")).unwrap();
    executable(&root.join("old/bin/thala"), &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{0}/args'\nprintf '%s\\n' \"$THALA_CONFIG\" \"$USER\" \"$PATH\" > '{0}/env'\nexit \"${{EXIT_CODE:-0}}\"\n", root.display()));
    symlink("release-a", root.join("current")).unwrap();
    for value in ["relative", "/nonexistent"] {
        let out = f
            .command(&["restore-backup", "a.sqlite"])
            .env("THALA_RESTORE_PROGRAM_ROOT", value)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3));
    }
    assert!(
        f.calls().is_empty(),
        "unexpected thala calls: {}",
        f.calls()
    );
    assert!(!root.join("args").exists());
    let run = |code: &str| {
        f.command(&["restore-backup", "a.sqlite", "--accept-loss"])
            .env("THALA_RESTORE_PROGRAM_ROOT", root.join("old"))
            .env("EXIT_CODE", code)
            .output()
            .unwrap()
    };
    assert_eq!(run("0").status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(root.join("args")).unwrap(),
        format!(
            "volume\nrestore-backup\n{}/backups/a.sqlite\n--accept-loss\n",
            root.display()
        )
    );
    let env = fs::read_to_string(root.join("env")).unwrap();
    assert!(env.contains(&root.join("daemon.json").display().to_string()));
    assert!(env.contains("\ntest\n"));
    assert!(env.contains(&format!("{}/old/bin:", root.display())));
    assert_eq!(run("3").status.code(), Some(3));
    assert_eq!(run("1").status.code(), Some(4));
    assert_eq!(
        fs::read_link(root.join("current")).unwrap().to_str(),
        Some("release-a")
    );
    assert!(
        f.calls().is_empty(),
        "unexpected thala calls: {}",
        f.calls()
    );
}
