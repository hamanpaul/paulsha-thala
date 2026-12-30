#![cfg(unix)]

#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use direct_ctl::{ctl, executable, Fixture};
use std::fs;

#[test]
fn sync_target_uses_only_the_direct_instance() {
    let container = ctl("container", &["sync-target", "upstream"]);
    assert_eq!(container.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&container.stdout).contains("不適用於容器部署"));

    let f = Fixture::new();
    let help = f.run(&["sync-target", "--help"]);
    assert!(help.status.success());
    let usage = String::from_utf8_lossy(&help.stdout);
    assert!(usage.contains("sync-target [--repo ID] [--branch BRANCH]"));
    assert!(
        usage.contains("0 表示只試一次") && usage.contains("共享鎖"),
        "{usage}"
    );
    for args in [
        &["sync-target", "--config", "other.json", "upstream"][..],
        &["sync-target", "upstream", "--config=other.json"],
    ] {
        let output = f.run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stdout).contains("THALA_DIRECT_CONFIG"));
    }
    assert!(!f
        .calls()
        .lines()
        .any(|line| line.starts_with("sync-target")));
}

#[test]
fn sync_target_forwards_git_settings_and_arguments_without_logging_the_source() {
    let f = Fixture::new();
    let root = f.tmp.path();
    executable(
        &root.join("program/bin/thala"),
        r#"#!/bin/sh
set -eu
case "$1" in
    ops) echo ops-receipt/v1 ;;
    sync-target)
        [ "$THALA_CONFIG" = "$HOME/daemon.json" ]
        [ "$SSH_AUTH_SOCK" = "$HOME/agent" ]
        [ "$XDG_CONFIG_HOME" = "$HOME/config" ]
        [ "$GIT_CONFIG_GLOBAL" = "$HOME/git config" ]
        [ -z "${GIT_DIR+x}" ]
        printf '%s\n' "$@" > "$HOME/args"
        ;;
    status) [ -z "${SSH_AUTH_SOCK+x}${XDG_CONFIG_HOME+x}${GIT_CONFIG_GLOBAL+x}" ] ;;
    *) exit 4 ;;
esac
"#,
    );
    for source in [
        "a path/upstream.bundle",
        "https://example.invalid/repo?key=value",
    ] {
        let args = ["sync-target", "--repo", "alpha", "--branch", "main", source];
        for command in [&args[..], &["exec", "status"]] {
            let output = f
                .command(command)
                .env("SSH_AUTH_SOCK", root.join("agent"))
                .env("XDG_CONFIG_HOME", root.join("config"))
                .env("GIT_CONFIG_GLOBAL", root.join("git config"))
                .env("GIT_DIR", "unrelated")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let forwarded = fs::read_to_string(root.join("args")).unwrap();
        assert_eq!(forwarded.lines().collect::<Vec<_>>(), args);
        let audit = fs::read_to_string(root.join("audit/ops.jsonl")).unwrap();
        assert!(audit.contains("sync-target"));
        assert!(!audit.contains(source));
    }
}

#[test]
fn sync_target_preserves_refusal_details_and_status() {
    let f = Fixture::new();
    executable(
        &f.tmp.path().join("program/bin/thala"),
        "#!/bin/sh\nif [ \"$1\" = sync-target ]; then echo '無法快轉'; exit 3; fi\n",
    );
    let output = f.run(&["sync-target", "upstream"]);
    assert_eq!(output.status.code(), Some(3));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("REFUSED") && text.contains("無法快轉"));
}
