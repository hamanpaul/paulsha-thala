//! F-CTL2 (WP14d r8): keep every non-empty inner thala-ctl line indented.
#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const DOCKER: &str = r##"#!/usr/bin/env python3
import json, os, pathlib, sys

args = sys.argv[1:]
state_path = pathlib.Path(os.environ['DOCKER_STATE'])
try:
    state = json.loads(state_path.read_text())
except FileNotFoundError:
    state = {'container': False, 'volumes': []}

def save():
    state_path.write_text(json.dumps(state))

if args[0] == 'exec':
    mode = os.environ.get('INNER', 'ok')
    if mode == 'plain-success':
        print('promotion-123；待判定，看 release status')
        sys.exit(100)
    if mode == 'plain-failure':
        print('daemon refused the operation')
        print('diagnostic detail')
        sys.exit(101)
    if mode == 'health-success':
        print('health is ready')
        sys.exit(100)
    print('OK inner command completed')
    sys.exit(100)
elif args[0] == 'inspect':
    if '--format' in args:
        fmt = args[args.index('--format') + 1]
        if 'State.Health' in fmt:
            print('healthy')
        elif '.State.Running' in fmt:
            print('true' if state['container'] else 'false')
        elif 'thala.installer-run' in fmt:
            print('manual-test')
        elif '.Image' in fmt:
            print('sha256:fixture-image')
        else:
            sys.exit(1)
        sys.exit(0 if state['container'] else (1 if 'State.Health' not in fmt else 0))
    sys.exit(0 if state['container'] else 1)
elif args[0] == 'image' and args[1] == 'inspect':
    if '--format' in args and '.Id' in args[args.index('--format') + 1]:
        print('sha256:fixture-image')
    sys.exit(0)
elif args[0] == 'volume':
    if args[1] == 'inspect':
        name = args[-1]
        if name not in state['volumes']:
            sys.exit(1)
        if '--format' in args:
            print('manual-test')
        sys.exit(0)
    if args[1] == 'create':
        state['volumes'].append(args[-1])
        save()
        print(args[-1])
        sys.exit(0)
elif args[0] == 'run':
    if '--entrypoint' in args and args[args.index('--entrypoint') + 1] == 'cat':
        print('{"key":"fixture-key","state":"complete"}')
        sys.exit(0)
    state['container'] = True
    save()
    print('fixture-container')
    sys.exit(0)
elif args[0] == 'info':
    sys.exit(0)
sys.exit(1)
"##;

fn run(args: &[&str], inner: &str) -> std::process::Output {
    let root = tempfile::tempdir().unwrap();
    let docker = root.path().join("docker");
    fs::write(&docker, DOCKER).unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    let ctl = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");

    Command::new("bash")
        .arg(ctl)
        .args(args)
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
        .env("THALA_HOST_ROOT_FSTYPE", "ext4")
        .env("THALA_HOST_DISK_PATHS", root.path())
        .env("THALA_TEST_FREE_BYTES", "999999999999")
        .env(
            "THALA_PREFLIGHT_PROBE",
            "api=ok\nhidepid=0\ncap=eb\nsocks=0\n",
        )
        .env("THALA_IMAGE", "fixture:image")
        .env("THALA_CONTAINER", "thala-runtime")
        .env("THALA_HEALTH_TIMEOUT_SECS", "1")
        .env("DOCKER_STATE", root.path().join("docker-state.json"))
        .env("INNER", inner)
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap()
}

fn assert_single_first_line_verdict(out: &std::process::Output, rc: i32, verdict: &str) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(rc), "{stdout}");
    let verdicts = stdout
        .lines()
        .filter(|line| {
            ["OK ", "REFUSED ", "FAILED "]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .count();
    assert_eq!(verdicts, 1, "{stdout}");
    assert!(
        stdout.lines().next().unwrap().starts_with(verdict),
        "{stdout}"
    );
    stdout
}

#[test]
fn s17c_ctl_f_ctl2_exec_promote_plain_success_indents_inner_text() {
    let out = run(&["exec", "release", "promote", "x"], "plain-success");
    let stdout = assert_single_first_line_verdict(&out, 0, "OK ");
    assert!(
        stdout.contains("\n  promotion-123；待判定，看 release status"),
        "{stdout}"
    );
}

#[test]
fn s17c_ctl_f_ctl2_exec_plain_failure_indents_all_inner_diagnostics() {
    let out = run(&["exec", "status", "--runtime"], "plain-failure");
    let stdout = assert_single_first_line_verdict(&out, 4, "FAILED ");
    assert!(
        stdout.contains("\n  daemon refused the operation"),
        "{stdout}"
    );
    assert!(stdout.contains("\n  diagnostic detail"), "{stdout}");
}

#[test]
fn s17c_ctl_f_ctl2_up_success_has_one_first_line_verdict() {
    let out = run(&["up", "--fresh"], "ok");
    let stdout = assert_single_first_line_verdict(&out, 0, "OK ");
    assert!(
        stdout.starts_with("OK container=thala-runtime volume_set=fixture-key"),
        "{stdout}"
    );
}

#[test]
fn s17c_ctl_f_ctl2_health_success_has_one_first_line_verdict() {
    let out = run(&["health"], "health-success");
    let stdout = assert_single_first_line_verdict(&out, 0, "OK ");
    assert!(stdout.contains("thala=0 inspect=healthy"), "{stdout}");
}
