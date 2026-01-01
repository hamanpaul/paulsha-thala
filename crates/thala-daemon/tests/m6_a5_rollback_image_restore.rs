//! WP14d J8/J11 host regressions: execute shipping bash; fake only Docker/installer.
#![cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
fn scripts() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container")
}
fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
const DOCKER: &str = r#"#!/usr/bin/env python3
import os, sys, json
from pathlib import Path
root=Path(os.environ['THALA_HOST_ROOT']); args=sys.argv[1:]
with open(root/'calls', 'a') as f: f.write('docker '+ ' '.join(args)+'\n')
if args[0]=='inspect':
    name=args[-1]
    if '--format' not in args: sys.exit(0 if (root/name).exists() else 1)
    fmt=args[args.index('--format')+1]
    if 'installer-run' in fmt: print(os.environ.get('LABEL','rb-j8'))
    elif 'Running' in fmt: print('false' if (root/'stopped').exists() else 'true')
    else: print('new:image')
elif args[0]=='stop': (root/'stopped').touch()
elif args[0]=='image':
    if 'thala.control-evidence' in ' '.join(args): print('m5-control-2')
    elif 'json .Config.Labels' in ' '.join(args): print('{"thala.daemon-protocol":"1","thala.monitor-wire":"2","thala.schema-range":"5..=5"}')
    else: print('old-id')
elif args[0]=='volume': print('rb-j8')
elif args[0]=='rename': (root/args[1]).rename(root/args[2])
elif args[0]=='rm': (root/args[-1]).unlink(missing_ok=True)
elif args[0]=='run' and '--entrypoint' in args and args[args.index('--entrypoint')+1]=='/opt/thala/bin/thala-daemon' and '--build-info' in args: print('{"daemon_protocol":1,"monitor_wire":2,"schema_contract":{"range":{"readable_min":5,"readable_max":5,"writable_min":5,"writable_max":5},"migration_target":5}}')
elif args[0]=='run' and 'cat' in args: print('{"release":"0123456789abcdef"}')
elif args[0]=='run':
    if os.environ.get('FAIL')=='restore': sys.exit(4)
    print('restore details')
elif args[0]=='exec' and 'release' in args:
    if os.environ.get('FAIL')=='settle': print('{"current":"different","promotion":"refused"}'); sys.exit(100)
    print('{"current":"0123456789abcdef","promotion":null}'); sys.exit(100)
elif args[0]=='exec' and 'status' in args: print('{"gates":[]}'); sys.exit(100)
# M5 v8：rollback 停止容器前的共用物件權限正規化（thala_ctl_normalize_shared_objects）；其他 exec 仍視為未預期。
elif args[0]=='exec' and 'thala-normalize' in args: print('normalized=0')
else: sys.exit(1)
"#;
const CTL: &str = r#"#!/usr/bin/env python3
import os,sys
from pathlib import Path
root=Path(os.environ['THALA_HOST_ROOT']); args=sys.argv[1:]
with open(root/'calls','a') as f: f.write('ctl '+ ' '.join(args)+' image='+os.environ.get('THALA_IMAGE','')+'\n')
if args[0] in ('preflight','disk-guard'):
    if os.environ.get('FAIL')=='preflight': print('FAILED preflight'); sys.exit(4)
elif args[0]=='volume-key': print('OK volume_set=vk-j8 state=complete')
elif args[0]=='up':
    if args[1:] != ['--resume-fresh','--installer-run','rb-j8','--expect-volume-key','vk-j8']:
        print('FAILED up 需要 resume、原 label 與 key'); sys.exit(2)
    (root/'thala-runtime').write_text('replacement')
    if os.environ.get('FAIL')=='up': print('FAILED old image failed'); sys.exit(5)
elif args[:4]==['exec','drain','--reason','upgrade']: print('opened=true')
elif args==['m5','rc-subset']: pass
elif args==['exec','trial','freeze','status']: print('none')
elif args[:3]==['exec','doctor','--strict']:
    if os.environ.get('FAIL')=='doctor': print('FAILED strict'); sys.exit(3)
elif args[:3]==['exec','drain','--reopen']:
    if os.environ.get('FAIL')=='reopen': print('FAILED reopen'); sys.exit(4)
else: print('unexpected ctl '+str(args)); sys.exit(9)
print('OK inner')
"#;
fn rollback_args(failure: &str, label: &str, args: &[&str]) -> (tempfile::TempDir, Output) {
    let root = tempfile::tempdir().unwrap();
    executable(&root.path().join("docker"), DOCKER);
    executable(&root.path().join("ctl"), CTL);
    fs::write(root.path().join("thala-runtime"), "original").unwrap();
    fs::write(root.path().join("image-upgrade.json"), r#"{"previous_image":"old:image","image":"new:image","backup":"before.sqlite","force":false}"#).unwrap();
    fs::write(root.path().join("latest-state.db"), b"latest measurement").unwrap();
    fs::write(root.path().join("ops-receipts.json"), b"latest receipt").unwrap();
    if failure == "stopped" {
        fs::write(root.path().join("ready-job"), "ready").unwrap();
        let down = Command::new("bash")
            .args(["-c", r#"source "$1/down.sh"; thala_ctl_exec_raw() { if [[ "$*" == *status* ]]; then echo '{"active_jobs":0,"pending_git_operations":0,"gates":[{"reason":"drain","origin":"down","closed_seq":null}]}'; else echo opened=true; fi; }; thala_ctl_ok() { echo "OK $*"; }; thala_ctl_down"#, "fixture"])
            .arg(scripts().join("thala-ctl.d"))
            .env("THALA_CONTAINER", "thala-runtime")
            .env("THALA_HOST_ROOT", root.path())
            .env("PATH", format!("{}:{}", root.path().display(), std::env::var("PATH").unwrap()))
            .output().unwrap();
        assert!(down.status.success(), "{}", combined(&down));
        assert!(root.path().join("stopped").exists());
    }
    if failure == "capture" || failure == "pending" {
        fs::create_dir_all(root.path().join("audit/egress")).unwrap();
        fs::write(
            root.path().join(if failure == "capture" {
                "audit/egress/.state"
            } else {
                "audit/egress/.chain-pending.json"
            }),
            "session=x",
        )
        .unwrap();
    }
    let output = Command::new("bash")
        .arg(scripts().join("thala-ctl.d/rollback-image.sh"))
        .args(args)
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("THALA_HOST_ROOT", root.path())
        .env("THALA_CTL", root.path().join("ctl"))
        .env("THALA_CONTAINER", "thala-runtime")
        .env("FAIL", failure)
        .env("LABEL", label)
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap();
    (root, output)
}
fn rollback(failure: &str, label: &str) -> (tempfile::TempDir, Output) {
    rollback_args(
        failure,
        label,
        &["old:image", "--accept-loss", "--restore-backup"],
    )
}
#[test]
fn restores_backup_before_replacing_container() {
    let (root, out) = rollback("", "rb-j8");
    assert!(out.status.success(), "{}", combined(&out));
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert!(
        calls.contains("volume restore-backup /state/backups/before.sqlite --accept-loss"),
        "{calls}"
    );
    let restore_call = calls
        .lines()
        .find(|line| line.contains("volume restore-backup"))
        .unwrap();
    assert!(
        restore_call
            .contains("old:image volume restore-backup /state/backups/before.sqlite --accept-loss"),
        "{restore_call}"
    );
    assert!(
        calls
            .lines()
            .any(|line| line.starts_with("ctl up ") && line.ends_with("image=old:image")),
        "{calls}"
    );
    assert!(!root.path().join("image-upgrade.json").exists());
    let expected = [
        "ctl exec drain --reason",
        "docker stop",
        "volume restore-backup",
        "docker rename",
        "ctl up",
        "release status",
        "ctl exec doctor --strict",
        "ctl exec drain --reopen",
        "docker rm thala-runtime-rollback-previous",
    ];
    let mut pos = 0;
    for part in expected {
        pos += calls[pos..]
            .find(part)
            .unwrap_or_else(|| panic!("缺少 {part}: {calls}"))
            + part.len();
    }
    assert!(calls.contains("-e USER=operator"), "{calls}");
}

#[test]
fn refused_inputs_do_not_stop_container() {
    for (failure, args) in [
        ("", vec!["old:image", "--restore-backup"]),
        ("", vec!["other:image", "--accept-loss", "--restore-backup"]),
        (
            "capture",
            vec!["old:image", "--accept-loss", "--restore-backup"],
        ),
        (
            "pending",
            vec!["old:image", "--accept-loss", "--restore-backup"],
        ),
    ] {
        let (root, output) = rollback_args(failure, "rb-j8", &args);
        assert_eq!(output.status.code(), Some(3), "{}", combined(&output));
        let calls = fs::read_to_string(root.path().join("calls")).unwrap_or_default();
        assert!(!calls.contains("docker stop"), "{calls}");
    }
}

#[test]
fn failed_restore_or_start_never_revives_original() {
    for failure in ["restore", "up", "settle", "doctor", "reopen"] {
        let (root, output) = rollback(failure, "rb-j8");
        assert_eq!(output.status.code(), Some(4), "{}", combined(&output));
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(!calls.contains("docker start"), "{calls}");
        assert!(
            !calls.contains("docker rename thala-runtime-rollback-previous thala-runtime"),
            "{calls}"
        );
        if failure == "restore" {
            assert!(!calls.contains("docker rename"), "{calls}");
            assert!(!calls.contains("ctl up "), "{calls}");
        }
    }
}

#[test]
fn stopped_container_requires_restore_mode() {
    let (root, output) = rollback("stopped", "rb-j8");
    assert!(output.status.success(), "{}", combined(&output));
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert!(!calls.contains("ctl exec drain --reason"), "{calls}");
    let (_, output) = rollback_args("stopped", "rb-j8", &["old:image", "--accept-loss"]);
    assert_eq!(output.status.code(), Some(3), "{}", combined(&output));
}
