//! 升級後重開 Drain 的維護等待。
#![cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn executable(path: &Path, source: &str) {
    fs::write(path, source).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

const DOCKER: &str = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root=Path(os.environ['THALA_HOST_ROOT']); a=sys.argv[1:]
if a[0]=='inspect':
    if '--format' not in a: sys.exit(0 if (root/a[-1]).exists() else 1)
    fmt=a[a.index('--format')+1]
    if 'installer-run' in fmt: print('r4-run')
    elif 'Health' in fmt: print('unhealthy' if os.environ.get('HEALTH_FAIL') else 'healthy')
    elif 'Running' in fmt: print('false' if (root/'stopped').exists() else 'true')
    else: print('old:image')
elif a[0]=='image':
    if 'thala.control-evidence' in ' '.join(a): print('m5-control-2'); sys.exit(0)
    print(json.dumps({'org.opencontainers.image.revision':'ab'*20, 'thala.flavor':'prod',
        'thala.daemon-protocol':'1', 'thala.monitor-wire':'2', 'thala.schema-range':'5..=5'}))
elif a[0]=='volume': print('r4-run')
elif a[0]=='stop': (root/'stopped').touch()
elif a[0]=='start':
    if os.environ.get('START_FAIL'): sys.exit(1)
    (root/'stopped').unlink(missing_ok=True)
elif a[0]=='rm': (root/a[-1]).unlink(missing_ok=True)
elif a[0]=='rename': (root/a[1]).rename(root/a[2])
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
from pathlib import Path
root=Path(os.environ['THALA_HOST_ROOT']); a=sys.argv[1:]
with open(root/'calls','a') as f: f.write(' '.join(a)+'\n')
key=a[0]
if key=='health':
    # Host health is degraded (exit 2) whenever the Drain gate is closed.
    print('degraded: drain gate closed'); sys.exit(2)
if a[:3]==['exec','doctor','--strict']: key='doctor'
elif a[:3]==['exec','doctor','--json']:
    print('OK doctor report'); print('{"entries":[{"kind":"fixture-error"}]}'); sys.exit(0)
elif a[:3]==['exec','drain','--reopen']:
    key='reopen'
    count=sum(line.strip()=='exec drain --reopen' for line in (root/'calls').read_text().splitlines())
    if os.environ['FAIL']=='maintenance' and count <= 2 or os.environ['FAIL']=='timeout':
        print('REFUSED 維護中'); sys.exit(3)
    if os.environ['FAIL']=='other': print('REFUSED 其他原因'); sys.exit(3)
elif a[:4]==['exec','drain','--reason','upgrade']: key='drain'
if os.environ['FAIL']==key:
    print('FAILED inner diagnostic'); print('OK earlier child succeeded'); print('diagnostic-tail')
    sys.exit(int(os.environ['FAIL_RC']))
if key=='volume-key': print('OK volume_set=r4-key state=complete'); sys.exit(0)
if key=='up': (root/'thala-runtime').write_text('replacement')
if key=='drain': print('opened=true')
print('OK inner succeeded'); print('diagnostic-tail')
"#;

fn run(failure: &str, timeout: &str) -> (tempfile::TempDir, std::process::Output) {
    let root = tempfile::tempdir().unwrap();
    executable(&root.path().join("docker"), DOCKER);
    executable(&root.path().join("ctl"), CTL);
    fs::write(root.path().join("thala-runtime"), "original").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/container/thala-ctl.d/upgrade-image.sh");
    let output = Command::new("bash")
        .arg(script)
        .arg("new:image")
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
        .env("FAIL_RC", "4")
        .env("THALA_UPGRADE_REOPEN_TIMEOUT", timeout)
        .env("THALA_UPGRADE_REOPEN_POLL", "1")
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap();
    (root, output)
}

#[test]
fn reopen_waits_only_for_maintenance() {
    for (failure, expected, verdict, count) in [
        ("maintenance", 0, "OK ", 3),
        ("timeout", 3, "REFUSED ", 3),
        ("reopen", 4, "FAILED ", 1),
        ("other", 3, "REFUSED ", 1),
        ("doctor", 4, "FAILED ", 0),
    ] {
        let start = std::time::Instant::now();
        let (root, output) = run(failure, if failure == "maintenance" { "30" } else { "2" });
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(expected), "{failure}: {stdout}");
        assert!(stdout.starts_with(verdict), "{stdout}");
        assert!(
            stdout.lines().skip(1).all(|l| l.starts_with("  ")),
            "{stdout}"
        );
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        let reopen_count = calls
            .lines()
            .filter(|l| *l == "exec drain --reopen")
            .count();
        if failure == "timeout" {
            assert!((2..=3).contains(&reopen_count), "{calls}");
        } else {
            assert_eq!(reopen_count, count, "{calls}");
        }
        if count > 0 {
            assert!(
                calls.find("exec doctor --strict").unwrap()
                    < calls.find("exec drain --reopen").unwrap()
            );
        }
        if failure == "timeout" {
            assert!(start.elapsed().as_secs() < 15);
            let seconds = stdout
                .split_once("已重試 ")
                .and_then(|(_, rest)| rest.split_once(" 秒"))
                .and_then(|(seconds, _)| seconds.parse::<u64>().ok());
            assert!(seconds.is_some_and(|seconds| seconds >= 2), "{stdout}");
            assert!(stdout.contains("thala-ctl exec drain --reopen"), "{stdout}");
        }
        if failure == "maintenance" {
            assert!(stdout.matches("維護中").count() >= 2, "{stdout}");
        }
    }
}
