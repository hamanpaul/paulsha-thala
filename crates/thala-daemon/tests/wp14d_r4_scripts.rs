//! R4 J8-N3/N4: run both shipping entries with isolated Docker/CLI substitutes.
#![cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn executable(path: &Path, source: &str) {
    fs::write(path, source).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

const DOCKER: &str = r#"#!/usr/bin/env python3
import os, sys
root=os.environ['THALA_HOST_ROOT']; a=sys.argv[1:]
if a[0]=='inspect':
    if '--format' not in a: sys.exit(0 if os.path.exists(os.path.join(root, a[-1])) else 1)
    fmt=a[a.index('--format')+1]
    if 'installer-run' in fmt: print('r4-run')
    elif 'Health' in fmt: print('unhealthy' if os.environ.get('HEALTH_FAIL') else 'healthy')
    elif 'Running' in fmt: print('false' if os.path.exists(os.path.join(root,'stopped')) else 'true')
    else: print('old:image')
elif a[0]=='image':
    if 'thala.control-evidence' in ' '.join(a): print('m5-control-2'); sys.exit(0)
    import json
    print(json.dumps({'org.opencontainers.image.revision':'ab'*20, 'thala.flavor':'prod',
        'thala.daemon-protocol':'1', 'thala.monitor-wire':'2', 'thala.schema-range':'5..=5'}))
elif a[0]=='volume': print('r4-run')
elif a[0] in ('stop', 'start', 'rm', 'rename'):
    from pathlib import Path
    base=Path(root)
    if a[0]=='stop': (base/'stopped').touch()
    elif a[0]=='start':
        if os.environ.get('START_FAIL'): sys.exit(1)
        (base/'stopped').unlink(missing_ok=True)
    elif a[0]=='rm': (base/a[-1]).unlink(missing_ok=True)
    elif a[0]=='rename': (base/a[1]).rename(base/a[2])
elif a[0]=='exec':
    if os.environ['FAIL']=='backup': print('FAILED backup diagnostic'); sys.exit(4)
    print('OK backup diagnostic')
elif a[0]=='run':
    if '--entrypoint' in a and a[a.index('--entrypoint')+1]=='/opt/thala/bin/thala-daemon' and '--build-info' in a: print('{"daemon_protocol":1,"monitor_wire":2,"schema_contract":{"range":{"readable_min":5,"readable_max":5,"writable_min":5,"writable_max":5},"migration_target":5}}')
    elif a[-1]=='/opt/thala/harness-versions.json': print('{"codex":"fixture"}')
    else:
        if os.environ['FAIL']=='restore': print('REFUSED restore diagnostic'); sys.exit(3)
        print('OK restore diagnostic')
else: raise SystemExit('unexpected Docker call '+str(a))
"#;
const CTL: &str = r#"#!/usr/bin/env python3
import os, sys
root=os.environ['THALA_HOST_ROOT']; a=sys.argv[1:]
with open(os.path.join(root, 'calls'),'a') as f: f.write(' '.join(a)+'\n')
key=a[0]
if key=='health':
    # Host health is degraded (exit 2) whenever the Drain gate is closed.
    print('degraded: drain gate closed'); sys.exit(2)
if a[:3]==['exec','doctor','--strict']: key='doctor'
elif a[:3]==['exec','doctor','--json']:
    print('OK doctor report'); print('{"entries":[{"kind":"fixture-error"}]}'); sys.exit(0)
elif a[:3]==['exec','drain','--reopen']: key='reopen'
elif a[:4]==['exec','drain','--reason','upgrade']: key='drain'
if os.environ['FAIL']==key:
    print('FAILED inner diagnostic'); print('OK earlier child succeeded'); print('diagnostic-tail')
    sys.exit(int(os.environ['FAIL_RC']))
if key=='volume-key': print('OK volume_set=r4-key state=complete'); sys.exit(0)
if key=='up':
    with open(os.path.join(root, 'thala-runtime'), 'w') as f: f.write('replacement')
if key=='drain': print('opened=true')
print('OK inner succeeded'); print('diagnostic-tail')
"#;

fn run(
    command: &str,
    failure: &str,
    rc: i32,
    dispatcher: bool,
) -> (tempfile::TempDir, std::process::Output) {
    run_with(command, failure, rc, dispatcher, &[])
}

fn run_with(
    command: &str,
    failure: &str,
    rc: i32,
    dispatcher: bool,
    extra: &[(&str, &str)],
) -> (tempfile::TempDir, std::process::Output) {
    let root = tempfile::tempdir().unwrap();
    executable(&root.path().join("docker"), DOCKER);
    executable(&root.path().join("ctl"), CTL);
    fs::write(root.path().join("thala-runtime"), "original").unwrap();
    fs::write(root.path().join("image-upgrade.json"), r#"{"previous_image":"old:image","image":"new:image","backup":"before.sqlite","force":false}"#).unwrap();
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container");
    let mut process = Command::new("bash");
    if dispatcher {
        process.arg(scripts.join("thala-ctl")).arg(command);
    } else {
        process.arg(scripts.join(format!("thala-ctl.d/{command}.sh")));
    }
    process.arg(if command == "upgrade-image" {
        "new:image"
    } else {
        "old:image"
    });
    if command == "rollback-image" {
        process.arg("--accept-loss");
    }
    let output = process
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("HOME", root.path())
        .env("THALA_HOST_ROOT", root.path())
        .env("THALA_CTL", root.path().join("ctl"))
        .env("THALA_CONTAINER", "thala-runtime")
        .env("FAIL", failure)
        .env("FAIL_RC", rc.to_string())
        .env("THALA_RESTORE_HEALTH_TIMEOUT", "1")
        .env("THALA_RESTORE_HEALTH_POLL", "1")
        .envs(extra.iter().copied())
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap();
    (root, output)
}

fn assert_conclusion(output: &std::process::Output, rc: i32, verdict: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(rc),
        "stdout={stdout}\nstderr={stderr}"
    );
    let conclusions: Vec<_> = stdout
        .lines()
        .filter(|line| {
            ["OK ", "FAILED ", "REFUSED "]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .collect();
    assert_eq!(conclusions.len(), 1, "stdout={stdout}\nstderr={stderr}");
    assert!(conclusions[0].starts_with(verdict), "{stdout}");
    assert_eq!(
        stdout.lines().next(),
        conclusions.first().copied(),
        "conclusion must be the first stdout line: {stdout}"
    );
    assert!(
        !stderr.lines().any(|line| ["OK ", "FAILED ", "REFUSED "]
            .iter()
            .any(|prefix| line.starts_with(prefix))),
        "{stderr}"
    );
}

#[test]
fn s17c_9_j8_image_commands_have_one_first_line_conclusion_for_success_failure_and_refusal() {
    for command in ["upgrade-image", "rollback-image"] {
        for dispatcher in [false, true] {
            for (failure, rc, verdict) in [
                ("", 0, "OK "),
                ("doctor", 2, "FAILED "),
                ("doctor", 4, "FAILED "),
                ("preflight", 3, "REFUSED "),
                ("preflight", 4, "FAILED "),
                ("reopen", 4, "FAILED "),
                ("drain", 5, "FAILED "),
                ("up", 5, "FAILED "),
            ] {
                let (_root, output) = run(command, failure, rc, dispatcher);
                // doctor errors are container-command failures: always exit 4 (r5 b).
                let expected = if failure == "doctor" { 4 } else { rc };
                assert_conclusion(&output, expected, verdict);
                assert!(
                    String::from_utf8_lossy(&output.stdout).contains("diagnostic-tail"),
                    "{output:?}"
                );
            }
        }
    }
}

/// r5 (b): thala exits 3 for doctor --strict errors; both image commands still report FAILED/4.
#[test]
fn s17c_9_j8_doctor_error_exit_3_is_failed_with_exit_4_not_refused() {
    for command in ["upgrade-image", "rollback-image"] {
        for dispatcher in [false, true] {
            let (root, output) = run(command, "doctor", 3, dispatcher);
            assert_conclusion(&output, 4, "FAILED ");
            let calls = fs::read_to_string(root.path().join("calls")).unwrap();
            assert!(!calls.contains("drain --reopen"), "{calls}");
        }
    }
}

#[test]
fn s17c_9_j8_upgrade_doctor_failure_reports_old_tag_and_retry_on_stdout_without_reopening() {
    for dispatcher in [false, true] {
        let (root, output) = run("upgrade-image", "doctor", 4, dispatcher);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("thala-ctl rollback-image old:image"),
            "{output:?}"
        );
        assert!(
            stdout.contains("重試") && stdout.contains("備份="),
            "{output:?}"
        );
        assert!(
            stdout.contains("fixture-error")
                || String::from_utf8_lossy(&output.stderr).contains("fixture-error"),
            "read-only doctor report lost: {output:?}"
        );
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(!calls.contains("drain --reopen"), "{calls}");
        assert_conclusion(&output, 4, "FAILED ");
    }
}

#[test]
fn s17c_9_j8_image_backup_and_restore_failures_keep_one_first_line_conclusion() {
    for dispatcher in [false, true] {
        let (_, output) = run("upgrade-image", "backup", 4, dispatcher);
        assert_conclusion(&output, 4, "FAILED ");
        let (root, output) = run("rollback-image", "restore", 3, dispatcher);
        // P13 normal image rollback never invokes disaster restore, even when it would fail.
        assert_conclusion(&output, 0, "OK ");
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(!calls.contains("restore-backup"), "{calls}");
    }
}

fn running(root: &Path) -> bool {
    !root.join("stopped").exists()
}

#[test]
fn s17c_9_j8_rollback_failed_new_start_restores_original_container_running_and_healthy() {
    for dispatcher in [false, true] {
        let (root, output) = run("rollback-image", "up", 4, dispatcher);
        assert_conclusion(&output, 4, "FAILED ");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("healthy"), "{stdout}");
        assert_eq!(
            fs::read_to_string(root.path().join("thala-runtime")).unwrap(),
            "original"
        );
        assert!(running(root.path()), "original container left stopped");
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(!calls.contains("drain --reopen"), "{calls}");
    }
}

#[test]
fn s17c_9_j8_rollback_restore_failure_reports_failed_first_line_with_manual_steps() {
    for dispatcher in [false, true] {
        for extra in [("HEALTH_FAIL", "1"), ("START_FAIL", "1")] {
            let (_root, output) = run_with("rollback-image", "up", 3, dispatcher, &[extra]);
            assert_conclusion(&output, 4, "FAILED ");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let first = stdout.lines().next().unwrap();
            assert!(
                first.contains("docker start") && first.contains("人工"),
                "{stdout}"
            );
        }
    }
}

/// r5 (a): the host `thala-ctl health` is degraded (exit 2) because the Drain gate stays closed,
/// yet Docker HEALTHCHECK is healthy: restoration succeeds without reopening the gate.
#[test]
fn s17c_9_j8_rollback_restore_accepts_docker_healthy_while_host_health_is_degraded() {
    for dispatcher in [false, true] {
        let (root, output) = run("rollback-image", "up", 4, dispatcher);
        assert_conclusion(&output, 4, "FAILED ");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let first = stdout.lines().next().unwrap();
        assert!(
            first.contains("doctor --strict") && first.contains("exec drain --reopen"),
            "{stdout}"
        );
        assert!(
            first.contains("healthy") && first.contains("Drain"),
            "{stdout}"
        );
        assert!(running(root.path()));
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(
            !calls.lines().any(|l| l == "health"),
            "host health used: {calls}"
        );
        assert!(
            !calls.contains("drain --reopen"),
            "gate opened early: {calls}"
        );
    }
}
