#![cfg(unix)]

#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;

const GOOD: &str = "euid=1000\nlinger=yes\ncontrollers=memory,pids\nrun_fs=tmpfs\nrun_owner=yes\nrun_mode=0700\ntools=ok\nstate_fs=ext4\ndocker_api=unreachable";

#[test]
fn injected_checks_and_docker_ack() {
    let f = direct_ctl::Fixture::new();
    let run = |probe: &str| {
        f.command(&["preflight"])
            .env("THALA_PREFLIGHT_PROBE", probe)
            .output()
            .unwrap()
    };
    let out = run(GOOD);
    assert!(out.status.success(), "{:?}", out);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "OK preflight deployment=direct linger=yes controllers=memory,pids run_parent=tmpfs:0700 tools=ok docker_api=unreachable\n");
    assert!(!f.tmp.path().join("docker").exists());
    for (from, to, message) in [
        ("euid=1000", "euid=0", "UID"),
        ("linger=yes", "linger=no", "linger"),
        (
            "controllers=memory,pids",
            "controllers=memory",
            "controllers",
        ),
        ("run_fs=tmpfs", "run_fs=ext4", "tmpfs"),
        ("run_owner=yes", "run_owner=no", "擁有"),
        ("run_mode=0700", "run_mode=0755", "0700"),
        ("tools=ok", "tools=gcc", "gcc"),
        ("state_fs=ext4", "state_fs=9p", "9p"),
    ] {
        let out = run(&GOOD.replace(from, to));
        assert_eq!(out.status.code(), Some(3), "{from}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .contains(message),
            "{out:?}"
        );
    }
    let reachable = GOOD.replace("docker_api=unreachable", "docker_api=reachable");
    let out = run(&reachable);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("reachable-owner-accepted"));
    for ack in ["false", "\"true\"", "null"] {
        std::fs::write(
            f.tmp.path().join("daemon.json"),
            format!("{{\"docker_api_reachable_ack\":{ack}}}"),
        )
        .unwrap();
        let out = run(&reachable);
        assert_eq!(out.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&out.stdout).contains("docker API"));
    }
}

#[test]
fn actual_probe_has_all_values() {
    let f = direct_ctl::Fixture::new();
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/container/thala-ctl.d/preflight.sh"
    );
    let out = f.command(&[]).arg("--help").output().unwrap();
    assert!(out.status.success());
    let out = std::process::Command::new("bash")
        .arg("-c")
        .arg("source \"$1\"; thala_ctl_direct_preflight_probe")
        .arg("test")
        .arg(script)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("THALA_DIRECT_CONFIG", f.tmp.path().join("daemon.json"))
        .env("THALA_DIRECT_RUN_DIR", f.tmp.path().join("run"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for key in [
        "euid",
        "linger",
        "controllers",
        "run_fs",
        "run_owner",
        "run_mode",
        "tools",
        "state_fs",
        "docker_api",
    ] {
        assert!(
            text.lines().any(|line| line
                .strip_prefix(&format!("{key}="))
                .is_some_and(|v| !v.is_empty())),
            "{key}: {text}"
        );
    }
}
