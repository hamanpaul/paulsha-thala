//! R9: preserve stdout conclusions while appending stderr diagnostics as indented output.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const DOCKER: &str = r##"#!/usr/bin/env python3
import json, os, sys
a = sys.argv[1:]
if a[0] == 'inspect':
    fmt = a[a.index('--format') + 1]
    if 'installer-run' in fmt:
        print('r9-run')
    elif 'State.Health' in fmt:
        print('healthy')
    elif 'Config.Image' in fmt:
        print('old:image')
    else:
        print('true')
elif a[:2] == ['image', 'inspect']:
    if 'thala.control-evidence' in ' '.join(a): print('m5-control-2'); sys.exit(0)
    print(json.dumps({
        'org.opencontainers.image.revision': 'ab' * 20,
        'thala.flavor': 'prod',
        'thala.daemon-protocol': '1',
        'thala.monitor-wire': '2',
        'thala.schema-range': '5..=5',
    }))
elif a[0] == 'run' and '--entrypoint' in a and a[a.index('--entrypoint')+1] == '/opt/thala/bin/thala-daemon' and '--build-info' in a:
    print('{"daemon_protocol":1,"monitor_wire":2,"schema_contract":{"range":{"readable_min":5,"readable_max":5,"writable_min":5,"writable_max":5},"migration_target":5}}')
elif a[0] == 'run':
    print('{"codex":"fixture"}')
elif a[0] == 'exec':
    print('OK backup created')
elif a[0] in ('stop', 'rm'):
    pass
else:
    raise SystemExit('unexpected docker command: ' + repr(a))
"##;

const CTL: &str = r##"#!/usr/bin/env python3
import os, sys
a = sys.argv[1:]
if a[:4] == ['exec', 'trial', 'freeze', 'status']:
    print('OK no active freeze')
elif a[0] in ('disk-guard', 'preflight'):
    print('OK fixture check')
elif a[:4] == ['exec', 'drain', '--reason', 'upgrade']:
    print('OK drain complete')
elif a[:3] == ['exec', 'doctor', '--strict']:
    print('FAILED doctor strict error')
    print('--strict report follows')
    sys.exit(3)
elif a[:3] == ['exec', 'doctor', '--json']:
    print('doctor report from fixture')
elif a[0] == 'up':
    print('OK container=thala-runtime volume_set=r9-key')
else:
    raise SystemExit('unexpected ctl command: ' + repr(a))
"##;

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn ctl_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl")
}

fn run_with(
    args: &[&str],
    docker_script: &str,
    ctl_script: Option<&str>,
) -> (tempfile::TempDir, Output) {
    let root = tempfile::tempdir().unwrap();
    executable(&root.path().join("docker"), docker_script);
    let fake_ctl = root.path().join("ctl");
    if let Some(script) = ctl_script {
        executable(&fake_ctl, script);
    }
    let mut command = Command::new("bash");
    command
        .arg(ctl_path())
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
        .env("THALA_CONTAINER", "thala-runtime")
        .env_remove("THALA_HOST_ENV");
    if ctl_script.is_some() {
        command.env("THALA_CTL", fake_ctl);
    }
    let output = command.output().unwrap();
    (root, output)
}

fn assert_single_first_line_verdict(output: &Output, code: i32, verdict: &str) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout={stdout}\nstderr={stderr}"
    );
    let verdicts = stdout
        .lines()
        .filter(|line| {
            ["OK ", "REFUSED ", "FAILED "]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .count();
    assert_eq!(verdicts, 1, "stdout={stdout}\nstderr={stderr}");
    assert!(
        stdout
            .lines()
            .next()
            .unwrap_or_default()
            .starts_with(verdict),
        "stdout={stdout}\nstderr={stderr}"
    );
    stdout
}

#[test]
fn s17c_9_j8_upgrade_doctor_failure_keeps_specific_verdict_before_stderr_report() {
    let (_root, output) = run_with(&["upgrade-image", "new:image"], DOCKER, Some(CTL));
    let stdout = assert_single_first_line_verdict(&output, 4, "FAILED 新 image doctor 檢查未通過");
    let first = stdout.lines().next().unwrap();
    assert!(
        first.contains("thala-ctl rollback-image old:image"),
        "{stdout}"
    );
    assert!(
        stdout.contains("\n    doctor report from fixture"),
        "{stdout}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).is_empty(),
        "{output:?}"
    );
}

#[test]
fn s17c_9_health_inner_stderr_is_indented_after_its_refused_verdict() {
    const HEALTH_DOCKER: &str = r##"#!/usr/bin/env python3
import sys
a = sys.argv[1:]
if a[0] == 'inspect':
    print('healthy')
elif a[0] == 'exec':
    print('REFUSED 安全檢查拒絕', file=sys.stderr)
    print('Drain gate 未關閉', file=sys.stderr)
    sys.exit(102)
else:
    raise SystemExit('unexpected docker command: ' + repr(a))
"##;
    let (_root, output) = run_with(&["health"], HEALTH_DOCKER, None);
    let stdout = assert_single_first_line_verdict(&output, 3, "REFUSED ");
    assert_eq!(
        stdout.lines().next(),
        Some("REFUSED thala=2 inspect=healthy")
    );
    assert!(
        stdout.contains("\n  REFUSED 安全檢查拒絕\n  Drain gate 未關閉"),
        "{stdout}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).is_empty(),
        "{output:?}"
    );
}

#[test]
fn s17c_9_fallback_synthesizes_verdict_and_indents_stdout_and_stderr() {
    let root = tempfile::tempdir().unwrap();
    let entrypoint = ctl_path();
    let source = entrypoint.parent().unwrap();
    let copied_scripts = root.path().join("container");
    fs::create_dir_all(copied_scripts.join("thala-ctl.d")).unwrap();
    fs::copy(source.join("thala-ctl"), copied_scripts.join("thala-ctl")).unwrap();
    for entry in fs::read_dir(source.join("thala-ctl.d")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            fs::copy(
                entry.path(),
                copied_scripts.join("thala-ctl.d").join(entry.file_name()),
            )
            .unwrap();
        }
    }
    fs::create_dir_all(root.path().join("bin")).unwrap();
    executable(
        &root.path().join("bin/docker"),
        "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> \"${DOCKER_LOG:?}\"\nexit 1\n",
    );
    executable(
        &copied_scripts.join("thala-ctl.d/zz-r9-test.sh"),
        "thala_ctl_exec() {\n  printf 'plain stdout detail\\n'\n  printf 'plain stderr detail\\n' >&2\n  return 0\n}\n",
    );
    let output = Command::new("bash")
        .arg(copied_scripts.join("thala-ctl"))
        .args(["exec", "fixture"])
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.path().join("bin").display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("HOME", root.path())
        .env("THALA_HOST_ROOT", root.path())
        // 不設 THALA_CONTAINER 會回到預設 thala-runtime，ops hook 就會 docker exec 進正式容器簽收（A-02）。
        .env("THALA_CONTAINER", "thala-hermetic-none")
        .env("DOCKER_LOG", root.path().join("docker.log"))
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap();
    let docker_log = fs::read_to_string(root.path().join("docker.log")).unwrap_or_default();
    assert!(!docker_log.contains("thala-runtime"), "{docker_log}");
    let stdout = assert_single_first_line_verdict(&output, 0, "OK 命令完成");
    assert_eq!(
        stdout,
        "OK 命令完成\n  plain stdout detail\n  plain stderr detail\n"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).is_empty(),
        "{output:?}"
    );
}
