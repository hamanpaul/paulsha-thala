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

#[test]
fn direct_exec_uses_configured_program_and_environment() {
    use std::fs;
    use std::process::Command;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bin = root.join("program/bin");
    fs::create_dir_all(&bin).unwrap();
    let config = root.join("daemon.json");
    fs::write(
        &config,
        format!(
            r#"{{"paths":{{"program_root":"{}"}}}}"#,
            root.join("program").display()
        ),
    )
    .unwrap();
    direct_ctl::executable(&bin.join("thala"), "#!/bin/sh\nprintf '%s\\n' \"$*\" \"$THALA_CONFIG\" \"$THALA_RUN_DIR\" \"$PATH\" \"$LANG\"\n");
    let output = Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .args(["exec", "status", "--runtime"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("USER", "test")
        .env("THALA_DEPLOYMENT", "direct")
        .env("THALA_HOST_ROOT", root)
        .env("THALA_DIRECT_CONFIG", &config)
        .env("THALA_DIRECT_RUN_DIR", root.join("run"))
        .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"))
        .env("THALA_DIRECT_UNIT", "thala-test.service")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("status --runtime"));
    assert!(text.contains(config.to_str().unwrap()));
    assert!(text.contains(root.join("run").to_str().unwrap()));
    assert!(text.contains(root.join("runtimes/current/thala/bin").to_str().unwrap()));
    assert!(text.contains("C.UTF-8"));
}

#[test]
fn direct_rejects_other_users_before_opening_ops_input() {
    use std::process::Command;
    let tmp = tempfile::tempdir().unwrap();
    for host_root in [Some(tmp.path()), None] {
        let mut command = Command::new("bash");
        command
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(["-c", ". scripts/container/thala-ctl.d/common.sh; . scripts/container/thala-ctl.d/direct.sh; . scripts/container/thala-ctl.d/ops-log.sh; thala_ctl_exec_user thala-local intervene unclassified"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("THALA_DEPLOYMENT", "direct");
        if let Some(root) = host_root {
            command.env("THALA_HOST_ROOT", root);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(4));
    }
}

#[test]
fn direct_stdin_matches_container_rules() {
    use std::fs;
    use std::io::Write;
    use std::process::{Command, Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("program/bin")).unwrap();
    fs::create_dir_all(root.join("audit")).unwrap();
    fs::write(root.join("audit/ops.jsonl"), "audit-input\n").unwrap();
    fs::write(
        root.join("daemon.json"),
        format!(
            r#"{{"paths":{{"program_root":"{}"}}}}"#,
            root.join("program").display()
        ),
    )
    .unwrap();
    direct_ctl::executable(
        &root.join("program/bin/thala"),
        "#!/bin/sh\nIFS= read -r line || true\nprintf '%s\\n' \"${line:-empty}\"\n",
    );
    for (args, expected) in [
        ("status --runtime", "empty"),
        ("intervene unclassified", "audit-input"),
        (
            "trial envelope status --control-group-stdin",
            "caller-input",
        ),
    ] {
        let script = format!(". scripts/container/thala-ctl.d/common.sh; . scripts/container/thala-ctl.d/direct.sh; . scripts/container/thala-ctl.d/ops-log.sh; thala_ctl_exec_user thala-core {args}");
        let mut child = Command::new("bash")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(["-c", &script])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("THALA_DEPLOYMENT", "direct")
            .env("THALA_HOST_ROOT", root)
            .env("THALA_DIRECT_CONFIG", root.join("daemon.json"))
            .env("THALA_DIRECT_RUN_DIR", root.join("run"))
            .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"caller-input\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            expected,
            "{args}"
        );
    }
}

#[test]
fn deployment_help_and_rejections() {
    let f = direct_ctl::Fixture::new();
    let direct = f.run(&["--help"]);
    assert_eq!(String::from_utf8(direct.stdout).unwrap(), "OK thala-ctl <子命令>\n子命令：build preflight up down restart reload init-reset exec pause resume health logs sync-creds sync-skills seed-repo volume-key disk-guard doctor restore-backup repo sync-target deliver upgrade-runtime rollback-runtime cleanup\n");
    let expected = "OK thala-ctl <子命令>\n子命令：build preflight up down restart reload init-reset exec pause resume health logs sync-creds sync-skills seed-repo volume-key disk-guard doctor restore-backup exec-root replace upgrade-image rollback-image advance-target m5\n";
    for deployment in [None, Some("container")] {
        let mut c = f.command(&["--help"]);
        if let Some(v) = deployment {
            c.env("THALA_DEPLOYMENT", v);
        } else {
            c.env_remove("THALA_DEPLOYMENT");
        }
        assert_eq!(
            String::from_utf8(c.output().unwrap().stdout).unwrap(),
            expected
        );
    }
    for cmd in [
        "exec-root",
        "replace",
        "advance-target",
        "m5",
        "upgrade-image",
        "rollback-image",
    ] {
        let o = f.run(&[cmd]);
        assert_eq!(o.status.code(), Some(2), "{cmd}");
        assert!(String::from_utf8_lossy(&o.stdout).starts_with("FAILED"));
    }
    let o = f
        .command(&["upgrade-runtime"])
        .env("THALA_DEPLOYMENT", "container")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(!f.tmp.path().join("audit/ops.jsonl").exists());
    for (name, value) in [
        ("THALA_DEPLOYMENT", "bad"),
        ("THALA_DIRECT_UNIT", ""),
        ("THALA_DIRECT_UNIT", "thala-BAD.service"),
        ("THALA_DIRECT_RUN_DIR", "relative"),
        ("THALA_DIRECT_RUNTIMES", "relative"),
        ("THALA_DIRECT_CONFIG", "/nonexistent/config"),
    ] {
        assert_eq!(
            f.command(&["up"])
                .env(name, value)
                .output()
                .unwrap()
                .status
                .code(),
            Some(2),
            "{name}"
        );
    }
    assert_eq!(f.run(&["up"]).status.code(), Some(2));
}

#[test]
fn disk_guard_and_receipts() {
    use std::fs;
    let f = direct_ctl::Fixture::new();
    let low = f
        .command(&["disk-guard"])
        .env("THALA_TEST_FREE_BYTES", "1")
        .output()
        .unwrap();
    assert_eq!(
        low.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&low.stdout)
    );
    assert!(f.calls().contains("drain --reason host-disk"));
    let mounts = fs::read_to_string(f.tmp.path().join("mounts")).unwrap();
    assert_eq!(mounts.lines().count(), 4);
    assert!(mounts
        .lines()
        .all(|line| line.ends_with(f.tmp.path().to_str().unwrap())));
    let high = f
        .command(&["disk-guard"])
        .env("THALA_TEST_FREE_BYTES", "999999999999")
        .output()
        .unwrap();
    assert_eq!(high.status.code(), Some(0));
    assert!(f.calls().contains("drain --reopen --reason host-disk"));
    let o = f.run(&["exec", "submit", "--smoke"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert!(f.calls().contains("ops receipt --op"));
    assert!(f.tmp.path().join("audit/ops.jsonl").exists());
    direct_ctl::executable(
        &f.tmp.path().join("fakebin/systemctl"),
        "#!/bin/sh\necho 'Environment=THALA_CONFIG=/nonexistent/config'\n",
    );
    let o = f.run(&["exec", "submit", "--smoke"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(!fs::read_to_string(f.tmp.path().join("audit/ops.pending"))
        .unwrap()
        .is_empty());
    assert!(!f.tmp.path().join("docker").exists());
}

#[test]
fn direct_exit_codes_and_ack() {
    let f = direct_ctl::Fixture::new();
    let bin = f.tmp.path().join("program/bin/thala");
    for (code, expected, verdict) in [
        (0, 0, "OK"),
        (1, 4, "FAILED"),
        (3, 3, "REFUSED"),
        (5, 5, "FAILED"),
    ] {
        direct_ctl::executable(&bin, &format!("#!/bin/sh\nexit {code}\n"));
        let o = f.run(&["exec", "status", "--runtime"]);
        assert_eq!(o.status.code(), Some(expected));
        assert!(String::from_utf8_lossy(&o.stdout).starts_with(verdict));
    }
    std::fs::remove_file(bin).unwrap();
    assert_eq!(f.run(&["exec", "status"]).status.code(), Some(4));
    let script = ". scripts/container/thala-ctl.d/common.sh; . scripts/container/thala-ctl.d/direct.sh; thala_ctl_ack_docker_api";
    let output = std::process::Command::new("bash")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["-c", script])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("THALA_DEPLOYMENT", "direct")
        .env("THALA_DIRECT_CONFIG", f.tmp.path().join("daemon.json"))
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"true\n");
    assert!(!f.tmp.path().join("docker").exists());
}

#[test]
fn container_basename_calls_match_baseline() {
    let f = direct_ctl::Fixture::new();
    let root = f.tmp.path();
    direct_ctl::executable(&root.join("fakebin/basename"), &format!("#!/bin/sh\nprintf '%s\\n' \"${{1##*/}}\" >> '{}/basename-calls'\nexec /usr/bin/basename \"$@\"\n", root.display()));
    let output = f
        .command(&["--help"])
        .env("THALA_DEPLOYMENT", "container")
        .output()
        .unwrap();
    assert!(output.status.success());
    let calls = std::fs::read_to_string(root.join("basename-calls")).unwrap();
    // 基準 6b6a5764 的載入紀錄；新增 direct.sh 不得增加外部呼叫。
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        vec![
            "advance-target.sh",
            "build.sh",
            "common.sh",
            "disk-guard.sh",
            "doctor.sh",
            "down.sh",
            "egress-capture.sh",
            "exec.sh",
            "health.sh",
            "m5-pair-run.sh",
            "m5.sh",
            "ops-log.sh",
            "preflight.sh",
            "replace.sh",
            "restore-backup.sh",
            "rollback-image.sh",
            "seed-repo.sh",
            "sync-creds.sh",
            "sync-skills.sh",
            "up.sh",
            "upgrade-image.sh",
            "volume-key.sh"
        ]
    );
}

#[test]
fn container_exec_unchanged_and_inactive_disk_guard() {
    let f = direct_ctl::Fixture::new();
    let mut outputs = Vec::new();
    for deployment in [None, Some("container")] {
        let mut c = f.command(&["exec", "status", "--runtime"]);
        if let Some(v) = deployment {
            c.env("THALA_DEPLOYMENT", v);
        } else {
            c.env_remove("THALA_DEPLOYMENT");
        }
        let o = c.output().unwrap();
        outputs.push((o.status.code(), o.stdout));
    }
    assert_eq!(outputs[0], outputs[1]);
    let calls = std::fs::read_to_string(f.tmp.path().join("docker")).unwrap();
    let lines: Vec<_> = calls.lines().collect();
    assert_eq!(lines.len() % 2, 0);
    assert_eq!(&lines[..lines.len() / 2], &lines[lines.len() / 2..]);
    assert!(lines[0].starts_with("exec "));
    direct_ctl::executable(
        &f.tmp.path().join("fakebin/systemctl"),
        "#!/bin/sh\nexit 3\n",
    );
    let o = f
        .command(&["disk-guard"])
        .env("THALA_TEST_FREE_BYTES", "1")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(3));
    assert!(!f.calls().contains("drain"));
}

#[test]
fn disk_guard_rejects_incomplete_direct_samples() {
    use std::fs;
    for missing_key in [true, false] {
        let f = direct_ctl::Fixture::new();
        let root = f.tmp.path();
        if missing_key {
            fs::write(root.join("daemon.json"), format!(r#"{{"paths":{{"program_root":"{0}/program","state_dir":"{0}"}},"repo_dir":"{0}"}}"#, root.display())).unwrap();
        } else {
            direct_ctl::executable(&root.join("fakebin/findmnt"), &format!("#!/bin/sh\nprintf '%s\\n' x >> '{0}/findmnt-count'\n[ \"$(wc -l < '{0}/findmnt-count')\" -lt 3 ] || exit 1\necho /\n", root.display()));
        }
        let output = f
            .command(&["disk-guard"])
            .env("THALA_TEST_FREE_BYTES", "999999999999")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(4),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).starts_with("FAILED"));
        assert!(!f.calls().contains("drain --reopen"));
    }
}
